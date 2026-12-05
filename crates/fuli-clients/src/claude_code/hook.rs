//! Claude Code hook payloads: `session_id`, `cwd`, `prompt`, `hook_event_name`,
//! `transcript_path`, `last_assistant_message`, `model` on stdin; added context goes back as
//! `hookSpecificOutput.additionalContext` on stdout.
//!
//! Cursor also runs Claude Code's hooks. Such a payload (it carries `cursor_version` or
//! `conversation_id`) is a Cursor turn and is parsed as one, with `client_id = "cursor"`;
//! the caller may stay quiet when Cursor has FULI's own hooks
//! ([`crate::cursor::setup::has_fuli_hooks`]).

use super::{ClaudeCode, ID};
use crate::hook_event::{
    HookEvent, parse_claude_style, payload_object, prompt_opens_with, render_additional_context,
};
use crate::registry::ClientHooks;
use crate::{ClientError, cursor};

pub fn parse(event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
    let v = payload_object(payload)?;
    if cursor::hook::is_cursor_payload(&v) {
        return Ok(cursor::hook::parse_value(event_name, &v));
    }
    let mut event = parse_claude_style(ID, event_name, &v);
    event.client_started = prompt_opens_with(&event, BACKGROUND_NOTICE);
    Ok(event)
}

/// How Claude Code opens the turn it starts itself when a background task ends.
const BACKGROUND_NOTICE: &str = "<task-notification>";

pub fn render_injection(text: &str) -> String {
    render_additional_context(text)
}

impl ClientHooks for ClaudeCode {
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
    use serde_json::Value;

    #[test]
    fn a_background_notice_is_the_clients_own_turn() {
        let typed = parse(
            "",
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"fix <task-notification> handling"}"#,
        )
        .unwrap();
        assert!(!typed.client_started);
        let notice = parse(
            "",
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"\n<task-notification>\n<task-id>b1</task-id>\n</task-notification>"}"#,
        )
        .unwrap();
        assert!(notice.client_started);
        let stop = parse("", r#"{"hook_event_name":"Stop","session_id":"s"}"#).unwrap();
        assert!(!stop.client_started);
    }

    #[test]
    fn prompt_payload_is_read_and_the_flag_names_the_event() {
        let raw = r#"{"session_id":"abc-123","cwd":"/tmp/p","prompt":"hi","hook_event_name":"UserPromptSubmit","transcript_path":"/tmp/t.jsonl","model":{"id":"m-1","display_name":"M"}}"#;
        let ev = parse("", raw).unwrap();
        assert_eq!(ev.client_id, "claude-code");
        assert_eq!(ev.event, HookEventKind::PromptSubmit);
        assert_eq!(ev.session_id.as_deref(), Some("abc-123"));
        assert_eq!(ev.cwd, "/tmp/p");
        assert_eq!(ev.prompt.as_deref(), Some("hi"));
        assert_eq!(ev.transcript_path.as_deref(), Some("/tmp/t.jsonl"));
        assert_eq!(ev.model.as_deref(), Some("m-1"));
        assert!(!ev.fuli_internal, "the caller sets it");

        let stop = parse(
            "stop",
            r#"{"hook_event_name":"Stop","session_id":"s","last_assistant_message":"done"}"#,
        )
        .unwrap();
        assert_eq!(stop.event, HookEventKind::Stop);
        assert_eq!(stop.last_reply.as_deref(), Some("done"));
        let compact = parse("", r#"{"hook_event_name":"PreCompact"}"#).unwrap();
        assert_eq!(compact.event, HookEventKind::Other("pre_compact".into()));
        assert!(parse("prompt", "not json").is_err());
        assert!(parse("prompt", "[1]").is_err());
    }

    #[test]
    fn a_cursor_payload_through_claude_hooks_is_a_cursor_turn() {
        let ev = parse(
            "prompt",
            r#"{"conversation_id":"c-1","cursor_version":"3.32","workspace_roots":["/w/demo"],"prompt":"hi"}"#,
        )
        .unwrap();
        assert_eq!(ev.client_id, "cursor");
        assert_eq!(ev.session_id.as_deref(), Some("c-1"));
        assert_eq!(ev.cwd, "/w/demo");
    }

    #[test]
    fn injection_uses_additional_context_and_stays_silent_when_empty() {
        let out: Value = serde_json::from_str(&render_injection("rule: reply briefly")).unwrap();
        assert_eq!(
            out["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert_eq!(
            out["hookSpecificOutput"]["additionalContext"],
            "rule: reply briefly"
        );
        assert_eq!(render_injection(""), "");
    }
}
