//! What a wake returns to the service, read off the settled run.

use fuli_clients::live::{
    BlockReason, EMPTY_OUTPUT, LiveState, LiveTracker, NEEDS_LOGIN, STOPPED, WAKE_TIMEOUT,
};
use fuli_clients::policy::Refused;
use serde::{Deserialize, Serialize};

use crate::clip::cut_with_marker;
use crate::error::WakeError;

/// The stored answer is cut here, with a marker saying how much was left out.
pub const MAX_ANSWER_CHARS: usize = 12_000;

/// How the wake ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WakeState {
    /// The bot answered.
    Finished,
    /// The client is not logged in; `login_command` is how to log in, when it is known.
    NeedsLogin { login_command: Option<String> },
    /// It stopped without an answer because something it needed was refused.
    Blocked { reason: String },
    /// It ran past the timeout and was stopped.
    TimedOut { after_secs: u64 },
    /// The client failed; `reason` says how.
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeOutcome {
    /// The bot's final text, trimmed and cut to [`MAX_ANSWER_CHARS`]. Whatever it got to say
    /// is kept even when the run did not finish.
    pub answer: String,
    /// The client's conversation id, so the next wake can continue it.
    pub client_session_id: Option<String>,
    pub state: WakeState,
    /// How the client was started, e.g. `codex app-server`.
    pub how_it_ran: String,
}

impl WakeOutcome {
    /// The plain-language problem behind a wake that did not finish; `None` when it did.
    pub fn problem(&self) -> Option<WakeError> {
        match &self.state {
            WakeState::Finished => None,
            WakeState::NeedsLogin { login_command } => Some(WakeError::NotLoggedIn {
                login_command: login_command.clone(),
            }),
            WakeState::Blocked { reason } => Some(WakeError::Blocked {
                reason: reason.clone(),
            }),
            WakeState::TimedOut { after_secs } => Some(WakeError::TimedOut { secs: *after_secs }),
            WakeState::Failed { reason } => Some(WakeError::Failed {
                reason: reason.clone(),
            }),
        }
    }
}

/// What the run left behind, besides the tracker.
pub(crate) struct RunFacts {
    pub timeout_secs: u64,
    /// Asks this crate refused, described for a person.
    pub refused: Vec<String>,
    /// The launch's own login command, used when the client did not name one.
    pub login_command: Option<String>,
    pub how_it_ran: String,
    /// The conversation the wake asked to continue.
    pub requested_session: Option<String>,
}

/// A run that hit its deadline after the client already sent its final answer counts as
/// finished: the answer is complete, only the exit was slow.
pub(crate) fn outcome(tracker: &LiveTracker, facts: RunFacts) -> WakeOutcome {
    let timed_out = tracker.error.as_deref() == Some(WAKE_TIMEOUT);
    let answer = tracker
        .answer
        .as_deref()
        // Cut off at the deadline: keep what it got to say.
        .or(timed_out.then_some(tracker.live_text.as_str()))
        .map(str::trim)
        .map(|a| cut_with_marker(a, MAX_ANSWER_CHARS, "answer"))
        .unwrap_or_default();
    let login = tracker.blocked_on == Some(BlockReason::Auth)
        || tracker.error.as_deref() == Some(NEEDS_LOGIN);
    let state = if login {
        WakeState::NeedsLogin {
            login_command: tracker.login_command.clone().or(facts.login_command),
        }
    } else if timed_out {
        WakeState::TimedOut {
            after_secs: facts.timeout_secs,
        }
    } else if tracker.state == LiveState::Done && !answer.is_empty() {
        WakeState::Finished
    } else if tracker.state == LiveState::Done {
        WakeState::Blocked {
            reason: refusal_reason(&tracker.denied, &facts.refused),
        }
    } else {
        WakeState::Failed {
            reason: failure_reason(tracker.error.as_deref().unwrap_or(EMPTY_OUTPUT)),
        }
    };
    WakeOutcome {
        answer,
        client_session_id: tracker.session_id.clone().or(facts.requested_session),
        state,
        how_it_ran: facts.how_it_ran,
    }
}

fn refusal_reason(denied: &[Refused], refused: &[String]) -> String {
    let mut parts: Vec<String> = refused.to_vec();
    parts.extend(denied.iter().map(|d| {
        match d {
            Refused::EditFiles => "edit files",
            Refused::RunCommands => "run commands",
            Refused::MakeChanges => "make changes",
        }
        .to_string()
    }));
    if parts.is_empty() {
        "it needed something nobody allowed".into()
    } else {
        format!("it was not allowed to {}", parts.join("; "))
    }
}

/// `fuli_clients` error codes in plain words.
fn failure_reason(code: &str) -> String {
    if code == EMPTY_OUTPUT {
        return "it ended without saying anything".into();
    }
    if code == STOPPED {
        return "FULI was stopped while it was working".into();
    }
    if let Some(e) = code.strip_prefix("spawn_failed:") {
        return format!("it could not be started ({e})");
    }
    if let Some(rest) = code.strip_prefix("exit_")
        && let Some((n, msg)) = rest.split_once(':')
    {
        let msg = msg.trim();
        return if msg.is_empty() {
            format!("it stopped with exit code {n}")
        } else {
            format!("it stopped with exit code {n}: {msg}")
        };
    }
    code.to_string()
}

#[cfg(test)]
mod tests {
    use fuli_clients::LiveEvent;

    use super::*;

    fn facts() -> RunFacts {
        RunFacts {
            timeout_secs: 30,
            refused: Vec::new(),
            login_command: Some("fake login".into()),
            how_it_ran: "fake run".into(),
            requested_session: Some("old".into()),
        }
    }

    fn settled(events: &[LiveEvent], exit_error: Option<&str>) -> LiveTracker {
        let mut t = LiveTracker::default();
        for e in events {
            t.apply(e);
        }
        t.settle(exit_error.map(String::from));
        t
    }

    #[test]
    fn a_finished_run_returns_its_trimmed_answer_and_new_session() {
        let t = settled(
            &[
                LiveEvent::Session("new".into()),
                LiveEvent::Answer("  done \n".into()),
            ],
            None,
        );
        let o = outcome(&t, facts());
        assert_eq!(o.state, WakeState::Finished);
        assert_eq!(o.answer, "done");
        assert_eq!(o.client_session_id.as_deref(), Some("new"));
        assert_eq!(o.how_it_ran, "fake run");
        assert!(o.problem().is_none());
    }

    #[test]
    fn without_a_reported_session_the_requested_one_is_kept() {
        let t = settled(&[LiveEvent::Answer("ok".into())], None);
        assert_eq!(
            outcome(&t, facts()).client_session_id.as_deref(),
            Some("old")
        );
    }

    #[test]
    fn a_long_answer_is_cut_with_a_marker() {
        let t = settled(
            &[LiveEvent::Answer("y".repeat(MAX_ANSWER_CHARS + 10))],
            None,
        );
        let o = outcome(&t, facts());
        assert!(o.answer.ends_with("[… answer cut: 10 more characters]"));
    }

    #[test]
    fn login_falls_back_to_the_launch_login_command() {
        let t = settled(&[LiveEvent::NeedsLogin { command: None }], Some("exit_1:"));
        let o = outcome(&t, facts());
        assert_eq!(
            o.state,
            WakeState::NeedsLogin {
                login_command: Some("fake login".into())
            }
        );
        assert!(o.problem().unwrap().to_string().contains("`fake login`"));
    }

    #[test]
    fn a_timeout_keeps_what_was_said_so_far() {
        let t = settled(&[LiveEvent::Delta("half".into())], Some(WAKE_TIMEOUT));
        let o = outcome(&t, facts());
        assert_eq!(o.state, WakeState::TimedOut { after_secs: 30 });
        assert_eq!(o.answer, "half");
    }

    #[test]
    fn a_run_stopped_by_refusals_is_blocked_with_the_reason() {
        let t = settled(&[LiveEvent::Denied(Refused::EditFiles)], None);
        let o = outcome(
            &t,
            RunFacts {
                refused: vec!["run `cargo test`".into()],
                ..facts()
            },
        );
        assert_eq!(
            o.state,
            WakeState::Blocked {
                reason: "it was not allowed to run `cargo test`; edit files".into()
            }
        );
    }

    #[test]
    fn failures_are_worded_for_a_person() {
        let o = outcome(&settled(&[], Some("exit_3:boom")), facts());
        assert_eq!(
            o.state,
            WakeState::Failed {
                reason: "it stopped with exit code 3: boom".into()
            }
        );
        let o = outcome(&settled(&[], None), facts());
        assert_eq!(
            o.state,
            WakeState::Failed {
                reason: "it ended without saying anything".into()
            }
        );
        assert_eq!(
            failure_reason("spawn_failed:nope"),
            "it could not be started (nope)"
        );
    }
}
