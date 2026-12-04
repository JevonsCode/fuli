//! Run a dispatched task in the target client's CLI right away and follow it as it works.
//!
//! The concierge starts the client headless in the project's folder and reads its output line by
//! line, so the reply card can show what it is doing while it runs. Claude Code and Codex print
//! machine-readable events (`--output-format=stream-json --verbose`, `--json`); the others print
//! plain text, shown as it arrives. The process is a child of the caller: nothing it produces is
//! kept beyond a bounded tail, so the background service stays small.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use fuli_adapters::resolve_cli_binary;
use serde_json::Value;

use crate::{NativeWakeCommand, NativeWakeExecution, PendingNativeWake, build_os_command};

/// Longest answer / live text kept in memory (characters).
const MAX_TEXT_CHARS: usize = 16_000;

/// How a client's output is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveFormat {
    /// Plain text: everything printed is the answer.
    Text,
    /// Claude Code `--output-format=stream-json --verbose`.
    ClaudeStream,
    /// Codex `exec --json` (JSONL events).
    CodexJson,
}

/// Switch a wake command to the client's streaming output where it has one.
pub fn for_live_progress(mut cmd: NativeWakeCommand) -> (NativeWakeCommand, LiveFormat) {
    let prompt_at = cmd.args.len().saturating_sub(1);
    match cmd.program.as_str() {
        "claude" => {
            cmd.args.retain(|a| !a.starts_with("--output-format"));
            let at = cmd.args.len().saturating_sub(1);
            cmd.args.insert(at, "--verbose".to_string());
            cmd.args
                .insert(at, "--output-format=stream-json".to_string());
            cmd.json_output = false;
            (cmd, LiveFormat::ClaudeStream)
        }
        "codex" => {
            cmd.args.insert(prompt_at, "--json".to_string());
            (cmd, LiveFormat::CodexJson)
        }
        _ => (cmd, LiveFormat::Text),
    }
}

/// What one output line tells us.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LineInfo {
    /// Something readable to show while it works ("正在运行 cargo test" / a reply paragraph).
    pub live: Option<String>,
    /// Text that belongs to the final answer.
    pub answer: Option<String>,
    /// The client's own conversation id, once it tells us.
    pub session_id: Option<String>,
    /// Actions it was stopped from doing (plain words), e.g. "改文件".
    pub blocked: Vec<String>,
}

/// Read one line of output in the given format.
pub fn parse_live_line(format: LiveFormat, line: &str) -> LineInfo {
    let line = line.trim_end();
    if line.trim().is_empty() {
        return LineInfo::default();
    }
    match format {
        LiveFormat::Text => LineInfo {
            live: Some(line.to_string()),
            answer: Some(line.to_string()),
            session_id: None,
            blocked: Vec::new(),
        },
        LiveFormat::ClaudeStream => parse_claude_line(line),
        LiveFormat::CodexJson => parse_codex_line(line),
    }
}

fn parse_claude_line(line: &str) -> LineInfo {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return LineInfo::default();
    };
    let sid = v
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    match v.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            let mut text = Vec::new();
            let mut tool = None;
            for part in v["message"]["content"].as_array().into_iter().flatten() {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            text.push(t.to_string());
                        }
                    }
                    Some("tool_use") => {
                        tool = part.get("name").and_then(Value::as_str).map(tool_words);
                    }
                    _ => {}
                }
            }
            let joined = text.join("\n");
            LineInfo {
                live: if joined.trim().is_empty() {
                    tool
                } else {
                    Some(joined.clone())
                },
                answer: None,
                session_id: sid,
                blocked: Vec::new(),
            }
        }
        Some("result") => {
            let mut blocked: Vec<String> = Vec::new();
            for d in v["permission_denials"].as_array().into_iter().flatten() {
                if let Some(tool) = d.get("tool_name").and_then(Value::as_str) {
                    let words = tool_words(tool).trim_start_matches("正在").to_string();
                    if !blocked.contains(&words) {
                        blocked.push(words);
                    }
                }
            }
            LineInfo {
                live: None,
                answer: v
                    .get("result")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                session_id: sid,
                blocked,
            }
        }
        _ => LineInfo {
            session_id: sid,
            ..Default::default()
        },
    }
}

fn parse_codex_line(line: &str) -> LineInfo {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return LineInfo::default();
    };
    match v.get("type").and_then(Value::as_str) {
        Some("thread.started") => LineInfo {
            session_id: v
                .get("thread_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            ..Default::default()
        },
        Some("item.started") | Some("item.completed") => {
            let item = &v["item"];
            let done = v["type"] == "item.completed";
            match item.get("type").and_then(Value::as_str) {
                Some("agent_message") if done => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    LineInfo {
                        live: text.clone(),
                        answer: text,
                        session_id: None,
                        blocked: Vec::new(),
                    }
                }
                Some("command_execution") => LineInfo {
                    live: item
                        .get("command")
                        .and_then(Value::as_str)
                        .map(|c| format!("正在运行 {}", c.chars().take(80).collect::<String>())),
                    ..Default::default()
                },
                Some("file_change") => LineInfo {
                    live: Some("正在改文件".to_string()),
                    ..Default::default()
                },
                Some("reasoning") => LineInfo {
                    live: Some("正在想".to_string()),
                    ..Default::default()
                },
                _ => LineInfo::default(),
            }
        }
        _ => LineInfo::default(),
    }
}

fn tool_words(tool: &str) -> String {
    match tool {
        "Read" => "正在看文件".to_string(),
        "Grep" | "Glob" => "正在找代码".to_string(),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "正在改文件".to_string(),
        "Bash" => "正在运行命令".to_string(),
        "WebFetch" | "WebSearch" => "正在查资料".to_string(),
        _ => "正在干活".to_string(),
    }
}

/// Add the person's attachments the way each CLI takes them. Every client also gets the paths
/// in the prompt (prepended by the concierge); Codex additionally attaches images with
/// `--image=<file>` and OpenCode attaches files with `--file=<file>` (verified in `--help`).
pub fn attach_files(mut cmd: NativeWakeCommand, attachments: &[String]) -> NativeWakeCommand {
    let is_image = |p: &str| {
        let l = p.to_lowercase();
        [".png", ".jpg", ".jpeg", ".gif", ".webp"]
            .iter()
            .any(|e| l.ends_with(e))
    };
    let flags: Vec<String> = match cmd.program.as_str() {
        "codex" => attachments
            .iter()
            .filter(|p| is_image(p))
            .map(|p| format!("--image={p}"))
            .collect(),
        "opencode" => attachments.iter().map(|p| format!("--file={p}")).collect(),
        _ => Vec::new(),
    };
    let at = cmd.args.len().saturating_sub(1);
    for (i, f) in flags.into_iter().enumerate() {
        cmd.args.insert(at + i, f);
    }
    cmd
}

/// What a finished live run produced.
#[derive(Debug, Clone)]
pub struct LiveRun {
    pub exec: NativeWakeExecution,
    /// Tools the client wanted but was not allowed to use (read-only run), in plain words.
    pub blocked: Vec<String>,
}

/// Run the command, calling `on_live` with readable progress as lines arrive.
/// Returns the final answer (or an error reason) once the process exits or times out.
pub fn execute_native_wake_live(
    pending: &PendingNativeWake,
    format: LiveFormat,
    mut on_live: impl FnMut(&str),
) -> LiveRun {
    let mut answer_parts: Vec<String> = Vec::new();
    let mut final_answer: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut blocked: Vec<String> = Vec::new();
    let result = run_streaming(
        &pending.wake_cmd.program,
        &pending.wake_cmd.args,
        pending.resolved_cwd.as_deref(),
        pending.timeout,
        |line| {
            let info = parse_live_line(format, line);
            if let Some(sid) = info.session_id {
                session_id.get_or_insert(sid);
            }
            for b in info.blocked {
                if !blocked.contains(&b) {
                    blocked.push(b);
                }
            }
            if let Some(a) = info.answer {
                match format {
                    LiveFormat::Text => answer_parts.push(a),
                    // The final `result` / last agent message is the answer.
                    _ => final_answer = Some(a),
                }
            }
            if let Some(live) = info.live {
                on_live(&clip(&live));
            }
        },
    );
    let answer = final_answer
        .or_else(|| (!answer_parts.is_empty()).then(|| answer_parts.join("\n")))
        .map(|a| clip(a.trim()))
        .filter(|a| !a.is_empty());
    let exec = match result {
        Ok(()) => NativeWakeExecution {
            fallback_reason: answer.is_none().then(|| "native_cli_empty_output".into()),
            answer,
            captured_session_id: session_id,
        },
        Err(reason) => NativeWakeExecution {
            answer: None,
            captured_session_id: session_id,
            fallback_reason: Some(reason),
        },
    };
    LiveRun { exec, blocked }
}

fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_TEXT_CHARS {
        text.to_string()
    } else {
        let tail: String = text.chars().take(MAX_TEXT_CHARS).collect();
        format!("{tail}…")
    }
}

/// Spawn the CLI in `cwd` and feed each stdout line to `on_line` on the calling thread.
fn run_streaming(
    program: &str,
    args: &[String],
    cwd: Option<&str>,
    timeout: Duration,
    mut on_line: impl FnMut(&str),
) -> Result<(), String> {
    let resolved: PathBuf = resolve_cli_binary(program).unwrap_or_else(|| PathBuf::from(program));
    let mut cmd = build_os_command(&resolved, args);
    cmd.env("FULI_ROUNDTABLE_WAKE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Never in the daemon's own folder: no project folder means an empty scratch folder.
    match cwd.filter(|s| !s.trim().is_empty() && Path::new(s).is_dir()) {
        Some(dir) => {
            cmd.current_dir(dir);
        }
        None => {
            let scratch = std::env::temp_dir().join("fuli-roundtable-readonly");
            let _ = std::fs::create_dir_all(&scratch);
            cmd.current_dir(scratch);
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn_failed:{e}"))?;

    let (tx, rx) = mpsc::channel::<String>();
    let stdout_reader = child.stdout.take().map(|pipe| {
        thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = pipe.read_to_string(&mut buf);
            // Only the tail matters for a failure message.
            buf.chars()
                .rev()
                .take(400)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>()
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => on_line(&line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // stdout closed: wait for the exit below.
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("wake_timeout".into());
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait_failed:{e}"));
            }
        }
    };
    if let Some(h) = stdout_reader {
        let _ = h.join();
    }
    for line in rx.try_iter() {
        on_line(&line);
    }
    let err_tail = stderr_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "exit_{}:{}",
            status.code().unwrap_or(-1),
            err_tail.trim().chars().take(120).collect::<String>()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_stream_lines_give_progress_answer_and_session() {
        let init = r#"{"type":"system","subtype":"init","session_id":"s-1"}"#;
        assert_eq!(
            parse_live_line(LiveFormat::ClaudeStream, init)
                .session_id
                .as_deref(),
            Some("s-1")
        );
        let tool = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep"}]},"session_id":"s-1"}"#;
        assert_eq!(
            parse_live_line(LiveFormat::ClaudeStream, tool)
                .live
                .as_deref(),
            Some("正在找代码")
        );
        let done = r#"{"type":"result","result":"改好了","session_id":"s-1"}"#;
        assert_eq!(
            parse_live_line(LiveFormat::ClaudeStream, done)
                .answer
                .as_deref(),
            Some("改好了")
        );
        assert_eq!(
            parse_live_line(LiveFormat::ClaudeStream, "not json"),
            LineInfo::default()
        );
        // A read-only run that wanted to edit says so, in plain words.
        let denied = r#"{"type":"result","result":"需要改文件","permission_denials":[{"tool_name":"Edit"},{"tool_name":"Write"}]}"#;
        assert_eq!(
            parse_live_line(LiveFormat::ClaudeStream, denied).blocked,
            vec!["改文件".to_string()]
        );
    }

    #[test]
    fn attachments_use_each_clients_own_flag() {
        let files = vec!["/tmp/a.png".to_string(), "/tmp/notes.md".to_string()];
        let codex =
            crate::build_native_wake_command_opts("codex", "*", "看图", true, false).unwrap();
        let codex = attach_files(codex, &files);
        assert!(codex.args.iter().any(|a| a == "--image=/tmp/a.png"));
        assert!(
            !codex
                .args
                .iter()
                .any(|a| a.contains("notes.md") && a.starts_with("--"))
        );
        assert!(
            codex.args.last().unwrap().contains("看图"),
            "prompt stays last"
        );
        let oc =
            crate::build_native_wake_command_opts("opencode", "*", "看图", true, true).unwrap();
        let oc = attach_files(oc, &files);
        assert!(oc.args.iter().any(|a| a == "--file=/tmp/notes.md"));
        let cc =
            crate::build_native_wake_command_opts("claude-code", "*", "看图", true, false).unwrap();
        assert_eq!(
            attach_files(cc.clone(), &files).args,
            cc.args,
            "paths go in the prompt"
        );
    }

    #[test]
    fn codex_json_lines_give_progress_answer_and_thread() {
        let t = r#"{"type":"thread.started","thread_id":"th-9"}"#;
        assert_eq!(
            parse_live_line(LiveFormat::CodexJson, t)
                .session_id
                .as_deref(),
            Some("th-9")
        );
        let cmd =
            r#"{"type":"item.started","item":{"type":"command_execution","command":"cargo test"}}"#;
        assert_eq!(
            parse_live_line(LiveFormat::CodexJson, cmd).live.as_deref(),
            Some("正在运行 cargo test")
        );
        let msg =
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"测试都过了"}}"#;
        assert_eq!(
            parse_live_line(LiveFormat::CodexJson, msg)
                .answer
                .as_deref(),
            Some("测试都过了")
        );
    }

    #[test]
    fn live_progress_switches_claude_and_codex_to_streaming_output() {
        let claude =
            crate::build_native_wake_command_opts("claude-code", "*", "看看", true, false).unwrap();
        let (c, f) = for_live_progress(claude);
        assert_eq!(f, LiveFormat::ClaudeStream);
        assert!(c.args.iter().any(|a| a == "--output-format=stream-json"));
        assert!(c.args.iter().any(|a| a == "--verbose"));
        assert!(!c.args.iter().any(|a| a == "--output-format=json"));
        assert!(c.args.last().unwrap().contains("看看"), "prompt stays last");

        let codex =
            crate::build_native_wake_command_opts("codex", "th-1", "修一下", false, true).unwrap();
        let (x, f) = for_live_progress(codex);
        assert_eq!(f, LiveFormat::CodexJson);
        assert_eq!(x.args[x.args.len() - 2], "--json");
    }
}
