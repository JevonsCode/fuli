//! The ACP client state machine: handshake, session, prompt, permission answers.

use std::collections::BTreeMap;

use agent_client_protocol_schema::v1::{
    ContentBlock, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionNotification, SessionUpdate,
};
use serde_json::{Value, json};

use crate::image::read_image;
use crate::live::{
    Answer, Ask, AskOption, AskSubject, BlockReason, Driver, LiveEvent, OptionKind, Out, Step,
    failed, first_line,
};
use crate::policy::{ToolKind, Verdict, looks_like_login_problem, permission_policy};

/// How the driver answers on the person's behalf.
#[derive(Debug, Clone, Default)]
pub struct AcpPolicy {
    pub allow_write: bool,
    pub resume: Option<String>,
    pub cwd: String,
    pub images: Vec<String>,
    /// How to log in, reported when the agent says it is not logged in.
    pub login_command: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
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
    pub(super) phase: Phase,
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

    fn new_session(&self) -> Out {
        Self::request(
            ID_SESSION,
            "session/new",
            json!({ "cwd": self.policy.cwd, "mcpServers": [] }),
        )
    }

    fn prompt_request(&self) -> Out {
        let sid = self.session_id.clone().unwrap_or_default();
        let mut blocks = vec![json!({ "type": "text", "text": self.prompt })];
        if self.takes_images {
            for p in &self.policy.images {
                if let Some((mime, data)) = read_image(p) {
                    blocks.push(json!({ "type": "image", "mimeType": mime, "data": data }));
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
                out.push(Out::Event(LiveEvent::Step(Step::Thinking)));
            }
            SessionUpdate::ToolCall(tc) => {
                let kind = kind_of(&tc.kind);
                let command = command_of(tc.raw_input.as_ref());
                self.tool_kinds
                    .insert(tc.tool_call_id.0.to_string(), (kind, command.clone()));
                out.push(Out::Event(LiveEvent::Step(step_of(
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
            SessionUpdate::Plan(_) => out.push(Out::Event(LiveEvent::Step(Step::Planned))),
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
        match (
            permission_policy(self.policy.allow_write, kind, command.as_deref()),
            allow_id,
        ) {
            (Verdict::Allow, Some(allow)) => vec![selected(&id, allow)],
            (Verdict::Deny, _) => {
                let mut out = vec![Out::Event(LiveEvent::Denied(kind.refused()))];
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
                let subject = match (&command, req.tool_call.fields.title.as_deref()) {
                    (Some(c), _) => AskSubject::RunCommand {
                        command: first_line(c, 120),
                    },
                    (None, Some(t)) if !t.trim().is_empty() => AskSubject::Action {
                        tool: kind,
                        title: Some(first_line(t, 120)),
                    },
                    _ => AskSubject::Action {
                        tool: kind,
                        title: None,
                    },
                };
                let ask_options = req
                    .options
                    .iter()
                    .map(|o| AskOption {
                        id: o.option_id.0.to_string(),
                        kind: option_kind(o.kind),
                        name: o.name.clone(),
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
                    subject,
                    detail: None,
                    options: ask_options,
                    questions: Vec::new(),
                }))]
            }
        }
    }

    fn on_reply(&mut self, id: &Value, v: &Value) -> Vec<Out> {
        if let Some(err) = v.get("error") {
            let msg = format!(
                "{} {}",
                err["message"].as_str().unwrap_or(""),
                err["data"]["message"].as_str().unwrap_or("")
            );
            // A failed load: start a new session instead.
            if id.as_u64() == Some(ID_SESSION) && self.loading {
                self.loading = false;
                return vec![self.new_session()];
            }
            self.phase = Phase::Done;
            let ev = if looks_like_login_problem(&msg)
                || (err["code"] == -32000 && msg.to_lowercase().contains("auth"))
            {
                LiveEvent::NeedsLogin {
                    command: self.policy.login_command.clone(),
                }
            } else {
                failed(&msg)
            };
            return vec![Out::Event(ev), Out::Finish];
        }
        let r = &v["result"];
        match (id.as_u64(), self.phase) {
            (Some(ID_INIT), Phase::Init) => {
                self.phase = Phase::Session;
                let caps = &r["agentCapabilities"];
                self.can_load = caps["loadSession"].as_bool().unwrap_or(false);
                self.takes_images = caps["promptCapabilities"]["image"]
                    .as_bool()
                    .unwrap_or(false);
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
                    None => vec![self.new_session()],
                }
            }
            (Some(ID_SESSION), Phase::Session) => {
                self.loading = false;
                if let Some(sid) = r["sessionId"].as_str() {
                    self.session_id = Some(sid.to_string());
                }
                let Some(sid) = self.session_id.clone() else {
                    self.phase = Phase::Done;
                    return vec![
                        Out::Event(LiveEvent::Failed("exit_1:no_session".into())),
                        Out::Finish,
                    ];
                };
                self.phase = Phase::Prompt;
                vec![Out::Event(LiveEvent::Session(sid)), self.prompt_request()]
            }
            (Some(ID_PROMPT), Phase::Prompt) => {
                self.phase = Phase::Done;
                let mut out = Vec::new();
                match r["stopReason"].as_str() {
                    Some("refusal") => {
                        out.push(Out::Event(LiveEvent::Failed("exit_1:refusal".into())))
                    }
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

fn option_kind(kind: PermissionOptionKind) -> OptionKind {
    match kind {
        PermissionOptionKind::AllowOnce => OptionKind::AllowOnce,
        PermissionOptionKind::AllowAlways => OptionKind::AllowAlways,
        PermissionOptionKind::RejectOnce => OptionKind::RejectOnce,
        PermissionOptionKind::RejectAlways => OptionKind::RejectAlways,
        _ => OptionKind::Other,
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

fn step_of(kind: ToolKind, title: &str, command: Option<&str>) -> Step {
    let detail = match (kind, command) {
        (ToolKind::Execute, Some(c)) => Some(first_line(c, 80)),
        (ToolKind::Other | ToolKind::Execute, _) if !title.trim().is_empty() => {
            Some(first_line(title, 60))
        }
        _ => None,
    };
    Step::Tool { tool: kind, detail }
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
            (Some(id), None) => self.on_reply(&id, &v),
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
