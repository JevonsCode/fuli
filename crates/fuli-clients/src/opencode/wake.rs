//! OpenCode through ACP (`opencode acp`). OpenCode lets edits and commands run unasked by
//! default, so it is started with an inline config that makes it ask; FULI then answers by
//! policy. `opencode run` has no read-only switch, so it is a fallback for writes only.
//!
//! On Windows, OpenCode often lives inside WSL. When no `opencode` is found on Windows but
//! `wsl` is, the same ACP conversation is started through `wsl`, with the folder named the
//! Linux way. The variables set for the child cross over through `WSLENV`
//! (`live_run` lists them).

use super::INFO;
use crate::acp::{AcpAdapter, AcpDriver, AcpPolicy};
use crate::live::{Launch, LaunchRequest, ProviderAdapter};
use crate::process::resolve_cli_binary;

/// The program that starts a Linux command from Windows.
pub const WSL_PROGRAM: &str = "wsl";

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
            launch_in_wsl(req)
        } else {
            ADAPTER.launch(req)
        }
    }
}

/// The same conversation, started through `wsl`. No plain-mode fallback: a prompt as a
/// command-line argument does not survive the trip through `wsl` reliably.
pub fn launch_in_wsl(req: &LaunchRequest) -> Launch {
    let cwd = folder_as_wsl_names_it(req.cwd.as_deref().unwrap_or("."));
    let policy = AcpPolicy {
        allow_write: req.allow_write,
        resume: req.resume_id().map(String::from),
        cwd: cwd.clone(),
        images: req.images().cloned().collect(),
        login_command: Some(ADAPTER.login_command.to_string()),
    };
    let mut args = Vec::new();
    if cwd != "." {
        args.extend(["--cd".to_string(), cwd]);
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

/// `T:\work\shop` and `T:/work/shop` become `/mnt/t/work/shop`, the way WSL shows a Windows
/// drive. A path that is already a Linux one stays as it is.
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

    #[test]
    fn inside_wsl_the_same_conversation_starts_in_the_folder_named_the_linux_way() {
        let l = launch_in_wsl(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            cwd: Some(r"T:\work\shop".into()),
            ..Default::default()
        });
        assert_eq!(l.program, "wsl");
        assert_eq!(
            l.args,
            ["--cd", "/mnt/t/work/shop", "-e", "sh", "-c", WSL_SCRIPT]
        );
        assert!(WSL_SCRIPT.ends_with("exec opencode acp"));
        // Still asks before edits and commands; never the plain mode.
        assert_eq!(l.env[0].0, "OPENCODE_CONFIG_CONTENT");
        assert!(l.fallback.is_none());
        assert_eq!(l.display, "opencode acp (WSL)");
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
