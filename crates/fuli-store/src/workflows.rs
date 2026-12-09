//! Workflows: ways of working worth repeating. Searchable while active; retired by disuse.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    HitKind, TargetKind, Workflow, WorkflowStatus, new_id, now_rfc3339, rfc3339_hours_ago,
};

use crate::error::StoreResult;
use crate::index::IndexEntry;
use crate::store::{
    Store, given, json_column, not_found, parse_column, require_changed, require_text,
};

const WORKFLOW_COLS: &str = "id, bot_id, project_id, title, summary, steps_json, status, run_count, \
     pass_count, last_used_at, revision, created_at, updated_at";

fn row_to_workflow(r: &rusqlite::Row<'_>) -> rusqlite::Result<Workflow> {
    Ok(Workflow {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        project_id: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        steps: json_column(r.get(5)?),
        status: parse_column(r.get(6)?, WorkflowStatus::parse, "workflow status")?,
        run_count: r.get(7)?,
        pass_count: r.get(8)?,
        last_used_at: r.get(9)?,
        revision: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

/// A workflow to add (`id` empty) or rewrite (`id` given).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowInput {
    pub id: Option<String>,
    pub bot_id: Option<String>,
    pub project_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub steps: Vec<String>,
    pub status: WorkflowStatus,
}

impl Default for WorkflowInput {
    fn default() -> Self {
        Self {
            id: None,
            bot_id: None,
            project_id: None,
            title: String::new(),
            summary: String::new(),
            steps: Vec::new(),
            status: WorkflowStatus::Proposed,
        }
    }
}

impl Store {
    /// Adds a workflow, or rewrites one (raising its revision; run counts are kept).
    pub fn save_workflow(&self, input: &WorkflowInput) -> StoreResult<Workflow> {
        let title = require_text("workflow title", &input.title)?;
        let bot_id = given(input.bot_id.as_deref());
        let project_id = given(input.project_id.as_deref());
        if let Some(b) = &bot_id {
            self.require_bot(b)?;
        }
        if let Some(p) = &project_id {
            self.require_project(p)?;
        }
        let steps = serde_json::to_string(&input.steps)?;
        self.in_transaction(|s| {
            let now = now_rfc3339();
            let id = match given(input.id.as_deref()) {
                Some(id) => {
                    let changed = s.conn.execute(
                        "UPDATE workflows SET bot_id = ?2, project_id = ?3, title = ?4, summary = ?5,
                             steps_json = ?6, status = ?7, revision = revision + 1, updated_at = ?8
                         WHERE id = ?1",
                        params![id, bot_id, project_id, title, input.summary.trim(), steps, input.status.as_str(), now],
                    )?;
                    require_changed(changed, "workflow", &id)?;
                    id
                }
                None => {
                    let id = new_id();
                    s.conn.execute(
                        "INSERT INTO workflows (id, bot_id, project_id, title, summary, steps_json, status,
                             created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                        params![id, bot_id, project_id, title, input.summary.trim(), steps, input.status.as_str(), now],
                    )?;
                    id
                }
            };
            let saved = s.require_workflow(&id)?;
            s.sync_workflow_index(&saved)?;
            Ok(saved)
        })
    }

    pub fn get_workflow(&self, id: &str) -> StoreResult<Option<Workflow>> {
        self.conn
            .query_row(
                &format!("SELECT {WORKFLOW_COLS} FROM workflows WHERE id = ?1"),
                [id],
                row_to_workflow,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn require_workflow(&self, id: &str) -> StoreResult<Workflow> {
        self.get_workflow(id)?
            .ok_or_else(|| not_found("workflow", id))
    }

    /// Workflows matching every given filter, most recently changed first.
    pub fn list_workflows(
        &self,
        bot_id: Option<&str>,
        project_id: Option<&str>,
        status: Option<WorkflowStatus>,
    ) -> StoreResult<Vec<Workflow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {WORKFLOW_COLS} FROM workflows
             WHERE (?1 IS NULL OR bot_id = ?1) AND (?2 IS NULL OR project_id = ?2) AND (?3 IS NULL OR status = ?3)
             ORDER BY updated_at DESC, rowid DESC"
        ))?;
        let rows = stmt
            .query_map(
                params![given(bot_id), given(project_id), status.map(|x| x.as_str())],
                row_to_workflow,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_workflow_status(&self, id: &str, status: WorkflowStatus) -> StoreResult<Workflow> {
        self.in_transaction(|s| s.set_workflow_status_inner(id, status))
    }

    /// Assumes a transaction.
    pub(crate) fn set_workflow_status_inner(
        &self,
        id: &str,
        status: WorkflowStatus,
    ) -> StoreResult<Workflow> {
        let changed = self.conn.execute(
            "UPDATE workflows SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status.as_str(), now_rfc3339()],
        )?;
        require_changed(changed, "workflow", id)?;
        let workflow = self.require_workflow(id)?;
        self.sync_workflow_index(&workflow)?;
        Ok(workflow)
    }

    /// Counts one use of a workflow, and one pass when it worked.
    pub fn note_workflow_run(&self, id: &str, passed: bool) -> StoreResult<Workflow> {
        let changed = self.conn.execute(
            "UPDATE workflows SET run_count = run_count + 1, pass_count = pass_count + ?2,
                 last_used_at = ?3
             WHERE id = ?1",
            params![id, passed as i64, now_rfc3339()],
        )?;
        require_changed(changed, "workflow", id)?;
        self.require_workflow(id)
    }

    /// Active workflows last used (or, never used, created) more than `unused_days` ago.
    pub fn stale_workflows(&self, unused_days: i64) -> StoreResult<Vec<Workflow>> {
        let cutoff = rfc3339_hours_ago(unused_days.saturating_mul(24));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {WORKFLOW_COLS} FROM workflows
             WHERE status = 'active' AND COALESCE(last_used_at, created_at) < ?1
             ORDER BY COALESCE(last_used_at, created_at), rowid"
        ))?;
        let rows = stmt
            .query_map([cutoff], row_to_workflow)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Removes a workflow for good, with its evidence, edges and index entry.
    /// Used to undo an add.
    pub fn delete_workflow(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| {
            let changed = s
                .conn
                .execute("DELETE FROM workflows WHERE id = ?1", [id])?;
            require_changed(changed, "workflow", id)?;
            s.index_remove(HitKind::Workflow, id)?;
            s.remove_links(TargetKind::Workflow, id)
        })
    }

    fn sync_workflow_index(&self, w: &Workflow) -> StoreResult<()> {
        if w.status != WorkflowStatus::Active {
            return self.index_remove(HitKind::Workflow, &w.id);
        }
        let body = std::iter::once(w.summary.as_str())
            .chain(w.steps.iter().map(String::as_str))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        self.index_put(&IndexEntry {
            kind: HitKind::Workflow,
            ref_id: &w.id,
            project_id: w.project_id.as_deref(),
            bot_id: w.bot_id.as_deref(),
            title: &w.title,
            aliases: &[],
            body: &body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{bot, project, set_time, store};
    use crate::{IndexFilter, StoreError};

    fn workflow(title: &str, status: WorkflowStatus) -> WorkflowInput {
        WorkflowInput {
            title: title.into(),
            summary: "how we ship".into(),
            steps: vec!["run tests".into(), "tag release".into()],
            status,
            ..Default::default()
        }
    }

    #[test]
    fn a_workflow_is_searchable_only_while_active() {
        let s = store();
        let b = bot(&s, "B");
        let p = project(&s, "P");
        let w = s
            .save_workflow(&WorkflowInput {
                bot_id: Some(b.id.clone()),
                project_id: Some(p.id.clone()),
                ..workflow("release flow", WorkflowStatus::Proposed)
            })
            .unwrap();
        assert!(
            s.index_search("release", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        s.set_workflow_status(&w.id, WorkflowStatus::Active)
            .unwrap();
        let hits = s.index_search("tag", &IndexFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bot_id.as_deref(), Some(b.id.as_str()));
        assert_eq!(hits[0].project_id.as_deref(), Some(p.id.as_str()));
        let rewritten = s
            .save_workflow(&WorkflowInput {
                id: Some(w.id.clone()),
                ..workflow("release flow", WorkflowStatus::Retired)
            })
            .unwrap();
        assert_eq!(rewritten.revision, 2);
        assert!(
            s.index_search("release", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.list_workflows(Some(&b.id), None, None).unwrap().len(),
            0,
            "a rewrite may clear the bot"
        );
        assert_eq!(
            s.list_workflows(None, None, Some(WorkflowStatus::Retired))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn runs_are_counted_and_unused_workflows_go_stale() {
        let s = store();
        let used = s
            .save_workflow(&workflow("used", WorkflowStatus::Active))
            .unwrap();
        let idle = s
            .save_workflow(&workflow("idle", WorkflowStatus::Active))
            .unwrap();
        let proposed = s
            .save_workflow(&workflow("proposed", WorkflowStatus::Proposed))
            .unwrap();
        let after = s.note_workflow_run(&used.id, true).unwrap();
        let after = {
            assert_eq!((after.run_count, after.pass_count), (1, 1));
            s.note_workflow_run(&used.id, false).unwrap()
        };
        assert_eq!((after.run_count, after.pass_count), (2, 1));
        assert!(after.last_used_at.is_some());

        for id in [&idle.id, &proposed.id] {
            set_time(&s, "workflows", "created_at", id, "2020-01-01T00:00:00Z");
        }
        set_time(
            &s,
            "workflows",
            "created_at",
            &used.id,
            "2020-01-01T00:00:00Z",
        );
        let stale: Vec<String> = s
            .stale_workflows(30)
            .unwrap()
            .into_iter()
            .map(|w| w.title)
            .collect();
        assert_eq!(stale, ["idle"]);
        assert!(matches!(
            s.note_workflow_run("missing", true),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn deleting_a_workflow_removes_it_from_search() {
        let s = store();
        let w = s
            .save_workflow(&workflow("deploy flow", WorkflowStatus::Active))
            .unwrap();
        s.delete_workflow(&w.id).unwrap();
        assert!(s.get_workflow(&w.id).unwrap().is_none());
        assert!(
            s.index_search("deploy", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
    }
}
