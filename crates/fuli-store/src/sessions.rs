//! Sessions: one row per client conversation, naming its project, bot and board row.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{Session, SessionControl, normalize_client_id, normalize_dir_path, now_rfc3339};

use crate::error::StoreResult;
use crate::store::{Store, given, not_found, parse_column, require_changed, require_text};

const SESSION_COLS: &str = "client_id, session_id, project_id, bot_id, work_item_id, cwd, model, \
     control, created_at, updated_at";

fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        client_id: r.get(0)?,
        session_id: r.get(1)?,
        project_id: r.get(2)?,
        bot_id: r.get(3)?,
        work_item_id: r.get(4)?,
        cwd: r.get(5)?,
        model: r.get(6)?,
        control: parse_column(r.get(7)?, SessionControl::parse, "session control")?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

impl Store {
    /// Creates the session row or refreshes it. A `None` or empty argument never erases
    /// a value already stored.
    pub fn touch_session(
        &self,
        client_id: &str,
        session_id: &str,
        cwd: &str,
        model: &str,
        project_id: Option<&str>,
        bot_id: Option<&str>,
    ) -> StoreResult<Session> {
        let client = normalize_client_id(client_id);
        let session_id = require_text("session id", session_id)?;
        let cwd = if cwd.trim().is_empty() {
            String::new()
        } else {
            normalize_dir_path(cwd)
        };
        self.in_transaction(|s| {
            let had_project = s
                .get_session(&client, &session_id)?
                .is_some_and(|x| x.project_id.is_some());
            s.conn.execute(
                "INSERT INTO sessions (client_id, session_id, project_id, bot_id, cwd, model, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT(client_id, session_id) DO UPDATE SET
                     project_id = COALESCE(excluded.project_id, project_id),
                     bot_id = COALESCE(excluded.bot_id, bot_id),
                     cwd = CASE WHEN excluded.cwd = '' THEN cwd ELSE excluded.cwd END,
                     model = CASE WHEN excluded.model = '' THEN model ELSE excluded.model END,
                     updated_at = excluded.updated_at",
                params![
                    client,
                    session_id,
                    given(project_id),
                    given(bot_id),
                    cwd,
                    model.trim(),
                    now_rfc3339()
                ],
            )?;
            if let (false, Some(project)) = (had_project, given(project_id)) {
                s.file_turns_under_project(&client, &session_id, &project)?;
            }
            s.get_session(&client, &session_id)?
                .ok_or_else(|| not_found("session", &session_id))
        })
    }

    pub fn get_session(&self, client_id: &str, session_id: &str) -> StoreResult<Option<Session>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {SESSION_COLS} FROM sessions WHERE client_id = ?1 AND session_id = ?2"
                ),
                params![normalize_client_id(client_id), session_id],
                row_to_session,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn set_session_control(
        &self,
        client_id: &str,
        session_id: &str,
        control: SessionControl,
    ) -> StoreResult<Session> {
        self.set_session_column(client_id, session_id, "control", Some(control.as_str()))
    }

    /// Names (or, with `None`, forgets) the bot speaking in a session.
    pub fn set_session_bot(
        &self,
        client_id: &str,
        session_id: &str,
        bot_id: Option<&str>,
    ) -> StoreResult<Session> {
        self.set_session_column(client_id, session_id, "bot_id", bot_id)
    }

    pub fn set_session_project(
        &self,
        client_id: &str,
        session_id: &str,
        project_id: Option<&str>,
    ) -> StoreResult<Session> {
        self.in_transaction(|s| {
            let had_project = s
                .get_session(client_id, session_id)?
                .is_some_and(|x| x.project_id.is_some());
            let session = s.set_session_column(client_id, session_id, "project_id", project_id)?;
            if let (false, Some(project)) = (had_project, &session.project_id) {
                s.file_turns_under_project(&session.client_id, session_id, project)?;
            }
            Ok(session)
        })
    }

    /// A conversation that began outside any project and then got one (its folder was
    /// added to a project, say): the turns tidying has not read yet join that project
    /// with it, so what was said before belongs where the work is. Turns already tidied
    /// stay as they were read. Assumes a transaction.
    fn file_turns_under_project(
        &self,
        client: &str,
        session_id: &str,
        project_id: &str,
    ) -> StoreResult<()> {
        let moved: Vec<String> = self
            .conn
            .prepare(
                "UPDATE episodes SET project_id = ?3
                 WHERE client_id = ?1 AND session_id = ?2 AND project_id IS NULL AND tidy_run_id = ''
                 RETURNING id",
            )?
            .query_map(params![client, session_id, project_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in moved {
            self.reindex_finished_episode(&id)?;
        }
        Ok(())
    }

    pub fn set_session_work_item(
        &self,
        client_id: &str,
        session_id: &str,
        work_item_id: Option<&str>,
    ) -> StoreResult<Session> {
        self.set_session_column(client_id, session_id, "work_item_id", work_item_id)
    }

    /// `column` is one of the fixed names above, never caller input.
    fn set_session_column(
        &self,
        client_id: &str,
        session_id: &str,
        column: &str,
        value: Option<&str>,
    ) -> StoreResult<Session> {
        let client = normalize_client_id(client_id);
        let changed = self.conn.execute(
            &format!(
                "UPDATE sessions SET {column} = ?3, updated_at = ?4 WHERE client_id = ?1 AND session_id = ?2"
            ),
            params![client, session_id, given(value), now_rfc3339()],
        )?;
        require_changed(changed, "session", &format!("{client}/{session_id}"))?;
        self.get_session(&client, session_id)?
            .ok_or_else(|| not_found("session", session_id))
    }

    /// Sessions of a project and/or bot (both optional), most recently active first.
    /// The session a bot worked in last, in any client.
    pub fn latest_session_of_bot(&self, bot_id: &str) -> StoreResult<Option<Session>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {SESSION_COLS} FROM sessions WHERE bot_id = ?1
                     ORDER BY updated_at DESC, rowid DESC LIMIT 1"
                ),
                [bot_id],
                row_to_session,
            )
            .optional()
            .map_err(Into::into)
    }

    /// The session a client touched last, in `cwd` when one is given. For callers that
    /// cannot say which session they are (a tool call often cannot).
    pub fn latest_session_of_client(
        &self,
        client_id: &str,
        cwd: Option<&str>,
    ) -> StoreResult<Option<Session>> {
        let cwd = given(cwd).map(|c| normalize_dir_path(&c));
        self.conn
            .query_row(
                &format!(
                    "SELECT {SESSION_COLS} FROM sessions
                     WHERE client_id = ?1 AND (?2 IS NULL OR cwd = ?2)
                     ORDER BY updated_at DESC, rowid DESC LIMIT 1"
                ),
                params![normalize_client_id(client_id), cwd],
                row_to_session,
            )
            .optional()
            .map_err(Into::into)
    }

    /// This session, when it is in the middle of a turn begun since `since` and no other
    /// conversation of the same client in the same folder has begun a turn since. A turn
    /// the person broke off (Esc in Claude Code) never gets an end, so an open turn alone
    /// does not show the conversation is still going: once another one starts in that
    /// folder, the old one was most likely cleared. Two windows of one client in the same
    /// folder are a known limit: while both are mid-turn only the one that began later is
    /// believed, until the other begins its next turn.
    pub fn session_if_in_a_turn(
        &self,
        client_id: &str,
        session_id: &str,
        since: &str,
    ) -> StoreResult<Option<Session>> {
        let client = normalize_client_id(client_id);
        let in_a_turn: bool = self.conn.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM episodes e
                 WHERE e.client_id = ?1 AND e.session_id = ?2 AND e.ended_at = ''
                   AND e.started_at >= ?3
                   AND e.seq = (SELECT MAX(seq) FROM episodes
                                WHERE client_id = e.client_id AND session_id = e.session_id)
                   AND NOT EXISTS (
                       SELECT 1 FROM episodes o
                       WHERE o.client_id = e.client_id AND o.session_id <> e.session_id
                         AND o.cwd = e.cwd AND o.started_at > e.started_at))",
            params![client, session_id, since],
            |row| row.get(0),
        )?;
        if in_a_turn {
            self.get_session(&client, session_id)
        } else {
            Ok(None)
        }
    }

    /// The one session of a client that is in the middle of a turn begun since `since`
    /// (its last turn has no end yet). `None` when no session is, and when several are:
    /// then nothing says which of them a call belongs to.
    pub fn session_in_a_turn(&self, client_id: &str, since: &str) -> StoreResult<Option<Session>> {
        let client = normalize_client_id(client_id);
        let mut stmt = self.conn.prepare(
            "SELECT e.session_id FROM episodes e
             WHERE e.client_id = ?1 AND e.ended_at = '' AND e.started_at >= ?2
               AND e.seq = (SELECT MAX(seq) FROM episodes
                            WHERE client_id = e.client_id AND session_id = e.session_id)
             LIMIT 2",
        )?;
        let in_a_turn = stmt
            .query_map(params![client, since], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        match in_a_turn.as_slice() {
            [only] => self.get_session(&client, only),
            _ => Ok(None),
        }
    }

    pub fn recent_sessions(
        &self,
        project_id: Option<&str>,
        bot_id: Option<&str>,
        limit: usize,
    ) -> StoreResult<Vec<Session>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions
             WHERE (?1 IS NULL OR project_id = ?1) AND (?2 IS NULL OR bot_id = ?2)
             ORDER BY updated_at DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(
                params![given(project_id), given(bot_id), limit as i64],
                row_to_session,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;
    use crate::test_support::{bot, project, store};

    #[test]
    fn touching_a_session_again_never_erases_what_it_already_knows() {
        let s = store();
        let p = project(&s, "P");
        let b = bot(&s, "B");
        let first = s
            .touch_session(
                "Claude",
                "s1",
                r"T:\work\site",
                "model-a",
                Some(&p.id),
                Some(&b.id),
            )
            .unwrap();
        assert_eq!(first.client_id, "claude-code");
        assert_eq!(first.cwd, "t:/work/site");
        let again = s
            .touch_session("claude-code", "s1", "", "", None, Some(""))
            .unwrap();
        assert_eq!(again.project_id.as_deref(), Some(p.id.as_str()));
        assert_eq!(again.bot_id.as_deref(), Some(b.id.as_str()));
        assert_eq!(again.cwd, "t:/work/site");
        assert_eq!(again.model, "model-a");
        assert_eq!(again.created_at, first.created_at);
        let moved = s
            .touch_session("claude", "s1", "t:/other", "model-b", None, None)
            .unwrap();
        assert_eq!(moved.cwd, "t:/other");
        assert_eq!(moved.model, "model-b");
        assert!(matches!(
            s.touch_session("codex", " ", "", "", None, None),
            Err(StoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn setters_change_one_field_and_need_an_existing_session() {
        let s = store();
        let b = bot(&s, "B");
        s.touch_session("codex", "s1", "", "", None, None).unwrap();
        let paused = s
            .set_session_control("codex", "s1", SessionControl::CapturePaused)
            .unwrap();
        assert_eq!(paused.control, SessionControl::CapturePaused);
        assert_eq!(
            s.set_session_bot("codex", "s1", Some(&b.id))
                .unwrap()
                .bot_id,
            Some(b.id.clone())
        );
        assert_eq!(s.set_session_bot("codex", "s1", None).unwrap().bot_id, None);
        assert_eq!(
            s.set_session_work_item("codex", "s1", Some("w1"))
                .unwrap()
                .work_item_id
                .as_deref(),
            Some("w1")
        );
        assert!(matches!(
            s.set_session_project("codex", "missing", None),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn turns_said_before_a_conversation_had_a_project_join_it_when_it_gets_one() {
        let s = store();
        let p = project(&s, "P");
        let turn = |session: &str, prompt: &str| {
            s.begin_episode(&crate::EpisodeStart {
                client_id: "codex".into(),
                session_id: session.into(),
                prompt: prompt.into(),
                ..Default::default()
            })
            .unwrap();
            s.finish_episode("codex", session, "ok", &[], None).unwrap()
        };
        s.touch_session("codex", "s1", "t:/new", "", None, None)
            .unwrap();
        let read = turn("s1", "we deploy with make ship");
        s.mark_episodes_tidied(std::slice::from_ref(&read.id), "run-1")
            .unwrap();
        let unread = turn("s1", "deploys need a tag first");
        let running = s
            .begin_episode(&crate::EpisodeStart {
                client_id: "codex".into(),
                session_id: "s1".into(),
                prompt: "and now deploy".into(),
                ..Default::default()
            })
            .unwrap();

        // The folder joined a project: the conversation gets it on its next touch.
        s.touch_session("codex", "s1", "t:/new", "", Some(&p.id), None)
            .unwrap();
        let project_of = |id: &str| s.get_episode(id).unwrap().unwrap().project_id;
        assert_eq!(project_of(&unread.id).as_deref(), Some(p.id.as_str()));
        assert_eq!(project_of(&running.id).as_deref(), Some(p.id.as_str()));
        assert_eq!(
            project_of(&read.id),
            None,
            "what tidying read stays as read"
        );
        let hit = s
            .index_search("tag", &crate::IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(hit[0].project_id.as_deref(), Some(p.id.as_str()));

        // Naming the project by hand does the same.
        let late = turn("s2", "never deploy on friday");
        s.touch_session("codex", "s2", "", "", None, None).unwrap();
        s.set_session_project("codex", "s2", Some(&p.id)).unwrap();
        assert_eq!(project_of(&late.id).as_deref(), Some(p.id.as_str()));
    }

    #[test]
    fn a_broken_off_turn_is_not_believed_once_another_conversation_starts_in_its_folder() {
        let s = store();
        let begin = |session: &str, cwd: &str, at: &str| {
            s.touch_session("claude-code", session, cwd, "", None, None)
                .unwrap();
            s.begin_episode(&crate::EpisodeStart {
                client_id: "claude-code".into(),
                session_id: session.into(),
                cwd: cwd.into(),
                prompt: "work on it".into(),
                started_at: Some(at.into()),
                ..Default::default()
            })
            .unwrap();
        };
        let since = "2026-12-01T00:00:00Z";
        let believed = |session: &str| {
            s.session_if_in_a_turn("claude-code", session, since)
                .unwrap()
                .map(|x| x.session_id)
        };
        // The person breaks a turn off with Esc: it never ends.
        begin("old", "/work/a", "2026-12-05T08:00:00Z");
        assert_eq!(believed("old").as_deref(), Some("old"));
        // A conversation in another folder changes nothing.
        begin("elsewhere", "/work/b", "2026-12-05T08:05:00Z");
        assert_eq!(believed("old").as_deref(), Some("old"));
        // After /clear a new conversation starts in the same folder.
        begin("new", "/work/a", "2026-12-05T08:10:00Z");
        assert_eq!(believed("old"), None);
        assert_eq!(believed("new").as_deref(), Some("new"));
    }

    #[test]
    fn recent_sessions_filter_by_project_and_bot_newest_first() {
        let s = store();
        let p = project(&s, "P");
        let b = bot(&s, "B");
        s.touch_session("codex", "old", "", "", Some(&p.id), None)
            .unwrap();
        s.touch_session("codex", "new", "", "", Some(&p.id), Some(&b.id))
            .unwrap();
        s.touch_session("codex", "elsewhere", "", "", None, None)
            .unwrap();
        let ids: Vec<String> = s
            .recent_sessions(Some(&p.id), None, 10)
            .unwrap()
            .into_iter()
            .map(|x| x.session_id)
            .collect();
        assert_eq!(ids, ["new", "old"]);
        assert_eq!(
            s.recent_sessions(Some(&p.id), Some(&b.id), 10)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(s.recent_sessions(None, None, 2).unwrap().len(), 2);
    }
}
