//! Codex through `codex app-server` (JSON-RPC over stdio, one JSON object per line; verified with
//! codex-cli 0.166 on macOS): `initialize` → `initialized` → `thread/start` | `thread/resume` |
//! `thread/fork` → `turn/start`. Text streams as `item/agentMessage/delta`; steps as
//! `item/started`; approvals arrive as server requests (`item/commandExecution/requestApproval`,
//! `item/fileChange/requestApproval`, `item/tool/requestUserInput`) and are answered on stdin.
//! `turn/completed` ends the turn.
//!
//! Read-only runs use the `read-only` sandbox, fork instead of resuming the person's thread (no
//! writer lock), and switch off hooks plus every MCP server from the user's config: those run
//! outside the sandbox.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{
    Answer, Ask, AskOption, AskQuestion, BlockReason, Capabilities, Driver, Launch, LaunchRequest,
    LiveEvent, Out, ProviderAdapter, ToolKind, Verdict, first_line, looks_like_login_problem,
    permission_policy, task_prompt,
};

pub struct Codex;

impl ProviderAdapter for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }
    fn name(&self) -> &'static str {
        "Codex"
    }
    fn aliases(&self) -> &'static [&'static str] {
        &["codex-cli", "openai-codex"]
    }
    fn program(&self) -> &'static str {
        "codex"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            resume: true,
            read_only: true,
            approvals: true,
            images: true,
            questions: true,
        }
    }

    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = vec!["app-server".to_string(), "--disable".into(), "hooks".into()];
        if !req.allow_write {
            for name in user_mcp_server_names() {
                args.push("-c".into());
                args.push(format!("mcp_servers.{name}.enabled=false"));
            }
        }
        Launch {
            program: "codex".into(),
            display: "codex app-server".into(),
            args,
            env: Vec::new(),
            driver: Box::new(CodexDriver::new(req)),
            fallback: None,
        }
    }
}

/// MCP server names in `$CODEX_HOME/config.toml` (bare TOML keys only).
fn user_mcp_server_names() -> Vec<String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| fuli_adapters::home_dir().join(".codex"));
    let Ok(raw) = std::fs::read_to_string(home.join("config.toml")) else {
        return Vec::new();
    };
    mcp_names_in(&raw)
}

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
    thread_id: Option<String>,
    /// Open server requests: ask id → (JSON-RPC id, method, question ids).
    asks: BTreeMap<String, (Value, String)>,
    final_answer: Option<String>,
    last_message: Option<String>,
}

const ID_INIT: u64 = 0;
const ID_THREAD: u64 = 1;
const ID_TURN: u64 = 2;

impl CodexDriver {
    pub fn new(req: &LaunchRequest) -> Self {
        Self {
            allow_write: req.allow_write,
            prompt: task_prompt(&req.prompt, req.allow_write),
            resume: req.resume_id().map(String::from),
            model: req.model.as_deref().and_then(crate::clean_model_name),
            cwd: req.cwd.clone(),
            images: req.images().cloned().collect(),
            phase: Phase::Init,
            thread_id: None,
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

    fn on_server_request(&mut self, id: Value, method: &str, p: &Value) -> Vec<Out> {
        let ask_id = format!("codex-{}", compact(&id));
        let mut out = Vec::new();
        match method {
            "item/commandExecution/requestApproval" | "execCommandApproval" => {
                let command = p["command"]
                    .as_str()
                    .map(String::from)
                    .or_else(|| {
                        p["command"].as_array().map(|parts| {
                            parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
                        })
                    })
                    .unwrap_or_default();
                match permission_policy(self.allow_write, ToolKind::Execute, Some(&command)) {
                    Verdict::Allow => return vec![decision(&id, method, true)],
                    Verdict::Deny => {
                        return vec![
                            Out::Event(LiveEvent::Denied(ToolKind::Execute.denied_words().into())),
                            decision(&id, method, false),
                        ];
                    }
                    Verdict::AskPerson => {}
                }
                self.asks.insert(ask_id.clone(), (id, method.to_string()));
                out.push(Out::Event(LiveEvent::Ask(Ask {
                    id: ask_id,
                    reason: BlockReason::Permission,
                    title: format!("想运行：{}", first_line(&command, 120)),
                    detail: p["reason"].as_str().map(String::from),
                    options: approval_options(),
                    questions: Vec::new(),
                })));
            }
            "item/fileChange/requestApproval" | "applyPatchApproval" => {
                if !self.allow_write {
                    return vec![
                        Out::Event(LiveEvent::Denied(ToolKind::Edit.denied_words().into())),
                        decision(&id, method, false),
                    ];
                }
                self.asks.insert(ask_id.clone(), (id, method.to_string()));
                out.push(Out::Event(LiveEvent::Ask(Ask {
                    id: ask_id,
                    reason: BlockReason::Permission,
                    title: "想改项目以外的文件".into(),
                    detail: p["reason"].as_str().map(String::from),
                    options: approval_options(),
                    questions: Vec::new(),
                })));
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
                self.asks.insert(ask_id.clone(), (id, method.to_string()));
                out.push(Out::Event(LiveEvent::Ask(Ask {
                    id: ask_id,
                    reason: BlockReason::Question,
                    title: "它想问你".into(),
                    detail: None,
                    options: Vec::new(),
                    questions,
                })));
            }
            // Anything else would hang the run: say we can't, it carries on without.
            _ => out.push(Out::Write(
                json!({ "id": id, "error": { "code": -32601, "message": "not supported by FULI" } })
                    .to_string(),
            )),
        }
        out
    }

    fn on_notification(&mut self, method: &str, p: &Value) -> Vec<Out> {
        let mut out = Vec::new();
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
                        out.push(Out::Event(LiveEvent::Step(format!(
                            "正在运行 {}",
                            first_line(strip_shell(c), 80)
                        ))));
                    }
                    Some("fileChange") => {
                        out.push(Out::Event(LiveEvent::Step("正在改文件".into())));
                        for ch in item["changes"].as_array().into_iter().flatten() {
                            if let Some(path) = ch["path"].as_str() {
                                out.push(Out::Event(LiveEvent::File(path.to_string())));
                            }
                        }
                    }
                    Some("reasoning") => out.push(Out::Event(LiveEvent::Step("正在想".into()))),
                    Some("webSearch") => out.push(Out::Event(LiveEvent::Step("正在查资料".into()))),
                    Some("mcpToolCall") => out.push(Out::Event(LiveEvent::Step(format!(
                        "正在用 {}",
                        item["tool"].as_str().unwrap_or("工具")
                    )))),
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
                // Settled elsewhere (e.g. cancelled): close the card's ask.
                if let Some(rid) = p.get("requestId") {
                    out.push(Out::Event(LiveEvent::AskDone(format!(
                        "codex-{}",
                        compact(rid)
                    ))));
                }
            }
            "error" => {
                if !p["willRetry"].as_bool().unwrap_or(false) {
                    let msg = p["error"]["message"]
                        .as_str()
                        .unwrap_or("出错了")
                        .to_string();
                    out.push(Out::Event(if looks_like_login_problem(&msg) {
                        LiveEvent::NeedsLogin("Codex 还没登录：在终端运行 codex login".into())
                    } else {
                        LiveEvent::Failed(format!("exit_1:{}", first_line(&msg, 120)))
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
                            .filter(|i| i["type"] == "agentMessage")
                            .filter_map(|i| i["text"].as_str())
                            .last()
                            .map(String::from)
                    });
                match turn["status"].as_str() {
                    Some("failed") => {
                        let msg = turn["error"]["message"].as_str().unwrap_or("中途出错");
                        out.push(Out::Event(LiveEvent::Failed(format!(
                            "exit_1:{}",
                            first_line(msg, 120)
                        ))));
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
    vec![
        AskOption {
            id: "accept".into(),
            label: "允许".into(),
            allow: true,
        },
        AskOption {
            id: "acceptForSession".into(),
            label: "这次对话都允许".into(),
            allow: true,
        },
        AskOption {
            id: "decline".into(),
            label: "不允许".into(),
            allow: false,
        },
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
                    let msg = err["message"].as_str().unwrap_or("出错了");
                    self.phase = Phase::Done;
                    let ev = if looks_like_login_problem(msg) {
                        LiveEvent::NeedsLogin("Codex 还没登录：在终端运行 codex login".into())
                    } else {
                        LiveEvent::Failed(format!("exit_1:{}", first_line(msg, 120)))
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
                                Out::Event(LiveEvent::Failed("exit_1:没开成对话".into())),
                                Out::Finish,
                            ];
                        };
                        self.thread_id = Some(tid.to_string());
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
mod tests {
    use super::super::LiveState;
    use super::super::testkit::replay;
    use super::*;

    const APPROVAL: &str = include_str!("../../tests/fixtures/codex_app_server_approval.txt");

    #[test]
    fn handshake_starts_a_thread_then_a_turn_with_the_prompt() {
        let mut d = CodexDriver::new(&LaunchRequest {
            prompt: "看看".into(),
            cwd: Some("/w".into()),
            attachments: vec!["/tmp/a.png".into(), "/tmp/b.md".into()],
            ..Default::default()
        });
        let Out::Write(init) = &d.start()[0] else {
            panic!()
        };
        assert!(init.contains(r#""method":"initialize""#));
        let outs = d.line(r#"{"id":0,"result":{"userAgent":"x"}}"#);
        let writes: Vec<_> = outs
            .iter()
            .filter_map(|o| match o {
                Out::Write(w) => Some(w.clone()),
                _ => None,
            })
            .collect();
        assert!(writes[0].contains("initialized"));
        let t: Value = serde_json::from_str(&writes[1]).unwrap();
        assert_eq!(t["method"], "thread/start");
        assert_eq!(t["params"]["sandbox"], "read-only");
        assert_eq!(t["params"]["cwd"], "/w");
        let outs = d.line(r#"{"id":1,"result":{"thread":{"id":"th-1"}}}"#);
        let Some(Out::Write(turn)) = outs.iter().find(|o| matches!(o, Out::Write(_))) else {
            panic!()
        };
        let turn: Value = serde_json::from_str(turn).unwrap();
        assert_eq!(turn["method"], "turn/start");
        assert_eq!(turn["params"]["threadId"], "th-1");
        assert_eq!(
            turn["params"]["input"][1]["type"], "localImage",
            "images go as real attachments"
        );
        assert_eq!(turn["params"]["input"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn read_only_resume_forks_and_write_resume_continues_the_thread() {
        let mut ro = CodexDriver::new(&LaunchRequest {
            prompt: "q".into(),
            session_id: Some("th-9".into()),
            ..Default::default()
        });
        ro.phase = Phase::Thread;
        let Out::Write(w) = ro.thread_request() else {
            panic!()
        };
        assert!(
            w.contains("thread/fork") && w.contains("th-9") && w.contains(r#""ephemeral":true"#)
        );
        let mut rw = CodexDriver::new(&LaunchRequest {
            prompt: "q".into(),
            session_id: Some("th-9".into()),
            allow_write: true,
            ..Default::default()
        });
        rw.phase = Phase::Thread;
        let Out::Write(w) = rw.thread_request() else {
            panic!()
        };
        assert!(w.contains("thread/resume") && w.contains("workspace-write"));
    }

    #[test]
    fn recorded_approval_is_shown_to_the_person_and_their_choice_is_sent() {
        let mut d = CodexDriver::new(&LaunchRequest {
            prompt: "写文件".into(),
            allow_write: true,
            ..Default::default()
        });
        let mut asked = Vec::new();
        let (writes, t) = replay(&mut d, APPROVAL, |a| {
            asked.push(a.clone());
            Answer::Choose("decline".into())
        });
        assert_eq!(asked.len(), 1);
        assert!(asked[0].title.contains("printf"), "{}", asked[0].title);
        assert_eq!(
            asked[0].detail.as_deref(),
            Some("May I write hello.txt in the workspace?")
        );
        assert!(
            writes
                .iter()
                .any(|w| w == r#"{"id":0,"result":{"decision":"decline"}}"#),
            "{writes:?}"
        );
        assert_eq!(
            t.session_id.as_deref(),
            Some("01a2256c-b81d-7073-b9c2-450794f66b10")
        );
        assert_eq!(t.state, LiveState::Done);
        assert!(t.answer.as_deref().unwrap().contains("declined"));
        assert!(t.steps.iter().any(|s| s.starts_with("正在运行")));
    }

    #[test]
    fn read_only_run_declines_writes_without_asking() {
        let mut d = CodexDriver::new(&LaunchRequest {
            prompt: "写文件".into(),
            ..Default::default()
        });
        let (writes, t) = replay(&mut d, APPROVAL, |_| panic!("must not ask in read-only"));
        assert!(writes.iter().any(|w| w.contains(r#""decision":"decline""#)));
        assert_eq!(t.denied, vec!["运行命令".to_string()]);
    }

    #[test]
    fn questions_are_answered_by_question_id() {
        let mut d = CodexDriver::new(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        let outs = d.line(r#"{"id":5,"method":"item/tool/requestUserInput","params":{"threadId":"t","turnId":"u","itemId":"i","isBlocking":true,"questions":[{"id":"q1","header":"选","question":"用哪个库？","options":[{"label":"serde","description":""}]}]}}"#);
        let Some(Out::Event(LiveEvent::Ask(a))) = outs.first() else {
            panic!()
        };
        assert_eq!(a.reason, BlockReason::Question);
        let back = d.answer(
            &a.id,
            &Answer::Reply(BTreeMap::from([("q1".to_string(), "serde".to_string())])),
        );
        let Out::Write(w) = &back[0] else { panic!() };
        assert_eq!(
            w,
            r#"{"id":5,"result":{"answers":{"q1":{"answers":["serde"]}}}}"#
        );
    }

    #[test]
    fn unknown_server_requests_are_refused_instead_of_hanging() {
        let mut d = CodexDriver::new(&LaunchRequest::default());
        let outs = d.line(r#"{"id":"x","method":"item/tool/call","params":{}}"#);
        assert!(matches!(&outs[0], Out::Write(w) if w.contains("-32601")));
    }

    #[test]
    fn mcp_server_names_come_from_the_config_headers() {
        let cfg = "[mcp_servers.fuli]\ncommand=\"x\"\n[mcp_servers.fuli.env]\n[mcp_servers.my-tool]\n[profiles.x]";
        assert_eq!(mcp_names_in(cfg), ["fuli", "my-tool"]);
    }
}
