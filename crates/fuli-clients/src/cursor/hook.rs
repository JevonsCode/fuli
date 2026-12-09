//! Cursor hook payloads: `hook_event_name`, `conversation_id`, `cursor_version`,
//! `workspace_roots` (instead of a cwd; on Windows written `/t:/work/shop`), `prompt`, `text` (the reply, on
//! `afterAgentResponse`) and `model`. Added context goes back as `{"additional_context": …}`.
//!
//! What the model saw is in Cursor's local database keyed by the conversation, so the
//! transcript reference is `cursor:<conversation id>` rather than a file path.

use serde_json::{Value, json};

use super::{Cursor, ID};
use crate::ClientError;
use crate::hook_event::{HookEvent, event_of, model_of, non_empty_str, payload_object};
use crate::registry::ClientHooks;

/// A payload Cursor wrote (also when it arrives through Claude Code's hooks).
pub fn is_cursor_payload(v: &Value) -> bool {
    v.get("cursor_version").is_some() || v.get("conversation_id").is_some()
}

pub fn parse(event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
    Ok(parse_value(event_name, &payload_object(payload)?))
}

pub(crate) fn parse_value(event_name: &str, v: &Value) -> HookEvent {
    let session_id = non_empty_str(v, "conversation_id").or_else(|| non_empty_str(v, "session_id"));
    let cwd = non_empty_str(v, "cwd").or_else(|| {
        v.get("workspace_roots")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .map(|root| fuli_domain::dir_of_uri_path(root).to_string())
    });
    HookEvent {
        client_id: ID.to_string(),
        event: event_of(event_name, v),
        transcript_path: session_id.as_ref().map(|id| format!("cursor:{id}")),
        session_id,
        cwd: cwd.unwrap_or_default(),
        prompt: non_empty_str(v, "prompt"),
        last_reply: non_empty_str(v, "last_assistant_message").or_else(|| non_empty_str(v, "text")),
        model: model_of(v),
        fuli_internal: false,
        client_started: false,
    }
}

pub fn render_injection(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    json!({ "additional_context": text }).to_string()
}

impl ClientHooks for Cursor {
    fn parse(&self, event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
        parse(event_name, payload)
    }
    fn render_injection(&self, text: &str) -> String {
        render_injection(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HookEventKind;

    #[test]
    fn cursor_payloads_are_understood() {
        let ev = parse(
            "",
            r#"{"hook_event_name":"afterAgentResponse","conversation_id":"c-1","cursor_version":"3.32",
                "workspace_roots":["/w/demo"],"text":"done","model":"gpt-x"}"#,
        )
        .unwrap();
        assert_eq!(ev.client_id, "cursor");
        assert_eq!(ev.event, HookEventKind::Stop);
        assert_eq!(ev.session_id.as_deref(), Some("c-1"));
        assert_eq!(ev.cwd, "/w/demo");
        assert_eq!(ev.last_reply.as_deref(), Some("done"));
        assert_eq!(ev.model.as_deref(), Some("gpt-x"));
        assert_eq!(ev.transcript_path.as_deref(), Some("cursor:c-1"));
        let prompt = parse(
            "prompt",
            r#"{"hook_event_name":"beforeSubmitPrompt","conversation_id":"c-1","prompt":"hi"}"#,
        )
        .unwrap();
        assert_eq!(prompt.event, HookEventKind::PromptSubmit);
        assert_eq!(prompt.prompt.as_deref(), Some("hi"));
        // On Windows Cursor names the folder the way a URI does.
        let on_windows = parse(
            "prompt",
            r#"{"conversation_id":"c-2","cursor_version":"3.29.9","workspace_roots":["/t:/fb/next-dev"],"prompt":"hi"}"#,
        )
        .unwrap();
        assert_eq!(on_windows.cwd, "t:/fb/next-dev");
    }

    #[test]
    fn injection_is_cursors_own_shape() {
        let v: Value = serde_json::from_str(&render_injection("say hi")).unwrap();
        assert_eq!(v, json!({ "additional_context": "say hi" }));
        assert_eq!(render_injection(" "), "");
    }
}
