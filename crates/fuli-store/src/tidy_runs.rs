//! Tidying runs: one row per run. Which turns a run read is marked on the turns themselves.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{ModelSourceKind, TidyRun, TidyStatus, new_id, now_rfc3339};

use crate::error::StoreResult;
use crate::store::{Store, not_found, parse_column, require_changed};

const TIDY_COLS: &str = "id, source_kind, source_name, model, episodes_seen, proposals_made, \
     auto_applied, rejected_by_checks, tokens_in, tokens_out, status, note, started_at, ended_at";

fn row_to_tidy_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<TidyRun> {
    Ok(TidyRun {
        id: r.get(0)?,
        source_kind: parse_column(r.get(1)?, ModelSourceKind::parse, "model source kind")?,
        source_name: r.get(2)?,
        model: r.get(3)?,
        episodes_seen: r.get(4)?,
        proposals_made: r.get(5)?,
        auto_applied: r.get(6)?,
        rejected_by_checks: r.get(7)?,
        tokens_in: r.get(8)?,
        tokens_out: r.get(9)?,
        status: parse_column(r.get(10)?, TidyStatus::parse, "tidy status")?,
        note: r.get(11)?,
        started_at: r.get(12)?,
        ended_at: r.get(13)?,
    })
}

/// How a tidying run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TidyRunResult {
    pub episodes_seen: i64,
    pub proposals_made: i64,
    pub auto_applied: i64,
    pub rejected_by_checks: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub status: TidyStatus,
    pub note: String,
    /// The model that answered, when the source reported it; empty keeps what was recorded
    /// at the start.
    pub model: String,
}

impl Store {
    /// Records the start of a tidying run.
    pub fn start_tidy_run(
        &self,
        source_kind: ModelSourceKind,
        source_name: &str,
        model: &str,
    ) -> StoreResult<TidyRun> {
        let id = new_id();
        self.conn.execute(
            "INSERT INTO tidy_runs (id, source_kind, source_name, model, status, started_at)
             VALUES (?1, ?2, ?3, ?4, 'running', ?5)",
            params![
                id,
                source_kind.as_str(),
                source_name.trim(),
                model.trim(),
                now_rfc3339()
            ],
        )?;
        self.get_tidy_run(&id)?
            .ok_or_else(|| not_found("tidy run", &id))
    }

    pub fn finish_tidy_run(&self, id: &str, result: &TidyRunResult) -> StoreResult<TidyRun> {
        let changed = self.conn.execute(
            "UPDATE tidy_runs SET episodes_seen = ?2, proposals_made = ?3, auto_applied = ?4,
                 rejected_by_checks = ?5, tokens_in = ?6, tokens_out = ?7, status = ?8, note = ?9,
                 ended_at = ?10, model = CASE WHEN ?11 = '' THEN model ELSE ?11 END
             WHERE id = ?1",
            params![
                id,
                result.episodes_seen,
                result.proposals_made,
                result.auto_applied,
                result.rejected_by_checks,
                result.tokens_in,
                result.tokens_out,
                result.status.as_str(),
                result.note.trim(),
                now_rfc3339(),
                result.model.trim(),
            ],
        )?;
        require_changed(changed, "tidy run", id)?;
        self.get_tidy_run(id)?
            .ok_or_else(|| not_found("tidy run", id))
    }

    /// Closes runs still marked running that started before `started_before`: the service
    /// stopped in the middle of them. They end as failed, so the run history says so and
    /// they no longer look busy. Returns how many were closed.
    pub fn fail_stale_tidy_runs(&self, started_before: &str) -> StoreResult<usize> {
        let changed = self.conn.execute(
            "UPDATE tidy_runs SET status = 'failed', ended_at = ?2,
                 note = 'stopped before it finished (the service was closed)'
             WHERE status = 'running' AND started_at < ?1",
            params![started_before, now_rfc3339()],
        )?;
        Ok(changed)
    }

    pub fn get_tidy_run(&self, id: &str) -> StoreResult<Option<TidyRun>> {
        self.conn
            .query_row(
                &format!("SELECT {TIDY_COLS} FROM tidy_runs WHERE id = ?1"),
                [id],
                row_to_tidy_run,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn last_tidy_run(&self) -> StoreResult<Option<TidyRun>> {
        Ok(self.tidy_runs(1)?.into_iter().next())
    }

    /// Tidying runs, newest first.
    pub fn tidy_runs(&self, limit: usize) -> StoreResult<Vec<TidyRun>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TIDY_COLS} FROM tidy_runs ORDER BY started_at DESC, rowid DESC LIMIT ?1"
        ))?;
        let rows = stmt
            .query_map([limit as i64], row_to_tidy_run)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;
    use crate::test_support::store;

    #[test]
    fn a_run_starts_running_and_finishes_with_its_counts() {
        let s = store();
        let first = s
            .start_tidy_run(ModelSourceKind::Client, "codex", "model-a")
            .unwrap();
        assert_eq!(
            (first.status, first.ended_at.as_str()),
            (TidyStatus::Running, "")
        );
        let second = s.start_tidy_run(ModelSourceKind::None, "", "").unwrap();
        let done = s
            .finish_tidy_run(
                &first.id,
                &TidyRunResult {
                    episodes_seen: 12,
                    proposals_made: 3,
                    auto_applied: 1,
                    rejected_by_checks: 2,
                    tokens_in: 900,
                    tokens_out: 120,
                    status: TidyStatus::Done,
                    note: "three ideas".into(),
                    model: "small-model".into(),
                },
            )
            .unwrap();
        assert_eq!(
            (done.status, done.episodes_seen, done.rejected_by_checks),
            (TidyStatus::Done, 12, 2)
        );
        assert!(!done.ended_at.is_empty());
        assert_eq!(s.last_tidy_run().unwrap().unwrap().id, second.id);
        assert_eq!(s.tidy_runs(10).unwrap().len(), 2);
        let missing = TidyRunResult {
            status: TidyStatus::Failed,
            note: String::new(),
            model: String::new(),
            ..done_counts()
        };
        assert!(matches!(
            s.finish_tidy_run("missing", &missing),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn a_run_left_running_by_a_stop_is_closed_as_failed_and_a_fresh_one_is_left_alone() {
        let s = store();
        let stale = s.start_tidy_run(ModelSourceKind::ApiKey, "x", "").unwrap();
        s.conn
            .execute(
                "UPDATE tidy_runs SET started_at = '2026-12-01T00:00:00Z' WHERE id = ?1",
                [&stale.id],
            )
            .unwrap();
        let fresh = s.start_tidy_run(ModelSourceKind::ApiKey, "x", "").unwrap();
        assert_eq!(s.fail_stale_tidy_runs("2026-12-02T00:00:00Z").unwrap(), 1);
        let closed = s.get_tidy_run(&stale.id).unwrap().unwrap();
        assert_eq!(closed.status, TidyStatus::Failed);
        assert!(closed.note.contains("stopped before it finished"));
        assert!(!closed.ended_at.is_empty());
        assert_eq!(
            s.get_tidy_run(&fresh.id).unwrap().unwrap().status,
            TidyStatus::Running
        );
    }

    fn done_counts() -> TidyRunResult {
        TidyRunResult {
            episodes_seen: 0,
            proposals_made: 0,
            auto_applied: 0,
            rejected_by_checks: 0,
            tokens_in: 0,
            tokens_out: 0,
            status: TidyStatus::Done,
            note: String::new(),
            model: String::new(),
        }
    }
}
