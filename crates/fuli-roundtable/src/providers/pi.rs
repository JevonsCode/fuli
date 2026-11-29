//! pi through its JSON event stream (`pi -p --mode json`; verified with pi 0.84 on macOS).
//! The first line is the session header (`{"type":"session","id":…}`), then agent / turn /
//! message / tool events. Text streams as `message_update` + `text_delta`; the last assistant
//! `message_end` holds the answer or the provider error. pi has no permission prompts, so
//! read-only is enforced with its tool allowlist (`--tools read,grep,find,ls`).

use serde_json::Value;

use super::{
    Capabilities, Driver, Launch, LaunchRequest, LiveEvent, Out, ProviderAdapter, first_line,
    looks_like_login_problem, task_prompt,
};

pub struct Pi;

impl ProviderAdapter for Pi {
    fn id(&self) -> &'static str {
        "pi"
    }
    fn name(&self) -> &'static str {
        "pi"
    }
    fn aliases(&self) -> &'static [&'static str] {
        &["pi-coding-agent"]
    }
    fn program(&self) -> &'static str {
        "pi"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            streaming: true,
            resume: true,
            read_only: true,
            approvals: false,
            images: false,
            questions: false,
        }
    }

    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = vec!["-p".to_string(), "--mode".into(), "json".into()];
        if let Some(sid) = req.resume_id() {
            args.extend(["--session".to_string(), sid.to_string()]);
        }
        if !req.allow_write {
            args.extend(["--tools".to_string(), "read,grep,find,ls".into()]);
        }
        if let Some(m) = req.model.as_deref().and_then(crate::clean_model_name) {
            args.extend(["--model".to_string(), m]);
        }
        args.push(task_prompt(&req.prompt, req.allow_write));
        Launch {
            program: "pi".into(),
            display: "pi -p --mode json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(PiDriver::default()),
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
                let name = v["toolName"].as_str().unwrap_or("");
                let step = match name {
                    "read" => "正在看文件".to_string(),
                    "grep" | "find" | "ls" => "正在找代码".to_string(),
                    "edit" | "write" => {
                        if let Some(p) = v["args"]["path"].as_str() {
                            out.push(Out::Event(LiveEvent::File(p.to_string())));
                        }
                        "正在改文件".to_string()
                    }
                    "bash" => format!(
                        "正在运行 {}",
                        first_line(v["args"]["command"].as_str().unwrap_or(""), 80)
                    ),
                    other => format!("正在用 {other}"),
                };
                out.push(Out::Event(LiveEvent::Step(step)));
            }
            Some("auto_retry_start") => {
                let n = v["attempt"].as_u64().unwrap_or(1);
                out.push(Out::Event(LiveEvent::Step(format!(
                    "出错了，正在重试（第 {n} 次）"
                ))));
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
        match (self.last_text.take(), self.last_error.take()) {
            (_, Some(err)) if looks_like_login_problem(&err) => vec![Out::Event(
                LiveEvent::NeedsLogin("pi 还没登录：在终端运行 pi 并登录".into()),
            )],
            (_, Some(err)) => vec![Out::Event(LiveEvent::Failed(format!(
                "exit_1:{}",
                first_line(&err, 120)
            )))],
            (Some(t), None) => vec![Out::Event(LiveEvent::Answer(t))],
            (None, None) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::LiveState;
    use super::super::testkit::replay;
    use super::*;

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
        assert!(t.steps.iter().any(|s| s.contains("重试")));
    }

    #[test]
    fn streamed_text_and_final_message_become_the_answer() {
        let lines = [
            r#"{"type":"session","id":"p-1"}"#,
            r#"{"type":"message_start","message":{"role":"assistant","content":[]}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"你"}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"好"}}"#,
            r#"{"type":"tool_execution_start","toolName":"bash","args":{"command":"ls"}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"你好"}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let mut d = PiDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&lines.join("\n")), |_| {
            Answer::Cancel
        });
        assert_eq!(
            (t.state, t.answer.as_deref()),
            (LiveState::Done, Some("你好"))
        );
        assert!(t.steps.contains(&"正在运行 ls".to_string()));
    }

    #[test]
    fn read_only_limits_pi_to_looking_tools() {
        let l = Pi.launch(&LaunchRequest {
            prompt: "q".into(),
            session_id: Some("p-1".into()),
            ..Default::default()
        });
        let at = l.args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(l.args[at + 1], "read,grep,find,ls");
        assert!(l.args.windows(2).any(|w| w == ["--session", "p-1"]));
        assert!(l.args.last().unwrap().contains('q'));
        let w = Pi.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        assert!(!w.args.iter().any(|a| a == "--tools"));
    }

    use super::super::Answer;
}
