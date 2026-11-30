//! What each session just did: one row per turn (the person's message, the reply, the files
//! it changed, which client and model). Other sessions of the same FULI Bot read the recent
//! rows at the start of their next turn, so work done in Claude Code a minute ago is known
//! in OpenCode.
//!
//! Rows are short (prompt and reply are clipped) and only the newest `TURNS_KEEP_PER_BOT` of each bot are kept.

use rusqlite::{OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

use crate::{FuliStore, StoreResult};
use fuli_domain::{new_id, now_rfc3339};

pub const TURN_PROMPT_MAX_CHARS: usize = 1200;
pub const TURN_REPLY_MAX_CHARS: usize = 1500;
pub const TURN_FILES_MAX: usize = 30;
pub const TURNS_KEEP_PER_BOT: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurn {
    pub id: String,
    pub agent_id: Option<String>,
    pub client_id: String,
    pub session_id: String,
    pub model: String,
    pub cwd: String,
    pub prompt: String,
    pub reply: String,
    pub files: Vec<String>,
    pub started_at: String,
    /// Empty while the turn is still running.
    pub ended_at: String,
}

fn clip_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

const TURN_COLS: &str = "id, agent_id, client_id, session_id, model, cwd, prompt, reply, \
    files_json, started_at, ended_at";

fn row_to_turn(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionTurn> {
    let files: String = r.get(8)?;
    Ok(SessionTurn {
        id: r.get(0)?,
        agent_id: r.get(1)?,
        client_id: r.get(2)?,
        session_id: r.get(3)?,
        model: r.get(4)?,
        cwd: r.get(5)?,
        prompt: r.get(6)?,
        reply: r.get(7)?,
        files: serde_json::from_str(&files).unwrap_or_default(),
        started_at: r.get(9)?,
        ended_at: r.get(10)?,
    })
}

impl FuliStore {
    /// A turn starts: the person's message arrived (UserPromptSubmit).
    pub fn start_session_turn(
        &self,
        client_id: &str,
        session_id: &str,
        agent_id: Option<&str>,
        cwd: &str,
        prompt: &str,
        model: Option<&str>,
    ) -> StoreResult<String> {
        let id = new_id();
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        let model = match model {
            Some(m) => {
                self.set_session_model(client_id, session_id, m)?;
                m.to_string()
            }
            None => self
                .session_model(client_id, session_id)?
                .unwrap_or_default(),
        };
        self.conn.execute(
            "INSERT INTO session_turns (id, agent_id, client_id, session_id, model, cwd, prompt,
                reply, files_json, started_at, ended_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '[]', ?8, '')",
            params![
                id,
                agent_id,
                client_id,
                session_id,
                model,
                cwd,
                clip_chars(prompt, TURN_PROMPT_MAX_CHARS),
                now_rfc3339()
            ],
        )?;
        Ok(id)
    }

    /// A turn ends: fill in the reply and changed files on this session's open turn, or
    /// record a reply-only turn when its start was not seen.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_session_turn(
        &self,
        client_id: &str,
        session_id: &str,
        agent_id: Option<&str>,
        cwd: &str,
        reply: &str,
        files: &[String],
        model: Option<&str>,
    ) -> StoreResult<String> {
        let files: Vec<&String> = files.iter().take(TURN_FILES_MAX).collect();
        let files_json = serde_json::to_string(&files)?;
        let reply = clip_chars(reply, TURN_REPLY_MAX_CHARS);
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        let now = now_rfc3339();
        let open: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM session_turns
                 WHERE client_id = ?1 AND session_id = ?2 AND ended_at = ''
                 ORDER BY started_at DESC, rowid DESC LIMIT 1",
                params![client_id, session_id],
                |r| r.get(0),
            )
            .optional()?;
        let id = match open {
            Some(id) => {
                self.conn.execute(
                    "UPDATE session_turns SET reply = ?2, files_json = ?3, ended_at = ?4,
                        model = COALESCE(?5, model)
                     WHERE id = ?1",
                    params![id, reply, files_json, now, model],
                )?;
                id
            }
            None => {
                let id = new_id();
                self.conn.execute(
                    "INSERT INTO session_turns (id, agent_id, client_id, session_id, model, cwd,
                        prompt, reply, files_json, started_at, ended_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?9)",
                    params![
                        id,
                        agent_id,
                        client_id,
                        session_id,
                        model.unwrap_or_default(),
                        cwd,
                        reply,
                        files_json,
                        now
                    ],
                )?;
                id
            }
        };
        if let Some(m) = model {
            self.set_session_model(client_id, session_id, m)?;
        }
        Ok(id)
    }

    /// Recent turns of a FULI Bot's other sessions (newest first), started after `since`.
    pub fn list_recent_turns_for_agent(
        &self,
        agent_id: &str,
        exclude_client: &str,
        exclude_session: &str,
        since: &str,
        limit: usize,
    ) -> StoreResult<Vec<SessionTurn>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TURN_COLS} FROM session_turns
             WHERE agent_id = ?1 AND NOT (client_id = ?2 AND session_id = ?3)
               AND started_at >= ?4
             ORDER BY started_at DESC, rowid DESC LIMIT ?5"
        ))?;
        let rows = stmt.query_map(
            params![
                agent_id,
                exclude_client,
                exclude_session,
                since,
                limit as i64
            ],
            row_to_turn,
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Turns of one session, oldest first.
    pub fn list_session_turns(
        &self,
        client_id: &str,
        session_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<SessionTurn>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TURN_COLS} FROM (
                SELECT *, rowid AS rid FROM session_turns WHERE client_id = ?1 AND session_id = ?2
                ORDER BY started_at DESC, rowid DESC LIMIT ?3)
             ORDER BY started_at ASC, rid ASC"
        ))?;
        let rows = stmt.query_map(params![client_id, session_id, limit as i64], row_to_turn)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The model a session last ran with, if known.
    pub fn session_model(&self, client_id: &str, session_id: &str) -> StoreResult<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT model FROM sessions WHERE client_id = ?1 AND session_id = ?2",
                params![client_id, session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .filter(|m| !m.is_empty()))
    }

    pub fn set_session_model(
        &self,
        client_id: &str,
        session_id: &str,
        model: &str,
    ) -> StoreResult<()> {
        let model = model.trim();
        if model.is_empty() {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE sessions SET model = ?3 WHERE client_id = ?1 AND session_id = ?2",
            params![client_id, session_id, model],
        )?;
        Ok(())
    }

    /// Keep the newest `keep_per_bot` turns of each FULI Bot (and of unassigned sessions);
    /// age alone never removes a turn.
    pub fn prune_session_turns(&self, keep_per_bot: usize) -> StoreResult<usize> {
        Ok(self.conn.execute(
            "DELETE FROM session_turns WHERE id IN (
                SELECT id FROM (
                    SELECT id, ROW_NUMBER() OVER (
                        PARTITION BY COALESCE(agent_id, '')
                        ORDER BY started_at DESC, rowid DESC) AS n
                    FROM session_turns)
                WHERE n > ?1)",
            [keep_per_bot as i64],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_starts_finishes_and_other_sessions_see_it() {
        let store = FuliStore::open_in_memory().unwrap();
        let bot = store.create_agent("演示", "", "zh-CN", "").unwrap();
        store
            .upsert_session("claude-code", "s1", Some(&bot.id), None, "/w", None)
            .unwrap();
        store
            .start_session_turn(
                "claude-code",
                "s1",
                Some(&bot.id),
                "/w",
                "把按钮改成蓝色",
                None,
            )
            .unwrap();
        store
            .finish_session_turn(
                "claude-code",
                "s1",
                Some(&bot.id),
                "/w",
                "改好了",
                &["src/login.tsx".into()],
                Some("claude-opus-5-5"),
            )
            .unwrap();
        assert_eq!(
            store.session_model("claude-code", "s1").unwrap().as_deref(),
            Some("claude-opus-5-5")
        );

        let seen = store
            .list_recent_turns_for_agent(&bot.id, "opencode", "o1", "2000-01-01T00:00:00Z", 5)
            .unwrap();
        assert_eq!(seen.len(), 1);
        // A model given when the turn starts is kept for the session too.
        store
            .upsert_session("codex", "x1", None, None, "/w", None)
            .unwrap();
        store
            .start_session_turn("codex", "x1", None, "/w", "hi", Some("gpt-x"))
            .unwrap();
        assert_eq!(
            store.session_model("codex", "x1").unwrap().as_deref(),
            Some("gpt-x")
        );
        let t = &seen[0];
        assert_eq!(
            (t.prompt.as_str(), t.reply.as_str(), t.model.as_str()),
            ("把按钮改成蓝色", "改好了", "claude-opus-5-5")
        );
        assert_eq!(t.files, ["src/login.tsx"]);
        assert!(!t.ended_at.is_empty());
        // The session itself does not get its own turns back.
        assert!(
            store
                .list_recent_turns_for_agent(
                    &bot.id,
                    "claude-code",
                    "s1",
                    "2000-01-01T00:00:00Z",
                    5
                )
                .unwrap()
                .is_empty()
        );
        // The next turn of the same session reuses the known model.
        store
            .start_session_turn("claude-code", "s1", Some(&bot.id), "/w", "再改一下", None)
            .unwrap();
        let mine = store.list_session_turns("claude-code", "s1", 10).unwrap();
        assert_eq!(mine.len(), 2);
        assert_eq!(mine[1].model, "claude-opus-5-5");
        assert!(mine[1].ended_at.is_empty());
    }

    #[test]
    fn pruning_keeps_the_newest_turns_of_each_bot() {
        let store = FuliStore::open_in_memory().unwrap();
        let a = store.create_agent("甲", "", "zh-CN", "").unwrap().id;
        let b = store.create_agent("乙", "", "zh-CN", "").unwrap().id;
        for i in 0..5 {
            store
                .start_session_turn("codex", "c1", Some(&a), "/w", &format!("a{i}"), None)
                .unwrap();
        }
        store
            .start_session_turn("codex", "c2", Some(&b), "/w", "b0", None)
            .unwrap();
        assert_eq!(store.prune_session_turns(2).unwrap(), 3);
        let a = store.list_session_turns("codex", "c1", 10).unwrap();
        assert_eq!(
            a.iter().map(|t| t.prompt.as_str()).collect::<Vec<_>>(),
            ["a3", "a4"]
        );
        assert_eq!(
            store.list_session_turns("codex", "c2", 10).unwrap().len(),
            1
        );
    }

    #[test]
    fn long_text_is_clipped() {
        let store = FuliStore::open_in_memory().unwrap();
        let long = "字".repeat(5000);
        store
            .start_session_turn("codex", "c1", None, "/w", &long, None)
            .unwrap();
        let t = &store.list_session_turns("codex", "c1", 1).unwrap()[0];
        assert_eq!(t.prompt.chars().count(), TURN_PROMPT_MAX_CHARS + 1);
    }
}
