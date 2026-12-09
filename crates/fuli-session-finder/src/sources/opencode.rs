//! OpenCode: `~/.local/share/opencode/opencode.db` (`session` and the newer `session_v2`
//! tables; child sessions with a `parent_id` are sub-agents and skipped), plus the legacy
//! one-JSON-file-per-session layout under `storage/session/`.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{has_table, open_ro, str_field};
use crate::text::{clip, epoch_secs, terms_of};
use crate::{Client, SessionRecord};

pub(super) fn read_db(path: &Path) -> Vec<SessionRecord> {
    let Some(conn) = open_ro(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for table in ["session_v2", "session"] {
        if !has_table(&conn, table) {
            continue;
        }
        let sql = format!(
            "SELECT id, directory, COALESCE(title, ''), time_created, time_updated,
                    time_archived IS NOT NULL
             FROM {table} WHERE parent_id IS NULL"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
            ))
        }) else {
            continue;
        };
        for (id, dir, title, created, updated, archived) in rows.flatten() {
            let mut rec = SessionRecord::new(Client::OpenCode, id);
            rec.cwd = dir;
            rec.title = clip(&title, 80);
            rec.title_terms = terms_of(&title);
            rec.started_at = epoch_secs(created);
            rec.last_active_at = epoch_secs(updated);
            rec.archived = archived;
            out.push(rec);
        }
    }
    out
}

pub(super) fn read_legacy(path: &Path) -> Option<SessionRecord> {
    let v: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let id = str_field(&v, "id");
    let dir = match str_field(&v, "directory") {
        "" => str_field(&v, "cwd"),
        d => d,
    };
    if id.is_empty() || dir.is_empty() || !v.get("parentID").is_none_or(Value::is_null) {
        return None;
    }
    let mut rec = SessionRecord::new(Client::OpenCode, id);
    rec.cwd = dir.to_string();
    let title = str_field(&v, "title");
    rec.title = clip(title, 80);
    rec.title_terms = terms_of(title);
    let time = v.get("time");
    let t = |k: &str| {
        epoch_secs(
            time.and_then(|t| t.get(k))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        )
    };
    rec.started_at = t("created");
    rec.last_active_at = t("updated").max(rec.started_at);
    Some(rec)
}
