//! OpenCode through ACP (`opencode acp`). OpenCode lets edits and commands run unasked by
//! default, so it is started with an inline config that makes it ask; FULI then answers by
//! policy. `opencode run` has no read-only switch, so it is a fallback for writes only.
//!
//! On Windows, OpenCode often lives inside WSL. When no `opencode` is found on Windows but
//! `wsl` is, the same ACP conversation is started through `wsl`. `wsl --cd` gets the Windows
//! folder itself, so WSL's own mount rules apply, and the conversation's folder is named the
//! way WSL names it (`wslpath`). The variables set for the child cross over through `WSLENV`
//! (`live_run` lists them).

use std::time::Duration;

use super::INFO;
use crate::acp::{AcpAdapter, AcpDriver, AcpPolicy};
use crate::live::{Launch, LaunchRequest, ProviderAdapter};
use crate::process::{CommandSpec, resolve_cli_binary, run_command};

/// The program that starts a Linux command from Windows.
pub const WSL_PROGRAM: &str = "wsl";

/// How long WSL may take to name a Windows folder the Linux way before FULI names it itself.
/// The first `wsl` call after a while may have to start WSL's virtual machine, which can take
/// well over five seconds, so the wait leaves room for that.
const WSLPATH_TIMEOUT: Duration = Duration::from_secs(20);

const ASK_FIRST: &str = r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"}}"#;

/// Run inside WSL by `sh -c`. OpenCode's installer puts it in `~/.opencode/bin`, which only an
/// interactive shell has on its PATH. A missing program says so instead of a bare exit code.
const WSL_SCRIPT: &str = "PATH=$HOME/.opencode/bin:$PATH; command -v opencode >/dev/null || { echo 'opencode is not installed in WSL' >&2; exit 127; }; exec opencode acp";

fn env(_: &LaunchRequest) -> Vec<(String, String)> {
    vec![("OPENCODE_CONFIG_CONTENT".into(), ASK_FIRST.into())]
}

fn fallback(req: &LaunchRequest) -> Option<(Vec<String>, String)> {
    if !req.allow_write {
        return None;
    }
    let mut args = vec!["run".to_string()];
    if let Some(sid) = req.resume_id() {
        args.extend(["--session".to_string(), sid.to_string()]);
    }
    for f in &req.attachments {
        args.push(format!("--file={f}"));
    }
    args.push(req.prompt.clone());
    Some((args, "opencode run".into()))
}

/// OpenCode started directly on this system.
pub static ADAPTER: AcpAdapter = AcpAdapter {
    program: INFO.program,
    acp_args: &["acp"],
    env,
    fallback,
    login_command: "opencode auth login",
};

/// OpenCode wherever it lives: on this system, or inside WSL.
pub struct OpenCodeWake;

pub static WAKE: OpenCodeWake = OpenCodeWake;

impl ProviderAdapter for OpenCodeWake {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let in_wsl = cfg!(windows)
            && resolve_cli_binary(INFO.program).is_none()
            && resolve_cli_binary(WSL_PROGRAM).is_some();
        if in_wsl {
            launch_in_wsl(req, &linux_path_from_wsl)
        } else {
            ADAPTER.launch(req)
        }
    }
}

/// The same conversation, started through `wsl`. No plain-mode fallback: a prompt as a
/// command-line argument does not survive the trip through `wsl` reliably. `linux_path_of`
/// asks WSL how it names a Windows folder; `None` when it cannot say.
pub fn launch_in_wsl(
    req: &LaunchRequest,
    linux_path_of: &dyn Fn(&str) -> Option<String>,
) -> Launch {
    let folders = WslFolders::of(req.cwd.as_deref().unwrap_or("."), linux_path_of);
    let policy = AcpPolicy {
        allow_write: req.allow_write,
        resume: req.resume_id().map(String::from),
        cwd: folders.linux,
        images: req.images().cloned().collect(),
        login_command: Some(ADAPTER.login_command.to_string()),
    };
    let mut args = Vec::new();
    if let Some(start_in) = folders.start_in {
        args.extend(["--cd".to_string(), start_in]);
    }
    args.extend(["-e", "sh", "-c", WSL_SCRIPT].map(String::from));
    Launch {
        program: WSL_PROGRAM.into(),
        args,
        env: env(req),
        display: "opencode acp (WSL)".into(),
        driver: Box::new(AcpDriver::new(policy, req.prompt.clone())),
        login_command: Some(ADAPTER.login_command.to_string()),
        fallback: None,
    }
}

/// The work folder on both sides of `wsl`.
#[derive(Debug, PartialEq, Eq)]
pub struct WslFolders {
    /// Handed to `wsl --cd` as it is (a Windows folder, or a Linux one); `None` for `.`.
    pub start_in: Option<String>,
    /// The same folder named inside Linux, for the conversation itself.
    pub linux: String,
}

impl WslFolders {
    /// A Windows folder is asked of WSL (`linux_path_of`) and named `/mnt/<drive>/…` only when
    /// WSL cannot say. A `\\?\` prefix is dropped first, since WSL does not take it.
    pub fn of(folder: &str, linux_path_of: &dyn Fn(&str) -> Option<String>) -> Self {
        let folder = without_verbatim_prefix(folder);
        if folder == "." || folder.is_empty() {
            return Self {
                start_in: None,
                linux: folder,
            };
        }
        let linux = if is_windows_folder(&folder) {
            linux_path_of(&folder).unwrap_or_else(|| folder_as_wsl_names_it(&folder))
        } else {
            folder.clone()
        };
        Self {
            start_in: Some(folder),
            linux,
        }
    }
}

/// `\\?\C:\work` becomes `C:\work`, and `\\?\UNC\server\share` becomes `\\server\share`.
fn without_verbatim_prefix(folder: &str) -> String {
    if let Some(rest) = folder.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = folder.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        folder.to_string()
    }
}

/// A drive folder (`C:\…`, `C:/…`) or a network one (`\\server\share`).
fn is_windows_folder(folder: &str) -> bool {
    let mut chars = folder.chars();
    let drive = matches!(
        (chars.next(), chars.next()),
        (Some(d), Some(':')) if d.is_ascii_alphabetic()
    );
    drive || folder.starts_with(r"\\")
}

/// Asks WSL itself (`wslpath -a`) how it names a Windows folder, so a distro that mounts
/// drives somewhere other than `/mnt` still gets the right folder. Windows only; `None` when
/// WSL does not answer in time or answers with something that is not a Linux path.
fn linux_path_from_wsl(folder: &str) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let spec = CommandSpec {
        program: WSL_PROGRAM.into(),
        args: ["-e", "wslpath", "-a", folder].map(String::from).to_vec(),
        cwd: std::env::temp_dir(),
        ..Default::default()
    };
    let out = run_command(&spec, WSLPATH_TIMEOUT).ok()?;
    out.success.then(|| linux_path_in(&out.stdout)).flatten()
}

/// The one Linux path `wslpath` printed, if that is what it printed.
fn linux_path_in(stdout: &str) -> Option<String> {
    let path = stdout.trim();
    (path.starts_with('/') && !path.contains('\n')).then(|| path.to_string())
}

/// `T:\work\shop` and `T:/work/shop` become `/mnt/t/work/shop`, the way WSL shows a Windows
/// drive by default. A path that is already a Linux one stays as it is.
pub fn folder_as_wsl_names_it(folder: &str) -> String {
    let mut chars = folder.chars();
    let (Some(drive), Some(':')) = (chars.next(), chars.next()) else {
        return folder.to_string();
    };
    if !drive.is_ascii_alphabetic() {
        return folder.to_string();
    }
    let rest = chars.as_str().replace('\\', "/");
    let rest = rest.trim_matches('/');
    let drive = drive.to_ascii_lowercase();
    if rest.is_empty() {
        format!("/mnt/{drive}")
    } else {
        format!("/mnt/{drive}/{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_lookup_waits_long_enough_for_wsl_to_start() {
        assert_eq!(WSLPATH_TIMEOUT, Duration::from_secs(20));
    }

    #[test]
    fn opencode_is_started_so_that_it_asks_before_edits_and_commands() {
        let l = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            ..Default::default()
        });
        assert_eq!(l.args, ["acp"]);
        let (k, v) = &l.env[0];
        assert_eq!(k, "OPENCODE_CONFIG_CONTENT");
        assert!(v.contains(r#""edit":"ask""#) && v.contains(r#""bash":"ask""#));
        assert!(
            l.fallback.is_none(),
            "no unsafe plain fallback for a read-only question"
        );
        let w = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            session_id: Some("ses_1".into()),
            ..Default::default()
        });
        assert_eq!(
            w.fallback.expect("write fallback").args,
            ["run", "--session", "ses_1", "q"]
        );
    }

    /// Stands in for `wslpath` on a distro that mounts drives at `/`.
    fn mounted_at_root(folder: &str) -> Option<String> {
        let drive = folder.chars().next()?.to_ascii_lowercase();
        Some(format!("/{drive}/{}", folder[3..].replace('\\', "/")))
    }

    #[test]
    fn inside_wsl_the_same_conversation_starts_in_the_windows_folder() {
        let l = launch_in_wsl(
            &LaunchRequest {
                prompt: "q".into(),
                allow_write: true,
                cwd: Some(r"T:\work\shop".into()),
                ..Default::default()
            },
            &mounted_at_root,
        );
        assert_eq!(l.program, "wsl");
        assert_eq!(
            l.args,
            ["--cd", r"T:\work\shop", "-e", "sh", "-c", WSL_SCRIPT]
        );
        assert!(WSL_SCRIPT.ends_with("exec opencode acp"));
        // Still asks before edits and commands; never the plain mode.
        assert_eq!(l.env[0].0, "OPENCODE_CONFIG_CONTENT");
        assert!(l.fallback.is_none());
        assert_eq!(l.display, "opencode acp (WSL)");
    }

    #[test]
    fn the_conversation_folder_is_the_one_wsl_names() {
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |folder: &str| {
            asked.borrow_mut().push(folder.to_string());
            mounted_at_root(folder)
        };
        assert_eq!(
            WslFolders::of(r"T:\work\shop", &ask),
            WslFolders {
                start_in: Some(r"T:\work\shop".into()),
                linux: "/t/work/shop".into(),
            }
        );
        // WSL does not take `\\?\`: it is dropped before WSL sees the folder.
        assert_eq!(
            WslFolders::of(r"\\?\C:\Users\mira", &ask),
            WslFolders {
                start_in: Some(r"C:\Users\mira".into()),
                linux: "/c/Users/mira".into(),
            }
        );
        assert_eq!(*asked.borrow(), [r"T:\work\shop", r"C:\Users\mira"]);

        // A Linux folder and `.` are not asked about.
        let never = |_: &str| -> Option<String> { panic!("asked WSL about a Linux folder") };
        assert_eq!(
            WslFolders::of("/home/mira/shop", &never),
            WslFolders {
                start_in: Some("/home/mira/shop".into()),
                linux: "/home/mira/shop".into(),
            }
        );
        assert_eq!(
            WslFolders::of(".", &never),
            WslFolders {
                start_in: None,
                linux: ".".into(),
            }
        );
    }

    #[test]
    fn when_wsl_cannot_say_the_folder_is_named_the_default_way() {
        let silent = |_: &str| None;
        assert_eq!(
            WslFolders::of(r"T:\work\shop", &silent).linux,
            "/mnt/t/work/shop"
        );
        let net = WslFolders::of(r"\\?\UNC\server\share\shop", &silent);
        assert_eq!(net.start_in.as_deref(), Some(r"\\server\share\shop"));
        assert_eq!(linux_path_in("/mnt/t/work\n"), Some("/mnt/t/work".into()));
        assert_eq!(linux_path_in("wslpath: T:\\x: No such file\n"), None);
        assert_eq!(linux_path_in(""), None);
        if !cfg!(windows) {
            assert_eq!(linux_path_from_wsl(r"T:\work"), None);
        }
    }

    #[test]
    fn windows_folders_are_named_the_way_wsl_shows_them() {
        assert_eq!(folder_as_wsl_names_it(r"T:\work\shop"), "/mnt/t/work/shop");
        assert_eq!(
            folder_as_wsl_names_it("C:/Users/mira/"),
            "/mnt/c/Users/mira"
        );
        assert_eq!(folder_as_wsl_names_it("C:\\"), "/mnt/c");
        assert_eq!(folder_as_wsl_names_it("/home/mira/shop"), "/home/mira/shop");
        assert_eq!(folder_as_wsl_names_it("."), ".");
        assert_eq!(folder_as_wsl_names_it(""), "");
    }
}
