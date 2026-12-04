//! Codex hook payloads use Claude Code's fields (`session_id`, `cwd`, `prompt`,
//! `hook_event_name`, `model`, plus Codex's own `turn_id`), and Codex reads added context from
//! the same `hookSpecificOutput.additionalContext` shape.

use super::{Codex, ID};
use crate::ClientError;
use crate::hook_event::{HookEvent, parse_claude_style, payload_object, render_additional_context};
use crate::registry::ClientHooks;

pub fn parse(event_name: &str, payload: &str) -> Result<HookEvent, ClientError> {
    Ok(parse_claude_style(
        ID,
        event_name,
        &payload_object(payload)?,
    ))
}

pub fn render_injection(text: &str) -> String {
    render_additional_context(text)
}

impl ClientHooks for Codex {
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
    fn codex_payloads_are_understood() {
        let ev = parse(
            "",
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"t-1","cwd":"/w","prompt":"hi","model":"gpt-x","turn_id":"x"}"#,
        )
        .unwrap();
        assert_eq!(ev.client_id, "codex");
        assert_eq!(ev.event, HookEventKind::PromptSubmit);
        assert_eq!(ev.session_id.as_deref(), Some("t-1"));
        assert_eq!(ev.model.as_deref(), Some("gpt-x"));
        let stop = parse(
            "stop",
            r#"{"hook_event_name":"Stop","session_id":"t-1","last_assistant_message":"ok"}"#,
        )
        .unwrap();
        assert_eq!(stop.event, HookEventKind::Stop);
        assert_eq!(stop.last_reply.as_deref(), Some("ok"));
        assert!(render_injection("ctx").contains("additionalContext"));
        assert_eq!(render_injection(""), "");
    }
}
