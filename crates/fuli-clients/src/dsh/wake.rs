//! DSH through its headless profile (`dsh --profile headless --json`; recorded from
//! `@deepseek-ai/dsh` 0.2.2-rc.5 on Windows). The first line is `session` with the session
//! id, then `status` lines around each step, `text` with what it says, `tool_call` /
//! `tool_result` pairs, and a last `final` with the whole answer and why the turn ended.
//!
//! Nobody can be asked in a headless run, so what DSH may do is its permission preset:
//! `read-only` for a bot that may only look, `workspace-write` otherwise. The preset that
//! switches the sandbox off is never used.

use serde_json::Value;

use super::INFO;
use crate::live::{
    Driver, Launch, LaunchRequest, LiveEvent, Out, ProviderAdapter, Step, failed, first_line,
};
use crate::policy::{ToolKind, looks_like_login_problem};

pub struct DshAdapter;

impl ProviderAdapter for DshAdapter {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let mut args = vec![
            "--profile".to_string(),
            "headless".into(),
            "--json".into(),
            "--permission-mode".into(),
            if req.allow_write {
                "workspace-write"
            } else {
                "read-only"
            }
            .into(),
        ];
        if let Some(id) = req.resume_id() {
            args.extend(["--session-id".to_string(), id.to_string()]);
        }
        // After `--`, so a message that starts with a dash is still the task.
        args.extend(["--".to_string(), req.prompt.clone()]);
        Launch {
            program: INFO.program.into(),
            display: "dsh --profile headless --json".into(),
            args,
            env: Vec::new(),
            driver: Box::new(DshDriver::default()),
            login_command: INFO.login_command.map(String::from),
            fallback: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct DshDriver {
    /// A step started and has not spoken yet: its first text starts a new message.
    new_step: bool,
}

fn tool_step(name: &str, input: &Value, out: &mut Vec<Out>) -> Step {
    let path = || {
        input["file_path"]
            .as_str()
            .or(input["path"].as_str())
            .map(String::from)
    };
    let tool = |tool, detail: Option<String>| Step::Tool { tool, detail };
    match name {
        "read" => tool(ToolKind::Read, path()),
        "grep" | "glob" | "ls" | "find" => tool(ToolKind::Search, None),
        "edit" | "write" | "apply_patch" => {
            let path = path();
            if let Some(p) = &path {
                out.push(Out::Event(LiveEvent::File(p.clone())));
            }
            tool(ToolKind::Edit, path)
        }
        "bash" | "pwsh" => tool(
            ToolKind::Execute,
            input["command"].as_str().map(|c| first_line(c, 80)),
        ),
        other => Step::NamedTool {
            name: other.to_string(),
        },
    }
}

impl Driver for DshDriver {
    fn line(&mut self, line: &str) -> Vec<Out> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match v["type"].as_str() {
            Some("session") => {
                if let Some(id) = v["sessionId"].as_str() {
                    out.push(Out::Event(LiveEvent::Session(id.to_string())));
                }
            }
            Some("status") if v["phase"] == "step_start" => self.new_step = true,
            Some("text") => {
                let Some(text) = v["text"].as_str().filter(|t| !t.is_empty()) else {
                    return out;
                };
                if std::mem::take(&mut self.new_step) {
                    out.push(Out::Event(LiveEvent::NewMessage));
                }
                out.push(Out::Event(LiveEvent::Delta(text.to_string())));
            }
            Some("tool_call") => {
                let step = tool_step(v["tool"].as_str().unwrap_or(""), &v["input"], &mut out);
                out.push(Out::Event(LiveEvent::Step(step)));
            }
            Some("final") => {
                let said = v["text"].as_str().unwrap_or("").trim();
                let kind = v["reason"]["kind"].as_str().unwrap_or("ended");
                let event = if kind == "completed" && !said.is_empty() {
                    LiveEvent::Answer(said.to_string())
                } else {
                    let why = v["reason"]["message"].as_str().unwrap_or(said);
                    let problem = if why.trim().is_empty() {
                        kind.to_string()
                    } else {
                        format!("{kind}: {}", why.trim())
                    };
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

    /// The lines of a real run, with the folder and ids shortened.
    const RUN: [&str; 10] = [
        r#"{"type":"session","sessionId":"session-1","cwd":"C:\\work"}"#,
        r#"{"type":"status","phase":"turn_start","turn":1}"#,
        r#"{"type":"status","phase":"step_start","turn":1,"step":1}"#,
        r#"{"type":"text","text":""}"#,
        r#"{"type":"tool_call","callId":"t-1","tool":"read","input":{"file_path":"note.txt"}}"#,
        r#"{"type":"tool_result","callId":"t-1","status":"completed","result":"1: hello"}"#,
        r#"{"type":"status","phase":"step_start","turn":1,"step":2}"#,
        r#"{"type":"text","text":"hello"}"#,
        r#"{"type":"status","phase":"turn_end","turn":1,"reason":{"kind":"completed"}}"#,
        r#"{"type":"final","sessionId":"session-1","reason":{"kind":"completed"},"text":"hello"}"#,
    ];

    #[test]
    fn a_recorded_run_gives_its_session_steps_and_answer() {
        let mut d = DshDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&RUN), |_| panic!("dsh never asks"));
        assert_eq!(
            (t.state, t.answer.as_deref()),
            (LiveState::Done, Some("hello"))
        );
        assert_eq!(t.session_id.as_deref(), Some("session-1"));
        assert!(has_tool_step(&t, ToolKind::Read, "note.txt"));
    }

    #[test]
    fn a_turn_that_did_not_complete_is_a_failure_in_its_own_words() {
        let lines = [
            r#"{"type":"session","sessionId":"session-2"}"#,
            r#"{"type":"final","sessionId":"session-2","reason":{"kind":"error","message":"model request failed"},"text":""}"#,
        ];
        let mut d = DshDriver::default();
        let (_, t) = replay(&mut d, &as_transcript(&lines), |_| Answer::Cancel);
        assert_eq!(t.state, LiveState::Error);
        assert!(t.error.as_deref().unwrap().contains("model request failed"));
    }

    #[test]
    fn read_only_is_the_read_only_preset_and_a_session_is_continued_by_its_id() {
        let l = DshAdapter.launch(&LaunchRequest {
            prompt: "-q\nline two".into(),
            session_id: Some("session-1".into()),
            ..Default::default()
        });
        assert!(
            l.args
                .windows(2)
                .any(|w| w == ["--permission-mode", "read-only"])
        );
        assert!(
            l.args
                .windows(2)
                .any(|w| w == ["--session-id", "session-1"])
        );
        assert_eq!(&l.args[l.args.len() - 2..], ["--", "-q\nline two"]);
        let w = DshAdapter.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            ..Default::default()
        });
        assert!(
            w.args
                .windows(2)
                .any(|w| w == ["--permission-mode", "workspace-write"])
        );
        assert!(
            !w.args
                .iter()
                .any(|a| a == "danger-full-access" || a == "--session-id")
        );
    }
}
