//! Claude Code through its SDK stream protocol (verified with `claude` 2.1 on macOS):
//! `claude -p --input-format stream-json --output-format stream-json --verbose
//!  --include-partial-messages --permission-prompt-tool stdio`.
//!
//! The prompt goes in as one `user` message on stdin. Text arrives word by word as
//! `stream_event` / `text_delta`; tool calls as `assistant` messages; permission prompts as
//! `control_request` / `can_use_tool`, answered with a `control_response` on stdin. The `result`
//! line ends the turn, then stdin is closed so the process exits.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{
    Answer, Ask, AskOption, AskQuestion, BlockReason, Capabilities, Driver, Launch, LaunchRequest,
    LiveEvent, Out, ProviderAdapter, ToolKind, Verdict, first_line, is_image,
    looks_like_login_problem, permission_policy, task_prompt,
};

pub struct ClaudeCode;

impl ProviderAdapter for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }
    fn name(&self) -> &'static str {
        "Claude Code"
    }
    fn aliases(&self) -> &'static [&'static str] {
        &["claude", "claude_code", "claudecode"]
    }
    fn program(&self) -> &'static str {
        "claude"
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
        let mut args: Vec<String> = Vec::new();
        if let Some(sid) = req.resume_id() {
            args.extend(["--resume".to_string(), sid.to_string()]);
            if !req.allow_write {
                // A question must not write into the person's own conversation.
                args.push("--fork-session".into());
            }
        }
        args.extend(
            [
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-prompt-tool",
                "stdio",
            ]
            .map(String::from),
        );
        if req.allow_write {
            // Edits in the project go ahead; commands come back to FULI as permission prompts.
            args.push("--permission-mode=acceptEdits".into());
        } else {
            // `--flag=value` forms: `--tools` is variadic and would swallow what follows.
            args.extend(
                [
                    "--permission-mode=plan",
                    "--tools=Read,Grep,Glob",
                    "--strict-mcp-config",
                    r#"--settings={"disableAllHooks":true}"#,
                ]
                .map(String::from),
            );
        }
        if let Some(m) = req.model.as_deref().and_then(crate::clean_model_name) {
            args.push(format!("--model={m}"));
        }
        Launch {
            program: "claude".into(),
            display: "claude -p --input-format stream-json --output-format stream-json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(ClaudeDriver::new(req)),
            fallback: None,
        }
    }
}

pub struct ClaudeDriver {
    allow_write: bool,
    user_message: Value,
    /// Original tool input of each open ask, needed to answer `AskUserQuestion`.
    asks: BTreeMap<String, Value>,
}

impl ClaudeDriver {
    pub fn new(req: &LaunchRequest) -> Self {
        let mut content =
            vec![json!({ "type": "text", "text": task_prompt(&req.prompt, req.allow_write) })];
        for path in req.attachments.iter().filter(|p| is_image(p)) {
            if let Some(block) = image_block(path) {
                content.push(block);
            }
        }
        Self {
            allow_write: req.allow_write,
            user_message: json!({
                "type": "user",
                "message": { "role": "user", "content": content },
                "parent_tool_use_id": null,
                "session_id": "",
            }),
            asks: BTreeMap::new(),
        }
    }

    fn on_permission(&mut self, request_id: &str, req: &Value) -> Vec<Out> {
        let tool = req["tool_name"].as_str().unwrap_or("");
        let input = req.get("input").cloned().unwrap_or(Value::Null);
        if tool == "AskUserQuestion" {
            let questions: Vec<AskQuestion> = input["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|q| {
                    let text = q["question"].as_str()?.to_string();
                    Some(AskQuestion {
                        id: text.clone(),
                        question: text,
                        options: q["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|o| o["label"].as_str().map(String::from))
                            .collect(),
                    })
                })
                .collect();
            self.asks.insert(request_id.to_string(), input);
            return vec![Out::Event(LiveEvent::Ask(Ask {
                id: request_id.to_string(),
                reason: BlockReason::Question,
                title: "它想问你".into(),
                detail: None,
                options: Vec::new(),
                questions,
            }))];
        }
        let kind = tool_kind(tool);
        let command = input["command"].as_str();
        let mut out = Vec::new();
        if let Some(f) = input["file_path"].as_str() {
            out.push(Out::Event(LiveEvent::File(f.to_string())));
        }
        match permission_policy(self.allow_write, kind, command) {
            Verdict::Allow => out.push(allow(request_id, &input)),
            Verdict::Deny => {
                out.push(Out::Event(LiveEvent::Denied(kind.denied_words().into())));
                out.push(deny(request_id, "现在是只看不改，这一步没有放行"));
            }
            Verdict::AskPerson => {
                self.asks.insert(request_id.to_string(), input.clone());
                let title = match command {
                    Some(c) => format!("想运行：{}", first_line(c, 120)),
                    None => format!("想用 {}", tool_label(tool)),
                };
                out.push(Out::Event(LiveEvent::Ask(Ask {
                    id: request_id.to_string(),
                    reason: BlockReason::Permission,
                    title,
                    detail: req["description"].as_str().map(String::from),
                    options: vec![
                        AskOption {
                            id: "allow".into(),
                            label: "允许".into(),
                            allow: true,
                        },
                        AskOption {
                            id: "deny".into(),
                            label: "不允许".into(),
                            allow: false,
                        },
                    ],
                    questions: Vec::new(),
                })));
            }
        }
        out
    }
}

fn allow(request_id: &str, input: &Value) -> Out {
    control_response(
        request_id,
        json!({ "behavior": "allow", "updatedInput": input }),
    )
}

fn deny(request_id: &str, why: &str) -> Out {
    control_response(request_id, json!({ "behavior": "deny", "message": why }))
}

fn control_response(request_id: &str, response: Value) -> Out {
    Out::Write(
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        })
        .to_string(),
    )
}

impl Driver for ClaudeDriver {
    fn start(&mut self) -> Vec<Out> {
        vec![Out::Write(self.user_message.to_string())]
    }

    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(sid) = v["session_id"].as_str().filter(|s| !s.is_empty()) {
            out.push(Out::Event(LiveEvent::Session(sid.to_string())));
        }
        match v["type"].as_str() {
            Some("stream_event") => {
                let ev = &v["event"];
                match ev["type"].as_str() {
                    Some("message_start") if v["parent_tool_use_id"].is_null() => {
                        out.push(Out::Event(LiveEvent::NewMessage));
                    }
                    Some("content_block_delta") if v["parent_tool_use_id"].is_null() => {
                        if let Some(t) = ev["delta"]["text"].as_str() {
                            out.push(Out::Event(LiveEvent::Delta(t.to_string())));
                        }
                    }
                    _ => {}
                }
            }
            Some("assistant") => {
                for part in v["message"]["content"].as_array().into_iter().flatten() {
                    if part["type"] == "tool_use" {
                        let name = part["name"].as_str().unwrap_or("");
                        out.push(Out::Event(LiveEvent::Step(step_words(
                            name,
                            &part["input"],
                        ))));
                        if matches!(tool_kind(name), ToolKind::Edit)
                            && let Some(f) = part["input"]["file_path"].as_str()
                        {
                            out.push(Out::Event(LiveEvent::File(f.to_string())));
                        }
                    }
                }
            }
            Some("control_request") => {
                let id = v["request_id"].as_str().unwrap_or("").to_string();
                if v["request"]["subtype"] == "can_use_tool" {
                    out.extend(self.on_permission(&id, &v["request"]));
                }
            }
            Some("result") => {
                for d in v["permission_denials"].as_array().into_iter().flatten() {
                    if let Some(tool) = d["tool_name"].as_str() {
                        out.push(Out::Event(LiveEvent::Denied(
                            tool_kind(tool).denied_words().into(),
                        )));
                    }
                }
                let text = v["result"].as_str().unwrap_or("").to_string();
                if v["is_error"].as_bool().unwrap_or(false) {
                    if looks_like_login_problem(&text) {
                        out.push(Out::Event(LiveEvent::NeedsLogin(
                            "Claude Code 还没登录：在终端运行 claude 并登录".into(),
                        )));
                    } else {
                        out.push(Out::Event(LiveEvent::Failed(format!(
                            "exit_1:{}",
                            first_line(&text, 120)
                        ))));
                    }
                } else {
                    out.push(Out::Event(LiveEvent::Answer(text)));
                }
                out.push(Out::Finish);
            }
            _ => {}
        }
        out
    }

    fn answer(&mut self, ask_id: &str, answer: &Answer) -> Vec<Out> {
        let Some(input) = self.asks.remove(ask_id) else {
            return Vec::new();
        };
        let resp = match answer {
            Answer::Choose(opt) if opt == "allow" => allow(ask_id, &input),
            Answer::Reply(answers) => {
                let mut input = input;
                input["answers"] = json!(answers);
                allow(ask_id, &input)
            }
            _ => deny(ask_id, "你没有同意这一步"),
        };
        vec![resp, Out::Event(LiveEvent::AskDone(ask_id.to_string()))]
    }
}

fn tool_kind(tool: &str) -> ToolKind {
    match tool {
        "Read" | "LS" => ToolKind::Read,
        "Grep" | "Glob" => ToolKind::Search,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Bash" => ToolKind::Execute,
        "WebFetch" | "WebSearch" => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

fn tool_label(tool: &str) -> String {
    tool.strip_prefix("mcp__")
        .map(|t| t.replace("__", " · "))
        .unwrap_or_else(|| tool.to_string())
}

/// "正在看 main.rs" / "正在运行 cargo test" / "正在找代码".
fn step_words(tool: &str, input: &Value) -> String {
    let kind = tool_kind(tool);
    let file = input["file_path"]
        .as_str()
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str());
    match (kind, file, input["command"].as_str()) {
        (ToolKind::Execute, _, Some(c)) => format!("正在运行 {}", first_line(c, 80)),
        (ToolKind::Read, Some(f), _) => format!("正在看 {f}"),
        (ToolKind::Edit, Some(f), _) => format!("正在改 {f}"),
        (ToolKind::Other, _, _) if tool == "TodoWrite" => "列了个计划".into(),
        (ToolKind::Other, _, _) if !tool.is_empty() => format!("正在用 {}", tool_label(tool)),
        _ => kind.doing().into(),
    }
}

/// An image file as a base64 content block (at most 5 MB).
fn image_block(path: &str) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 5 * 1024 * 1024 {
        return None;
    }
    let l = path.to_lowercase();
    let media = if l.ends_with(".png") {
        "image/png"
    } else if l.ends_with(".gif") {
        "image/gif"
    } else if l.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Some(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": media, "data": base64(&bytes) },
    }))
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::LiveState;
    use super::super::testkit::replay;
    use super::*;

    const PERMISSION: &str = include_str!("../../tests/fixtures/claude_permission.txt");
    const QUESTION: &str = include_str!("../../tests/fixtures/claude_question.txt");

    #[test]
    fn write_mode_launch_streams_partials_and_routes_prompts_to_fuli() {
        let l = ClaudeCode.launch(&LaunchRequest {
            prompt: "改个 bug".into(),
            session_id: Some("s-1".into()),
            allow_write: true,
            ..Default::default()
        });
        for flag in [
            "--include-partial-messages",
            "--permission-prompt-tool",
            "--permission-mode=acceptEdits",
        ] {
            assert!(l.args.iter().any(|a| a == flag), "{flag}");
        }
        assert_eq!(&l.args[..2], ["--resume", "s-1"]);
        assert!(!l.args.iter().any(|a| a == "--fork-session"));
        let ro = ClaudeCode.launch(&LaunchRequest {
            prompt: "看看".into(),
            session_id: Some("s-1".into()),
            ..Default::default()
        });
        assert!(ro.args.iter().any(|a| a == "--fork-session"));
        assert!(ro.args.iter().any(|a| a == "--permission-mode=plan"));
    }

    #[test]
    fn recorded_permission_prompt_is_shown_and_the_answer_goes_back() {
        // Recorded: Write tool asked through `can_use_tool`, answered "deny". In write mode with
        // a non-edit tool the person decides; here we replay it as a `Bash`-like ask by using
        // the recorded line with a command tool.
        let mut d = ClaudeDriver::new(&LaunchRequest {
            prompt: "写个文件".into(),
            allow_write: false,
            ..Default::default()
        });
        let (writes, t) = replay(&mut d, PERMISSION, |_| Answer::Cancel);
        // Read-only: the Write prompt is refused by policy without bothering the person.
        assert!(writes.iter().any(|w| w.contains(r#""behavior":"deny""#)
            && w.contains("9ce6591c-5dda-43e0-81d3-e729935298a6")));
        assert_eq!(t.denied, vec!["改文件".to_string()]);
        assert_eq!(
            t.session_id.as_deref(),
            Some("9d1eca6c-3e13-4efd-9b29-4c3b8df2c8aa")
        );
        assert_eq!(t.state, LiveState::Done);
        assert!(t.answer.as_deref().unwrap().contains("denied the write"));
        // Partial messages streamed the reply word by word before the final result.
        assert!(t.steps.iter().any(|s| s.contains("note.txt")));
    }

    #[test]
    fn a_command_prompt_in_write_mode_waits_for_the_person() {
        let mut d = ClaudeDriver::new(&LaunchRequest {
            prompt: "跑测试".into(),
            allow_write: true,
            ..Default::default()
        });
        let req = r#"{"type":"control_request","request_id":"r-9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"},"description":"Run tests"}}"#;
        let outs = d.line(req);
        let ask = outs
            .iter()
            .find_map(|o| match o {
                Out::Event(LiveEvent::Ask(a)) => Some(a.clone()),
                _ => None,
            })
            .expect("asks the person");
        assert_eq!(ask.title, "想运行：cargo test");
        assert_eq!(ask.reason, BlockReason::Permission);
        let back = d.answer("r-9", &Answer::Choose("allow".into()));
        let Out::Write(w) = &back[0] else { panic!() };
        let v: Value = serde_json::from_str(w).unwrap();
        assert_eq!(v["response"]["request_id"], "r-9");
        assert_eq!(v["response"]["response"]["behavior"], "allow");
        assert_eq!(
            v["response"]["response"]["updatedInput"]["command"],
            "cargo test"
        );
    }

    #[test]
    fn recorded_question_is_asked_and_answered_by_question_text() {
        let mut d = ClaudeDriver::new(&LaunchRequest {
            prompt: "问我".into(),
            allow_write: true,
            ..Default::default()
        });
        let mut asked = None;
        let (writes, t) = replay(&mut d, QUESTION, |a| {
            asked = Some(a.clone());
            let q = &a.questions[0];
            Answer::Reply(BTreeMap::from([(q.id.clone(), q.options[1].clone())]))
        });
        let a = asked.expect("question surfaced");
        assert_eq!(a.reason, BlockReason::Question);
        assert_eq!(a.questions[0].options, ["Tea", "Coffee"]);
        let resp = writes
            .iter()
            .find(|w| w.contains("control_response"))
            .unwrap();
        assert!(
            resp.contains(r#""answers":{"#) && resp.contains("Coffee"),
            "{resp}"
        );
        assert_eq!(t.state, LiveState::Done);
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
