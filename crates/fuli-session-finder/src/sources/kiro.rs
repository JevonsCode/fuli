//! Kiro CLI (`kiro-cli`): v1 metadata files `~/.kiro/sessions/cli/<id>.json`
//! (`session_id`, `cwd`, `created_at`, `updated_at`, `title`) and v3 session folders
//! `~/.kiro/sessions/<store>/sess_<id>/{session.json,messages.jsonl}`.
//!
//! v1 sessions with neither a title nor any user turn are empty shells and are skipped.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{read_jsonl_ends, str_field};
use crate::text::{clean_prompt, clip, iso_secs, push_terms, terms_of};
use crate::{Client, SessionRecord};

pub(super) fn read_cli(path: &Path) -> Option<SessionRecord> {
    let v: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let id = str_field(&v, "session_id");
    let cwd = str_field(&v, "cwd");
    let title = str_field(&v, "title");
    let turns = v
        .pointer("/session_state/conversation_metadata/user_turn_metadatas")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if id.is_empty() || cwd.is_empty() || (title.is_empty() && turns == 0) {
        return None;
    }
    let mut rec = SessionRecord::new(Client::Kiro, id);
    rec.cwd = cwd.to_string();
    rec.title = clip(title, 80);
    rec.title_terms = terms_of(title);
    rec.started_at = iso_secs(str_field(&v, "created_at"));
    rec.last_active_at = iso_secs(str_field(&v, "updated_at")).max(rec.started_at);
    Some(rec)
}

pub(super) fn read_v3(dir: &Path) -> Option<SessionRecord> {
    let v: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("session.json")).ok()?).ok()?;
    let id = str_field(&v, "id");
    if id.is_empty() {
        return None;
    }
    let cwd = v
        .get("workspacePaths")
        .or_else(|| v.get("rootPaths"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut rec = SessionRecord::new(Client::Kiro, id);
    rec.cwd = cwd.to_string();
    let title = str_field(&v, "title");
    rec.title = clip(title, 80);
    rec.title_terms = terms_of(title);
    rec.started_at = iso_secs(str_field(&v, "createdAt"));
    rec.last_active_at = iso_secs(str_field(&v, "lastModifiedAt")).max(rec.started_at);
    if let Some(ends) = read_jsonl_ends(&dir.join("messages.jsonl")) {
        let prompts: Vec<String> = ends
            .head
            .iter()
            .chain(ends.tail.iter())
            .filter_map(|m| m.get("payload"))
            .filter(|p| str_field(p, "type") == "user")
            .filter_map(|p| clean_prompt(str_field(p, "content")).map(|c| clip(c, 600)))
            .collect();
        rec.first_prompt = prompts.first().map(|p| clip(p, 120)).unwrap_or_default();
        for p in prompts.iter().take(2).chain(prompts.iter().rev().take(3)) {
            push_terms(&mut rec.text_terms, p);
        }
    }
    if rec.title.is_empty() && rec.first_prompt.is_empty() {
        return None;
    }
    Some(rec)
}
