//! Client CLIs behind one adapter interface.
//!
//! Each client (Claude Code, Codex, OpenCode, Cursor, Kiro, pi) is a [`ProviderAdapter`] that
//! declares what it can do ([`Capabilities`]) and knows how to launch itself. The launched process
//! is driven by a [`Driver`]: a small synchronous state machine that turns the client's output
//! lines into [`LiveEvent`]s and turns the person's answers into lines for its stdin. The
//! concierge never branches on client names; it asks the registry.
//!
//! ```text
//! concierge ──▶ adapter_for("codex") ──▶ Launch { program, args, driver }
//!                                            │
//!     run::run_live ── stdout lines ──▶ driver.line() ──▶ LiveEvent ──▶ LiveTracker (5 states)
//!                 ◀── stdin lines ◀──── driver.answer() ◀── person's click in the reply card
//! ```

pub mod acp;
pub mod claude;
pub mod codex;
pub mod pi;
pub mod plain;
pub mod run;

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What a client can do when FULI drives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Capabilities {
    /// Shows progress and text while it works.
    pub streaming: bool,
    /// Can continue an earlier conversation by its id.
    pub resume: bool,
    /// "只看不改" is enforced by the client or by FULI answering its permission requests.
    pub read_only: bool,
    /// Asks before risky steps, and FULI can answer.
    pub approvals: bool,
    /// Takes images as real attachments (not only as paths in the text).
    pub images: bool,
    /// Can ask the person a question mid-run.
    pub questions: bool,
}

/// One turn to run.
#[derive(Debug, Clone, Default)]
pub struct LaunchRequest {
    pub prompt: String,
    /// The client's own conversation id to continue; `None` starts a new one.
    pub session_id: Option<String>,
    pub allow_write: bool,
    pub model: Option<String>,
    pub attachments: Vec<String>,
    pub cwd: Option<String>,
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
    /// Tried when this one exits before its protocol handshake (an older CLI without it).
    pub fallback: Option<Box<Launch>>,
}

/// A client FULI can hand work to.
pub trait ProviderAdapter: Sync {
    /// Stable FULI id, e.g. "claude-code".
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Other spellings people and older records use.
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }
    /// Executable looked up on PATH to tell whether it is installed.
    fn program(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn launch(&self, req: &LaunchRequest) -> Launch;
}

static ADAPTERS: [&dyn ProviderAdapter; 6] = [
    &claude::ClaudeCode,
    &codex::Codex,
    &acp::OPENCODE,
    &acp::CURSOR,
    &acp::KIRO,
    &pi::Pi,
];

/// Every client, in the order offered when nothing was used yet.
pub fn adapters() -> &'static [&'static dyn ProviderAdapter] {
    &ADAPTERS
}

pub fn adapter_for(client: &str) -> Option<&'static dyn ProviderAdapter> {
    let c = client.trim().to_lowercase();
    ADAPTERS
        .iter()
        .copied()
        .find(|a| a.id() == c || a.aliases().contains(&c.as_str()))
}

/// The FULI id for any spelling of a client name; unknown names pass through lowercased.
pub fn normalize_client(raw: &str) -> String {
    adapter_for(raw)
        .map(|a| a.id().to_string())
        .unwrap_or_else(|| raw.trim().to_lowercase())
}

pub fn is_installed(adapter: &dyn ProviderAdapter) -> bool {
    fuli_adapters::resolve_cli_binary(adapter.program()).is_some()
}

/// For lists in the window: every client with whether it is installed and what it can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientOption {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub capabilities: Capabilities,
}

pub fn client_options(installed: impl Fn(&dyn ProviderAdapter) -> bool) -> Vec<ClientOption> {
    ADAPTERS
        .iter()
        .map(|a| ClientOption {
            id: a.id().to_string(),
            name: a.name().to_string(),
            installed: installed(*a),
            capabilities: a.capabilities(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// What a run says while it works
// ---------------------------------------------------------------------------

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    pub id: String,
    pub label: String,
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

/// Something the client is waiting on: a permission or a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    pub reason: BlockReason,
    /// Plain words, e.g. "想运行：cargo test".
    pub title: String,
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
    /// One progress line, e.g. "正在运行 cargo test".
    Step(String),
    /// A file it changed (or tried to).
    File(String),
    Ask(Ask),
    /// The ask with this id is settled (answered, or answered by policy).
    AskDone(String),
    /// A read-only run was stopped from doing this (plain words, e.g. "改文件").
    Denied(String),
    /// The final answer.
    Answer(String),
    /// The client is not logged in; `hint` says how to fix it.
    NeedsLogin(String),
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

// ---------------------------------------------------------------------------
// Live tracker: the reply card's state, from events only
// ---------------------------------------------------------------------------

const MAX_STEPS: usize = 8;
const MAX_TEXT: usize = 16_000;

/// Folds [`LiveEvent`]s into what the reply card shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveTracker {
    pub state: LiveState,
    pub blocked_on: Option<BlockReason>,
    pub session_id: Option<String>,
    /// The reply as it streams in.
    pub live_text: String,
    pub steps: Vec<String>,
    pub files: Vec<String>,
    pub denied: Vec<String>,
    pub pending_ask: Option<Ask>,
    pub answer: Option<String>,
    pub error: Option<String>,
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
                    self.push_step(&first_line(prev, 80));
                }
            }
            LiveEvent::Delta(t) => {
                if self.live_text.chars().count() < MAX_TEXT {
                    self.live_text.push_str(t);
                }
            }
            LiveEvent::Step(s) => self.push_step(s),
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
                    self.denied.push(w.clone());
                }
            }
            LiveEvent::Answer(a) => {
                let a = a.trim();
                if !a.is_empty() {
                    self.answer = Some(clip(a));
                }
            }
            LiveEvent::NeedsLogin(hint) => {
                self.pending_ask = None;
                self.state = LiveState::Blocked;
                self.blocked_on = Some(BlockReason::Auth);
                self.error = Some(hint.clone());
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

    fn push_step(&mut self, s: &str) {
        let s = s.trim();
        if s.is_empty() || self.steps.last().is_some_and(|l| l == s) {
            return;
        }
        self.steps.push(s.to_string());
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
            // refusal shown (and a one-click way to allow it).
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
                        .unwrap_or_else(|| "native_cli_empty_output".to_string()),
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

// ---------------------------------------------------------------------------
// Shared policy: what a run may do on its own
// ---------------------------------------------------------------------------

/// What a tool does, as clients report it (ACP `ToolKind` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    /// Progress words while it runs.
    pub fn doing(self) -> &'static str {
        match self {
            Self::Read => "正在看文件",
            Self::Search => "正在找代码",
            Self::Edit => "正在改文件",
            Self::Delete => "正在删文件",
            Self::Move => "正在挪文件",
            Self::Execute => "正在运行命令",
            Self::Fetch => "正在查资料",
            Self::Think => "正在想",
            Self::Other => "正在干活",
        }
    }

    /// What a read-only run was stopped from doing.
    pub fn denied_words(self) -> &'static str {
        match self {
            Self::Edit | Self::Delete | Self::Move => "改文件",
            Self::Execute => "运行命令",
            _ => "做改动",
        }
    }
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

/// Words for a run that wants a login, e.g. "Cursor 还没登录：在终端运行 agent login".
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

/// The words wrapped around the person's request, the same for every client.
pub(crate) fn task_prompt(question: &str, allow_write: bool) -> String {
    if allow_write {
        format!(
            "[FULI 大管家任务派发] 请在当前项目目录中完成以下请求，完成后简洁汇报结果：\n{question}"
        )
    } else {
        format!(
            "[FULI 圆桌只读问询] 请仅基于你当前会话或项目上下文简明回答以下问题，严禁修改文件或执行写操作：\n{question}"
        )
    }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_finds_every_client_by_any_spelling() {
        assert_eq!(normalize_client("Claude"), "claude-code");
        assert_eq!(normalize_client("cursor-agent"), "cursor");
        assert_eq!(normalize_client("kiro-cli"), "kiro");
        assert_eq!(normalize_client("open-code"), "opencode");
        assert_eq!(normalize_client("pi"), "pi");
        assert_eq!(adapters().len(), 6);
        let ids: Vec<_> = adapters().iter().map(|a| a.id()).collect();
        assert_eq!(
            ids,
            ["claude-code", "codex", "opencode", "cursor", "kiro", "pi"]
        );
        // Every client declares streaming and read-only enforcement.
        assert!(adapters().iter().all(|a| a.capabilities().streaming));
        assert!(adapters().iter().all(|a| a.capabilities().read_only));
    }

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
    fn tracker_reaches_one_of_five_states_on_every_path() {
        let mut t = LiveTracker::default();
        assert_eq!(t.state, LiveState::Idle);
        t.apply(&LiveEvent::Delta("你".into()));
        t.apply(&LiveEvent::Delta("好".into()));
        assert_eq!(
            (t.state, t.live_text.as_str()),
            (LiveState::Working, "你好")
        );
        let ask = Ask {
            id: "a1".into(),
            reason: BlockReason::Permission,
            title: "想运行：cargo test".into(),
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
            (LiveState::Done, Some("你好"))
        );
        // Exit with nothing: error, never stuck on "working".
        let mut empty = LiveTracker::default();
        empty.settle(Some("exit_1:boom".into()));
        assert_eq!(empty.state, LiveState::Error);
        assert_eq!(empty.error.as_deref(), Some("exit_1:boom"));
        // A pending ask when the process dies is cleared.
        let mut waiting = t.clone();
        waiting.apply(&LiveEvent::Ask(Ask {
            id: "a2".into(),
            reason: BlockReason::Question,
            title: "?".into(),
            detail: None,
            options: vec![],
            questions: vec![],
        }));
        waiting.settle(Some("wake_timeout".into()));
        assert!(waiting.pending_ask.is_none());
        assert_eq!(waiting.state, LiveState::Error);
        // Login trouble stays "blocked on login".
        let mut login = LiveTracker::default();
        login.apply(&LiveEvent::NeedsLogin("agent login".into()));
        login.settle(Some("exit_1:".into()));
        assert_eq!(
            (login.state, login.blocked_on),
            (LiveState::Blocked, Some(BlockReason::Auth))
        );
    }
}
