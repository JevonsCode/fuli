//! Reopening a found session in the client it came from.
//!
//! | client         | primary                                         | fallback                     |
//! |----------------|-------------------------------------------------|------------------------------|
//! | Claude Code    | terminal: `cd <cwd> && claude --resume <id>`    | —                            |
//! | Claude Desktop | `claude://code/continue?session=local_<id>`     | terminal `claude --resume <cli id>` |
//! | Codex (CLI)    | terminal: `codex resume <id>`                   | —                            |
//! | Codex app      | `codex://threads/<id>`                          | terminal `codex resume <id>` |
//! | OpenCode       | terminal: `opencode --session <id>`             | —                            |
//! | Kiro           | terminal: `kiro-cli chat --resume-id <id>`      | —                            |
//! | Cursor         | `open -a Cursor <cwd>` (no per-chat link exists; the card says so) | — |
//!
//! Commands are built only from indexed records (never from UI text), ids must match
//! `[A-Za-z0-9._-]{1,128}`, and the folder is single-quoted for the shell and escaped
//! again for AppleScript.

use std::path::Path;
use std::process::Command;

use fuli_clients::process::resolve_cli_binary;
use serde::{Deserialize, Serialize};

use crate::{Client, SessionRecord};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenAction {
    /// Run `program args…` in a new terminal window, inside `cwd` when it exists.
    Terminal {
        cwd: String,
        program: String,
        args: Vec<String>,
    },
    /// Hand a URL to the system (`open <url>`).
    Url { url: String },
    /// Bring an app forward, optionally with a folder.
    App { app: String, folder: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPlan {
    pub action: OpenAction,
    /// Tried when the primary action fails to launch.
    pub fallback: Option<OpenAction>,
    /// Short plain-language description of what 打开 does.
    pub label: String,
    /// Caveat to show next to the card (Cursor cannot jump to one chat).
    pub note: Option<String>,
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn terminal(cwd: &str, program: &str, args: &[&str]) -> OpenAction {
    OpenAction::Terminal {
        cwd: cwd.to_string(),
        program: program.to_string(),
        args: args.iter().map(|a| a.to_string()).collect(),
    }
}

const IN_TERMINAL: &str = "在终端里接着这个会话继续";

pub fn open_plan(rec: &SessionRecord) -> OpenPlan {
    let id = rec.session_id.as_str();
    let cwd = rec.cwd.as_str();
    let app_only = |app: &str, note: Option<String>| OpenPlan {
        action: OpenAction::App {
            app: app.to_string(),
            folder: (!cwd.is_empty()).then(|| cwd.to_string()),
        },
        fallback: None,
        label: format!("打开 {app}"),
        note,
    };
    if !safe_id(id) {
        return app_only(app_name(rec.client), None);
    }
    let plain = |action: OpenAction| OpenPlan {
        action,
        fallback: None,
        label: IN_TERMINAL.to_string(),
        note: None,
    };
    match rec.client {
        Client::ClaudeCode => plain(terminal(cwd, "claude", &["--resume", id])),
        Client::Codex => plain(terminal(cwd, "codex", &["resume", id])),
        Client::OpenCode => plain(terminal(cwd, "opencode", &["--session", id])),
        Client::Kiro => plain(terminal(cwd, "kiro-cli", &["chat", "--resume-id", id])),
        Client::CodexApp => OpenPlan {
            action: OpenAction::Url {
                url: format!("codex://threads/{id}"),
            },
            fallback: Some(terminal(cwd, "codex", &["resume", id])),
            label: "在 Codex 桌面版里打开这个对话".to_string(),
            note: None,
        },
        Client::ClaudeDesktop => {
            let cli = rec.link_id.as_deref().filter(|l| safe_id(l));
            if id.starts_with("local_") {
                OpenPlan {
                    action: OpenAction::Url {
                        url: format!("claude://code/continue?session={id}"),
                    },
                    fallback: cli.map(|c| terminal(cwd, "claude", &["--resume", c])),
                    label: "在 Claude 桌面版里打开这个会话".to_string(),
                    note: None,
                }
            } else {
                // Only the transcript is known: resume it from a terminal.
                plain(terminal(cwd, "claude", &["--resume", id]))
            }
        }
        Client::Cursor => app_only(
            "Cursor",
            Some(if rec.title.is_empty() {
                "Cursor 没有直达单个对话的入口，会打开这个项目，请在聊天记录里找到它".to_string()
            } else {
                format!(
                    "Cursor 没有直达单个对话的入口，会打开这个项目，请在聊天记录里找「{}」",
                    rec.title
                )
            }),
        ),
    }
}

fn app_name(c: Client) -> &'static str {
    match c {
        Client::ClaudeCode | Client::ClaudeDesktop => "Claude",
        Client::Codex | Client::CodexApp => "ChatGPT",
        Client::OpenCode => "Terminal",
        Client::Cursor => "Cursor",
        Client::Kiro => "Terminal",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalApp {
    ITerm,
    Terminal,
}

impl TerminalApp {
    pub fn parse(raw: &str) -> Option<TerminalApp> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "iterm" | "iterm2" | "com.googlecode.iterm2" => Some(TerminalApp::ITerm),
            "terminal" | "com.apple.terminal" => Some(TerminalApp::Terminal),
            _ => None,
        }
    }
}

/// Which terminal to use, in order: `FULI_TERMINAL` (`iterm` / `terminal`), the app the
/// system opens shell scripts with (LaunchServices `com.apple.terminal.shell-script`),
/// iTerm when installed, else Terminal.
pub fn default_terminal() -> TerminalApp {
    if let Some(t) = std::env::var("FULI_TERMINAL")
        .ok()
        .and_then(|v| TerminalApp::parse(&v))
    {
        return t;
    }
    if let Some(t) = launch_services_shell_handler() {
        return t;
    }
    let home = fuli_clients::process::home_dir();
    if Path::new("/Applications/iTerm.app").exists() || home.join("Applications/iTerm.app").exists()
    {
        TerminalApp::ITerm
    } else {
        TerminalApp::Terminal
    }
}

fn launch_services_shell_handler() -> Option<TerminalApp> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("defaults")
        .args([
            "read",
            "com.apple.LaunchServices/com.apple.launchservices.secure",
            "LSHandlers",
        ])
        .output()
        .ok()?;
    parse_ls_handlers(&String::from_utf8_lossy(&out.stdout))
}

/// Find the `LSHandlerRoleAll`/`LSHandlerRoleShell` of the shell-script content type in
/// `defaults read` output (one `{ … }` block per handler).
fn parse_ls_handlers(text: &str) -> Option<TerminalApp> {
    text.split('}')
        .find(|block| block.contains("com.apple.terminal.shell-script"))
        .and_then(|block| {
            block.lines().find_map(|l| {
                let l = l.trim();
                (l.starts_with("LSHandlerRoleAll") || l.starts_with("LSHandlerRoleShell"))
                    .then(|| l.split('=').nth(1))
                    .flatten()
                    .and_then(|v| {
                        TerminalApp::parse(v.trim().trim_end_matches(';').trim_matches('"'))
                    })
            })
        })
}

/// POSIX single-quote a value for the shell.
fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

/// The exact command line a terminal action types, e.g. `cd '/x' && claude --resume abc`.
pub fn shell_command(action: &OpenAction) -> Option<String> {
    let OpenAction::Terminal { cwd, program, args } = action else {
        return None;
    };
    let bin = resolve_cli_binary(program)
        .map(|p| shell_quote(&p.to_string_lossy()))
        .unwrap_or_else(|| program.clone());
    let mut cmd = String::new();
    if !cwd.is_empty() && Path::new(cwd).is_dir() {
        cmd.push_str(&format!("cd {} && ", shell_quote(cwd)));
    }
    cmd.push_str(&bin);
    for a in args {
        cmd.push(' ');
        cmd.push_str(&shell_quote(a));
    }
    Some(cmd)
}

fn applescript_string(raw: &str) -> String {
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

fn terminal_script(app: TerminalApp, cmd: &str) -> String {
    let cmd = applescript_string(cmd);
    match app {
        TerminalApp::ITerm => format!(
            "tell application \"iTerm\"\nactivate\nset w to (create window with default profile)\ntell current session of w to write text {cmd}\nend tell"
        ),
        TerminalApp::Terminal => {
            format!("tell application \"Terminal\"\nactivate\ndo script {cmd}\nend tell")
        }
    }
}

/// Launch the plan (macOS). Returns which way it opened, in plain words.
pub fn execute_open(plan: &OpenPlan, term: TerminalApp) -> Result<String, String> {
    if !cfg!(target_os = "macos") {
        return Err("这台电脑上还不能直接打开，请用会话编号手动继续".to_string());
    }
    match run(&plan.action, term) {
        Ok(msg) => Ok(msg),
        Err(first) => match &plan.fallback {
            Some(fb) => run(fb, term),
            None => Err(first),
        },
    }
}

fn run(action: &OpenAction, term: TerminalApp) -> Result<String, String> {
    let status = match action {
        OpenAction::Terminal { .. } => {
            let cmd = shell_command(action).unwrap_or_default();
            Command::new("osascript")
                .args(["-e", &terminal_script(term, &cmd)])
                .status()
        }
        OpenAction::Url { url } => Command::new("open").arg(url).status(),
        OpenAction::App { app, folder } => {
            let mut c = Command::new("open");
            c.args(["-a", app]);
            if let Some(f) = folder.as_deref().filter(|f| Path::new(f).is_dir()) {
                c.arg(f);
            }
            c.status()
        }
    };
    match status {
        Ok(s) if s.success() => Ok(match action {
            OpenAction::Terminal { .. } => match term {
                TerminalApp::ITerm => "已在 iTerm 里打开".to_string(),
                TerminalApp::Terminal => "已在终端里打开".to_string(),
            },
            OpenAction::Url { .. } => "已交给对应的 App 打开".to_string(),
            OpenAction::App { app, .. } => format!("已打开 {app}"),
        }),
        Ok(_) | Err(_) => Err("没能打开，可以复制会话编号手动继续".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(client: Client, id: &str) -> SessionRecord {
        let mut r = SessionRecord::new(client, id);
        r.cwd = "/tmp/it's here".to_string();
        r
    }

    #[test]
    fn plans_per_client() {
        let p = open_plan(&rec(Client::ClaudeCode, "abc-1"));
        assert_eq!(
            p.action,
            terminal("/tmp/it's here", "claude", &["--resume", "abc-1"])
        );
        let p = open_plan(&rec(Client::CodexApp, "019d"));
        assert_eq!(
            p.action,
            OpenAction::Url {
                url: "codex://threads/019d".into()
            }
        );
        assert!(p.fallback.is_some());
        let mut d = rec(Client::ClaudeDesktop, "local_9f");
        d.link_id = Some("2e01".into());
        let p = open_plan(&d);
        assert_eq!(
            p.action,
            OpenAction::Url {
                url: "claude://code/continue?session=local_9f".into()
            }
        );
        assert_eq!(
            p.fallback,
            Some(terminal("/tmp/it's here", "claude", &["--resume", "2e01"]))
        );
        let p = open_plan(&rec(Client::Cursor, "c1"));
        assert!(matches!(p.action, OpenAction::App { .. }));
        assert!(p.note.is_some());
        let p = open_plan(&rec(Client::OpenCode, "ses_1"));
        assert_eq!(
            p.action,
            terminal("/tmp/it's here", "opencode", &["--session", "ses_1"])
        );
    }

    #[test]
    fn unsafe_ids_never_reach_a_shell() {
        let p = open_plan(&rec(Client::ClaudeCode, "x; rm -rf ~"));
        assert!(matches!(p.action, OpenAction::App { .. }));
    }

    #[test]
    fn quotes_for_shell_and_applescript() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let s = terminal_script(TerminalApp::Terminal, r#"cd '/a "b"' && x"#);
        assert!(s.contains(r#"do script "cd '/a \"b\"' && x""#));
    }

    #[test]
    fn reads_shell_script_handler() {
        let text = r#"(
    {
        LSHandlerContentType = "com.apple.terminal.shell-script";
        LSHandlerRoleShell = "com.googlecode.iterm2";
    },
    {
        LSHandlerRoleAll = "com.apple.terminal";
        LSHandlerURLScheme = ssh;
    }
)"#;
        assert_eq!(parse_ls_handlers(text), Some(TerminalApp::ITerm));
        assert_eq!(parse_ls_handlers("()"), None);
    }
}
