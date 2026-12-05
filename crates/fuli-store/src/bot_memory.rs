//! A bot's own notes. They follow the bot across projects and clients, and only that bot
//! finds them in search.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{BotMemory, HitKind, TargetKind, new_id, now_rfc3339};

use crate::error::{StoreError, StoreResult};
use crate::index::IndexEntry;
use crate::store::{Store, not_found, require_text};

const MEMORY_COLS: &str = "id, bot_id, title, body, pinned, revision, created_at, updated_at";

fn row_to_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotMemory> {
    Ok(BotMemory {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        title: r.get(2)?,
        body: r.get(3)?,
        pinned: r.get(4)?,
        revision: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

impl Store {
    /// Adds a note to a bot's memory, or rewrites one (`id` given), raising its revision.
    pub fn save_bot_memory(
        &self,
        bot_id: &str,
        id: Option<&str>,
        title: &str,
        body: &str,
        pinned: bool,
    ) -> StoreResult<BotMemory> {
        let title = require_text("note title", title)?;
        self.require_bot(bot_id)?;
        self.in_transaction(|s| {
            let now = now_rfc3339();
            let id = match id {
                Some(id) => {
                    let current = s
                        .get_bot_memory(id)?
                        .ok_or_else(|| not_found("bot memory", id))?;
                    if current.bot_id != bot_id {
                        return Err(StoreError::InvalidInput(format!(
                            "note {id} belongs to another bot"
                        )));
                    }
                    s.conn.execute(
                        "UPDATE bot_memory SET title = ?2, body = ?3, pinned = ?4,
                             revision = revision + 1, updated_at = ?5
                         WHERE id = ?1",
                        params![id, title, body, pinned, now],
                    )?;
                    id.to_string()
                }
                None => {
                    let id = new_id();
                    s.conn.execute(
                        "INSERT INTO bot_memory (id, bot_id, title, body, pinned, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                        params![id, bot_id, title, body, pinned, now],
                    )?;
                    id
                }
            };
            s.index_put(&IndexEntry {
                kind: HitKind::BotMemory,
                ref_id: &id,
                project_id: None,
                bot_id: Some(bot_id),
                title: &title,
                aliases: &[],
                body,
            })?;
            s.get_bot_memory(&id)?
                .ok_or_else(|| not_found("bot memory", &id))
        })
    }

    pub fn get_bot_memory(&self, id: &str) -> StoreResult<Option<BotMemory>> {
        self.conn
            .query_row(
                &format!("SELECT {MEMORY_COLS} FROM bot_memory WHERE id = ?1"),
                [id],
                row_to_memory,
            )
            .optional()
            .map_err(Into::into)
    }

    /// A bot's notes, pinned first, then the most recently changed.
    pub fn list_bot_memory(&self, bot_id: &str, pinned_only: bool) -> StoreResult<Vec<BotMemory>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM bot_memory WHERE bot_id = ?1 AND (?2 = 0 OR pinned = 1)
             ORDER BY pinned DESC, updated_at DESC, rowid DESC"
        ))?;
        let rows = stmt
            .query_map(params![bot_id, pinned_only], row_to_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_bot_memory(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| s.delete_bot_memory_inner(id))
    }

    /// Deletes a note with its index entry, evidence and edges. Assumes a transaction.
    pub(crate) fn delete_bot_memory_inner(&self, id: &str) -> StoreResult<()> {
        let changed = self
            .conn
            .execute("DELETE FROM bot_memory WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(not_found("bot memory", id));
        }
        self.index_remove(HitKind::BotMemory, id)?;
        self.remove_links(TargetKind::BotMemory, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexFilter;
    use crate::test_support::{bot, store};

    #[test]
    fn a_rewrite_raises_the_revision_and_replaces_what_search_finds() {
        let s = store();
        let b = bot(&s, "A");
        let note = s
            .save_bot_memory(&b.id, None, "release steps", "tag first", false)
            .unwrap();
        assert_eq!(note.revision, 1);
        let again = s
            .save_bot_memory(
                &b.id,
                Some(&note.id),
                "release steps",
                "build then tag",
                true,
            )
            .unwrap();
        assert_eq!(again.revision, 2);
        assert!(again.pinned);
        let mine = IndexFilter {
            bot_id: Some(&b.id),
            ..Default::default()
        };
        assert_eq!(s.index_search("build", &mine, 10).unwrap().len(), 1);
        assert!(s.index_search("first", &mine, 10).unwrap().is_empty());
        let hit = &s.index_search("release", &mine, 10).unwrap()[0];
        assert_eq!(hit.bot_id.as_deref(), Some(b.id.as_str()));
        assert_eq!(hit.project_id, None);
    }

    #[test]
    fn another_bots_note_cannot_be_rewritten_and_missing_notes_are_not_found() {
        let s = store();
        let a = bot(&s, "A");
        let b = bot(&s, "B");
        let note = s.save_bot_memory(&a.id, None, "t", "b", false).unwrap();
        assert!(matches!(
            s.save_bot_memory(&b.id, Some(&note.id), "t", "x", false),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.save_bot_memory(&a.id, Some("missing"), "t", "x", false),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.save_bot_memory(&a.id, None, " ", "x", false),
            Err(StoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn pinned_only_lists_just_the_pinned_notes_and_delete_clears_the_index() {
        let s = store();
        let b = bot(&s, "A");
        let pinned = s
            .save_bot_memory(&b.id, None, "pinned one", "x", true)
            .unwrap();
        s.save_bot_memory(&b.id, None, "loose one", "y", false)
            .unwrap();
        assert_eq!(s.list_bot_memory(&b.id, false).unwrap().len(), 2);
        let only = s.list_bot_memory(&b.id, true).unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].id, pinned.id);
        s.delete_bot_memory(&pinned.id).unwrap();
        assert!(
            s.index_search("pinned", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            s.delete_bot_memory(&pinned.id),
            Err(StoreError::NotFound(_))
        ));
    }
}
