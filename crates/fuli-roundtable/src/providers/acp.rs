//! Agent Client Protocol (ACP): JSON-RPC 2.0 over stdio, one message per line. Used for
//! OpenCode (`opencode acp`), Cursor (`cursor-agent acp`) and Kiro (`kiro-cli acp`); wire types
//! come from the official `agent-client-protocol-schema` crate (Apache-2.0).
//!
//! `initialize` → `session/load` (when the agent can) or `session/new` → `session/prompt`.
//! Streaming arrives as `session/update` notifications; the agent asks before a tool with
//! `session/request_permission`, which FULI answers by policy or shows to the person. The prompt
//! response (`stopReason`) ends the turn.
//!
//! Read-only is enforced here: edit/delete/move and non-trivial commands are rejected (verified
//! against OpenCode 2.4 and Kiro 2.37 on macOS: the file is not created). OpenCode allows edits
//! without asking by default, so it is started with an inline config that makes it ask.

use std::collections::BTreeMap;

use agent_client_protocol_schema::v1::{
    ContentBlock, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionNotification, SessionUpdate,
};
use serde_json::{Value, json};

use super::{
    Answer, Ask, AskOption, BlockReason, Capabilities, Driver, Launch, LaunchRequest, LiveEvent,
    Out, ProviderAdapter, ToolKind, Verdict, first_line, looks_like_login_problem,
    permission_policy, plain::PlainText, task_prompt,
};

/// Builds the plain-mode argv and prompt for an older CLI, if it has a safe one.
pub type FallbackFn = fn(&LaunchRequest) -> Option<(Vec<String>, String)>;

/// One ACP client: how to start it and how to start its older plain mode.
pub struct AcpAdapter {
    pub id: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub program: &'static str,
    pub acp_args: &'static [&'static str],
    /// Extra environment for the ACP process.
    pub env: fn(&LaunchRequest) -> Vec<(String, String)>,
    /// Plain-mode fallback for an older CLI (`None` when it has none that is safe).
    pub fallback: FallbackFn,
    /// What to tell the person when it is not logged in.
    pub login_hint: &'static str,
}

fn no_env(_: &LaunchRequest) -> Vec<(String, String)> {
    Vec::new()
}

/// OpenCode lets edits and commands run unasked by default; make it ask so FULI can answer.
fn opencode_env(_: &LaunchRequest) -> Vec<(String, String)> {
    vec![(
        "OPENCODE_CONFIG_CONTENT".into(),
        r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"}}"#.into(),
    )]
}

fn opencode_fallback(req: &LaunchRequest) -> Option<(Vec<String>, String)> {
    // `opencode run` has no read-only switch: no fallback for questions.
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
    args.push(task_prompt(&req.prompt, true));
    Some((args, "opencode run".into()))
}

fn cursor_fallback(req: &LaunchRequest) -> Option<(Vec<String>, String)> {
    let mut args = vec!["-p".to_string(), "--output-format".into(), "text".into()];
    if let Some(sid) = req.resume_id() {
        args.extend(["--resume".to_string(), sid.to_string()]);
    }
    if !req.allow_write {
        args.extend(["--mode".to_string(), "ask".into()]);
    }
    args.push(task_prompt(&req.prompt, req.allow_write));
    Some((args, "cursor-agent -p".into()))
}

fn no_fallback(_: &LaunchRequest) -> Option<(Vec<String>, String)> {
    None
}

pub static OPENCODE: AcpAdapter = AcpAdapter {
    id: "opencode",
    name: "OpenCode",
    aliases: &["open-code", "open_code"],
    program: "opencode",
    acp_args: &["acp"],
    env: opencode_env,
    fallback: opencode_fallback,
    login_hint: "OpenCode 还没登录：在终端运行 opencode auth login",
};

pub static CURSOR: AcpAdapter = AcpAdapter {
    id: "cursor",
    name: "Cursor",
    aliases: &["cursor-agent", "cursor_agent"],
    program: "cursor-agent",
    acp_args: &["acp"],
    env: no_env,
    fallback: cursor_fallback,
    login_hint: "Cursor 还没登录：在终端运行 cursor-agent login",
};

pub static KIRO: AcpAdapter = AcpAdapter {
    id: "kiro",
    name: "Kiro",
    aliases: &["kiro-cli", "kiro_cli"],
    program: "kiro-cli",
    acp_args: &["acp"],
    env: no_env,
    fallback: no_fallback,
    login_hint: "Kiro 还没登录：在终端运行 kiro-cli login",
};

impl ProviderAdapter for AcpAdapter {
    fn id(&self) -> &'static str {
        self.id
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }
    fn program(&self) -> &'static str {
        self.program
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            resume: true,
            read_only: true,
            approvals: true,
            images: true,
            questions: false,
        }
    }

    fn launch(&self, req: &LaunchRequest) -> Launch {
        let policy = AcpPolicy {
            allow_write: req.allow_write,
            resume: req.resume_id().map(String::from),
            cwd: req.cwd.clone().unwrap_or_else(|| ".".into()),
            images: req.images().cloned().collect(),
            login_hint: self.login_hint.to_string(),
        };
        let fallback = (self.fallback)(req).map(|(args, display)| {
            Box::new(Launch {
                program: self.program.to_string(),
                args,
                env: Vec::new(),
                display,
                driver: Box::new(PlainText::default()),
                fallback: None,
            })
        });
        Launch {
            program: self.program.to_string(),
            args: self.acp_args.iter().map(|s| s.to_string()).collect(),
            env: (self.env)(req),
            display: format!("{} {}", self.program, self.acp_args.join(" ")),
            driver: Box::new(AcpDriver::new(
                policy,
                task_prompt(&req.prompt, req.allow_write),
            )),
            fallback,
        }
    }
}

/// How the driver answers on the person's behalf.
#[derive(Debug, Clone, Default)]
pub struct AcpPolicy {
    pub allow_write: bool,
    pub resume: Option<String>,
    pub cwd: String,
    pub images: Vec<String>,
    pub login_hint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Init,
    Session,
    Prompt,
    Done,
}

const ID_INIT: u64 = 0;
const ID_SESSION: u64 = 1;
const ID_PROMPT: u64 = 2;

pub struct AcpDriver {
    policy: AcpPolicy,
    prompt: String,
    phase: Phase,
    session_id: Option<String>,
    can_load: bool,
    takes_images: bool,
    /// Replayed history arrives while a session loads; it is not this turn's output.
    loading: bool,
    /// What each tool call is, from earlier updates (some agents leave it out of the request).
    tool_kinds: BTreeMap<String, (ToolKind, Option<String>)>,
    /// Open asks: ask id → (JSON-RPC id, options).
    asks: BTreeMap<String, (Value, Vec<(String, PermissionOptionKind)>)>,
    text: String,
    thinking_shown: bool,
}

impl AcpDriver {
    pub fn new(policy: AcpPolicy, prompt: String) -> Self {
        Self {
            policy,
            prompt,
            phase: Phase::Init,
            session_id: None,
            can_load: false,
            takes_images: false,
            loading: false,
            tool_kinds: BTreeMap::new(),
            asks: BTreeMap::new(),
            text: String::new(),
            thinking_shown: false,
        }
    }

    fn request(id: u64, method: &str, params: Value) -> Out {
        Out::Write(
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        )
    }

    fn reply(id: &Value, result: Value) -> Out {
        Out::Write(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string())
    }

    fn prompt_request(&self) -> Out {
        let sid = self.session_id.clone().unwrap_or_default();
        let mut blocks = vec![json!({ "type": "text", "text": self.prompt })];
        if self.takes_images {
            for p in &self.policy.images {
                if let Some(b) = image_block(p) {
                    blocks.push(b);
                }
            }
        }
        Self::request(
            ID_PROMPT,
            "session/prompt",
            json!({ "sessionId": sid, "prompt": blocks }),
        )
    }

    fn on_update(&mut self, v: &Value) -> Vec<Out> {
        if self.loading {
            return Vec::new();
        }
        let Ok(n) = serde_json::from_value::<SessionNotification>(v["params"].clone()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match n.update {
            SessionUpdate::AgentMessageChunk(c) => {
                if let ContentBlock::Text(t) = c.content {
                    if self.text.is_empty() {
                        out.push(Out::Event(LiveEvent::NewMessage));
                    }
                    self.text.push_str(&t.text);
                    out.push(Out::Event(LiveEvent::Delta(t.text)));
                }
            }
            SessionUpdate::AgentThoughtChunk(_) if !self.thinking_shown => {
                self.thinking_shown = true;
                out.push(Out::Event(LiveEvent::Step("正在想".into())));
            }
            SessionUpdate::ToolCall(tc) => {
                let kind = kind_of(&tc.kind);
                let command = command_of(tc.raw_input.as_ref());
                self.tool_kinds
                    .insert(tc.tool_call_id.0.to_string(), (kind, command.clone()));
                out.push(Out::Event(LiveEvent::Step(step_words(
                    kind,
                    &tc.title,
                    command.as_deref(),
                ))));
                // A new tool call ends the current text message.
                self.text.clear();
                if matches!(kind, ToolKind::Edit) {
                    for l in &tc.locations {
                        out.push(Out::Event(LiveEvent::File(l.path.display().to_string())));
                    }
                }
            }
            SessionUpdate::ToolCallUpdate(u) => {
                let id = u.tool_call_id.0.to_string();
                let entry = self.tool_kinds.entry(id).or_insert((ToolKind::Other, None));
                if let Some(k) = &u.fields.kind {
                    entry.0 = kind_of(k);
                }
                if let Some(c) = command_of(u.fields.raw_input.as_ref()) {
                    entry.1 = Some(c);
                }
                if matches!(entry.0, ToolKind::Edit) {
                    for l in u.fields.locations.iter().flatten() {
                        out.push(Out::Event(LiveEvent::File(l.path.display().to_string())));
                    }
                }
            }
            SessionUpdate::Plan(_) => out.push(Out::Event(LiveEvent::Step("列了个计划".into()))),
            _ => {}
        }
        out
    }

    fn on_permission(&mut self, id: Value, params: &Value) -> Vec<Out> {
        let Ok(req) = serde_json::from_value::<RequestPermissionRequest>(params.clone()) else {
            return vec![Self::reply(
                &id,
                json!({ "outcome": { "outcome": "cancelled" } }),
            )];
        };
        let tc_id = req.tool_call.tool_call_id.0.to_string();
        let known = self.tool_kinds.get(&tc_id).cloned();
        let kind = req
            .tool_call
            .fields
            .kind
            .as_ref()
            .map(kind_of)
            .or(known.as_ref().map(|k| k.0))
            .unwrap_or(ToolKind::Other);
        let command =
            command_of(req.tool_call.fields.raw_input.as_ref()).or_else(|| known.and_then(|k| k.1));
        let options: Vec<(String, PermissionOptionKind)> = req
            .options
            .iter()
            .map(|o| (o.option_id.0.to_string(), o.kind))
            .collect();
        let pick = |want: &[PermissionOptionKind]| {
            want.iter().find_map(|w| {
                options
                    .iter()
                    .find(|(_, k)| k == w)
                    .map(|(id, _)| id.clone())
            })
        };
        let allow_id = pick(&[
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::AllowAlways,
        ]);
        let reject_id = pick(&[
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ]);
        match permission_policy(self.policy.allow_write, kind, command.as_deref()) {
            Verdict::Allow if allow_id.is_some() => vec![selected(&id, allow_id.unwrap())],
            Verdict::Deny => {
                let mut out = vec![Out::Event(LiveEvent::Denied(kind.denied_words().into()))];
                out.push(match reject_id {
                    Some(r) => selected(&id, r),
                    None => cancelled(&id),
                });
                out
            }
            _ => {
                let ask_id = format!(
                    "acp-{}",
                    match &id {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }
                );
                let title = match (&command, req.tool_call.fields.title.as_deref()) {
                    (Some(c), _) => format!("想运行：{}", first_line(c, 120)),
                    (None, Some(t)) if !t.trim().is_empty() => format!("想{}", first_line(t, 120)),
                    _ => format!("想{}", kind.doing().trim_start_matches("正在")),
                };
                let ask_options = req
                    .options
                    .iter()
                    .map(|o| AskOption {
                        id: o.option_id.0.to_string(),
                        label: option_words(o.kind, &o.name),
                        allow: matches!(
                            o.kind,
                            PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
                        ),
                    })
                    .collect();
                self.asks.insert(ask_id.clone(), (id, options));
                vec![Out::Event(LiveEvent::Ask(Ask {
                    id: ask_id,
                    reason: BlockReason::Permission,
                    title,
                    detail: None,
                    options: ask_options,
                    questions: Vec::new(),
                }))]
            }
        }
    }
}

fn selected(id: &Value, option: String) -> Out {
    let resp = RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
        SelectedPermissionOutcome::new(option),
    ));
    AcpDriver::reply(id, serde_json::to_value(resp).unwrap_or(Value::Null))
}

fn cancelled(id: &Value) -> Out {
    let resp = RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled);
    AcpDriver::reply(id, serde_json::to_value(resp).unwrap_or(Value::Null))
}

fn option_words(kind: PermissionOptionKind, name: &str) -> String {
    match kind {
        PermissionOptionKind::AllowOnce => "允许".into(),
        PermissionOptionKind::AllowAlways => "以后都允许".into(),
        PermissionOptionKind::RejectOnce => "不允许".into(),
        PermissionOptionKind::RejectAlways => "以后都不允许".into(),
        _ => name.to_string(),
    }
}

fn kind_of<T: serde::Serialize>(k: &T) -> ToolKind {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(ToolKind::parse))
        .unwrap_or(ToolKind::Other)
}

fn command_of(raw: Option<&Value>) -> Option<String> {
    let raw = raw?;
    raw["command"]
        .as_str()
        .or_else(|| raw["cmd"].as_str())
        .filter(|c| !c.trim().is_empty())
        // Kiro's file tool uses `command: "create"`; that is not a shell command.
        .filter(|_| raw.get("path").is_none())
        .map(String::from)
}

fn step_words(kind: ToolKind, title: &str, command: Option<&str>) -> String {
    match (kind, command) {
        (ToolKind::Execute, Some(c)) => format!("正在运行 {}", first_line(c, 80)),
        (ToolKind::Other | ToolKind::Execute, _) if !title.trim().is_empty() => {
            format!("{} · {}", kind.doing(), first_line(title, 60))
        }
        _ => kind.doing().to_string(),
    }
}

fn image_block(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path)
        .ok()
        .filter(|b| b.len() <= 5 * 1024 * 1024)?;
    let l = path.to_lowercase();
    let mime = if l.ends_with(".png") {
        "image/png"
    } else if l.ends_with(".gif") {
        "image/gif"
    } else if l.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Some(json!({ "type": "image", "mimeType": mime, "data": super::claude::base64(&bytes) }))
}

impl Driver for AcpDriver {
    fn start(&mut self) -> Vec<Out> {
        vec![Self::request(
            ID_INIT,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "fuli", "title": "FULI", "version": env!("CARGO_PKG_VERSION") },
            }),
        )]
    }

    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let method = v["method"].as_str().map(String::from);
        match (v.get("id").cloned(), method.as_deref()) {
            (None, Some("session/update")) => self.on_update(&v),
            (None, _) => Vec::new(),
            (Some(id), Some("session/request_permission")) => self.on_permission(id, &v["params"]),
            // fs/*, terminal/* and anything else: not offered, say so instead of hanging.
            (Some(id), Some(_)) => vec![Out::Write(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not supported by FULI" } })
                    .to_string(),
            )],
            (Some(id), None) => {
                if let Some(err) = v.get("error") {
                    let msg = format!(
                        "{} {}",
                        err["message"].as_str().unwrap_or(""),
                        err["data"]["message"].as_str().unwrap_or("")
                    );
                    // A failed load: start a new session instead.
                    if id.as_u64() == Some(ID_SESSION) && self.loading {
                        self.loading = false;
                        return vec![Self::request(
                            ID_SESSION,
                            "session/new",
                            json!({ "cwd": self.policy.cwd, "mcpServers": [] }),
                        )];
                    }
                    self.phase = Phase::Done;
                    let ev = if looks_like_login_problem(&msg) || (err["code"] == -32000 && msg.to_lowercase().contains("auth")) {
                        LiveEvent::NeedsLogin(self.policy.login_hint.clone())
                    } else {
                        LiveEvent::Failed(format!("exit_1:{}", first_line(msg.trim(), 120)))
                    };
                    return vec![Out::Event(ev), Out::Finish];
                }
                let r = &v["result"];
                match (id.as_u64(), self.phase) {
                    (Some(ID_INIT), Phase::Init) => {
                        self.phase = Phase::Session;
                        let caps = &r["agentCapabilities"];
                        self.can_load = caps["loadSession"].as_bool().unwrap_or(false);
                        self.takes_images = caps["promptCapabilities"]["image"].as_bool().unwrap_or(false);
                        match self.policy.resume.clone().filter(|_| self.can_load) {
                            Some(sid) => {
                                self.loading = true;
                                self.session_id = Some(sid.clone());
                                vec![Self::request(
                                    ID_SESSION,
                                    "session/load",
                                    json!({ "sessionId": sid, "cwd": self.policy.cwd, "mcpServers": [] }),
                                )]
                            }
                            None => vec![Self::request(
                                ID_SESSION,
                                "session/new",
                                json!({ "cwd": self.policy.cwd, "mcpServers": [] }),
                            )],
                        }
                    }
                    (Some(ID_SESSION), Phase::Session) => {
                        self.loading = false;
                        if let Some(sid) = r["sessionId"].as_str() {
                            self.session_id = Some(sid.to_string());
                        }
                        let Some(sid) = self.session_id.clone() else {
                            self.phase = Phase::Done;
                            return vec![Out::Event(LiveEvent::Failed("exit_1:没开成对话".into())), Out::Finish];
                        };
                        self.phase = Phase::Prompt;
                        vec![Out::Event(LiveEvent::Session(sid)), self.prompt_request()]
                    }
                    (Some(ID_PROMPT), Phase::Prompt) => {
                        self.phase = Phase::Done;
                        let mut out = Vec::new();
                        match r["stopReason"].as_str() {
                            Some("refusal") => out.push(Out::Event(LiveEvent::Failed("exit_1:它拒绝了这个请求".into()))),
                            _ => {
                                if !self.text.trim().is_empty() {
                                    out.push(Out::Event(LiveEvent::Answer(self.text.clone())));
                                }
                            }
                        }
                        out.push(Out::Finish);
                        out
                    }
                    _ => Vec::new(),
                }
            }
        }
    }

    fn answer(&mut self, ask_id: &str, answer: &Answer) -> Vec<Out> {
        let Some((id, options)) = self.asks.remove(ask_id) else {
            return Vec::new();
        };
        let reply = match answer {
            Answer::Choose(opt) if options.iter().any(|(o, _)| o == opt) => {
                selected(&id, opt.clone())
            }
            _ => cancelled(&id),
        };
        vec![reply, Out::Event(LiveEvent::AskDone(ask_id.to_string()))]
    }

    fn established(&self) -> bool {
        self.phase != Phase::Init
    }
}

#[cfg(test)]
mod tests {
    use super::super::LiveState;
    use super::super::testkit::replay;
    use super::*;

    const OPENCODE_FIX: &str = include_str!("../../tests/fixtures/opencode_acp_read_only.txt");
    const KIRO_FIX: &str = include_str!("../../tests/fixtures/kiro_acp_permission.txt");
    const CURSOR_FIX: &str = include_str!("../../tests/fixtures/cursor_acp_auth.txt");

    fn driver(allow_write: bool) -> AcpDriver {
        AcpDriver::new(
            AcpPolicy {
                allow_write,
                cwd: "/w".into(),
                login_hint: "登录一下".into(),
                ..Default::default()
            },
            "p".into(),
        )
    }

    #[test]
    fn opencode_read_only_rejects_the_recorded_write_through_acp() {
        let mut d = driver(false);
        let (writes, t) = replay(&mut d, OPENCODE_FIX, |_| {
            panic!("read-only never asks for edits")
        });
        let reject = r#"{"id":0,"jsonrpc":"2.0","result":{"outcome":{"optionId":"reject","outcome":"selected"}}}"#;
        let got: Vec<Value> = writes
            .iter()
            .map(|w| serde_json::from_str(w).unwrap())
            .collect();
        assert!(
            got.contains(&serde_json::from_str(reject).unwrap()),
            "{writes:?}"
        );
        assert_eq!(t.denied, vec!["改文件".to_string()]);
        assert_eq!(
            t.session_id.as_deref(),
            Some("ses_dda90a90effeawDZ2yYsONeld4")
        );
        assert!(t.files.iter().any(|f| f.ends_with("note.txt")));
        // It stopped (cancelled) with no text: settles as an error, not "working".
        assert_ne!(t.state, LiveState::Working);
    }

    #[test]
    fn opencode_is_started_so_that_it_asks_before_edits_and_commands() {
        let l = OPENCODE.launch(&LaunchRequest {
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
        let w = OPENCODE.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        assert!(w.fallback.is_some());
    }

    #[test]
    fn kiro_string_request_ids_are_echoed_and_kind_comes_from_the_earlier_tool_call() {
        let mut d = driver(false);
        let (writes, t) = replay(&mut d, KIRO_FIX, |_| {
            panic!("read-only never asks for edits")
        });
        assert!(
            writes.iter().any(
                |w| w.contains(r#""id":"b725461f-d210-4142-ab42-d714f6e2cd6f""#)
                    && w.contains("reject_once")
            ),
            "{writes:?}"
        );
        assert_eq!(t.denied, vec!["改文件".to_string()]);
        assert_eq!(t.state, LiveState::Done);
        assert!(t.answer.as_deref().unwrap_or("").contains("file"));
    }

    #[test]
    fn with_writes_allowed_edits_go_ahead_and_commands_are_asked() {
        let mut d = driver(true);
        let (writes, _) = replay(&mut d, KIRO_FIX, |_| panic!("edits go ahead"));
        assert!(
            writes
                .iter()
                .any(|w| w.contains(r#""optionId":"allow_once""#))
        );

        let mut d = driver(true);
        d.phase = Phase::Prompt;
        let req = r#"{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1","title":"cargo test","kind":"execute","rawInput":{"command":"cargo test"}},"options":[{"optionId":"y","name":"Yes","kind":"allow_once"},{"optionId":"n","name":"No","kind":"reject_once"}]}}"#;
        let outs = d.line(req);
        let Some(Out::Event(LiveEvent::Ask(a))) = outs.first() else {
            panic!("{outs:?}")
        };
        assert_eq!(a.title, "想运行：cargo test");
        assert_eq!(
            a.options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["允许", "不允许"]
        );
        let back = d.answer(&a.id, &Answer::Choose("y".into()));
        assert!(
            matches!(&back[0], Out::Write(w) if w.contains(r#""optionId":"y""#) && w.contains(r#""id":9"#))
        );
    }

    #[test]
    fn cursor_without_login_is_blocked_on_login() {
        let mut d = driver(false);
        let (_, t) = replay(&mut d, CURSOR_FIX, |_| Answer::Cancel);
        assert_eq!(
            (t.state, t.blocked_on),
            (LiveState::Blocked, Some(BlockReason::Auth))
        );
        assert_eq!(t.error.as_deref(), Some("登录一下"));
    }

    #[test]
    fn resume_loads_the_session_and_ignores_replayed_history() {
        let mut d = AcpDriver::new(
            AcpPolicy {
                resume: Some("ses_1".into()),
                cwd: "/w".into(),
                ..Default::default()
            },
            "p".into(),
        );
        d.start();
        let outs = d.line(r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}"#);
        assert!(
            matches!(&outs[0], Out::Write(w) if w.contains("session/load") && w.contains("ses_1"))
        );
        let replayed = d.line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}}}}"#);
        assert!(replayed.is_empty());
        let outs = d.line(r#"{"jsonrpc":"2.0","id":1,"result":null}"#);
        assert!(outs.iter().any(
            |o| matches!(o, Out::Write(w) if w.contains("session/prompt") && w.contains("ses_1"))
        ));
    }
}
