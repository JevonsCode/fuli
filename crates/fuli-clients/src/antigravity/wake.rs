//! Antigravity through its event stream (`agy -p --output-format stream-json`; recorded from
//! agy 1.5.25 on Windows). The first line is `init` with the conversation id, then one
//! `step_update` per step (`agent_response` steps carry `text_delta`, `tool` steps carry
//! `tool_name` and its parameters) and a last `result` with the whole answer.
//!
//! agy has no permission asks in print mode: what it may not do is refused by itself and
//! listed in the result's `denied_actions`. Read-only is its plan mode, which was seen to
//! refuse both a file write and a command; with write access it runs in `accept-edits`.
//! FULI's own tools need the allow rule `mcp(fuli-next/*)` in agy's settings; without it they
//! are refused like any other.

use serde_json::Value;

use super::INFO;
use crate::live::{
    Driver, Launch, LaunchRequest, LiveEvent, Out, ProviderAdapter, Step, failed, first_line,
};
use crate::policy::{ToolKind, looks_like_login_problem};
use crate::process::clean_model_name;

pub struct AgyAdapter;

impl ProviderAdapter for AgyAdapter {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = Vec::new();
        if let Some(id) = req.resume_id() {
            args.extend(["--conversation".to_string(), id.to_string()]);
        }
        args.extend([
            "--output-format".to_string(),
            "stream-json".into(),
            "--mode".into(),
            if req.allow_write {
                "accept-edits"
            } else {
                "plan"
            }
            .into(),
        ]);
        if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
            args.extend(["--model".to_string(), m]);
        }
        args.extend(["-p".to_string(), req.prompt.clone()]);
        Launch {
            program: INFO.program.into(),
            display: "agy -p --output-format stream-json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(AgyDriver::default()),
            login_command: INFO.login_command.map(String::from),
            fallback: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct AgyDriver {
    /// The step whose text is streaming, so a new step starts a new message.
    speaking_step: Option<u64>,
}

fn tool_step(name: &str, params: &Value, out: &mut Vec<Out>) -> Step {
    let path = || params["Path"].as_str().map(String::from);
    let tool = |tool, detail: Option<String>| Step::Tool { tool, detail };
    match name {
        "read_file" | "view_file" => tool(ToolKind::Read, path()),
        "list_dir" | "find_by_name" | "grep_search" => tool(ToolKind::Search, None),
        "write_file" | "edit_file" | "replace_file_content" => {
            let path = path();
            if let Some(p) = &path {
                out.push(Out::Event(LiveEvent::File(p.clone())));
            }
            tool(ToolKind::Edit, path)
        }
        "run_command" => tool(
            ToolKind::Execute,
            params["CommandLine"]
                .as_str()
                .or(params["Command"].as_str())
                .map(|c| first_line(c, 80)),
        ),
        other => Step::NamedTool {
            name: other.to_string(),
        },
    }
}

/// What a finished run says when it did not succeed, in the client's own words.
fn failure_of(result: &Value) -> String {
    let said = result["response"].as_str().unwrap_or("").trim();
    if !said.is_empty() {
        return said.to_string();
    }
    let denied: Vec<&str> = result["denied_actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["display_name"].as_str())
        .collect();
    if denied.is_empty() {
        result["status"].as_str().unwrap_or("failed").to_string()
    } else {
        format!("it was not allowed to use {}", denied.join(", "))
    }
}

impl Driver for AgyDriver {
    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match v["event"].as_str() {
            Some("init") => {
                if let Some(id) = v["conversation_id"].as_str() {
                    out.push(Out::Event(LiveEvent::Session(id.to_string())));
                }
            }
            Some("step_update") => {
                let step = &v["step_update"];
                match step["step_type"].as_str() {
                    Some("agent_response") => {
                        let Some(delta) = step["text_delta"].as_str() else {
                            return out;
                        };
                        let index = step["step_index"].as_u64();
                        if self.speaking_step != index {
                            self.speaking_step = index;
                            out.push(Out::Event(LiveEvent::NewMessage));
                        }
                        out.push(Out::Event(LiveEvent::Delta(delta.to_string())));
                    }
                    Some("tool") if step["state"] == "ACTIVE" => {
                        let name = step["tool_name"].as_str().unwrap_or("");
                        let kind = tool_step(name, &step["tool_info"]["parameters"], &mut out);
                        out.push(Out::Event(LiveEvent::Step(kind)));
                    }
                    _ => {}
                }
            }
            Some("result") => {
                let result = &v["result"];
                let answer = result["response"].as_str().unwrap_or("").trim();
                let event = if result["status"] == "SUCCESS" && !answer.is_empty() {
                    LiveEvent::Answer(answer.to_string())
                } else {
                    let problem = failure_of(result);
                    if looks_like_login_problem(&problem) {
                        LiveEvent::NeedsLogin {
                            command: INFO.login_command.map(String::from),
                        }
                    } else {
                        failed(&problem)
                    }
                };
                out.push(Out::Event(event));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::testkit::{has_tool_step, replay};
    use crate::live::{Answer, LiveState};

    fn as_transcript(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("<< {l}\n")).collect()
    }

    /// The lines of a real run, with the folder shortened.
    const RUN: [&str; 6] = [
        r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"C:\\work","tools":["read_file"]}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"C:\\work\\note.txt"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"hello"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":7.1}}"#,
        r#"{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"hello\n","num_turns":1}}"#,
    ];

    #[test]
    fn a_recorded_run_gives_its_conversation_steps_and_answer() {
        let mut d = AgyDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&RUN), |_| panic!("agy never asks"));
        assert_eq!(
            (t.state, t.answer.as_deref()),
            (LiveState::Done, Some("hello"))
        );
        assert_eq!(t.session_id.as_deref(), Some("c-1"));
        assert!(has_tool_step(&t, ToolKind::Read, "note.txt"));
    }

    #[test]
    fn a_run_that_was_refused_everything_says_what_it_could_not_use() {
        let lines = [
            r#"{"event":"init","conversation_id":"c-2","init":{}}"#,
            r#"{"event":"result","result":{"conversation_id":"c-2","status":"SUCCESS","response":"","denied_actions":[{"action":"command","display_name":"Bash"}]}}"#,
        ];
        let mut d = AgyDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&lines), |_| Answer::Cancel);
        assert_eq!(t.state, LiveState::Error);
        assert!(
            t.error
                .as_deref()
                .unwrap()
                .contains("not allowed to use Bash")
        );
    }

    #[test]
    fn read_only_is_plan_mode_and_a_conversation_is_continued_by_its_id() {
        let l = AgyAdapter.launch(&LaunchRequest {
            prompt: "q\nline two".into(),
            session_id: Some("c-1".into()),
            ..Default::default()
        });
        assert_eq!(&l.args[..2], ["--conversation", "c-1"]);
        assert!(l.args.windows(2).any(|w| w == ["--mode", "plan"]));
        assert_eq!(&l.args[l.args.len() - 2..], ["-p", "q\nline two"]);
        let w = AgyAdapter.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        assert!(w.args.windows(2).any(|w| w == ["--mode", "accept-edits"]));
        assert!(!w.args.iter().any(|a| a == "--conversation"));
    }
}
