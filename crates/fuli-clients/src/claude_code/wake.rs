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

use super::{ClaudeCode, INFO};
use crate::image::read_image;
use crate::live::{
    Answer, Ask, AskOption, AskQuestion, AskSubject, BlockReason, Driver, Launch, LaunchRequest,
    LiveEvent, OptionKind, Out, ProviderAdapter, Step, failed, first_line,
};
use crate::policy::{ToolKind, Verdict, looks_like_login_problem, permission_policy};
use crate::process::{clean_model_name, home_dir};

/// Sent to the model when FULI refuses a step in a read-only run.
const DENY_READ_ONLY: &str = "This run is read-only; the step was not allowed.";
/// Sent to the model when the person did not approve a step.
const DENY_BY_PERSON: &str = "The person did not approve this step.";

impl ProviderAdapter for ClaudeCode {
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
            // The person's other tool servers stay out of a read-only run. FULI's own is
            // kept: it is how a woken bot reads its inbox and answers, and FULI checks
            // the bot's rights inside each call.
            let home = req.config_home.clone().unwrap_or_else(home_dir);
            if let Some(config) = super::setup::fuli_server_config(&home) {
                args.push(format!("--mcp-config={config}"));
            }
        }
        if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
            args.push(format!("--model={m}"));
        }
        Launch {
            program: INFO.program.into(),
            display: "claude -p --input-format stream-json --output-format stream-json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(ClaudeDriver::new(req)),
            login_command: INFO.login_command.map(String::from),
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
        let mut content = vec![json!({ "type": "text", "text": req.prompt })];
        for path in req.images() {
            if let Some((media, data)) = read_image(path) {
                content.push(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": media, "data": data },
                }));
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
                subject: AskSubject::Question,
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
                out.push(Out::Event(LiveEvent::Denied(kind.refused())));
                out.push(deny(request_id, DENY_READ_ONLY));
            }
            Verdict::AskPerson => {
                self.asks.insert(request_id.to_string(), input.clone());
                let subject = match command {
                    Some(c) => AskSubject::RunCommand {
                        command: first_line(c, 120),
                    },
                    None => AskSubject::UseTool {
                        name: tool_label(tool),
                    },
                };
                out.push(Out::Event(LiveEvent::Ask(Ask {
                    id: request_id.to_string(),
                    reason: BlockReason::Permission,
                    subject,
                    detail: req["description"].as_str().map(String::from),
                    options: vec![
                        AskOption {
                            id: "allow".into(),
                            kind: OptionKind::AllowOnce,
                            name: "allow".into(),
                            allow: true,
                        },
                        AskOption {
                            id: "deny".into(),
                            kind: OptionKind::RejectOnce,
                            name: "deny".into(),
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
                        out.push(Out::Event(LiveEvent::Step(step_of(name, &part["input"]))));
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
                        out.push(Out::Event(LiveEvent::Denied(tool_kind(tool).refused())));
                    }
                }
                let text = v["result"].as_str().unwrap_or("").to_string();
                if v["is_error"].as_bool().unwrap_or(false) {
                    out.push(Out::Event(if looks_like_login_problem(&text) {
                        LiveEvent::NeedsLogin {
                            command: INFO.login_command.map(String::from),
                        }
                    } else {
                        failed(&text)
                    }));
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
            _ => deny(ask_id, DENY_BY_PERSON),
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

/// `mcp__server__tool` → `server · tool`.
fn tool_label(tool: &str) -> String {
    tool.strip_prefix("mcp__")
        .map(|t| t.replace("__", " · "))
        .unwrap_or_else(|| tool.to_string())
}

fn step_of(tool: &str, input: &Value) -> Step {
    let kind = tool_kind(tool);
    let file = input["file_path"]
        .as_str()
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str());
    match (kind, file, input["command"].as_str()) {
        (ToolKind::Execute, _, Some(c)) => Step::Tool {
            tool: kind,
            detail: Some(first_line(c, 80)),
        },
        (ToolKind::Read | ToolKind::Edit, Some(f), _) => Step::Tool {
            tool: kind,
            detail: Some(f.to_string()),
        },
        (ToolKind::Other, _, _) if tool == "TodoWrite" => Step::Planned,
        (ToolKind::Other, _, _) if !tool.is_empty() => Step::NamedTool {
            name: tool_label(tool),
        },
        _ => Step::Tool {
            tool: kind,
            detail: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::LiveState;
    use crate::live::testkit::{has_tool_step, replay};
    use crate::policy::Refused;

    const PERMISSION: &str = include_str!("../../tests/fixtures/claude_permission.txt");
    const QUESTION: &str = include_str!("../../tests/fixtures/claude_question.txt");

    #[test]
    fn write_mode_launch_streams_partials_and_routes_prompts_to_fuli() {
        let l = ClaudeCode.launch(&LaunchRequest {
            prompt: "fix a bug".into(),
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
        let home = crate::testutil::TempDir::new("claude-wake");
        let ro = ClaudeCode.launch(&LaunchRequest {
            prompt: "look".into(),
            session_id: Some("s-1".into()),
            model: Some("--evil".into()),
            config_home: Some(home.path().to_path_buf()),
            ..Default::default()
        });
        assert!(ro.args.iter().any(|a| a == "--fork-session"));
        assert!(ro.args.iter().any(|a| a == "--permission-mode=plan"));
        assert!(!ro.args.iter().any(|a| a.contains("evil")));
        assert_eq!(ro.login_command.as_deref(), Some("claude"));
        assert!(
            !ro.args.iter().any(|a| a.starts_with("--mcp-config")),
            "nothing to hand over while FULI is not installed in Claude Code"
        );
    }

    #[test]
    fn a_read_only_run_keeps_fulis_own_tool_server_and_no_other() {
        use crate::setup_plan::MCP_SERVER_KEY;
        let home = crate::testutil::TempDir::new("claude-wake-mcp");
        let fuli = json!({ "type": "stdio", "command": "/opt/fuli", "args": ["mcp"] });
        std::fs::write(
            super::super::setup::user_config_path(home.path()),
            json!({ "mcpServers": {
                MCP_SERVER_KEY: fuli.clone(),
                "someone-elses": { "type": "stdio", "command": "/opt/other", "args": [] },
            } })
            .to_string(),
        )
        .unwrap();
        let launch = |allow_write| {
            ClaudeCode.launch(&LaunchRequest {
                prompt: "read your inbox".into(),
                allow_write,
                config_home: Some(home.path().to_path_buf()),
                ..Default::default()
            })
        };
        let ro = launch(false);
        assert!(ro.args.iter().any(|a| a == "--strict-mcp-config"));
        let handed = ro
            .args
            .iter()
            .find_map(|a| a.strip_prefix("--mcp-config="))
            .expect("FULI's server is handed to the read-only run");
        let handed: Value = serde_json::from_str(handed).unwrap();
        assert_eq!(handed, json!({ "mcpServers": { MCP_SERVER_KEY: fuli } }));
        // A run that may write loads the person's own configuration as it is.
        assert!(
            !launch(true)
                .args
                .iter()
                .any(|a| a.starts_with("--mcp-config"))
        );
    }

    #[test]
    fn recorded_permission_prompt_is_refused_by_policy_in_read_only() {
        let mut d = ClaudeDriver::new(&LaunchRequest {
            prompt: "write a file".into(),
            allow_write: false,
            ..Default::default()
        });
        let (writes, t) = replay(&mut d, PERMISSION, |_| Answer::Cancel);
        assert!(writes.iter().any(|w| w.contains(r#""behavior":"deny""#)
            && w.contains("9ce6591c-5dda-43e0-81d3-e729935298a6")));
        assert_eq!(t.denied, vec![Refused::EditFiles]);
        assert_eq!(
            t.session_id.as_deref(),
            Some("9d1eca6c-3e13-4efd-9b29-4c3b8df2c8aa")
        );
        assert_eq!(t.state, LiveState::Done);
        assert!(t.answer.as_deref().unwrap().contains("denied the write"));
        assert!(has_tool_step(&t, ToolKind::Edit, "note.txt"));
    }

    #[test]
    fn a_command_prompt_in_write_mode_waits_for_the_person() {
        let mut d = ClaudeDriver::new(&LaunchRequest {
            prompt: "run tests".into(),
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
        assert_eq!(
            ask.subject,
            AskSubject::RunCommand {
                command: "cargo test".into()
            }
        );
        assert_eq!(ask.reason, BlockReason::Permission);
        assert_eq!(ask.detail.as_deref(), Some("Run tests"));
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
            prompt: "ask me".into(),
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
        assert_eq!(a.subject, AskSubject::Question);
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
    fn a_login_error_result_blocks_on_login() {
        let mut d = ClaudeDriver::new(&LaunchRequest::default());
        let outs = d.line(
            r#"{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}"#,
        );
        assert!(outs.contains(&Out::Event(LiveEvent::NeedsLogin {
            command: Some("claude".into())
        })));
        assert_eq!(
            step_of("mcp__fuli__recall", &Value::Null),
            Step::NamedTool {
                name: "fuli · recall".into()
            }
        );
    }
}
