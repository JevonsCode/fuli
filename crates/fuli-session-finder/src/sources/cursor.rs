//! Cursor (IDE agent / composer chats).
//!
//! - `globalStorage/conversation-search.db` `conversations`: every local chat with its title,
//!   last update and archive flag; the FTS content table holds the chat body, of which only
//!   the first 600 characters are read, for terms.
//! - `workspaceStorage/<hash>/workspace.json` + `state.vscdb` key `composer.composerData`:
//!   which chats belong to which folder, with creation time and name.
//!
//! The index merges both by chat id.

use std::fs;
use std::path::Path;

use rusqlite::types::ValueRef;
use serde_json::Value;

use super::{has_table, open_ro, str_field};
use crate::text::{clip, epoch_secs, file_uri_to_path, terms_of};
use crate::{Client, SessionRecord};

pub(super) fn read_search_db(path: &Path) -> Vec<SessionRecord> {
    let Some(conn) = open_ro(path) else {
        return Vec::new();
    };
    if !has_table(&conn, "conversations") {
        return Vec::new();
    }
    let body = if has_table(&conn, "conversation_fts_content") {
        "(SELECT substr(COALESCE(f.c1, ''), 1, 600) FROM conversation_fts_content f
          WHERE f.id = c.fts_rowid)"
    } else {
        "''"
    };
    let sql = format!(
        "SELECT c.id, c.title, c.updated_at, c.is_archived, COALESCE({body}, '')
         FROM conversations c WHERE c.source = 'local'"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
        ))
    }) else {
        return Vec::new();
    };
    rows.flatten()
        .map(|(id, title, updated, archived, body)| {
            let mut rec = SessionRecord::new(Client::Cursor, id);
            rec.title = clip(&title, 80);
            rec.title_terms = terms_of(&title);
            rec.text_terms = terms_of(&body);
            rec.last_active_at = epoch_secs(updated);
            rec.archived = archived != 0;
            rec
        })
        .collect()
}

pub(super) fn read_workspace(dir: &Path) -> Vec<SessionRecord> {
    let folder = fs::read_to_string(dir.join("workspace.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| file_uri_to_path(str_field(&v, "folder")))
        .unwrap_or_default();
    let Some(conn) = open_ro(&dir.join("state.vscdb")) else {
        return Vec::new();
    };
    if !has_table(&conn, "ItemTable") {
        return Vec::new();
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'composer.composerData'",
            [],
            |r| {
                Ok(match r.get_ref(0)? {
                    ValueRef::Text(t) | ValueRef::Blob(t) => {
                        Some(String::from_utf8_lossy(t).into_owned())
                    }
                    _ => None,
                })
            },
        )
        .ok()
        .flatten();
    let Some(v) = raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()) else {
        return Vec::new();
    };
    let Some(all) = v.get("allComposers").and_then(Value::as_array) else {
        return Vec::new();
    };
    let num = |c: &Value, k: &str| epoch_secs(c.get(k).and_then(Value::as_i64).unwrap_or(0));
    all.iter()
        .filter_map(|c| {
            let id = str_field(c, "composerId");
            if id.is_empty() || c.get("isDraft").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let mut rec = SessionRecord::new(Client::Cursor, id);
            rec.cwd = folder.clone();
            let name = str_field(c, "name");
            rec.title = clip(name, 80);
            rec.title_terms = terms_of(name);
            rec.text_terms = terms_of(str_field(c, "subtitle"));
            rec.started_at = num(c, "createdAt");
            rec.last_active_at = num(c, "lastUpdatedAt");
            rec.archived = c
                .get("isArchived")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(rec)
        })
        .collect()
}
