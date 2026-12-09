//! Payloads from DeepSeek's Claude Code hook bridge for DSH (`@deepseek-ai/dsh-hooks-claude-code`
//! 0.2.2-rc.5), read from its code: `session_id`, `cwd` (the session's working folder; the
//! hook process also runs there), `hook_event_name`, `transcript_path` (always empty), plus
//! `prompt` on `UserPromptSubmit` and `stop_hook_active` (always false) on `Stop`.
//!
//! The `Stop` payload carries no reply, so a DSH turn is recorded with the person's message
//! and an empty reply. DSH keeps its sessions as Zstandard-compressed logs that its own guide
//! says to read through DSH, under a folder each profile configures, and writes them a moment
//! after the turn ends; reading the reply from there is not safe, so FULI does not.
//!
//! Added context goes back the Claude Code way, as `hookSpecificOutput.additionalContext`;
//! the bridge keeps it only when `hookEventName` names the event that fired, which for the
//! prompt hook is `UserPromptSubmit`.

use super::{Dsh, ID};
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

impl ClientHooks for Dsh {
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
    fn a_prompt_from_the_bridge_is_a_dsh_turn_in_its_session_folder() {
        let ev = parse(
            "prompt",
            r#"{"session_id":"session-1","transcript_path":"","hook_event_name":"UserPromptSubmit","prompt":"fix the build","cwd":"C:\\work\\shop"}"#,
        )
        .unwrap();
        assert_eq!(ev.client_id, "dsh");
        assert_eq!(ev.event, HookEventKind::PromptSubmit);
        assert_eq!(ev.session_id.as_deref(), Some("session-1"));
        assert_eq!(ev.prompt.as_deref(), Some("fix the build"));
        assert_eq!(ev.cwd, "C:\\work\\shop");
        assert_eq!(ev.transcript_path, None);
        assert!(!ev.fuli_internal && !ev.client_started);
    }

    #[test]
    fn a_stop_has_no_reply_and_a_missing_folder_is_left_for_the_caller() {
        let ev = parse(
            "stop",
            r#"{"session_id":"session-1","transcript_path":"","hook_event_name":"Stop","stop_hook_active":false}"#,
        )
        .unwrap();
        assert_eq!(ev.event, HookEventKind::Stop);
        assert_eq!(ev.session_id.as_deref(), Some("session-1"));
        assert_eq!(ev.last_reply, None);
        // `fuli hook` then uses its own working folder, which the bridge sets to the session's.
        assert_eq!(ev.cwd, "");
        assert!(parse("stop", "not json").is_err());
    }

    #[test]
    fn added_context_is_named_for_the_prompt_hook() {
        let out: Value = serde_json::from_str(&render_injection("rule: reply briefly")).unwrap();
        assert_eq!(
            out["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert_eq!(
            out["hookSpecificOutput"]["additionalContext"],
            "rule: reply briefly"
        );
        assert_eq!(render_injection(" "), "");
    }
}
