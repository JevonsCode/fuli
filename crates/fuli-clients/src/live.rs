//! Driving a client for one turn: the request, the launched process, and what it says while
//! it works.
//!
//! Each client that FULI can wake implements [`ProviderAdapter`]: it knows how to launch
//! itself and returns a [`Driver`], a small synchronous state machine that turns the client's
//! output lines into [`LiveEvent`]s and the person's answers into lines for its stdin. Events
//! carry codes and the client's own text, never FULI's wording; the caller words them.
//!
//! ```text
//! caller ──▶ client.wake().launch(req) ──▶ Launch { program, args, driver }
//!                                              │
//!   live_run::run_live ── stdout lines ──▶ driver.line() ──▶ LiveEvent ──▶ LiveTracker
//!                    ◀── stdin lines ◀──── driver.answer() ◀── the person's choice
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::policy::{Refused, ToolKind};

/// One turn to run.
#[derive(Debug, Clone, Default)]
pub struct LaunchRequest {
    /// The full prompt text the client receives (the caller adds any framing).
    pub prompt: String,
    /// The client's own conversation id to continue; `None` starts a new one.
    pub session_id: Option<String>,
    pub allow_write: bool,
    pub model: Option<String>,
    pub attachments: Vec<String>,
    pub cwd: Option<String>,
    /// Home directory used to find the client's own config files; `None` means the person's
    /// real home. Tests always set it.
    pub config_home: Option<PathBuf>,
}

impl LaunchRequest {
    pub fn resume_id(&self) -> Option<&str> {
        self.session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "*" && *s != "default")
    }

    pub fn images(&self) -> impl Iterator<Item = &String> {
        self.attachments.iter().filter(|p| is_image(p))
    }
}

pub fn is_image(path: &str) -> bool {
    let l = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|e| l.ends_with(e))
}

/// A ready-to-spawn process and the driver that talks to it.
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// What to show as "how it ran", e.g. `codex app-server`.
    pub display: String,
    pub driver: Box<dyn Driver>,
    /// The command the person runs to log in, when the client says it is not logged in.
    pub login_command: Option<String>,
    /// Tried when this one exits before its protocol handshake (an older CLI without it).
    pub fallback: Option<Box<Launch>>,
}

/// A client FULI can hand a turn to.
pub trait ProviderAdapter: Sync {
    fn launch(&self, req: &LaunchRequest) -> Launch;
}

/// Why a run is waiting for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    /// It wants to do something and asks first.
    Permission,
    /// It asks the person a question.
    Question,
    /// The client is not logged in.
    Auth,
}

/// The five states a reply card shows, set only by what the client streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LiveState {
    #[default]
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

/// One progress step, as a code plus the client's own words where it gave any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Step {
    Thinking,
    /// It wrote a plan or to-do list.
    Planned,
    /// A tool of a known kind; `detail` is a command, file name or the client's title.
    Tool {
        tool: ToolKind,
        detail: Option<String>,
    },
    /// A named tool FULI has no kind for (MCP tools and the like).
    NamedTool {
        name: String,
    },
    /// The client retries after an error.
    Retrying {
        attempt: u64,
    },
    /// The first line of a message it finished before moving on.
    Said {
        text: String,
    },
}

/// One choice offered for a permission ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    AllowForSession,
    RejectOnce,
    RejectAlways,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    /// What to send back when picked.
    pub id: String,
    pub kind: OptionKind,
    /// The client's own label for it.
    pub name: String,
    /// Picking it lets the step go ahead.
    pub allow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
}

/// What an ask is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AskSubject {
    RunCommand {
        command: String,
    },
    UseTool {
        name: String,
    },
    Action {
        tool: ToolKind,
        title: Option<String>,
    },
    /// Codex: change files outside the project.
    EditOutsideProject,
    /// It asks the person questions (see [`Ask::questions`]).
    Question,
}

/// Something the client is waiting on: a permission or a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    pub reason: BlockReason,
    pub subject: AskSubject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<AskQuestion>,
}

/// The person's reply to an [`Ask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum Answer {
    /// One of the ask's options.
    Choose(String),
    /// Answers by question id.
    Reply(BTreeMap<String, String>),
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    /// The client's own conversation id.
    Session(String),
    /// A new reply message starts; the streamed text restarts.
    NewMessage,
    /// More reply text, word by word.
    Delta(String),
    Step(Step),
    /// A file it changed (or tried to).
    File(String),
    Ask(Ask),
    /// The ask with this id is settled (answered, or answered by policy).
    AskDone(String),
    /// A read-only run was stopped from doing this.
    Denied(Refused),
    /// The final answer.
    Answer(String),
    /// The client is not logged in; `command` is how to log in, when known.
    NeedsLogin {
        command: Option<String>,
    },
    /// Failed, as a code: `exit_<n>:<client's message>`, `wake_timeout`, `spawn_failed:…`.
    Failed(String),
}

/// What a driver wants done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// One line for the client's stdin (newline added by the runner).
    Write(String),
    Event(LiveEvent),
    /// The turn is over: close stdin and let it exit.
    Finish,
}

/// Speaks one client's protocol. Pure: no I/O, so recorded transcripts can replay through it.
pub trait Driver: Send {
    /// Lines to send right after spawn.
    fn start(&mut self) -> Vec<Out> {
        Vec::new()
    }
    fn line(&mut self, line: &str) -> Vec<Out>;
    /// The person answered `ask_id`.
    fn answer(&mut self, _ask_id: &str, _answer: &Answer) -> Vec<Out> {
        Vec::new()
    }
    /// Whether the protocol handshake completed (a fallback runs only when it did not).
    fn established(&self) -> bool {
        true
    }
    /// Whether this driver writes to stdin (otherwise stdin is closed at spawn).
    fn uses_stdin(&self) -> bool {
        true
    }
}

const MAX_STEPS: usize = 8;
const MAX_TEXT: usize = 16_000;

/// Error code when a run ended with nothing to show.
pub const EMPTY_OUTPUT: &str = "native_cli_empty_output";
/// Error code while the client is not logged in.
pub const NEEDS_LOGIN: &str = "needs_login";
/// The error code of a run that was stopped because it hit its deadline.
pub const WAKE_TIMEOUT: &str = "wake_timeout";
/// The error code of a run that was stopped because its caller is going away.
pub const STOPPED: &str = "stopped";

/// Folds [`LiveEvent`]s into what the reply card shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveTracker {
    pub state: LiveState,
    pub blocked_on: Option<BlockReason>,
    pub session_id: Option<String>,
    /// The reply as it streams in.
    pub live_text: String,
    pub steps: Vec<Step>,
    pub files: Vec<String>,
    pub denied: Vec<Refused>,
    pub pending_ask: Option<Ask>,
    pub answer: Option<String>,
    /// An error code (see [`LiveEvent::Failed`], [`EMPTY_OUTPUT`], [`NEEDS_LOGIN`]).
    pub error: Option<String>,
    /// How to log in, when the run is blocked on login and the client said.
    pub login_command: Option<String>,
}

impl LiveTracker {
    pub fn apply(&mut self, ev: &LiveEvent) {
        if self.state == LiveState::Idle {
            self.state = LiveState::Working;
        }
        match ev {
            LiveEvent::Session(s) => {
                if self.session_id.is_none() && !s.trim().is_empty() {
                    self.session_id = Some(s.clone());
                }
            }
            LiveEvent::NewMessage => {
                let prev = std::mem::take(&mut self.live_text);
                let prev = prev.trim();
                if !prev.is_empty() {
                    self.push_step(Step::Said {
                        text: first_line(prev, 80),
                    });
                }
            }
            LiveEvent::Delta(t) => {
                if self.live_text.chars().count() < MAX_TEXT {
                    self.live_text.push_str(t);
                }
            }
            LiveEvent::Step(s) => self.push_step(s.clone()),
            LiveEvent::File(f) => {
                if !self.files.contains(f) && self.files.len() < 40 {
                    self.files.push(f.clone());
                }
            }
            LiveEvent::Ask(a) => {
                self.pending_ask = Some(a.clone());
                self.state = LiveState::Blocked;
                self.blocked_on = Some(a.reason);
            }
            LiveEvent::AskDone(id) => {
                if self.pending_ask.as_ref().is_some_and(|a| &a.id == id) {
                    self.pending_ask = None;
                    if self.state == LiveState::Blocked {
                        self.state = LiveState::Working;
                        self.blocked_on = None;
                    }
                }
            }
            LiveEvent::Denied(w) => {
                if !self.denied.contains(w) {
                    self.denied.push(*w);
                }
            }
            LiveEvent::Answer(a) => {
                let a = a.trim();
                if !a.is_empty() {
                    self.answer = Some(clip(a));
                }
            }
            LiveEvent::NeedsLogin { command } => {
                self.pending_ask = None;
                self.state = LiveState::Blocked;
                self.blocked_on = Some(BlockReason::Auth);
                self.error = Some(NEEDS_LOGIN.into());
                if command.is_some() {
                    self.login_command = command.clone();
                }
            }
            LiveEvent::Failed(msg) => {
                self.pending_ask = None;
                if self.blocked_on != Some(BlockReason::Auth) {
                    self.state = LiveState::Error;
                    self.blocked_on = None;
                }
                self.error.get_or_insert_with(|| msg.clone());
            }
        }
    }

    fn push_step(&mut self, s: Step) {
        if let Step::Said { text } | Step::NamedTool { name: text } = &s
            && text.trim().is_empty()
        {
            return;
        }
        if self.steps.last() == Some(&s) {
            return;
        }
        self.steps.push(s);
        if self.steps.len() > MAX_STEPS {
            self.steps.remove(0);
        }
    }

    /// The process is gone: every path ends in done, blocked (login) or error, never "working".
    pub fn settle(&mut self, exit_error: Option<String>) {
        self.pending_ask = None;
        if self.answer.is_none() {
            let streamed = self.live_text.trim();
            if !streamed.is_empty() && exit_error.is_none() && self.state != LiveState::Error {
                self.answer = Some(clip(streamed));
            }
        }
        match self.state {
            LiveState::Error => {}
            LiveState::Blocked if self.blocked_on == Some(BlockReason::Auth) => {}
            _ if self.answer.is_some() => {
                self.state = LiveState::Done;
                self.blocked_on = None;
            }
            // A read-only run that stopped because a change was refused: done, with the
            // refusal shown.
            _ if !self.denied.is_empty() && exit_error.is_none() => {
                self.state = LiveState::Done;
                self.blocked_on = None;
            }
            _ => {
                self.state = LiveState::Error;
                self.blocked_on = None;
                self.error = Some(
                    exit_error
                        .or_else(|| self.error.clone())
                        .unwrap_or_else(|| EMPTY_OUTPUT.to_string()),
                );
            }
        }
    }
}

fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(MAX_TEXT).collect::<String>())
    }
}

/// The first non-empty line, at most `max` characters.
pub(crate) fn first_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    }
}

/// `Failed` code for a client error message.
pub(crate) fn failed(msg: &str) -> LiveEvent {
    LiveEvent::Failed(format!("exit_1:{}", first_line(msg.trim(), 120)))
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;

    /// Replay a recorded transcript: `<<` lines are what the CLI printed. Returns everything the
    /// driver wrote back and the tracker it produced; `answer_with` answers each ask.
    pub(crate) fn replay(
        driver: &mut dyn Driver,
        transcript: &str,
        mut answer_with: impl FnMut(&Ask) -> Answer,
    ) -> (Vec<String>, LiveTracker) {
        let mut writes = Vec::new();
        let mut t = LiveTracker::default();
        let handle = |outs: Vec<Out>, t: &mut LiveTracker, writes: &mut Vec<String>| {
            let mut asks = Vec::new();
            for o in outs {
                match o {
                    Out::Write(w) => writes.push(w),
                    Out::Event(e) => {
                        if let LiveEvent::Ask(a) = &e {
                            asks.push(a.clone());
                        }
                        t.apply(&e);
                    }
                    Out::Finish => {}
                }
            }
            asks
        };
        let outs = driver.start();
        handle(outs, &mut t, &mut writes);
        for line in transcript.lines() {
            let Some(l) = line.strip_prefix("<< ") else {
                continue;
            };
            let outs = driver.line(l);
            for a in handle(outs, &mut t, &mut writes) {
                let ans = answer_with(&a);
                let outs = driver.answer(&a.id, &ans);
                handle(outs, &mut t, &mut writes);
            }
        }
        t.settle(None);
        (writes, t)
    }

    /// Whether a step of this tool kind is in the tracker, with a detail containing `part`.
    pub(crate) fn has_tool_step(t: &LiveTracker, tool: ToolKind, part: &str) -> bool {
        t.steps.iter().any(|s| {
            matches!(s, Step::Tool { tool: k, detail } if *k == tool
                && detail.as_deref().unwrap_or("").contains(part))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_reaches_one_of_five_states_on_every_path() {
        let mut t = LiveTracker::default();
        assert_eq!(t.state, LiveState::Idle);
        t.apply(&LiveEvent::Delta("hel".into()));
        t.apply(&LiveEvent::Delta("lo".into()));
        assert_eq!(
            (t.state, t.live_text.as_str()),
            (LiveState::Working, "hello")
        );
        let ask = Ask {
            id: "a1".into(),
            reason: BlockReason::Permission,
            subject: AskSubject::RunCommand {
                command: "cargo test".into(),
            },
            detail: None,
            options: vec![],
            questions: vec![],
        };
        t.apply(&LiveEvent::Ask(ask));
        assert_eq!(
            (t.state, t.blocked_on),
            (LiveState::Blocked, Some(BlockReason::Permission))
        );
        t.apply(&LiveEvent::AskDone("a1".into()));
        assert_eq!(t.state, LiveState::Working);
        // Exit with streamed text but no final answer: the text is the answer.
        let mut done = t.clone();
        done.settle(None);
        assert_eq!(
            (done.state, done.answer.as_deref()),
            (LiveState::Done, Some("hello"))
        );
        // Exit with nothing: error, never stuck on "working".
        let mut empty = LiveTracker::default();
        empty.settle(Some("exit_1:boom".into()));
        assert_eq!(empty.state, LiveState::Error);
        assert_eq!(empty.error.as_deref(), Some("exit_1:boom"));
        let mut silent = LiveTracker::default();
        silent.apply(&LiveEvent::Session("s".into()));
        silent.settle(None);
        assert_eq!(silent.error.as_deref(), Some(EMPTY_OUTPUT));
        // A pending ask when the process dies is cleared.
        let mut waiting = t.clone();
        waiting.apply(&LiveEvent::Ask(Ask {
            id: "a2".into(),
            reason: BlockReason::Question,
            subject: AskSubject::Question,
            detail: None,
            options: vec![],
            questions: vec![],
        }));
        waiting.settle(Some(WAKE_TIMEOUT.into()));
        assert!(waiting.pending_ask.is_none());
        assert_eq!(waiting.state, LiveState::Error);
        // Login trouble stays "blocked on login", with the command to fix it.
        let mut login = LiveTracker::default();
        login.apply(&LiveEvent::NeedsLogin {
            command: Some("agent login".into()),
        });
        login.settle(Some("exit_1:".into()));
        assert_eq!(
            (login.state, login.blocked_on),
            (LiveState::Blocked, Some(BlockReason::Auth))
        );
        assert_eq!(login.login_command.as_deref(), Some("agent login"));
        assert_eq!(login.error.as_deref(), Some(NEEDS_LOGIN));
    }

    #[test]
    fn finished_messages_become_steps_and_repeats_collapse() {
        let mut t = LiveTracker::default();
        t.apply(&LiveEvent::Delta("first look\nmore".into()));
        t.apply(&LiveEvent::NewMessage);
        let think = LiveEvent::Step(Step::Thinking);
        t.apply(&think);
        t.apply(&think);
        assert_eq!(
            t.steps,
            vec![
                Step::Said {
                    text: "first look".into()
                },
                Step::Thinking
            ]
        );
        for i in 0..20 {
            t.apply(&LiveEvent::Step(Step::Retrying { attempt: i }));
        }
        assert_eq!(t.steps.len(), MAX_STEPS);
    }
}
