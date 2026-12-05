//! The call log: one line for every use of FULI, with the chain it belongs to. Bodies are
//! kept apart, cut to size, and never hold a secret.

use std::time::Instant;

use serde_json::Value;

use fuli_domain::{Call, CallSource, redact_secrets};
use fuli_ipc::TraceCtx;
use fuli_store::{CallInput, CallResult, Store};

use crate::context::Ctx;

/// A body longer than this is cut: the log is for looking back, not for storing documents.
const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_TITLE_CHARS: usize = 80;

pub struct CallNote<'a> {
    pub source: CallSource,
    pub tool: &'a str,
    /// What was asked, in a few words.
    pub title: &'a str,
    /// What came of it, in one line.
    pub detail: &'a str,
    pub ok: bool,
    pub started: Instant,
    /// Bytes handed back to the caller, for the rough token count.
    pub returned_bytes: usize,
    pub body: Option<Value>,
}

/// Writes one line. A log that cannot be written never fails the call it describes.
pub fn log(store: &Store, ctx: &Ctx, trace: &TraceCtx, note: CallNote<'_>) -> Option<Call> {
    let body = note.body.map(|value| {
        let text = redact_secrets(&value.to_string()).into_owned();
        clip_bytes(&text, MAX_BODY_BYTES)
    });
    store
        .log_call(&CallInput {
            parent_id: trace.parent_call_id.clone(),
            trace_id: trace.trace_id.clone(),
            source: note.source,
            tool: note.tool.to_string(),
            title: clip_chars(&redact_secrets(note.title), MAX_TITLE_CHARS),
            detail: clip_chars(&redact_secrets(note.detail), 200),
            client_id: ctx.client.clone(),
            session_id: ctx.session_id().to_string(),
            project_id: ctx.project_id().map(str::to_string),
            bot_id: ctx.bot_id().map(str::to_string),
            ok: note.ok,
            duration_us: note.started.elapsed().as_micros() as i64,
            tokens_est: (note.returned_bytes / 4) as i64,
            body,
        })
        .ok()
}

/// Fills in how a call logged at its start (see [`log`]) turned out. Like `log`, it
/// never fails the work it describes.
pub fn finish(
    store: &Store,
    call_id: &str,
    started: Instant,
    ok: bool,
    detail: &str,
    returned_bytes: usize,
    body: Option<Value>,
) {
    let _ = store.finish_call(
        call_id,
        &CallResult {
            ok,
            detail: clip_chars(&redact_secrets(detail), 200),
            duration_us: started.elapsed().as_micros() as i64,
            tokens_est: (returned_bytes / 4) as i64,
            body: body.map(|value| clip_bytes(&redact_secrets(&value.to_string()), MAX_BODY_BYTES)),
        },
    );
}

/// At most `max` characters on one line, with an ellipsis when something was cut.
pub fn clip_chars(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// At most `max` bytes, cut on a character boundary.
pub fn clip_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_logged_body_never_keeps_a_secret_and_stays_small() {
        let store = Store::open_in_memory().unwrap();
        let ctx = Ctx {
            client: "codex".into(),
            ..Default::default()
        };
        let call = log(
            &store,
            &ctx,
            &TraceCtx::default(),
            CallNote {
                source: CallSource::Mcp,
                tool: "fuli_save",
                title: "save the deploy note   with\nnewlines",
                detail: "applied",
                ok: true,
                started: Instant::now(),
                returned_bytes: 400,
                body: Some(json!({
                    "token": "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                    "pad": "x".repeat(40_000),
                })),
            },
        )
        .unwrap();
        assert_eq!(call.title, "save the deploy note with newlines");
        assert_eq!(call.tokens_est, 100);
        let body = store.call_body(&call.id).unwrap().unwrap();
        assert!(!body.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(body.len() <= MAX_BODY_BYTES + '…'.len_utf8());
    }

    #[test]
    fn clipping_respects_character_boundaries() {
        assert_eq!(clip_chars("一二三四五", 3), "一二…");
        assert_eq!(clip_bytes("一二三", 4), "一…");
        assert_eq!(clip_bytes("abc", 10), "abc");
    }
}
