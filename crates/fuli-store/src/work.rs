//! The progress board: one row per piece of work, and the handoff notes (checkpoints)
//! that let a bot pick the work up in another client.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    BoardQuery, Checkpoint, DecisionRecord, TargetKind, WorkItem, WorkStatus, new_id,
    normalize_client_id, now_rfc3339,
};

use crate::error::StoreResult;
use crate::store::{
    Store, given, json_column, not_found, parse_column, require_changed, require_text,
};

const WORK_COLS: &str = "id, project_id, bot_id, title, status, state, next_steps_json, needs_decision, \
     head_checkpoint_id, worktree_path, branch_name, created_at, updated_at";
const CHECKPOINT_COLS: &str = "id, work_item_id, seq, goal, state, decisions_json, next_steps_json, \
     client_id, session_id, bot_id, created_at";

fn row_to_work_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkItem> {
    Ok(WorkItem {
        id: r.get(0)?,
        project_id: r.get(1)?,
        bot_id: r.get(2)?,
        title: r.get(3)?,
        status: parse_column(r.get(4)?, WorkStatus::parse, "work status")?,
        state: r.get(5)?,
        next_steps: json_column(r.get(6)?),
        needs_decision: r.get(7)?,
        head_checkpoint_id: r.get(8)?,
        worktree_path: r.get(9)?,
        branch_name: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

fn row_to_checkpoint(r: &rusqlite::Row<'_>) -> rusqlite::Result<Checkpoint> {
    Ok(Checkpoint {
        id: r.get(0)?,
        work_item_id: r.get(1)?,
        seq: r.get(2)?,
        goal: r.get(3)?,
        state: r.get(4)?,
        decisions: json_column(r.get(5)?),
        next_steps: json_column(r.get(6)?),
        client_id: r.get(7)?,
        session_id: r.get(8)?,
        bot_id: r.get(9)?,
        created_at: r.get(10)?,
    })
}

/// Fields to change on a board row; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkItemUpdate {
    pub title: Option<String>,
    /// A status other than `waiting_you` clears `needs_decision` unless one is given too.
    pub status: Option<WorkStatus>,
    pub state: Option<String>,
    pub next_steps: Option<Vec<String>>,
    pub needs_decision: Option<String>,
    /// `Some(None)` takes the row off its bot.
    pub bot_id: Option<Option<String>>,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
}

/// A new handoff note.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointInput {
    pub work_item_id: String,
    pub goal: String,
    pub state: String,
    pub decisions: Vec<DecisionRecord>,
    pub next_steps: Vec<String>,
    pub client_id: String,
    pub session_id: String,
    pub bot_id: Option<String>,
}

impl Store {
    /// Puts a new row on a project's board, in progress.
    pub fn create_work_item(
        &self,
        project_id: &str,
        bot_id: Option<&str>,
        title: &str,
        state: &str,
    ) -> StoreResult<WorkItem> {
        let title = require_text("work title", title)?;
        self.require_project(project_id)?;
        let bot_id = given(bot_id);
        if let Some(b) = &bot_id {
            self.require_bot(b)?;
        }
        let id = new_id();
        self.conn.execute(
            "INSERT INTO work_items (id, project_id, bot_id, title, status, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'doing', ?5, ?6, ?6)",
            params![id, project_id, bot_id, title, state.trim(), now_rfc3339()],
        )?;
        self.require_work_item(&id)
    }

    pub fn get_work_item(&self, id: &str) -> StoreResult<Option<WorkItem>> {
        self.conn
            .query_row(
                &format!("SELECT {WORK_COLS} FROM work_items WHERE id = ?1"),
                [id],
                row_to_work_item,
            )
            .optional()
            .map_err(Into::into)
    }

    fn require_work_item(&self, id: &str) -> StoreResult<WorkItem> {
        self.get_work_item(id)?
            .ok_or_else(|| not_found("work item", id))
    }

    pub fn update_work_item(&self, id: &str, update: &WorkItemUpdate) -> StoreResult<WorkItem> {
        let mut item = self.require_work_item(id)?;
        if let Some(title) = &update.title {
            item.title = require_text("work title", title)?;
        }
        if let Some(status) = update.status {
            item.status = status;
            if status != WorkStatus::WaitingYou {
                item.needs_decision.clear();
            }
        }
        if let Some(question) = &update.needs_decision {
            item.needs_decision = question.trim().to_string();
        }
        if let Some(state) = &update.state {
            item.state = state.trim().to_string();
        }
        if let Some(steps) = &update.next_steps {
            item.next_steps = steps.clone();
        }
        if let Some(bot) = &update.bot_id {
            item.bot_id = given(bot.as_deref());
            if let Some(b) = &item.bot_id {
                self.require_bot(b)?;
            }
        }
        if let Some(path) = &update.worktree_path {
            item.worktree_path = path.trim().to_string();
        }
        if let Some(branch) = &update.branch_name {
            item.branch_name = branch.trim().to_string();
        }
        self.conn.execute(
            "UPDATE work_items SET title = ?2, status = ?3, state = ?4, next_steps_json = ?5,
                 needs_decision = ?6, bot_id = ?7, worktree_path = ?8, branch_name = ?9, updated_at = ?10
             WHERE id = ?1",
            params![
                id,
                item.title,
                item.status.as_str(),
                item.state,
                serde_json::to_string(&item.next_steps)?,
                item.needs_decision,
                item.bot_id,
                item.worktree_path,
                item.branch_name,
                now_rfc3339()
            ],
        )?;
        self.require_work_item(id)
    }

    /// The board: what needs the person first, then by status, most recently updated
    /// first within a status. Finished rows are left out unless asked for.
    pub fn board(&self, query: &BoardQuery) -> StoreResult<Vec<WorkItem>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {WORK_COLS} FROM work_items
             WHERE (?1 IS NULL OR project_id = ?1) AND (?2 IS NULL OR bot_id = ?2) AND (?3 OR status != 'done')
             ORDER BY updated_at DESC, rowid DESC"
        ))?;
        let mut rows = stmt
            .query_map(
                params![
                    given(query.project_id.as_deref()),
                    given(query.bot_id.as_deref()),
                    query.include_done
                ],
                row_to_work_item,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        rows.sort_by_key(|w| w.status.board_rank());
        if let Some(limit) = query.limit {
            rows.truncate(limit);
        }
        Ok(rows)
    }

    /// Removes a board row with its checkpoints, evidence and edges.
    pub fn delete_work_item(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| {
            let changed = s
                .conn
                .execute("DELETE FROM work_items WHERE id = ?1", [id])?;
            require_changed(changed, "work item", id)?;
            s.conn.execute(
                "UPDATE sessions SET work_item_id = NULL WHERE work_item_id = ?1",
                [id],
            )?;
            s.remove_links(TargetKind::WorkItem, id)
        })
    }

    // ---- checkpoints ------------------------------------------------------------------

    /// Writes a handoff note and copies its state and next steps onto the board row.
    pub fn add_checkpoint(&self, input: &CheckpointInput) -> StoreResult<Checkpoint> {
        self.require_work_item(&input.work_item_id)?;
        self.in_transaction(|s| {
            let seq: i64 = s.conn.query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM checkpoints WHERE work_item_id = ?1",
                [&input.work_item_id],
                |r| r.get(0),
            )?;
            let id = new_id();
            let now = now_rfc3339();
            let next_steps = serde_json::to_string(&input.next_steps)?;
            s.conn.execute(
                "INSERT INTO checkpoints (id, work_item_id, seq, goal, state, decisions_json, next_steps_json,
                     client_id, session_id, bot_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    input.work_item_id,
                    seq,
                    input.goal.trim(),
                    input.state.trim(),
                    serde_json::to_string(&input.decisions)?,
                    next_steps,
                    normalize_client_id(&input.client_id),
                    input.session_id.trim(),
                    given(input.bot_id.as_deref()),
                    now
                ],
            )?;
            s.conn.execute(
                "UPDATE work_items SET state = ?2, next_steps_json = ?3, head_checkpoint_id = ?4, updated_at = ?5
                 WHERE id = ?1",
                params![input.work_item_id, input.state.trim(), next_steps, id, now],
            )?;
            s.conn
                .query_row(
                    &format!("SELECT {CHECKPOINT_COLS} FROM checkpoints WHERE id = ?1"),
                    [&id],
                    row_to_checkpoint,
                )
                .map_err(Into::into)
        })
    }

    pub fn latest_checkpoint(&self, work_item_id: &str) -> StoreResult<Option<Checkpoint>> {
        Ok(self.checkpoints(work_item_id, 1)?.into_iter().next())
    }

    /// A row's handoff notes, newest first.
    pub fn checkpoints(&self, work_item_id: &str, limit: usize) -> StoreResult<Vec<Checkpoint>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CHECKPOINT_COLS} FROM checkpoints WHERE work_item_id = ?1 ORDER BY seq DESC LIMIT ?2"
        ))?;
        let rows = stmt
            .query_map(params![work_item_id, limit as i64], row_to_checkpoint)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;
    use crate::test_support::{bot, project, set_time, store};

    fn status(s: &Store, id: &str, status: WorkStatus) {
        s.update_work_item(
            id,
            &WorkItemUpdate {
                status: Some(status),
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn the_board_puts_waiting_rows_first_then_by_status_and_hides_done_rows() {
        let s = store();
        let p = project(&s, "P");
        let paused = s.create_work_item(&p.id, None, "paused row", "").unwrap();
        let doing_old = s.create_work_item(&p.id, None, "doing old", "").unwrap();
        let doing_new = s.create_work_item(&p.id, None, "doing new", "").unwrap();
        let waiting = s.create_work_item(&p.id, None, "waiting row", "").unwrap();
        let done = s.create_work_item(&p.id, None, "done row", "").unwrap();
        status(&s, &paused.id, WorkStatus::Paused);
        status(&s, &waiting.id, WorkStatus::WaitingYou);
        status(&s, &done.id, WorkStatus::Done);
        set_time(
            &s,
            "work_items",
            "updated_at",
            &doing_old.id,
            "2026-01-01T00:00:00Z",
        );
        set_time(
            &s,
            "work_items",
            "updated_at",
            &doing_new.id,
            "2026-06-01T00:00:00Z",
        );

        let titles = |q: &BoardQuery| -> Vec<String> {
            s.board(q).unwrap().into_iter().map(|w| w.title).collect()
        };
        let query = BoardQuery {
            project_id: Some(p.id.clone()),
            ..Default::default()
        };
        assert_eq!(
            titles(&query),
            ["waiting row", "doing new", "doing old", "paused row"]
        );
        let with_done = BoardQuery {
            include_done: true,
            limit: Some(10),
            ..query.clone()
        };
        assert_eq!(
            titles(&with_done).last().map(String::as_str),
            Some("done row")
        );
        assert_eq!(
            s.board(&BoardQuery {
                limit: Some(2),
                ..query
            })
            .unwrap()
            .len(),
            2
        );
    }

    #[test]
    fn leaving_waiting_you_clears_the_question_unless_a_new_one_is_given() {
        let s = store();
        let p = project(&s, "P");
        let w = s.create_work_item(&p.id, None, "row", "").unwrap();
        let asked = s
            .update_work_item(
                &w.id,
                &WorkItemUpdate {
                    status: Some(WorkStatus::WaitingYou),
                    needs_decision: Some("which database?".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(asked.needs_decision, "which database?");
        let renamed = s
            .update_work_item(
                &w.id,
                &WorkItemUpdate {
                    title: Some("row 2".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            renamed.needs_decision, "which database?",
            "an update without a status keeps the question"
        );
        let resumed = s
            .update_work_item(
                &w.id,
                &WorkItemUpdate {
                    status: Some(WorkStatus::Doing),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(resumed.needs_decision, "");
        let paused_with_note = s
            .update_work_item(
                &w.id,
                &WorkItemUpdate {
                    status: Some(WorkStatus::Paused),
                    needs_decision: Some("later".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(paused_with_note.needs_decision, "later");
    }

    #[test]
    fn a_row_can_be_given_to_a_bot_and_taken_back() {
        let s = store();
        let p = project(&s, "P");
        let b = bot(&s, "B");
        let w = s
            .create_work_item(&p.id, Some(&b.id), "row", "starting")
            .unwrap();
        assert_eq!(w.status, WorkStatus::Doing);
        assert_eq!(
            s.board(&BoardQuery {
                bot_id: Some(b.id.clone()),
                ..Default::default()
            })
            .unwrap()
            .len(),
            1
        );
        let freed = s
            .update_work_item(
                &w.id,
                &WorkItemUpdate {
                    bot_id: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(freed.bot_id, None);
        assert!(
            s.update_work_item(
                &w.id,
                &WorkItemUpdate {
                    bot_id: Some(Some("missing".into())),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(matches!(
            s.create_work_item(&p.id, None, " ", ""),
            Err(StoreError::InvalidInput(_))
        ));
    }

    #[test]
    fn a_checkpoint_numbers_itself_and_updates_the_board_row() {
        let s = store();
        let p = project(&s, "P");
        let w = s.create_work_item(&p.id, None, "row", "start").unwrap();
        let note = |state: &str| CheckpointInput {
            work_item_id: w.id.clone(),
            goal: "ship it".into(),
            state: state.into(),
            decisions: vec![DecisionRecord {
                decision: "use sqlite".into(),
                reason: String::new(),
            }],
            next_steps: vec![format!("after {state}")],
            client_id: "Claude".into(),
            session_id: "s1".into(),
            bot_id: None,
        };
        let first = s.add_checkpoint(&note("half done")).unwrap();
        let second = s.add_checkpoint(&note("almost done")).unwrap();
        assert_eq!((first.seq, second.seq), (1, 2));
        assert_eq!(second.client_id, "claude-code");
        let row = s.get_work_item(&w.id).unwrap().unwrap();
        assert_eq!(row.state, "almost done");
        assert_eq!(row.next_steps, ["after almost done"]);
        assert_eq!(row.head_checkpoint_id.as_deref(), Some(second.id.as_str()));
        assert_eq!(s.latest_checkpoint(&w.id).unwrap().unwrap().id, second.id);
        let all: Vec<i64> = s
            .checkpoints(&w.id, 10)
            .unwrap()
            .into_iter()
            .map(|c| c.seq)
            .collect();
        assert_eq!(all, [2, 1]);
        assert_eq!(all.len(), 2);
        assert!(matches!(
            s.add_checkpoint(&CheckpointInput {
                work_item_id: "missing".into(),
                ..Default::default()
            }),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn deleting_a_row_takes_its_checkpoints_and_frees_sessions_working_on_it() {
        let s = store();
        let p = project(&s, "P");
        let w = s.create_work_item(&p.id, None, "row", "").unwrap();
        s.add_checkpoint(&CheckpointInput {
            work_item_id: w.id.clone(),
            ..Default::default()
        })
        .unwrap();
        s.touch_session("codex", "s1", "", "", None, None).unwrap();
        s.set_session_work_item("codex", "s1", Some(&w.id)).unwrap();
        s.delete_work_item(&w.id).unwrap();
        assert!(s.checkpoints(&w.id, 10).unwrap().is_empty());
        assert_eq!(
            s.get_session("codex", "s1").unwrap().unwrap().work_item_id,
            None
        );
        assert!(matches!(
            s.delete_work_item(&w.id),
            Err(StoreError::NotFound(_))
        ));
    }
}
