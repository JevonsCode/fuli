//! Payloads from FULI's pi extension (`extension.ts`): `session_id`, `cwd`, `prompt`, `model`,
//! `transcript_path` on `prompt`; `last_assistant_message` on `stop`. The event comes only
//! from `--event`. The extension reads `hookSpecificOutput.additionalContext` back.

use super::{ID, Pi};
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

impl ClientHooks for Pi {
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
    fn extension_payloads_are_understood() {
        let ev = parse(
            "prompt",
            r#"{"session_id":"019f-a","cwd":"/w","prompt":"hi","model":"m-1","transcript_path":"/s/019f-a.jsonl"}"#,
        )
        .unwrap();
        assert_eq!(ev.client_id, "pi");
        assert_eq!(ev.event, HookEventKind::PromptSubmit);
        assert_eq!(ev.session_id.as_deref(), Some("019f-a"));
        assert_eq!(ev.prompt.as_deref(), Some("hi"));
        assert_eq!(ev.transcript_path.as_deref(), Some("/s/019f-a.jsonl"));
        let stop = parse(
            "stop",
            r#"{"session_id":"019f-a","cwd":"/w","last_assistant_message":"done"}"#,
        )
        .unwrap();
        assert_eq!(stop.event, HookEventKind::Stop);
        assert_eq!(stop.last_reply.as_deref(), Some("done"));
        // The extension reads exactly this path back.
        let out: Value = serde_json::from_str(&render_injection("ctx")).unwrap();
        assert_eq!(out["hookSpecificOutput"]["additionalContext"], "ctx");
    }
}
