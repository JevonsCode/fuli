//! Looking back over a stretch of time: which sessions the person worked in and what
//! they asked there. Board rows, knowledge and habits have their own lists; this is the
//! part only the raw turns know.

use rusqlite::params;

use crate::error::StoreResult;
use crate::store::{Store, given};

/// One session's share of a stretch of time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecap {
    pub client_id: String,
    pub session_id: String,
    pub project_id: Option<String>,
    pub bot_id: Option<String>,
    /// Turns the person started in the stretch.
    pub turns: usize,
    pub first_at: String,
    pub last_at: String,
    /// What the person asked first and last in the stretch. A turn a client started on
    /// its own (its text opens with a tag) says nothing about that and is passed over.
    pub first_prompt: String,
    pub last_prompt: String,
}

/// The prompt at one end of a session's stretch in one project; `{order}` is `ASC` or
/// `DESC`. A session that moved between projects says in each what was asked there.
fn prompt_at(order: &str) -> String {
    format!(
        "COALESCE((SELECT f.prompt FROM episodes f
           WHERE f.client_id = e.client_id AND f.session_id = e.session_id
             AND f.project_id IS e.project_id
             AND f.origin = 'user' AND f.started_at >= ?1 AND f.started_at < ?2
             AND LTRIM(f.prompt) <> '' AND LTRIM(f.prompt) NOT LIKE '<%'
           ORDER BY f.seq {order} LIMIT 1), '')"
    )
}

impl Store {
    /// Sessions with turns the person started in `[from, to)`, the latest first, for one
    /// project or for all. Turns FULI started itself are never counted.
    pub fn sessions_between(
        &self,
        from: &str,
        to: &str,
        project_id: Option<&str>,
        limit: usize,
    ) -> StoreResult<Vec<SessionRecap>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.client_id, e.session_id, e.project_id, e.bot_id, COUNT(*),
                    MIN(e.started_at), MAX(e.started_at), {first}, {last}
             FROM episodes e
             WHERE e.origin = 'user' AND e.started_at >= ?1 AND e.started_at < ?2
               AND (?3 IS NULL OR e.project_id = ?3)
             GROUP BY e.client_id, e.session_id, e.project_id
             ORDER BY MAX(e.started_at) DESC, e.session_id LIMIT ?4",
            first = prompt_at("ASC"),
            last = prompt_at("DESC"),
        ))?;
        let rows = stmt
            .query_map(params![from, to, given(project_id), limit as i64], |row| {
                Ok(SessionRecap {
                    client_id: row.get(0)?,
                    session_id: row.get(1)?,
                    project_id: row.get(2)?,
                    bot_id: row.get(3)?,
                    turns: row.get::<_, i64>(4)?.max(0) as usize,
                    first_at: row.get(5)?,
                    last_at: row.get(6)?,
                    first_prompt: row.get(7)?,
                    last_prompt: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::episodes::EpisodeStart;
    use fuli_domain::EpisodeOrigin;

    fn turn(store: &Store, session: &str, project: Option<&str>, at: &str, prompt: &str) {
        store
            .begin_episode(&EpisodeStart {
                client_id: "codex".into(),
                session_id: session.into(),
                project_id: project.map(str::to_string),
                prompt: prompt.into(),
                started_at: Some(at.into()),
                ..Default::default()
            })
            .unwrap();
        store
            .finish_episode("codex", session, "done", &[], Some(at))
            .unwrap();
    }

    #[test]
    fn a_stretch_lists_its_sessions_with_what_was_asked_first_and_last() {
        let store = Store::open_in_memory().unwrap();
        let shop = store.create_project("Shop", "").unwrap().id;
        turn(
            &store,
            "s1",
            Some(&shop),
            "2026-12-04T23:00:00Z",
            "before the stretch",
        );
        turn(
            &store,
            "s1",
            Some(&shop),
            "2026-12-05T01:00:00Z",
            "Build the checkout page",
        );
        turn(
            &store,
            "s1",
            Some(&shop),
            "2026-12-05T02:00:00Z",
            "<task-notification>done</task-notification>",
        );
        turn(
            &store,
            "s1",
            Some(&shop),
            "2026-12-05T03:00:00Z",
            "Now add PayPal",
        );
        turn(
            &store,
            "s2",
            None,
            "2026-12-05T04:00:00Z",
            "What is a monad?",
        );
        turn(
            &store,
            "s3",
            Some(&shop),
            "2026-12-06T00:00:00Z",
            "after the stretch",
        );
        // FULI's own session is nobody's work.
        store
            .begin_episode(&EpisodeStart {
                client_id: "codex".into(),
                session_id: "tidy".into(),
                prompt: "tidy these turns".into(),
                origin: EpisodeOrigin::FuliInternal,
                started_at: Some("2026-12-05T05:00:00Z".into()),
                ..Default::default()
            })
            .unwrap();

        let all = store
            .sessions_between("2026-12-05T00:00:00Z", "2026-12-06T00:00:00Z", None, 50)
            .unwrap();
        let ids: Vec<&str> = all.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(
            ids,
            ["s2", "s1"],
            "the latest first, nothing outside the stretch"
        );
        let s1 = &all[1];
        assert_eq!(s1.turns, 3, "the client's own turn is still a turn");
        assert_eq!(s1.first_prompt, "Build the checkout page");
        assert_eq!(s1.last_prompt, "Now add PayPal");
        assert_eq!(s1.first_at, "2026-12-05T01:00:00Z");
        assert_eq!(s1.project_id.as_deref(), Some(shop.as_str()));
        assert_eq!(all[0].project_id, None);

        let only = store
            .sessions_between(
                "2026-12-05T00:00:00Z",
                "2026-12-06T00:00:00Z",
                Some(&shop),
                50,
            )
            .unwrap();
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].session_id, "s1");
    }

    #[test]
    fn a_session_that_moved_into_a_project_says_what_was_asked_in_each() {
        let store = Store::open_in_memory().unwrap();
        let shop = store.create_project("Shop", "").unwrap().id;
        turn(
            &store,
            "s1",
            None,
            "2026-12-05T01:00:00Z",
            "Where do I start?",
        );
        turn(
            &store,
            "s1",
            None,
            "2026-12-05T02:00:00Z",
            "Make it a project",
        );
        turn(
            &store,
            "s1",
            Some(&shop),
            "2026-12-05T03:00:00Z",
            "Build the checkout page",
        );
        let all = store
            .sessions_between("2026-12-05T00:00:00Z", "2026-12-06T00:00:00Z", None, 50)
            .unwrap();
        assert_eq!(all.len(), 2, "one share per project");
        let (inside, before) = (&all[0], &all[1]);
        assert_eq!(inside.project_id.as_deref(), Some(shop.as_str()));
        assert_eq!(
            (inside.first_prompt.as_str(), inside.last_prompt.as_str()),
            ("Build the checkout page", "Build the checkout page")
        );
        assert_eq!(before.project_id, None);
        assert_eq!(
            (before.first_prompt.as_str(), before.last_prompt.as_str()),
            ("Where do I start?", "Make it a project")
        );
    }
}
