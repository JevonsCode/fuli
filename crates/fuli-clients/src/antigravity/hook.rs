//! Antigravity hook payloads (`hooks.json`, read from its own hooks guide and a recorded run
//! of agy 1.5.25). Keys are camelCase: `conversationId`, `cwd`, `lastUserInput`, `modelName`,
//! `transcriptPath`, `hookEventName`, and `invocationNum` on `PreInvocation`.
//!
//! - `PreInvocation` runs before every model call of a turn. Only the first one
//!   (`invocationNum` 0) is the person's message; the later ones are reported as
//!   [`EVENT_MODEL_CALL`], which nothing records.
//! - `Stop` carries no reply, so the reply is read from the end of the transcript file the
//!   payload names (`transcript.rs`).
//! - Added context goes back as one injected system message; a hook with nothing to add
//!   must still print a JSON object.

use std::path::Path;

use serde_json::{Value, json};

use super::transcript::last_reply;
use super::{Antigravity, ID};
use crate::ClientError;
use crate::hook_event::{HookEvent, HookEventKind, event_of, non_empty_str, payload_object};
use crate::registry::ClientHooks;

/// A model call after the first one of a turn.
pub const EVENT_MODEL_CALL: &str = "model_call";

/// What a hook with nothing to add prints: Antigravity logs anything that is not a JSON
/// object as a broken hook.
const NOTHING: &str = "{}";

pub fn parse(event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
    Ok(parse_value(
        event_name,
        &payload_object(payload)?,
        &|path| last_reply(Path::new(path)),
    ))
}

/// `read_reply` gives the last reply in a transcript file; injected so tests read no file.
pub(crate) fn parse_value(
    event_name: &str,
    v: &Value,
    read_reply: &dyn Fn(&str) -> Option<String>,
) -> HookEvent {
    let mut event = event_of(event_name, v);
    let later_call = v.get("invocationNum").and_then(Value::as_u64).unwrap_or(0) > 0;
    if event == HookEventKind::PromptSubmit && later_call {
        event = HookEventKind::Other(EVENT_MODEL_CALL.into());
    }
    let transcript_path = non_empty_str(v, "transcriptPath");
    let last_reply = match (&event, &transcript_path) {
        (HookEventKind::Stop, Some(path)) => read_reply(path),
        _ => None,
    };
    let prompt = match event {
        HookEventKind::PromptSubmit => non_empty_str(v, "lastUserInput"),
        _ => None,
    };
    let first_workspace = || {
        v.get("workspacePaths")
            .and_then(Value::as_array)
            .and_then(|paths| paths.first())
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    HookEvent {
        client_id: ID.to_string(),
        event,
        session_id: non_empty_str(v, "conversationId"),
        cwd: non_empty_str(v, "cwd")
            .or_else(first_workspace)
            .unwrap_or_default(),
        prompt,
        last_reply,
        transcript_path,
        model: non_empty_str(v, "modelName"),
        fuli_internal: false,
        client_started: false,
    }
}

pub fn render_injection(text: &str) -> String {
    if text.trim().is_empty() {
        return NOTHING.to_string();
    }
    json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] }).to_string()
}

impl ClientHooks for Antigravity {
    fn parse(&self, event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
        parse(event_name, payload)
    }
    fn render_injection(&self, text: &str) -> String {
        render_injection(text)
    }
    fn render_nothing(&self) -> &'static str {
        NOTHING
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_CALL: &str = r#"{"conversationId":"c-1","cwd":"C:\\work\\shop","hookEventName":"PreInvocation",
        "initialNumSteps":1,"invocationNum":0,"lastUserInput":"fix the cart","modelName":"gemini-x",
        "transcriptPath":"C:\\brain\\c-1\\transcript_full.jsonl","workspacePaths":["C:\\work\\shop"]}"#;

    fn no_file(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn the_first_model_call_of_a_turn_is_the_persons_message() {
        let v = payload_object(FIRST_CALL).unwrap();
        let ev = parse_value("prompt", &v, &no_file);
        assert_eq!(ev.client_id, "antigravity");
        assert_eq!(ev.event, HookEventKind::PromptSubmit);
        assert_eq!(ev.session_id.as_deref(), Some("c-1"));
        assert_eq!(ev.cwd, r"C:\work\shop");
        assert_eq!(ev.prompt.as_deref(), Some("fix the cart"));
        assert_eq!(ev.model.as_deref(), Some("gemini-x"));
        assert_eq!(
            ev.transcript_path.as_deref(),
            Some(r"C:\brain\c-1\transcript_full.jsonl")
        );
    }

    #[test]
    fn later_model_calls_of_the_same_turn_are_not_new_messages() {
        let later = FIRST_CALL.replace(r#""invocationNum":0"#, r#""invocationNum":2"#);
        let ev = parse_value("prompt", &payload_object(&later).unwrap(), &no_file);
        assert_eq!(ev.event, HookEventKind::Other(EVENT_MODEL_CALL.into()));
        assert_eq!(ev.prompt, None);
    }

    #[test]
    fn the_reply_at_a_turn_end_comes_from_the_transcript_the_payload_names() {
        let stop = r#"{"conversationId":"c-1","cwd":"/w","hookEventName":"Stop","executionNum":0,
            "lastUserInput":"fix the cart","terminationReason":"NO_TOOL_CALL",
            "transcriptPath":"/brain/c-1/transcript_full.jsonl"}"#;
        let asked = std::cell::RefCell::new(Vec::new());
        let ev = parse_value("stop", &payload_object(stop).unwrap(), &|path| {
            asked.borrow_mut().push(path.to_string());
            Some("done".into())
        });
        assert_eq!(ev.event, HookEventKind::Stop);
        assert_eq!(ev.last_reply.as_deref(), Some("done"));
        assert_eq!(ev.prompt, None);
        assert_eq!(*asked.borrow(), ["/brain/c-1/transcript_full.jsonl"]);
        // A prompt never reads the transcript.
        let v = payload_object(FIRST_CALL).unwrap();
        parse_value("prompt", &v, &|_| panic!("read on a prompt"));
    }

    #[test]
    fn added_lines_go_back_as_one_system_message_and_nothing_is_still_an_object() {
        let out: Value = serde_json::from_str(&render_injection("ctx")).unwrap();
        assert_eq!(
            out["injectSteps"][0]["systemMessage"]["systemMessage"],
            "ctx"
        );
        assert_eq!(render_injection("  "), "{}");
        assert_eq!(Antigravity.render_nothing(), "{}");
    }
}
