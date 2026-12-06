//! Shared child-process helpers: finding a client's program, starting it with FULI's marker,
//! stopping it at a deadline (with its whole process tree), and running setup commands.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::ClientError;
use crate::setup_plan::CommandRunner;

/// Set to `1` for a client FULI woke to answer a message.
pub const WAKE_ENV: &str = "FULI_WAKE";

/// The `WSLENV` value that carries `keys` into a WSL child (and back out to a Windows
/// program it starts), keeping whatever the person already shares. Names WSLENV cannot hold
/// are left out.
pub fn wslenv<'a>(keys: impl Iterator<Item = &'a str>, existing: Option<&str>) -> String {
    let mut names: Vec<&str> = existing
        .unwrap_or("")
        .split(':')
        .filter(|s| !s.is_empty())
        .collect();
    for key in keys {
        let plain = !key.is_empty() && !key.contains([':', '/', '=']);
        let listed = names.iter().any(|n| {
            n.split('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(key))
        });
        if plain && !listed {
            names.push(key);
        }
    }
    names.join(":")
}

/// Windows refuses command lines longer than 32 767 UTF-16 units; stay well below.
pub const MAX_COMMAND_LINE: usize = 30_000;

/// A fully described child process, built by pure functions so tests can check it exactly.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommandSpec {
    /// Program name looked up like [`resolve_cli_binary`], or a path.
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// Written to the child's stdin, then stdin is closed. `None` gives the child no stdin.
    pub stdin: Option<String>,
    /// Files written before the child starts (for example a schema file it reads).
    pub files: Vec<(PathBuf, String)>,
}

impl CommandSpec {
    pub fn env_value(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn command_line_len(&self) -> usize {
        self.program.len() + self.args.iter().map(|a| a.len() + 3).sum::<usize>()
    }
}

/// What a finished child printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The person's home directory (production paths only; tests always inject one).
pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// Finds a CLI on PATH and in the usual per-user install folders (a GUI app often starts
/// without the shell's PATH). On Windows only `.exe`, `.cmd`, `.bat` and `.com` count: npm puts a
/// shell script with no extension next to each `.cmd` shim, and Windows cannot start that one.
pub fn resolve_cli_binary(program: &str) -> Option<PathBuf> {
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    resolve_cli_binary_in(program, &path_dirs, &home_dir())
}

/// [`resolve_cli_binary`] with the search folders and home given.
pub fn resolve_cli_binary_in(program: &str, path_dirs: &[PathBuf], home: &Path) -> Option<PathBuf> {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = PathBuf::from(trimmed);
    if direct.components().count() > 1 && direct.is_file() {
        return Some(direct);
    }
    let mut dirs: Vec<PathBuf> = path_dirs.to_vec();
    dirs.push(home.join(".local").join("bin"));
    dirs.push(home.join(".cargo").join("bin"));
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
    } else {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(home.join(".npm-global").join("bin"));
    }
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ".com"]
    } else {
        &[""]
    };
    for dir in dirs.iter().filter(|d| d.is_dir()) {
        for ext in exts {
            let candidate = if ext.is_empty() || trimmed.to_ascii_lowercase().ends_with(ext) {
                dir.join(trimmed)
            } else {
                dir.join(format!("{trimmed}{ext}"))
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// A model name safe to pass as an argument (no option injection, no spaces).
pub fn clean_model_name(raw: &str) -> Option<String> {
    let m = raw.trim();
    let ok = !m.is_empty()
        && m.len() <= 80
        && !m.starts_with('-')
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'));
    ok.then(|| m.to_string())
}

/// A [`Command`] for a resolved program, without a console window on Windows. An npm shim is
/// started as node on its script, so that arguments with line breaks get through.
pub(crate) fn os_command(resolved: &Path, args: &[String]) -> Command {
    let mut c = match crate::npm_shim::direct_command(resolved) {
        Some((node, script)) => {
            let mut c = Command::new(node);
            c.arg(script);
            c
        }
        None => Command::new(resolved),
    };
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Stops the child and everything it started. On Windows a `.cmd` shim starts node as a
/// child, and killing only the shim left node running.
pub(crate) fn kill_process_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

/// Runs a [`CommandSpec`] to the end or to `timeout`, collecting its output.
pub fn run_command(spec: &CommandSpec, timeout: Duration) -> Result<ProcessOutput, ClientError> {
    if spec.command_line_len() > MAX_COMMAND_LINE {
        return Err(ClientError::PromptTooLong {
            len: spec.command_line_len(),
        });
    }
    let resolved = resolve_cli_binary(&spec.program).ok_or_else(|| ClientError::NotInstalled {
        program: spec.program.clone(),
    })?;
    for (path, content) in &spec.files {
        std::fs::write(path, content).map_err(|e| ClientError::io("write", path, e))?;
    }
    let mut cmd = os_command(&resolved, &spec.args);
    cmd.current_dir(&spec.cwd)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| ClientError::Spawn {
        program: spec.program.clone(),
        reason: e.to_string(),
    })?;
    if let (Some(text), Some(mut pipe)) = (spec.stdin.clone(), child.stdin.take()) {
        thread::spawn(move || {
            let _ = pipe.write_all(text.as_bytes());
        });
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                kill_process_tree(&mut child);
                let _ = child.wait();
                return Err(ClientError::Timeout {
                    secs: timeout.as_secs(),
                });
            }
            Err(e) => {
                kill_process_tree(&mut child);
                return Err(ClientError::Spawn {
                    program: spec.program.clone(),
                    reason: e.to_string(),
                });
            }
        }
    };
    // A child's own children may keep the pipes open: never wait on them long.
    let wait = Duration::from_secs(2);
    Ok(ProcessOutput {
        success: status.success(),
        code: status.code(),
        stdout: stdout.recv_timeout(wait).unwrap_or_default(),
        stderr: stderr.recv_timeout(wait).unwrap_or_default(),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
    }
    rx
}

/// The last `max` characters, trimmed.
pub(crate) fn tail(text: &str, max: usize) -> String {
    let t = text.trim();
    let n = t.chars().count();
    t.chars().skip(n.saturating_sub(max)).collect()
}

/// Runs setup commands for real, bounded so setup never hangs.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemCommandRunner;

const SETUP_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<(), ClientError> {
        let spec = CommandSpec {
            program: program.to_string(),
            args: args.to_vec(),
            cwd: std::env::temp_dir(),
            ..Default::default()
        };
        let display = std::iter::once(program)
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        let out = run_command(&spec, SETUP_COMMAND_TIMEOUT).map_err(|e| ClientError::Command {
            command: display.clone(),
            reason: e.to_string(),
        })?;
        if out.success {
            Ok(())
        } else {
            Err(ClientError::Command {
                command: display,
                reason: format!("exit {:?}: {}", out.code, tail(&out.stderr, 200)),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn wslenv_adds_each_name_once_and_keeps_what_was_shared() {
        use super::wslenv;
        let keys = [
            "FULI_WAKE",
            "OPENCODE_CONFIG_CONTENT",
            "fuli_wake",
            "A:B",
            "",
        ];
        assert_eq!(
            wslenv(keys.into_iter(), Some("USERPROFILE/p:FULI_WAKE/u")),
            "USERPROFILE/p:FULI_WAKE/u:OPENCODE_CONFIG_CONTENT"
        );
        assert_eq!(wslenv(["X"].into_iter(), None), "X");
    }

    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn programs_resolve_from_the_given_folders_and_home() {
        let tmp = TempDir::new("resolve");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let name = if cfg!(windows) {
            "fakecli.cmd"
        } else {
            "fakecli"
        };
        std::fs::write(bin.join(name), "").unwrap();
        // npm also leaves a shell script with no extension beside its `.cmd` shim; on
        // Windows that one cannot be started, so it must not be the one found.
        std::fs::write(bin.join("fakecli"), "").unwrap();
        let found = resolve_cli_binary_in("fakecli", std::slice::from_ref(&bin), tmp.path());
        assert_eq!(found, Some(bin.join(name)));
        let local = tmp.path().join(".local").join("bin");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join(name), "").unwrap();
        assert_eq!(
            resolve_cli_binary_in("fakecli", &[], tmp.path()),
            Some(local.join(name))
        );
        assert_eq!(
            resolve_cli_binary_in("no-such-cli-xyz", &[], tmp.path()),
            None
        );
        assert_eq!(resolve_cli_binary_in("  ", &[], tmp.path()), None);
    }

    #[test]
    fn model_names_cannot_inject_options() {
        assert_eq!(clean_model_name(" gpt-5.1 ").as_deref(), Some("gpt-5.1"));
        assert_eq!(
            clean_model_name("anthropic/claude:x").as_deref(),
            Some("anthropic/claude:x")
        );
        assert!(clean_model_name("--dangerous").is_none());
        assert!(clean_model_name("a b").is_none());
        assert!(clean_model_name("").is_none());
    }

    #[test]
    fn too_long_command_lines_are_refused_before_spawning() {
        let spec = CommandSpec {
            program: "no-such-cli-xyz".into(),
            args: vec!["x".repeat(MAX_COMMAND_LINE + 1)],
            ..Default::default()
        };
        assert!(matches!(
            run_command(&spec, Duration::from_secs(1)),
            Err(ClientError::PromptTooLong { .. })
        ));
        assert!(matches!(
            run_command(
                &CommandSpec {
                    program: "no-such-cli-xyz".into(),
                    ..Default::default()
                },
                Duration::from_secs(1)
            ),
            Err(ClientError::NotInstalled { .. })
        ));
    }

    /// A stand-in program from the OS (not a client): proves env, cwd, stdin and timeout.
    fn shell(script: &str) -> (String, Vec<String>) {
        if cfg!(windows) {
            ("cmd".into(), vec!["/D".into(), "/C".into(), script.into()])
        } else {
            ("sh".into(), vec!["-c".into(), script.into()])
        }
    }

    #[test]
    fn env_cwd_and_files_reach_the_child() {
        let tmp = TempDir::new("spawn");
        let script = if cfg!(windows) {
            "echo %FULI_INTERNAL% & cd & type schema.json"
        } else {
            "echo $FULI_INTERNAL; pwd; cat schema.json"
        };
        let (program, args) = shell(script);
        let spec = CommandSpec {
            program,
            args,
            env: vec![("FULI_INTERNAL".into(), "1".into())],
            cwd: tmp.path().to_path_buf(),
            stdin: None,
            files: vec![(tmp.path().join("schema.json"), "{\"s\":1}".into())],
        };
        let out = run_command(&spec, Duration::from_secs(20)).unwrap();
        assert!(out.success, "{out:?}");
        let mut lines = out.stdout.lines().map(str::trim);
        assert_eq!(lines.next(), Some("1"));
        let cwd = lines.next().unwrap().to_lowercase().replace('\\', "/");
        let want = tmp
            .path()
            .display()
            .to_string()
            .to_lowercase()
            .replace('\\', "/");
        let leaf = want.rsplit('/').next().unwrap().to_string();
        assert!(cwd.ends_with(&leaf), "{cwd} vs {want}");
        assert_eq!(lines.next(), Some("{\"s\":1}"));
    }

    #[test]
    fn a_child_past_its_deadline_is_stopped() {
        let tmp = TempDir::new("hang");
        let script = if cfg!(windows) {
            "ping -n 30 127.0.0.1 >NUL"
        } else {
            "sleep 30"
        };
        let (program, args) = shell(script);
        let spec = CommandSpec {
            program,
            args,
            cwd: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let t0 = Instant::now();
        let r = run_command(&spec, Duration::from_millis(500));
        assert!(matches!(r, Err(ClientError::Timeout { .. })), "{r:?}");
        assert!(t0.elapsed() < Duration::from_secs(10));
    }
}
