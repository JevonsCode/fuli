//! What a driven run may do on its own, the same for every client.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// What a tool does, as clients report it (ACP `ToolKind` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Search,
    Edit,
    Delete,
    Move,
    Execute,
    Fetch,
    Think,
    Other,
}

impl ToolKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "read" => Self::Read,
            "search" => Self::Search,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "execute" => Self::Execute,
            "fetch" => Self::Fetch,
            "think" => Self::Think,
            _ => Self::Other,
        }
    }

    /// What a read-only run was stopped from doing when it refused this tool.
    pub fn refused(self) -> Refused {
        match self {
            Self::Edit | Self::Delete | Self::Move => Refused::EditFiles,
            Self::Execute => Refused::RunCommands,
            _ => Refused::MakeChanges,
        }
    }
}

/// What a read-only run refused, grouped the way a person thinks of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    EditFiles,
    RunCommands,
    MakeChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
    AskPerson,
}

/// Decide a permission request without bothering the person when the answer is obvious.
/// Read-only: looking around is fine, changing anything is refused. With writes allowed: edits
/// in the project go ahead, running commands and anything unknown are asked.
pub fn permission_policy(allow_write: bool, kind: ToolKind, command: Option<&str>) -> Verdict {
    match kind {
        ToolKind::Read | ToolKind::Search | ToolKind::Think => Verdict::Allow,
        ToolKind::Execute if command.is_some_and(is_read_only_command) => Verdict::Allow,
        ToolKind::Edit | ToolKind::Delete | ToolKind::Move | ToolKind::Execute if !allow_write => {
            Verdict::Deny
        }
        ToolKind::Edit => Verdict::Allow,
        _ => Verdict::AskPerson,
    }
}

/// A shell command that only looks: one plain program from a short list, no redirection,
/// pipes, chaining or substitution.
pub fn is_read_only_command(command: &str) -> bool {
    let mut cmd = command.trim();
    // `/bin/zsh -lc 'ls -la'` → `ls -la`
    for shell in [
        "/bin/zsh -lc ",
        "/bin/bash -lc ",
        "bash -lc ",
        "zsh -lc ",
        "sh -c ",
    ] {
        if let Some(rest) = cmd.strip_prefix(shell) {
            cmd = rest.trim().trim_matches(|c| c == '\'' || c == '"');
        }
    }
    if cmd.is_empty()
        || cmd
            .chars()
            .any(|c| matches!(c, '>' | '<' | '|' | ';' | '&' | '`' | '$' | '\n'))
    {
        return false;
    }
    let mut words = cmd.split_whitespace();
    let program = words.next().unwrap_or("");
    let program = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program);
    const LOOK_ONLY: &[&str] = &[
        "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "pwd", "tree", "file", "stat",
        "du", "which",
    ];
    if (program == "find" && cmd.contains("-delete")) || cmd.contains("-exec") {
        return false;
    }
    if program == "git" {
        return matches!(
            words.next(),
            Some("status" | "log" | "diff" | "show" | "branch" | "blame" | "rev-parse")
        );
    }
    LOOK_ONLY.contains(&program)
}

/// Whether a client message says it is not logged in.
pub(crate) fn looks_like_login_problem(msg: &str) -> bool {
    let l = msg.to_lowercase();
    [
        "authentication required",
        "not logged in",
        "please run /login",
        "login required",
        "unauthorized",
        "invalid api key",
        "401",
        "auth_required",
    ]
    .iter()
    .any(|w| l.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_policy_allows_looking_and_refuses_changing() {
        use ToolKind::*;
        assert_eq!(permission_policy(false, Read, None), Verdict::Allow);
        assert_eq!(permission_policy(false, Edit, None), Verdict::Deny);
        assert_eq!(
            permission_policy(false, Execute, Some("rm -rf x")),
            Verdict::Deny
        );
        assert_eq!(
            permission_policy(false, Execute, Some("ls -la")),
            Verdict::Allow
        );
        assert_eq!(
            permission_policy(false, Execute, Some("ls > x")),
            Verdict::Deny
        );
        assert_eq!(permission_policy(false, Other, None), Verdict::AskPerson);
        assert_eq!(permission_policy(true, Edit, None), Verdict::Allow);
        assert_eq!(
            permission_policy(true, Execute, Some("cargo test")),
            Verdict::AskPerson
        );
        assert!(is_read_only_command("/bin/zsh -lc 'git status'"));
        assert!(!is_read_only_command("git push"));
        assert!(!is_read_only_command("find . -delete"));
        assert!(!is_read_only_command("cat a && rm b"));
    }

    #[test]
    fn refusals_group_tools_and_login_messages_are_recognised() {
        assert_eq!(ToolKind::Move.refused(), Refused::EditFiles);
        assert_eq!(ToolKind::Execute.refused(), Refused::RunCommands);
        assert_eq!(ToolKind::Fetch.refused(), Refused::MakeChanges);
        assert_eq!(ToolKind::parse(" EXECUTE "), ToolKind::Execute);
        assert!(looks_like_login_problem("Error: Not logged in"));
        assert!(!looks_like_login_problem("rate limited"));
    }
}
