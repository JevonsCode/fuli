//! Episodes: the raw words of each turn, stored as the client sent them and never
//! rewritten. Everything FULI learns points back here.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    Episode, EpisodeOrigin, HitKind, TargetKind, new_id, normalize_client_id, normalize_dir_path,
    now_rfc3339,
};

use crate::error::StoreResult;
use crate::index::IndexEntry;
use crate::store::{
    Store, given, json_column, not_found, parse_column, placeholders, require_text,
};

const EPISODE_COLS: &str = "id, client_id, session_id, project_id, bot_id, seq, model, cwd, prompt, \
     reply, files_json, origin, started_at, ended_at, added";
/// Characters of the prompt used as the search title of an episode.
const EPISODE_TITLE_CHARS: usize = 80;

fn row_to_episode(r: &rusqlite::Row<'_>) -> rusqlite::Result<Episode> {
    Ok(Episode {
        id: r.get(0)?,
        client_id: r.get(1)?,
        session_id: r.get(2)?,
        project_id: r.get(3)?,
        bot_id: r.get(4)?,
        seq: r.get(5)?,
        model: r.get(6)?,
        cwd: r.get(7)?,
        prompt: r.get(8)?,
        reply: r.get(9)?,
        files: json_column(r.get(10)?),
        origin: parse_column(r.get(11)?, EpisodeOrigin::parse, "episode origin")?,
        started_at: r.get(12)?,
        ended_at: r.get(13)?,
        added: r.get(14)?,
    })
}

/// Turns of one project that tidying has not read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingBatch {
    /// `None` = turns outside any project.
    pub project_id: Option<String>,
    pub turns: usize,
    pub oldest_started_at: String,
    /// The newest turn of the project, finished or not: the person may still be at work.
    pub last_activity_at: String,
}

/// The start of one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeStart {
    pub client_id: String,
    pub session_id: String,
    pub project_id: Option<String>,
    pub bot_id: Option<String>,
    pub model: String,
    pub cwd: String,
    pub prompt: String,
    pub origin: EpisodeOrigin,
    /// When the turn started; now when not given.
    pub started_at: Option<String>,
}

impl Default for EpisodeStart {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            session_id: String::new(),
            project_id: None,
            bot_id: None,
            model: String::new(),
            cwd: String::new(),
            prompt: String::new(),
            origin: EpisodeOrigin::User,
            started_at: None,
        }
    }
}

/// The most text a turn keeps of what its client added while it ran (see
/// [`Store::add_to_open_episode`]); a long agent turn must not pile up megabytes there.
pub const MAX_ADDED_CHARS: usize = 16_000;
impl Store {
    /// Stores the prompt of a new turn as the next one of its session.
    pub fn begin_episode(&self, start: &EpisodeStart) -> StoreResult<Episode> {
        let start = EpisodeStart {
            client_id: normalize_client_id(&start.client_id),
            session_id: require_text("session id", &start.session_id)?,
            ..start.clone()
        };
        self.in_transaction(|s| s.insert_episode_inner(&start))
    }

    /// Inserts a turn after the session's last one. Assumes a transaction.
    fn insert_episode_inner(&self, start: &EpisodeStart) -> StoreResult<Episode> {
        let started_at = given(start.started_at.as_deref()).unwrap_or_else(now_rfc3339);
        self.close_open_turns(&start.client_id, &start.session_id, &started_at)?;
        let seq: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM episodes WHERE client_id = ?1 AND session_id = ?2",
            params![start.client_id, start.session_id],
            |r| r.get(0),
        )?;
        let id = new_id();
        let cwd = if start.cwd.trim().is_empty() {
            String::new()
        } else {
            normalize_dir_path(&start.cwd)
        };
        self.conn.execute(
            "INSERT INTO episodes (id, client_id, session_id, project_id, bot_id, seq, model, cwd,
                 prompt, origin, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                start.client_id,
                start.session_id,
                given(start.project_id.as_deref()),
                given(start.bot_id.as_deref()),
                seq,
                start.model.trim(),
                cwd,
                start.prompt,
                start.origin.as_str(),
                started_at,
            ],
        )?;
        self.get_episode(&id)?
            .ok_or_else(|| not_found("episode", &id))
    }

    /// A new prompt means the session's earlier turns are over, even when their end never
    /// came (the person interrupted, the client crashed, the hook gave up). Each one still
    /// open is closed when the new one starts, keeping whatever reply it had, and becomes
    /// searchable and ready for tidying. Assumes a transaction.
    fn close_open_turns(&self, client_id: &str, session_id: &str, at: &str) -> StoreResult<()> {
        let open: Vec<String> = self
            .conn
            .prepare(
                "SELECT id FROM episodes WHERE client_id = ?1 AND session_id = ?2 AND ended_at = ''",
            )?
            .query_map(params![client_id, session_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in open {
            self.conn.execute(
                "UPDATE episodes SET ended_at = max(started_at, ?2) WHERE id = ?1",
                params![id, at],
            )?;
            let episode = self
                .get_episode(&id)?
                .ok_or_else(|| not_found("episode", &id))?;
            self.index_episode(&episode)?;
        }
        Ok(())
    }

    /// Takes up the session's last turn again: what a client goes on to do by itself (after
    /// a background task ends, say) still answers what the person asked there. `false`
    /// when the session has no turn. A turn tidying already read stays closed, so what
    /// comes next is kept as a turn of its own rather than added where nobody reads it.
    pub fn continue_episode(&self, client_id: &str, session_id: &str) -> StoreResult<bool> {
        let client = normalize_client_id(client_id);
        let session_id = require_text("session id", session_id)?;
        let last: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT id, tidy_run_id FROM episodes WHERE client_id = ?1 AND session_id = ?2
                 ORDER BY seq DESC LIMIT 1",
                params![client, session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((id, tidied_by)) = last else {
            return Ok(false);
        };
        if tidied_by.is_empty() {
            self.conn
                .execute("UPDATE episodes SET ended_at = '' WHERE id = ?1", [id])?;
        }
        Ok(true)
    }

    /// Adds `text` to what the client put into the session's open turn while it ran: kept
    /// with the turn and searchable once it ends, but never as the person's words. `false`
    /// when the session has no open turn, and then nothing is written.
    ///
    /// Only a turn begun at `since` or later takes it: a turn whose end never came (an
    /// interruption, a crash) does not swallow what the person types next. A turn holds at
    /// most [`MAX_ADDED_CHARS`] of such text; once full it still takes the message (so it
    /// is not kept as the person's words) but keeps no more of it.
    pub fn add_to_open_episode(
        &self,
        client_id: &str,
        session_id: &str,
        text: &str,
        since: &str,
    ) -> StoreResult<bool> {
        let client = normalize_client_id(client_id);
        let session_id = require_text("session id", session_id)?;
        let changed = self.conn.execute(
            "UPDATE episodes
             SET added = CASE WHEN length(added) >= ?5 THEN added
                              WHEN added = '' THEN substr(?3, 1, ?5)
                              ELSE substr(added || char(10) || char(10) || ?3, 1, ?5) END
             WHERE id = (SELECT id FROM episodes
                         WHERE client_id = ?1 AND session_id = ?2 AND ended_at = ''
                           AND started_at >= ?4
                         ORDER BY seq DESC LIMIT 1)",
            params![client, session_id, text, since, MAX_ADDED_CHARS as i64],
        )?;
        Ok(changed > 0)
    }

    /// Stores the reply of the session's latest open turn and closes it; a turn taken up
    /// again keeps what it already answered and the new reply follows. When no turn is
    /// open, one is made with an empty prompt so a reply is never lost.
    pub fn finish_episode(
        &self,
        client_id: &str,
        session_id: &str,
        reply: &str,
        files: &[String],
        ended_at: Option<&str>,
    ) -> StoreResult<Episode> {
        let client = normalize_client_id(client_id);
        let session_id = require_text("session id", session_id)?;
        let ended_at = given(ended_at).unwrap_or_else(now_rfc3339);
        self.in_transaction(|s| {
            let open: Option<String> = s
                .conn
                .query_row(
                    "SELECT id FROM episodes WHERE client_id = ?1 AND session_id = ?2 AND ended_at = ''
                     ORDER BY seq DESC LIMIT 1",
                    params![client, session_id],
                    |r| r.get(0),
                )
                .optional()?;
            let id = match open {
                Some(id) => id,
                None => {
                    let session = s.get_session(&client, &session_id)?;
                    let start = EpisodeStart {
                        client_id: client.clone(),
                        session_id: session_id.clone(),
                        project_id: session.as_ref().and_then(|x| x.project_id.clone()),
                        bot_id: session.as_ref().and_then(|x| x.bot_id.clone()),
                        model: session.as_ref().map(|x| x.model.clone()).unwrap_or_default(),
                        cwd: session.as_ref().map(|x| x.cwd.clone()).unwrap_or_default(),
                        started_at: Some(ended_at.clone()),
                        ..Default::default()
                    };
                    s.insert_episode_inner(&start)?.id
                }
            };
            s.conn.execute(
                "UPDATE episodes
                 SET reply = CASE WHEN reply = '' OR reply = ?2 THEN ?2
                                  ELSE reply || char(10) || char(10) || ?2 END,
                     files_json = ?3, ended_at = ?4
                 WHERE id = ?1",
                params![id, reply, serde_json::to_string(files)?, ended_at],
            )?;
            let episode = s.get_episode(&id)?.ok_or_else(|| not_found("episode", &id))?;
            s.index_episode(&episode)?;
            Ok(episode)
        })
    }

    /// Puts a turn in the search index again after it changed, when it is finished: a
    /// turn still running joins the index when it ends.
    pub(crate) fn reindex_finished_episode(&self, id: &str) -> StoreResult<()> {
        match self.get_episode(id)? {
            Some(episode) if !episode.ended_at.is_empty() => self.index_episode(&episode),
            _ => Ok(()),
        }
    }

    fn index_episode(&self, episode: &Episode) -> StoreResult<()> {
        let title: String = episode.prompt.chars().take(EPISODE_TITLE_CHARS).collect();
        let mut body = format!("{}\n{}", episode.prompt, episode.reply);
        if !episode.added.is_empty() {
            body = format!("{body}\n{}", episode.added);
        }
        self.index_put(&IndexEntry {
            kind: HitKind::Episode,
            ref_id: &episode.id,
            project_id: episode.project_id.as_deref(),
            bot_id: None,
            title: &title,
            aliases: &[],
            body: &body,
        })
    }

    pub fn get_episode(&self, id: &str) -> StoreResult<Option<Episode>> {
        self.conn
            .query_row(
                &format!("SELECT {EPISODE_COLS} FROM episodes WHERE id = ?1"),
                [id],
                row_to_episode,
            )
            .optional()
            .map_err(Into::into)
    }

    /// The last `limit` turns of a session, oldest first.
    pub fn episodes_of_session(
        &self,
        client_id: &str,
        session_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<Episode>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EPISODE_COLS} FROM (
                 SELECT * FROM episodes WHERE client_id = ?1 AND session_id = ?2
                 ORDER BY seq DESC LIMIT ?3
             ) ORDER BY seq"
        ))?;
        let rows = stmt
            .query_map(
                params![normalize_client_id(client_id), session_id, limit as i64],
                row_to_episode,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Turns of a project and/or bot (both optional), newest first.
    pub fn recent_episodes(
        &self,
        project_id: Option<&str>,
        bot_id: Option<&str>,
        limit: usize,
    ) -> StoreResult<Vec<Episode>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EPISODE_COLS} FROM episodes
             WHERE (?1 IS NULL OR project_id = ?1) AND (?2 IS NULL OR bot_id = ?2)
             ORDER BY started_at DESC, seq DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(
                params![given(project_id), given(bot_id), limit as i64],
                row_to_episode,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Finished turns a person started that tidying has not read yet, oldest first, for
    /// one project (`None` = turns outside any project). Turns FULI started itself are
    /// never returned.
    pub fn episodes_waiting(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> StoreResult<Vec<Episode>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EPISODE_COLS} FROM episodes
             WHERE tidy_run_id = '' AND origin = 'user' AND ended_at != '' AND project_id IS ?1
             ORDER BY started_at, rowid LIMIT ?2"
        ))?;
        let rows = stmt
            .query_map(params![given(project_id), limit as i64], row_to_episode)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// What is waiting to be tidied, one entry per project, the longest-waiting first.
    pub fn waiting_batches(&self) -> StoreResult<Vec<WaitingBatch>> {
        let mut stmt = self.conn.prepare(
            "SELECT w.project_id, COUNT(*), MIN(w.started_at),
                    (SELECT MAX(a.started_at) FROM episodes a WHERE a.project_id IS w.project_id)
             FROM episodes w
             WHERE w.tidy_run_id = '' AND w.origin = 'user' AND w.ended_at != ''
             GROUP BY w.project_id
             ORDER BY MIN(w.started_at)",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(WaitingBatch {
                    project_id: r.get(0)?,
                    turns: r.get::<_, i64>(1)? as usize,
                    oldest_started_at: r.get(2)?,
                    last_activity_at: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Records that a tidying run read these turns. Returns how many were marked; a turn
    /// already marked keeps its first run.
    pub fn mark_episodes_tidied(&self, ids: &[String], tidy_run_id: &str) -> StoreResult<usize> {
        let run = require_text("tidy run id", tidy_run_id)?;
        if ids.is_empty() {
            return Ok(0);
        }
        let mut values: Vec<&str> = vec![run.as_str()];
        values.extend(ids.iter().map(String::as_str));
        let changed = self.conn.execute(
            &format!(
                "UPDATE episodes SET tidy_run_id = ?1 WHERE tidy_run_id = '' AND id IN ({})",
                placeholders(ids.len())
            ),
            rusqlite::params_from_iter(values),
        )?;
        Ok(changed)
    }

    /// Deletes a turn with its index entry and edges; its evidence rows go with it.
    pub fn delete_episode(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| s.delete_episode_inner(id))
    }

    /// Assumes a transaction.
    pub(crate) fn delete_episode_inner(&self, id: &str) -> StoreResult<()> {
        let changed = self
            .conn
            .execute("DELETE FROM episodes WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(not_found("episode", id));
        }
        self.index_remove(HitKind::Episode, id)?;
        self.remove_links(TargetKind::Episode, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexFilter;
    use crate::StoreError;
    use crate::test_support::{project, store};

    fn start(session: &str, prompt: &str, origin: EpisodeOrigin, at: &str) -> EpisodeStart {
        EpisodeStart {
            client_id: "codex".into(),
            session_id: session.into(),
            prompt: prompt.into(),
            origin,
            started_at: Some(at.into()),
            ..Default::default()
        }
    }

    #[test]
    fn turns_are_numbered_per_session_and_finishing_closes_the_latest_open_one() {
        let s = store();
        let p = project(&s, "P");
        let first = s
            .begin_episode(&EpisodeStart {
                client_id: "Codex-CLI".into(),
                session_id: "s1".into(),
                project_id: Some(p.id.clone()),
                prompt: "how do we release".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!((first.seq, first.client_id.as_str()), (1, "codex"));
        let done = s
            .finish_episode("codex", "s1", "tag then build", &["notes.md".into()], None)
            .unwrap();
        assert_eq!(done.id, first.id);
        assert_eq!(done.files, ["notes.md"]);
        assert!(!done.ended_at.is_empty());
        let second = s
            .begin_episode(&start(
                "s1",
                "next",
                EpisodeOrigin::User,
                "2026-12-05T01:00:00Z",
            ))
            .unwrap();
        assert_eq!(second.seq, 2);
        assert_eq!(
            s.begin_episode(&start(
                "s2",
                "x",
                EpisodeOrigin::User,
                "2026-12-05T01:00:00Z"
            ))
            .unwrap()
            .seq,
            1
        );

        let hits = s
            .index_search("release", &IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, HitKind::Episode);
        assert_eq!(hits[0].project_id.as_deref(), Some(p.id.as_str()));
        assert_eq!(hits[0].bot_id, None);
    }

    #[test]
    fn a_reply_without_an_open_turn_is_kept_in_a_new_turn_with_an_empty_prompt() {
        let s = store();
        let p = project(&s, "P");
        s.touch_session("codex", "s1", "t:/site", "model-a", Some(&p.id), None)
            .unwrap();
        let ep = s
            .finish_episode(
                "codex",
                "s1",
                "late reply",
                &[],
                Some("2026-12-05T02:00:00Z"),
            )
            .unwrap();
        assert_eq!(ep.prompt, "");
        assert_eq!(ep.reply, "late reply");
        assert_eq!(ep.seq, 1);
        assert_eq!(ep.started_at, "2026-12-05T02:00:00Z");
        assert_eq!(ep.ended_at, "2026-12-05T02:00:00Z");
        assert_eq!(ep.project_id.as_deref(), Some(p.id.as_str()));
        assert_eq!(ep.cwd, "t:/site");
        let again = s
            .finish_episode("codex", "s1", "another", &[], None)
            .unwrap();
        assert_eq!(again.seq, 2, "a closed turn is never reopened");
    }

    #[test]
    fn tidying_is_fed_finished_user_turns_once_and_never_its_own() {
        let s = store();
        let turn = |session: &str, prompt: &str, origin, at: &str, finish: bool| {
            s.begin_episode(&start(session, prompt, origin, at))
                .unwrap();
            if finish {
                s.finish_episode("codex", session, "r", &[], None).unwrap();
            }
        };
        turn(
            "a",
            "early",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
            true,
        );
        turn(
            "b",
            "tidy run",
            EpisodeOrigin::FuliInternal,
            "2026-12-05T01:00:00Z",
            true,
        );
        // Started in the same second as another turn: a time cursor would lose one of them.
        turn(
            "c",
            "later",
            EpisodeOrigin::User,
            "2026-12-05T02:00:00Z",
            true,
        );
        turn(
            "c2",
            "same second",
            EpisodeOrigin::User,
            "2026-12-05T02:00:00Z",
            true,
        );
        turn(
            "d",
            "still running",
            EpisodeOrigin::User,
            "2026-12-05T03:00:00Z",
            false,
        );

        let prompts = |limit| -> Vec<String> {
            s.episodes_waiting(None, limit)
                .unwrap()
                .into_iter()
                .map(|e| e.prompt)
                .collect()
        };
        assert_eq!(prompts(10), ["early", "later", "same second"]);

        let batches = s.waiting_batches().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].project_id, None);
        assert_eq!(batches[0].turns, 3);
        assert_eq!(batches[0].oldest_started_at, "2026-12-05T00:00:00Z");
        assert_eq!(batches[0].last_activity_at, "2026-12-05T03:00:00Z");

        // A run that could only take two marks those two; the third is still waiting.
        let first_two: Vec<String> = s
            .episodes_waiting(None, 2)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(s.mark_episodes_tidied(&first_two, "run-1").unwrap(), 2);
        assert_eq!(s.mark_episodes_tidied(&first_two, "run-2").unwrap(), 0);
        assert_eq!(prompts(10), ["same second"]);

        // The running turn joins once it finishes, even though older ones were read already.
        s.finish_episode("codex", "d", "done", &[], None).unwrap();
        assert_eq!(prompts(10), ["same second", "still running"]);
    }

    #[test]
    fn waiting_turns_are_grouped_by_project() {
        let s = store();
        let p = crate::test_support::project(&s, "alpha");
        let mut in_project = start(
            "a",
            "in project",
            EpisodeOrigin::User,
            "2026-12-05T01:00:00Z",
        );
        in_project.project_id = Some(p.id.clone());
        s.begin_episode(&in_project).unwrap();
        s.finish_episode("codex", "a", "r", &[], None).unwrap();
        s.begin_episode(&start(
            "b",
            "outside",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        s.finish_episode("codex", "b", "r", &[], None).unwrap();

        let batches = s.waiting_batches().unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[0].project_id, None,
            "the longest-waiting comes first"
        );
        assert_eq!(batches[1].project_id.as_deref(), Some(p.id.as_str()));
        assert_eq!(s.episodes_waiting(Some(&p.id), 10).unwrap().len(), 1);
        assert_eq!(s.episodes_waiting(None, 10).unwrap()[0].prompt, "outside");
    }

    #[test]
    fn a_session_lists_its_last_turns_oldest_first_and_recent_lists_newest_first() {
        let s = store();
        for (i, at) in [
            "2026-12-05T00:00:00Z",
            "2026-12-05T00:01:00Z",
            "2026-12-05T00:02:00Z",
        ]
        .iter()
        .enumerate()
        {
            s.begin_episode(&start("s1", &format!("turn {i}"), EpisodeOrigin::User, at))
                .unwrap();
        }
        let last_two: Vec<i64> = s
            .episodes_of_session("codex", "s1", 2)
            .unwrap()
            .into_iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(last_two, [2, 3]);
        let recent: Vec<i64> = s
            .recent_episodes(None, None, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(recent, [3, 2, 1]);
    }

    #[test]
    fn a_turn_whose_end_never_came_is_closed_when_the_next_prompt_begins() {
        let s = store();
        s.begin_episode(&start(
            "s1",
            "rename the cart badge",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        s.finish_episode("codex", "s1", "Renaming now.", &[], None)
            .unwrap();
        // The client goes on by itself, and the person interrupts before it ends.
        assert!(s.continue_episode("codex", "s1").unwrap());
        s.begin_episode(&start(
            "s1",
            "stop, keep the old name",
            EpisodeOrigin::User,
            "2026-12-05T00:05:00Z",
        ))
        .unwrap();

        let turns = s.episodes_of_session("codex", "s1", 10).unwrap();
        assert_eq!(turns[0].ended_at, "2026-12-05T00:05:00Z");
        assert_eq!(turns[0].reply, "Renaming now.", "the partial reply is kept");
        assert!(turns[1].ended_at.is_empty());
        let found = s
            .index_search("badge", &IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(found.len(), 1, "the closed turn can be found");
        let waiting: Vec<String> = s
            .episodes_waiting(None, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.prompt)
            .collect();
        assert_eq!(waiting, ["rename the cart badge"]);
    }

    #[test]
    fn a_turn_tidying_already_read_is_not_taken_up_again() {
        let s = store();
        assert!(
            !s.continue_episode("codex", "s1").unwrap(),
            "no turn to take up"
        );
        s.begin_episode(&start(
            "s1",
            "build it",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        let done = s.finish_episode("codex", "s1", "built", &[], None).unwrap();
        s.mark_episodes_tidied(std::slice::from_ref(&done.id), "run-1")
            .unwrap();

        assert!(s.continue_episode("codex", "s1").unwrap());
        assert!(
            !s.get_episode(&done.id)
                .unwrap()
                .unwrap()
                .ended_at
                .is_empty()
        );
        // What the client goes on to say is kept as a turn of its own, where tidying reads it.
        let late = s
            .finish_episode("codex", "s1", "tests pass too", &[], None)
            .unwrap();
        assert_eq!((late.seq, late.prompt.as_str()), (2, ""));
        assert_eq!(s.episodes_waiting(None, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_turn_whose_end_never_came_takes_no_more_and_what_it_takes_is_capped() {
        let s = store();
        s.begin_episode(&start(
            "s1",
            "fix the build",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        assert!(
            !s.add_to_open_episode("codex", "s1", "typed much later", "2026-12-06T00:00:00Z")
                .unwrap(),
            "a turn begun before `since` takes nothing"
        );
        let long = "x".repeat(MAX_ADDED_CHARS);
        assert!(s.add_to_open_episode("codex", "s1", &long, "").unwrap());
        assert!(
            s.add_to_open_episode("codex", "s1", "one more", "")
                .unwrap(),
            "a full turn still takes the message"
        );
        let done = s.finish_episode("codex", "s1", "", &[], None).unwrap();
        assert_eq!(done.added.chars().count(), MAX_ADDED_CHARS);
        assert!(!done.added.contains("one more"));
    }

    #[test]
    fn what_a_client_adds_to_an_open_turn_stays_apart_from_the_prompt() {
        let s = store();
        assert!(!s.add_to_open_episode("dsh", "s1", "too early", "").unwrap());
        s.begin_episode(&start(
            "s1",
            "fix the build",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        assert!(
            s.add_to_open_episode("codex", "s1", "use pnpm", "")
                .unwrap()
        );
        assert!(
            s.add_to_open_episode("codex", "s1", "goal: green tests", "")
                .unwrap()
        );
        let done = s.finish_episode("codex", "s1", "", &[], None).unwrap();
        assert_eq!(done.prompt, "fix the build");
        assert_eq!(done.added, "use pnpm\n\ngoal: green tests");
        assert!(!done.person_said("use pnpm"));
        let hits = s.index_search("pnpm", &IndexFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1, "searchable once the turn ends");
        assert!(
            !s.add_to_open_episode("codex", "s1", "after the end", "")
                .unwrap(),
            "an ended turn takes nothing more"
        );
        assert_eq!(s.get_episode(&done.id).unwrap().unwrap().added, done.added);
    }

    #[test]
    fn deleting_a_turn_removes_it_from_search() {
        let s = store();
        s.begin_episode(&start(
            "s1",
            "secret plan",
            EpisodeOrigin::User,
            "2026-12-05T00:00:00Z",
        ))
        .unwrap();
        let ep = s.finish_episode("codex", "s1", "ok", &[], None).unwrap();
        s.delete_episode(&ep.id).unwrap();
        assert!(
            s.index_search("secret", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            s.delete_episode(&ep.id),
            Err(StoreError::NotFound(_))
        ));
    }
}
