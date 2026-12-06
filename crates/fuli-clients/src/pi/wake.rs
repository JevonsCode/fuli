//! pi through its JSON event stream (`pi -p --mode json`; verified with pi 0.84 on macOS).
//! The first line is the session header (`{"type":"session","id":…}`), then agent / turn /
//! message / tool events. Text streams as `message_update` + `text_delta`; the last assistant
//! `message_end` holds the answer or the provider error. pi has no permission prompts, so
//! read-only is enforced with its tool allowlist (`--tools read,grep,find,ls`).

use serde_json::Value;

use super::INFO;
use crate::live::{
    Driver, Launch, LaunchRequest, LiveEvent, Out, ProviderAdapter, Step, failed, first_line,
};
use crate::policy::{ToolKind, looks_like_login_problem};
use crate::process::clean_model_name;

pub struct PiAdapter;

/// What a look-only pi may use: its reading tools, and FULI's own tools. pi reaches a tool
/// server through `codemode`, a sandbox with no files or network of its own that can only
/// call the tools named here. Naming one server keeps every other server's tools out.
const LOOK_ONLY_TOOLS: &str = "read,grep,find,ls,codemode,mcp__fuli_next__*";

impl ProviderAdapter for PiAdapter {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = vec!["-p".to_string(), "--mode".into(), "json".into()];
        if let Some(sid) = req.resume_id() {
            args.extend(["--session".to_string(), sid.to_string()]);
        }
        if !req.allow_write {
            args.extend(["--tools".to_string(), LOOK_ONLY_TOOLS.into()]);
        }
        if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
            args.extend(["--model".to_string(), m]);
        }
        args.push(req.prompt.clone());
        Launch {
            program: INFO.program.into(),
            display: "pi -p --mode json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(PiDriver::default()),
            login_command: INFO.login_command.map(String::from),
            fallback: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct PiDriver {
    last_text: Option<String>,
    last_error: Option<String>,
}

fn message_text(msg: &Value) -> String {
    msg["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "text")
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

fn tool_step(name: &str, args: &Value, out: &mut Vec<Out>) -> Step {
    let tool = |tool, detail: Option<String>| Step::Tool { tool, detail };
    match name {
        "read" => tool(ToolKind::Read, args["path"].as_str().map(String::from)),
        "grep" | "find" | "ls" => tool(ToolKind::Search, None),
        "edit" | "write" => {
            let path = args["path"].as_str().map(String::from);
            if let Some(p) = &path {
                out.push(Out::Event(LiveEvent::File(p.clone())));
            }
            tool(ToolKind::Edit, path)
        }
        "bash" => tool(
            ToolKind::Execute,
            Some(first_line(args["command"].as_str().unwrap_or(""), 80)),
        ),
        other => Step::NamedTool {
            name: other.to_string(),
        },
    }
}

impl Driver for PiDriver {
    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match v["type"].as_str() {
            Some("session") => {
                if let Some(id) = v["id"].as_str() {
                    out.push(Out::Event(LiveEvent::Session(id.to_string())));
                }
            }
            Some("message_start") if v["message"]["role"] == "assistant" => {
                out.push(Out::Event(LiveEvent::NewMessage));
            }
            Some("message_update") => {
                let ev = &v["assistantMessageEvent"];
                if ev["type"] == "text_delta"
                    && let Some(d) = ev["delta"].as_str()
                {
                    out.push(Out::Event(LiveEvent::Delta(d.to_string())));
                }
            }
            Some("message_end") if v["message"]["role"] == "assistant" => {
                let m = &v["message"];
                if m["stopReason"] == "error" {
                    self.last_error = m["errorMessage"].as_str().map(String::from);
                } else {
                    let t = message_text(m);
                    if !t.trim().is_empty() {
                        self.last_text = Some(t);
                        self.last_error = None;
                    }
                }
            }
            Some("tool_execution_start") => {
                let step = tool_step(v["toolName"].as_str().unwrap_or(""), &v["args"], &mut out);
                out.push(Out::Event(LiveEvent::Step(step)));
            }
            Some("auto_retry_start") => {
                let attempt = v["attempt"].as_u64().unwrap_or(1);
                out.push(Out::Event(LiveEvent::Step(Step::Retrying { attempt })));
            }
            Some("agent_settled") => {
                out.extend(self.settle());
                out.push(Out::Finish);
            }
            _ => {}
        }
        out
    }

    fn uses_stdin(&self) -> bool {
        false
    }
}

impl PiDriver {
    fn settle(&mut self) -> Vec<Out> {
        let event = match (self.last_text.take(), self.last_error.take()) {
            (_, Some(err)) if looks_like_login_problem(&err) => LiveEvent::NeedsLogin {
                command: INFO.login_command.map(String::from),
            },
            (_, Some(err)) => failed(&err),
            (Some(t), None) => LiveEvent::Answer(t),
            (None, None) => return Vec::new(),
        };
        vec![Out::Event(event)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::testkit::{has_tool_step, replay};
    use crate::live::{Answer, LiveState};

    const ERROR_FIX: &str = include_str!("../../tests/fixtures/pi_json_error.txt");

    fn as_transcript(raw: &str) -> String {
        raw.lines().map(|l| format!("<< {l}\n")).collect()
    }

    #[test]
    fn recorded_provider_outage_retries_then_settles_as_an_error() {
        let mut d = PiDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(ERROR_FIX), |_| {
            panic!("pi never asks")
        });
        assert_eq!(t.state, LiveState::Error);
        assert_eq!(
            t.session_id.as_deref(),
            Some("01a22570-3cda-7d5f-b4e8-21c214151c91")
        );
        assert!(t.error.as_deref().unwrap().contains("502"));
        assert!(t.steps.iter().any(|s| matches!(s, Step::Retrying { .. })));
    }

    #[test]
    fn streamed_text_and_final_message_become_the_answer() {
        let lines = [
            r#"{"type":"session","id":"p-1"}"#,
            r#"{"type":"message_start","message":{"role":"assistant","content":[]}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"he"}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"llo"}}"#,
            r#"{"type":"tool_execution_start","toolName":"bash","args":{"command":"ls"}}"#,
            r#"{"type":"tool_execution_start","toolName":"write","args":{"path":"a.txt"}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hello"}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let mut d = PiDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&lines.join("\n")), |_| {
            Answer::Cancel
        });
        assert_eq!(
            (t.state, t.answer.as_deref()),
            (LiveState::Done, Some("hello"))
        );
        assert!(has_tool_step(&t, ToolKind::Execute, "ls"));
        assert!(has_tool_step(&t, ToolKind::Edit, "a.txt"));
        assert_eq!(t.files, ["a.txt"]);
    }

    #[test]
    fn a_login_error_asks_to_log_in_with_pi() {
        let lines = [
            r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"401 Unauthorized: invalid api key"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let mut d = PiDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&lines.join("\n")), |_| {
            Answer::Cancel
        });
        assert_eq!(t.state, LiveState::Blocked);
        assert_eq!(t.login_command.as_deref(), Some("pi"));
    }

    #[test]
    fn read_only_limits_pi_to_looking_tools() {
        let l = PiAdapter.launch(&LaunchRequest {
            prompt: "q".into(),
            session_id: Some("p-1".into()),
            ..Default::default()
        });
        let at = l.args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(
            l.args[at + 1],
            "read,grep,find,ls,codemode,mcp__fuli_next__*"
        );
        assert!(l.args.windows(2).any(|w| w == ["--session", "p-1"]));
        assert_eq!(l.args.last().unwrap(), "q");
        let w = PiAdapter.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        assert!(!w.args.iter().any(|a| a == "--tools"));
    }
}
