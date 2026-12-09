//! Codex through `codex app-server` (JSON-RPC over stdio, one JSON object per line; verified with
//! codex-cli 0.166 on macOS): `initialize` → `initialized` → `thread/start` | `thread/resume` |
//! `thread/fork` → `turn/start`. Text streams as `item/agentMessage/delta`; steps as
//! `item/started`; approvals arrive as server requests (`item/commandExecution/requestApproval`,
//! `item/fileChange/requestApproval`, `item/tool/requestUserInput`) and are answered on stdin.
//! `turn/completed` ends the turn.
//!
//! Read-only runs use the `read-only` sandbox, fork instead of resuming the person's thread (no
//! writer lock), and switch off hooks plus every MCP server from the person's config: those
//! run outside the sandbox.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Codex, INFO};
use crate::live::{
    Answer, Ask, AskOption, AskQuestion, AskSubject, BlockReason, Driver, Launch, LaunchRequest,
    LiveEvent, OptionKind, Out, ProviderAdapter, Step, failed, first_line,
};
use crate::policy::{ToolKind, Verdict, looks_like_login_problem, permission_policy};
use crate::process::{clean_model_name, home_dir};
use crate::setup_plan::MCP_SERVER_KEY;

impl ProviderAdapter for Codex {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = vec!["app-server".to_string(), "--disable".into(), "hooks".into()];
        if !req.allow_write {
            let config = codex_dir(req.config_home.as_deref()).join("config.toml");
            let raw = std::fs::read_to_string(config).unwrap_or_default();
            // FULI's own tools stay: they are how the woken conversation reads memory.
            for name in mcp_names_in(&raw)
                .into_iter()
                .filter(|n| n != MCP_SERVER_KEY)
            {
                args.push("-c".into());
                args.push(format!("mcp_servers.{name}.enabled=false"));
            }
        }
        Launch {
            program: INFO.program.into(),
            display: "codex app-server".into(),
            args,
            env: Vec::new(),
            driver: Box::new(CodexDriver::new(req)),
            login_command: INFO.login_command.map(String::from),
            fallback: None,
        }
    }
}

/// Codex's own folder: `<home>/.codex` when a home is given, else `$CODEX_HOME` or the real
/// home's `.codex`.
fn codex_dir(home: Option<&std::path::Path>) -> PathBuf {
    match home {
        Some(h) => h.join(".codex"),
        None => std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".codex")),
    }
}

/// MCP server names in a Codex `config.toml` (bare TOML keys only).
fn mcp_names_in(config: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in config.lines() {
        let Some(rest) = line.trim().strip_prefix("[mcp_servers.") else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Init,
    Thread,
    Turn,
    Done,
}

pub struct CodexDriver {
    allow_write: bool,
    prompt: String,
    resume: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
    images: Vec<String>,
    phase: Phase,
    /// Open server requests: ask id → (JSON-RPC id, method).
    asks: BTreeMap<String, (Value, String)>,
    final_answer: Option<String>,
    last_message: Option<String>,
}

const ID_INIT: u64 = 0;
const ID_THREAD: u64 = 1;
const ID_TURN: u64 = 2;

fn needs_login() -> LiveEvent {
    LiveEvent::NeedsLogin {
        command: INFO.login_command.map(String::from),
    }
}

impl CodexDriver {
    pub fn new(req: &LaunchRequest) -> Self {
        Self {
            allow_write: req.allow_write,
            prompt: req.prompt.clone(),
            resume: req.resume_id().map(String::from),
            model: req.model.as_deref().and_then(clean_model_name),
            cwd: req.cwd.clone(),
            images: req.images().cloned().collect(),
            phase: Phase::Init,
            asks: BTreeMap::new(),
            final_answer: None,
            last_message: None,
        }
    }

    fn request(id: u64, method: &str, params: Value) -> Out {
        Out::Write(json!({ "id": id, "method": method, "params": params }).to_string())
    }

    fn thread_request(&self) -> Out {
        let sandbox = if self.allow_write {
            "workspace-write"
        } else {
            "read-only"
        };
        let mut params = json!({ "sandbox": sandbox, "approvalPolicy": "on-request" });
        if let Some(cwd) = &self.cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(m) = &self.model {
            params["model"] = json!(m);
        }
        let method = match &self.resume {
            Some(tid) => {
                params["threadId"] = json!(tid);
                if self.allow_write {
                    "thread/resume"
                } else {
                    params["ephemeral"] = json!(true);
                    // The app-server refuses an ephemeral fork that would send the old turns back.
                    params["excludeTurns"] = json!(true);
                    "thread/fork"
                }
            }
            None => "thread/start",
        };
        Self::request(ID_THREAD, method, params)
    }

    fn turn_request(&self, thread_id: &str) -> Out {
        let mut input = vec![json!({ "type": "text", "text": self.prompt })];
        for p in &self.images {
            input.push(json!({ "type": "localImage", "path": p }));
        }
        Self::request(
            ID_TURN,
            "turn/start",
            json!({ "threadId": thread_id, "input": input }),
        )
    }

    fn ask(&mut self, ask_id: String, id: Value, method: &str, ask: Ask) -> Vec<Out> {
        self.asks.insert(ask_id, (id, method.to_string()));
        vec![Out::Event(LiveEvent::Ask(ask))]
    }

    fn on_server_request(&mut self, id: Value, method: &str, p: &Value) -> Vec<Out> {
        let ask_id = format!("codex-{}", compact(&id));
        match method {
            "item/commandExecution/requestApproval" | "execCommandApproval" => {
                let command = p["command"]
                    .as_str()
                    .map(String::from)
                    .or_else(|| {
                        p["command"].as_array().map(|parts| {
                            parts
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                    })
                    .unwrap_or_default();
                match permission_policy(self.allow_write, ToolKind::Execute, Some(&command)) {
                    Verdict::Allow => return vec![decision(&id, method, true)],
                    Verdict::Deny => {
                        return vec![
                            Out::Event(LiveEvent::Denied(ToolKind::Execute.refused())),
                            decision(&id, method, false),
                        ];
                    }
                    Verdict::AskPerson => {}
                }
                let ask = Ask {
                    id: ask_id.clone(),
                    reason: BlockReason::Permission,
                    subject: AskSubject::RunCommand {
                        command: first_line(&command, 120),
                    },
                    detail: p["reason"].as_str().map(String::from),
                    options: approval_options(),
                    questions: Vec::new(),
                };
                self.ask(ask_id, id, method, ask)
            }
            "item/fileChange/requestApproval" | "applyPatchApproval" => {
                if !self.allow_write {
                    return vec![
                        Out::Event(LiveEvent::Denied(ToolKind::Edit.refused())),
                        decision(&id, method, false),
                    ];
                }
                let ask = Ask {
                    id: ask_id.clone(),
                    reason: BlockReason::Permission,
                    subject: AskSubject::EditOutsideProject,
                    detail: p["reason"].as_str().map(String::from),
                    options: approval_options(),
                    questions: Vec::new(),
                };
                self.ask(ask_id, id, method, ask)
            }
            "item/tool/requestUserInput" => {
                let questions = p["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|q| {
                        Some(AskQuestion {
                            id: q["id"].as_str()?.to_string(),
                            question: q["question"].as_str().unwrap_or("").to_string(),
                            options: q["options"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|o| o["label"].as_str().map(String::from))
                                .collect(),
                        })
                    })
                    .collect();
                let ask = Ask {
                    id: ask_id.clone(),
                    reason: BlockReason::Question,
                    subject: AskSubject::Question,
                    detail: None,
                    options: Vec::new(),
                    questions,
                };
                self.ask(ask_id, id, method, ask)
            }
            // Anything else would hang the run: say we can't, it carries on without.
            _ => vec![Out::Write(
                json!({ "id": id, "error": { "code": -32601, "message": "not supported by FULI" } })
                    .to_string(),
            )],
        }
    }

    fn on_notification(&mut self, method: &str, p: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        let step = |s: Step| Out::Event(LiveEvent::Step(s));
        match method {
            "item/agentMessage/delta" => {
                if let Some(d) = p["delta"].as_str() {
                    out.push(Out::Event(LiveEvent::Delta(d.to_string())));
                }
            }
            "item/started" => {
                let item = &p["item"];
                match item["type"].as_str() {
                    Some("agentMessage") => out.push(Out::Event(LiveEvent::NewMessage)),
                    Some("commandExecution") => {
                        let c = item["command"].as_str().unwrap_or("");
                        out.push(step(Step::Tool {
                            tool: ToolKind::Execute,
                            detail: Some(first_line(strip_shell(c), 80)),
                        }));
                    }
                    Some("fileChange") => {
                        out.push(step(Step::Tool {
                            tool: ToolKind::Edit,
                            detail: None,
                        }));
                        for ch in item["changes"].as_array().into_iter().flatten() {
                            if let Some(path) = ch["path"].as_str() {
                                out.push(Out::Event(LiveEvent::File(path.to_string())));
                            }
                        }
                    }
                    Some("reasoning") => out.push(step(Step::Thinking)),
                    Some("webSearch") => out.push(step(Step::Tool {
                        tool: ToolKind::Fetch,
                        detail: None,
                    })),
                    Some("mcpToolCall") => out.push(step(Step::NamedTool {
                        name: item["tool"].as_str().unwrap_or("").to_string(),
                    })),
                    _ => {}
                }
            }
            "item/completed" => {
                let item = &p["item"];
                if item["type"] == "agentMessage"
                    && let Some(t) = item["text"].as_str()
                {
                    self.last_message = Some(t.to_string());
                    if item["phase"] == "final_answer" {
                        self.final_answer = Some(t.to_string());
                    }
                }
            }
            "serverRequest/resolved" => {
                // Settled elsewhere (e.g. cancelled): close the ask.
                if let Some(rid) = p.get("requestId") {
                    out.push(Out::Event(LiveEvent::AskDone(format!(
                        "codex-{}",
                        compact(rid)
                    ))));
                }
            }
            "error" => {
                if !p["willRetry"].as_bool().unwrap_or(false) {
                    let msg = p["error"]["message"].as_str().unwrap_or("error");
                    out.push(Out::Event(if looks_like_login_problem(msg) {
                        needs_login()
                    } else {
                        failed(msg)
                    }));
                }
            }
            "turn/completed" => {
                let turn = &p["turn"];
                let answer = self
                    .final_answer
                    .clone()
                    .or_else(|| self.last_message.clone())
                    .or_else(|| {
                        turn["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .rev()
                            .filter(|i| i["type"] == "agentMessage")
                            .find_map(|i| i["text"].as_str())
                            .map(String::from)
                    });
                match turn["status"].as_str() {
                    Some("failed") => {
                        out.push(Out::Event(failed(
                            turn["error"]["message"].as_str().unwrap_or("turn_failed"),
                        )));
                    }
                    _ => {
                        if let Some(a) = answer {
                            out.push(Out::Event(LiveEvent::Answer(a)));
                        }
                    }
                }
                self.phase = Phase::Done;
                out.push(Out::Finish);
            }
            _ => {}
        }
        out
    }
}

fn approval_options() -> Vec<AskOption> {
    let opt = |id: &str, kind, allow| AskOption {
        id: id.into(),
        kind,
        name: id.into(),
        allow,
    };
    vec![
        opt("accept", OptionKind::AllowOnce, true),
        opt("acceptForSession", OptionKind::AllowForSession, true),
        opt("decline", OptionKind::RejectOnce, false),
    ]
}

/// The answer for an approval request in the shape its method expects.
fn decision(id: &Value, method: &str, allow: bool) -> Out {
    let value = if method.starts_with("item/") {
        if allow { "accept" } else { "decline" }
    } else if allow {
        // Legacy v1 approvals.
        "approved"
    } else {
        "denied"
    };
    Out::Write(json!({ "id": id, "result": { "decision": value } }).to_string())
}

fn compact(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `/bin/zsh -lc 'cargo test'` → `cargo test`.
fn strip_shell(c: &str) -> &str {
    for shell in ["/bin/zsh -lc ", "/bin/bash -lc ", "bash -lc ", "zsh -lc "] {
        if let Some(rest) = c.strip_prefix(shell) {
            return rest.trim_matches(|ch| ch == '\'' || ch == '"');
        }
    }
    c
}

impl Driver for CodexDriver {
    fn start(&mut self) -> Vec<Out> {
        vec![Self::request(
            ID_INIT,
            "initialize",
            json!({ "clientInfo": { "name": "fuli", "title": "FULI", "version": env!("CARGO_PKG_VERSION") } }),
        )]
    }

    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let method = v["method"].as_str().map(String::from);
        match (v.get("id"), method) {
            // A request from Codex (approval, question, …).
            (Some(id), Some(m)) => self.on_server_request(id.clone(), &m, &v["params"]),
            (None, Some(m)) => self.on_notification(&m, &v["params"]),
            // A reply to one of ours.
            (Some(id), None) => {
                if let Some(err) = v.get("error") {
                    let msg = err["message"].as_str().unwrap_or("error");
                    self.phase = Phase::Done;
                    let ev = if looks_like_login_problem(msg) {
                        needs_login()
                    } else {
                        failed(msg)
                    };
                    return vec![Out::Event(ev), Out::Finish];
                }
                match (id.as_u64(), self.phase) {
                    (Some(ID_INIT), Phase::Init) => {
                        self.phase = Phase::Thread;
                        vec![
                            Out::Write(json!({ "method": "initialized" }).to_string()),
                            self.thread_request(),
                        ]
                    }
                    (Some(ID_THREAD), Phase::Thread) => {
                        let Some(tid) = v["result"]["thread"]["id"].as_str() else {
                            return vec![
                                Out::Event(LiveEvent::Failed("exit_1:no_session".into())),
                                Out::Finish,
                            ];
                        };
                        self.phase = Phase::Turn;
                        vec![
                            Out::Event(LiveEvent::Session(tid.to_string())),
                            self.turn_request(tid),
                        ]
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn answer(&mut self, ask_id: &str, answer: &Answer) -> Vec<Out> {
        let Some((id, method)) = self.asks.remove(ask_id) else {
            return Vec::new();
        };
        let reply = match (method.as_str(), answer) {
            ("item/tool/requestUserInput", Answer::Reply(map)) => {
                let answers: serde_json::Map<String, Value> = map
                    .iter()
                    .map(|(k, v)| (k.clone(), json!({ "answers": [v] })))
                    .collect();
                Out::Write(json!({ "id": id, "result": { "answers": answers } }).to_string())
            }
            ("item/tool/requestUserInput", _) => {
                Out::Write(json!({ "id": id, "result": { "answers": {} } }).to_string())
            }
            (m, Answer::Choose(opt)) if m.starts_with("item/") => {
                let d = if matches!(opt.as_str(), "accept" | "acceptForSession") {
                    opt.as_str()
                } else {
                    "decline"
                };
                Out::Write(json!({ "id": id, "result": { "decision": d } }).to_string())
            }
            (m, Answer::Choose(opt)) => decision(&id, m, opt.starts_with("accept")),
            (m, _) => decision(&id, m, false),
        };
        vec![reply, Out::Event(LiveEvent::AskDone(ask_id.to_string()))]
    }

    fn established(&self) -> bool {
        self.phase != Phase::Init
    }
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
