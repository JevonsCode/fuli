//! Codex CLI and Codex desktop app (both write to `~/.codex`).
//!
//! - `sessions/**/rollout-*.jsonl`: live transcripts; first line is `session_meta`
//!   (`id`, `cwd`, `originator`, `source`). `originator` containing "Desktop" means the
//!   desktop app started it.
//! - `state_<n>.sqlite` `threads`: one row per thread incl. archived ones whose rollouts are
//!   compressed (`.jsonl.zst`) — gives title, first user message, cwd, times.
//! - `session_index.jsonl`: `{id, thread_name, updated_at}` rename log; the last line wins.
//!
//! Sub-agent threads (`source` is a JSON object with `subagent`) are skipped.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{content_text, has_table, open_ro, read_jsonl_ends, str_field};
use crate::text::{clean_prompt, clip, epoch_secs, iso_secs, path_terms, push_terms, terms_of};
use crate::{Client, SessionRecord};

const PROMPT_SAMPLE: usize = 600;

fn client_for(originator: &str) -> Client {
    if originator.to_ascii_lowercase().contains("desktop") {
        Client::CodexApp
    } else {
        Client::Codex
    }
}

fn is_subagent(source: Option<&Value>) -> bool {
    match source {
        Some(Value::Object(map)) => map.contains_key("subagent"),
        Some(Value::String(s)) => s.contains("subagent"),
        _ => false,
    }
}

pub(super) fn read_rollout(path: &Path) -> Option<SessionRecord> {
    let ends = read_jsonl_ends(path)?;
    let mut id = String::new();
    let mut cwd = String::new();
    let mut originator = String::new();
    let mut prompts: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    let mut first_ts = 0u64;
    let mut last_ts = 0u64;

    for v in ends.head.iter().chain(ends.tail.iter()) {
        let ts = iso_secs(str_field(v, "timestamp"));
        if ts > 0 {
            if first_ts == 0 || ts < first_ts {
                first_ts = ts;
            }
            last_ts = last_ts.max(ts);
        }
        let payload = v.get("payload");
        match str_field(v, "type") {
            "session_meta" => {
                let p = payload?;
                if is_subagent(p.get("source")) {
                    return None;
                }
                if id.is_empty() {
                    id = match str_field(p, "id") {
                        "" => str_field(p, "session_id").to_string(),
                        s => s.to_string(),
                    };
                }
                if cwd.is_empty() {
                    cwd = str_field(p, "cwd").to_string();
                }
                if originator.is_empty() {
                    originator = str_field(p, "originator").to_string();
                }
            }
            "event_msg" => {
                if let Some(p) = payload
                    && str_field(p, "type") == "user_message"
                    && let Some(clean) = clean_prompt(str_field(p, "message"))
                {
                    prompts.push(clip(clean, PROMPT_SAMPLE));
                }
            }
            "response_item" => {
                if let Some(p) = payload {
                    collect_patch_paths(p, &mut paths);
                    if prompts.is_empty()
                        && str_field(p, "role") == "user"
                        && let Some(text) = content_text(p.get("content"))
                        && let Some(clean) = clean_prompt(&text)
                    {
                        prompts.push(clip(clean, PROMPT_SAMPLE));
                    }
                }
            }
            _ => {}
        }
    }
    if id.is_empty() || cwd.is_empty() {
        return None;
    }
    let mut rec = SessionRecord::new(client_for(&originator), id);
    rec.cwd = cwd;
    rec.first_prompt = prompts.first().map(|p| clip(p, 120)).unwrap_or_default();
    rec.started_at = first_ts;
    rec.last_active_at = last_ts;
    let mut sample: Vec<&str> = prompts.iter().take(2).map(String::as_str).collect();
    sample.extend(prompts.iter().rev().take(3).map(String::as_str));
    for s in sample {
        push_terms(&mut rec.text_terms, s);
    }
    let cwd = rec.cwd.clone();
    rec.path_terms = path_terms(paths.iter().map(String::as_str), &cwd);
    Some(rec)
}

/// `apply_patch` inputs name the files they touch: `*** Update File: src/x.rs`.
fn collect_patch_paths(payload: &Value, out: &mut Vec<String>) {
    let text = payload
        .get("input")
        .or_else(|| payload.get("arguments"))
        .and_then(Value::as_str)
        .unwrap_or("");
    for marker in ["*** Update File: ", "*** Add File: "] {
        for rest in text.split(marker).skip(1) {
            if out.len() >= 40 {
                return;
            }
            let p = rest.split(['\n', '"']).next().unwrap_or("").trim();
            if !p.is_empty() && !out.iter().any(|x| x == p) {
                out.push(p.to_string());
            }
        }
    }
}

pub(super) fn read_state_db(path: &Path) -> Vec<SessionRecord> {
    let Some(conn) = open_ro(path) else {
        return Vec::new();
    };
    if !has_table(&conn, "threads") {
        return Vec::new();
    }
    // `name` / `originator` / `first_user_message` arrived in later schema versions.
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('threads')")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();
    let col = |name: &str, fallback: &str| {
        if cols.iter().any(|c| c == name) {
            format!("COALESCE({name}, '')")
        } else {
            fallback.to_string()
        }
    };
    let sql = format!(
        "SELECT id, cwd, title, {}, {}, {}, created_at, updated_at, archived, source FROM threads",
        col("name", "''"),
        col("first_user_message", "''"),
        col("originator", "''"),
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, String>(9)?,
        ))
    });
    let Ok(rows) = rows else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, cwd, title, name, first, originator, created, updated, archived, source) in
        rows.flatten()
    {
        if source.contains("subagent") || id.is_empty() {
            continue;
        }
        let mut rec = SessionRecord::new(client_for(&originator), id);
        rec.cwd = cwd;
        let shown = if name.trim().is_empty() { title } else { name };
        rec.title = clip(&shown, 80);
        rec.title_terms = terms_of(&clip(&shown, 200));
        if let Some(clean) = clean_prompt(&first) {
            rec.first_prompt = clip(clean, 120);
            rec.text_terms = terms_of(&clip(clean, PROMPT_SAMPLE));
        }
        rec.started_at = epoch_secs(created);
        rec.last_active_at = epoch_secs(updated);
        rec.archived = archived != 0;
        out.push(rec);
    }
    out
}

pub(super) fn read_names(path: &Path) -> Vec<SessionRecord> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut latest: HashMap<String, (String, u64)> = HashMap::new();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = str_field(&v, "id");
        let name = str_field(&v, "thread_name");
        if id.is_empty() || name.is_empty() {
            continue;
        }
        latest.insert(
            id.to_string(),
            (name.to_string(), iso_secs(str_field(&v, "updated_at"))),
        );
    }
    latest
        .into_iter()
        .map(|(id, (name, updated))| {
            let mut rec = SessionRecord::new(Client::Codex, id);
            rec.title = clip(&name, 80);
            rec.title_terms = terms_of(&name);
            rec.last_active_at = updated;
            rec
        })
        .collect()
}
