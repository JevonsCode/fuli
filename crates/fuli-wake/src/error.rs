//! Why a wake did not produce an answer, in words a person can act on.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WakeError {
    #[error(
        "FULI does not know a client called `{client}`; pick one of the supported clients for this bot"
    )]
    UnknownClient { client: String },

    #[error("{client} cannot be woken by FULI yet; pick another client for this bot")]
    CannotWake { client: String },

    #[error(
        "{client} is not installed on this computer (FULI looked for `{program}`); install it, or wake this bot in another client"
    )]
    NotInstalled { client: String, program: String },

    #[error("the bot's folder {} does not exist; create it, or give the bot another folder", path.display())]
    WorkdirMissing { path: PathBuf },

    #[error("{}", not_logged_in(login_command.as_deref()))]
    NotLoggedIn { login_command: Option<String> },

    #[error(
        "the bot did not finish within {secs} s and was stopped; give it more time or a smaller task"
    )]
    TimedOut { secs: u64 },

    #[error(
        "the bot stopped without an answer because {reason}; widen its permissions if it should do that"
    )]
    Blocked { reason: String },

    #[error("the bot's client failed: {reason}")]
    Failed { reason: String },
}

fn not_logged_in(command: Option<&str>) -> String {
    match command {
        Some(c) => format!(
            "the bot's client is not logged in; run `{c}` in a terminal, then wake the bot again"
        ),
        None => "the bot's client is not logged in; log in to it, then wake the bot again".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_what_to_do() {
        let e = WakeError::NotLoggedIn {
            login_command: Some("codex login".into()),
        };
        assert!(e.to_string().contains("run `codex login` in a terminal"));
        let e = WakeError::NotLoggedIn {
            login_command: None,
        };
        assert!(e.to_string().contains("log in to it"));
        let e = WakeError::NotInstalled {
            client: "Codex".into(),
            program: "codex".into(),
        };
        assert!(e.to_string().starts_with("Codex is not installed"));
    }
}
