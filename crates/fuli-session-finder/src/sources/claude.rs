//! Claude Code transcripts (`~/.claude/projects/*/<id>.jsonl`) and Claude Desktop "Code"
//! session metadata (`claude-code-sessions/*/*/local_<id>.json`).
//!
//! A Desktop session runs a Claude Code session underneath (`cliSessionId`); the index merges
//! the two so the transcript's prompts and touched files count toward the Desktop entry.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{content_text, read_jsonl_ends, str_field};
use crate::text::{clean_prompt, clip, iso_secs, path_terms, push_terms, terms_of};
use crate::{Client, SessionRecord};

/// Most file paths kept per session.
const MAX_PATHS: usize = 40;
/// Characters of each user prompt used for term extraction.
const PROMPT_SAMPLE: usize = 600;

pub(super) fn read_transcript(path: &Path) -> Option<SessionRecord> {
    let ends = read_jsonl_ends(path)?;
    let mut session_id = path.file_stem()?.to_str()?.to_string();
    let mut cwd = String::new();
    let mut entrypoint = String::new();
    let mut title = String::new();
    let mut custom_title = String::new();
    let mut prompts: Vec<String> = Vec::new();
    let mut last_prompt = String::new();
    let mut paths: Vec<String> = Vec::new();
    let mut first_ts = 0u64;
    let mut last_ts = 0u64;

    for v in ends.head.iter().chain(ends.tail.iter()) {
        if let Some(sid) = v.get("sessionId").and_then(Value::as_str)
            && !sid.trim().is_empty()
        {
            session_id = sid.trim().to_string();
        }
        if cwd.is_empty() {
            cwd = str_field(v, "cwd").to_string();
        }
        if entrypoint.is_empty() {
            entrypoint = str_field(v, "entrypoint").to_string();
        }
        let ts = iso_secs(str_field(v, "timestamp"));
        if ts > 0 {
            if first_ts == 0 || ts < first_ts {
                first_ts = ts;
            }
            last_ts = last_ts.max(ts);
        }
        match str_field(v, "type") {
            "user" if v.get("isMeta").and_then(Value::as_bool) != Some(true) => {
                if let Some(text) = content_text(v.get("message").and_then(|m| m.get("content")))
                    && let Some(clean) = clean_prompt(&text)
                {
                    prompts.push(clip(clean, PROMPT_SAMPLE));
                }
            }
            "assistant" => collect_tool_paths(v, &mut paths),
            "ai-title" => title = str_field(v, "aiTitle").to_string(),
            "custom-title" => custom_title = str_field(v, "customTitle").to_string(),
            "summary" if title.is_empty() => title = str_field(v, "summary").to_string(),
            "last-prompt" => last_prompt = str_field(v, "lastPrompt").to_string(),
            _ => {}
        }
        if let Some(p) = v.get("trackingPath").and_then(Value::as_str)
            && paths.len() < MAX_PATHS
        {
            paths.push(p.to_string());
        }
    }

    if cwd.is_empty() || (prompts.is_empty() && title.is_empty() && custom_title.is_empty()) {
        return None;
    }
    let title = if custom_title.is_empty() {
        title
    } else {
        custom_title
    };
    // `entrypoint: claude-desktop` means Claude Desktop started it; without the Desktop
    // metadata file it can still be resumed from a terminal by this id.
    let client = if entrypoint == "claude-desktop" {
        Client::ClaudeDesktop
    } else {
        Client::ClaudeCode
    };
    let mut rec = SessionRecord::new(client, session_id);
    rec.cwd = cwd;
    rec.title = clip(&title, 80);
    rec.first_prompt = prompts.first().map(|p| clip(p, 120)).unwrap_or_default();
    rec.started_at = first_ts;
    rec.last_active_at = if last_ts > 0 { last_ts } else { first_ts };
    rec.title_terms = terms_of(&title);
    // First prompt plus the latest few: what the session started as and where it ended up.
    let mut sample: Vec<&str> = prompts.iter().take(2).map(String::as_str).collect();
    sample.extend(prompts.iter().rev().take(3).map(String::as_str));
    if let Some(lp) = clean_prompt(&last_prompt) {
        sample.push(lp);
    }
    for s in sample {
        push_terms(&mut rec.text_terms, &clip(s, PROMPT_SAMPLE));
    }
    let cwd = rec.cwd.clone();
    rec.path_terms = path_terms(paths.iter().map(String::as_str), &cwd);
    Some(rec)
}

fn collect_tool_paths(v: &Value, out: &mut Vec<String>) {
    let Some(items) = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for item in items {
        if out.len() >= MAX_PATHS {
            return;
        }
        if item.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(input) = item.get("input") else {
            continue;
        };
        for key in ["file_path", "notebook_path", "path"] {
            if let Some(p) = input.get(key).and_then(Value::as_str)
                && !p.is_empty()
                && !out.iter().any(|x| x == p)
            {
                out.push(p.to_string());
            }
        }
    }
}

pub(super) fn read_desktop(path: &Path) -> Option<SessionRecord> {
    let raw = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let sid = str_field(&v, "sessionId");
    if !sid.starts_with("local_") {
        return None;
    }
    let cwd = match str_field(&v, "cwd") {
        "" => str_field(&v, "originCwd"),
        c => c,
    };
    let mut rec = SessionRecord::new(Client::ClaudeDesktop, sid);
    let cli = str_field(&v, "cliSessionId");
    if !cli.is_empty() {
        rec.link_id = Some(cli.to_string());
    }
    rec.cwd = cwd.to_string();
    let title = str_field(&v, "title");
    rec.title = clip(title, 80);
    rec.title_terms = terms_of(title);
    rec.started_at =
        crate::text::epoch_secs(v.get("createdAt").and_then(Value::as_i64).unwrap_or(0));
    rec.last_active_at = crate::text::epoch_secs(
        v.get("lastActivityAt")
            .or_else(|| v.get("lastFocusedAt"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
    );
    rec.archived = v
        .get("isArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(rec)
}
