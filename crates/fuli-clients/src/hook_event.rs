//! The one hook event every client's payload is turned into, and the helpers shared by the
//! per-client parsers.
//!
//! FULI installs its hooks as `fuli hook --client <id> --event <event>`; the client writes its
//! own JSON payload to the hook's stdin. Each client's `hook.rs` turns that payload into a
//! [`HookEvent`] and knows the exact stdout shape that client reads back as added context.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ClientError;

pub use fuli_domain::FULI_INTERNAL_ENV;

/// The `--event` value FULI uses for the hook before a conversation is compacted.
pub const EVENT_PRE_COMPACT: &str = "pre_compact";

/// Which moment of a conversation a hook reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEventKind {
    /// The person sent a message; added context goes into this turn.
    PromptSubmit,
    /// The turn ended.
    Stop,
    /// A session started.
    SessionStart,
    /// Any other event, by FULI's `--event` name (e.g. `pre_compact`) or the client's own name.
    Other(String),
}

impl HookEventKind {
    /// The `--event` value FULI writes into the hook command for this kind.
    pub fn as_flag(&self) -> &str {
        match self {
            Self::PromptSubmit => "prompt",
            Self::Stop => "stop",
            Self::SessionStart => "session_start",
            Self::Other(name) => name,
        }
    }

    /// Reads an `--event` value back.
    pub fn from_flag(flag: &str) -> Self {
        match flag.trim() {
            "prompt" => Self::PromptSubmit,
            "stop" => Self::Stop,
            "session_start" => Self::SessionStart,
            other => Self::Other(other.to_string()),
        }
    }
}

/// One hook call, the same for every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEvent {
    pub client_id: String,
    pub event: HookEventKind,
    pub session_id: Option<String>,
    /// The folder the conversation runs in; empty when the client did not say (the caller
    /// falls back to the hook process's own working directory).
    pub cwd: String,
    pub prompt: Option<String>,
    pub last_reply: Option<String>,
    pub transcript_path: Option<String>,
    pub model: Option<String>,
    /// The hook runs inside a session FULI started for itself. Parsers leave it `false`; the
    /// caller sets it from [`is_fuli_internal`].
    #[serde(default)]
    pub fuli_internal: bool,
    /// The client began this turn on its own (a background notice, a suggestion it asks
    /// its model for): nobody typed the prompt. Each client's parser says so.
    #[serde(default)]
    pub client_started: bool,
}

/// Whether this process was started inside a FULI-internal session (reads
/// [`FULI_INTERNAL_ENV`]).
pub fn is_fuli_internal() -> bool {
    is_fuli_internal_value(std::env::var(FULI_INTERNAL_ENV).ok().as_deref())
}

/// The rule behind [`is_fuli_internal`]: set, non-empty and not `0`/`false`.
pub fn is_fuli_internal_value(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// The payload as a JSON object, or a [`ClientError::BadPayload`].
pub(crate) fn payload_object(payload: &str) -> Result<Value, ClientError> {
    let v: Value =
        serde_json::from_str(payload.trim()).map_err(|e| ClientError::BadPayload(e.to_string()))?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(ClientError::BadPayload("not a JSON object".into()))
    }
}

pub(crate) fn non_empty_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A model given as a plain string or as `{ "id": ..., "display_name": ... }`.
pub(crate) fn model_of(v: &Value) -> Option<String> {
    non_empty_str(v, "model").or_else(|| {
        v.get("model")
            .and_then(|m| non_empty_str(m, "id").or_else(|| non_empty_str(m, "display_name")))
    })
}

/// The event: FULI's own `--event` flag wins; without it, the client's `hook_event_name`.
pub(crate) fn event_of(event_flag: &str, v: &Value) -> HookEventKind {
    if !event_flag.trim().is_empty() {
        return HookEventKind::from_flag(event_flag);
    }
    match non_empty_str(v, "hook_event_name").as_deref() {
        Some("UserPromptSubmit" | "beforeSubmitPrompt") => HookEventKind::PromptSubmit,
        // Cursor's end-of-turn with the reply is afterAgentResponse; its `stop` has none.
        Some("Stop" | "SubagentStop" | "afterAgentResponse") => HookEventKind::Stop,
        Some("SessionStart") => HookEventKind::SessionStart,
        Some("PreCompact" | "preCompact") => HookEventKind::Other(EVENT_PRE_COMPACT.into()),
        Some(other) => HookEventKind::Other(other.to_string()),
        None => HookEventKind::Other(String::new()),
    }
}

/// The payload layout Claude Code uses, which Codex and FULI's OpenCode plugin copy:
/// `session_id`, `cwd`, `prompt`, `last_assistant_message`, `transcript_path`, `model`.
pub(crate) fn parse_claude_style(client_id: &str, event_flag: &str, v: &Value) -> HookEvent {
    HookEvent {
        client_id: client_id.to_string(),
        event: event_of(event_flag, v),
        session_id: non_empty_str(v, "session_id"),
        cwd: folder_as_this_system_names_it(
            &non_empty_str(v, "cwd").unwrap_or_default(),
            cfg!(windows),
        ),
        prompt: non_empty_str(v, "prompt"),
        last_reply: non_empty_str(v, "last_assistant_message"),
        transcript_path: non_empty_str(v, "transcript_path"),
        model: model_of(v),
        fuli_internal: false,
        client_started: false,
    }
}

/// True when a prompt opens with `mark`, leading blank space aside.
pub(crate) fn prompt_opens_with(event: &HookEvent, mark: &str) -> bool {
    event
        .prompt
        .as_deref()
        .is_some_and(|prompt| prompt.trim_start().starts_with(mark))
}

/// A client running inside WSL that calls the Windows `fuli` names a Windows drive as
/// `/mnt/<letter>/...`. On Windows that becomes `<LETTER>:/...`, so the folder matches the
/// project the person registered. Everything else is left as it is.
pub(crate) fn folder_as_this_system_names_it(cwd: &str, on_windows: bool) -> String {
    let drive_and_rest = cwd.strip_prefix("/mnt/").and_then(|rest| {
        let mut chars = rest.chars();
        let drive = chars.next().filter(char::is_ascii_alphabetic)?;
        matches!(chars.next(), None | Some('/')).then(|| (drive, chars.as_str()))
    });
    match drive_and_rest {
        Some((drive, rest)) if on_windows => {
            format!("{}:/{}", drive.to_ascii_uppercase(), rest)
        }
        _ => cwd.to_string(),
    }
}

/// The `hookSpecificOutput.additionalContext` shape Claude Code and Codex read from a
/// prompt hook's stdout (they drop JSON that does not follow their hook schema). Empty text
/// prints nothing.
pub(crate) fn render_additional_context(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "UserPromptSubmit",
            "additionalContext": text,
        }
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wsl_view_of_a_windows_drive_is_named_the_windows_way_on_windows_only() {
        let on_windows = |cwd| folder_as_this_system_names_it(cwd, true);
        assert_eq!(on_windows("/mnt/t/work/shop"), "T:/work/shop");
        assert_eq!(on_windows("/mnt/c"), "C:/");
        assert_eq!(on_windows("/mnt/c/"), "C:/");
        // Not a drive: WSL's own shared folder, a Linux home, an ordinary Windows path.
        assert_eq!(on_windows("/mnt/wsl/data"), "/mnt/wsl/data");
        assert_eq!(on_windows("/home/mira/shop"), "/home/mira/shop");
        assert_eq!(on_windows("T:\\work\\shop"), "T:\\work\\shop");
        assert_eq!(on_windows(""), "");
        // On Linux `/mnt/t` is a real folder and stays one.
        assert_eq!(
            folder_as_this_system_names_it("/mnt/t/work/shop", false),
            "/mnt/t/work/shop"
        );
    }

    #[test]
    fn fuli_internal_marker_is_read_from_its_value() {
        assert!(is_fuli_internal_value(Some("1")));
        assert!(is_fuli_internal_value(Some("yes")));
        assert!(!is_fuli_internal_value(None));
        assert!(!is_fuli_internal_value(Some("")));
        assert!(!is_fuli_internal_value(Some("0")));
        assert!(!is_fuli_internal_value(Some("false")));
        assert_eq!(FULI_INTERNAL_ENV, "FULI_INTERNAL");
        // The real process: whatever the environment says, the function answers consistently.
        assert_eq!(
            is_fuli_internal(),
            is_fuli_internal_value(std::env::var(FULI_INTERNAL_ENV).ok().as_deref())
        );
    }

    #[test]
    fn event_flags_round_trip_and_the_flag_wins_over_the_payload() {
        for kind in [
            HookEventKind::PromptSubmit,
            HookEventKind::Stop,
            HookEventKind::SessionStart,
            HookEventKind::Other("pre_compact".into()),
        ] {
            assert_eq!(HookEventKind::from_flag(kind.as_flag()), kind);
        }
        let v = serde_json::json!({ "hook_event_name": "Stop" });
        assert_eq!(event_of("prompt", &v), HookEventKind::PromptSubmit);
        assert_eq!(event_of("", &v), HookEventKind::Stop);
        let v = serde_json::json!({ "hook_event_name": "PreCompact" });
        assert_eq!(
            event_of(" ", &v),
            HookEventKind::Other("pre_compact".into())
        );
    }

    #[test]
    fn hook_event_serializes_with_snake_case_kinds() {
        let ev = HookEvent {
            client_id: "codex".into(),
            event: HookEventKind::PromptSubmit,
            session_id: Some("s".into()),
            cwd: "/w".into(),
            prompt: None,
            last_reply: None,
            transcript_path: None,
            model: None,
            fuli_internal: true,
            client_started: false,
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["event"], "prompt_submit");
        let back: HookEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back, ev);
    }

    #[test]
    fn non_objects_are_bad_payloads() {
        assert!(matches!(
            payload_object("not json"),
            Err(ClientError::BadPayload(_))
        ));
        assert!(matches!(
            payload_object("[1]"),
            Err(ClientError::BadPayload(_))
        ));
        assert!(payload_object(r#"{"a":1}"#).is_ok());
        assert_eq!(render_additional_context("  "), "");
    }
}
