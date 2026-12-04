//! Knowledge: facts, runbooks, experience and decisions, with every past state kept in
//! `knowledge_versions`. Only active knowledge is in the search index.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    EdgeKind, HitKind, Knowledge, KnowledgeKind, KnowledgeStatus, KnowledgeVersion, TargetKind,
    new_id, now_rfc3339,
};

use crate::error::{StoreError, StoreResult};
use crate::index::IndexEntry;
use crate::store::{
    Store, given, json_column, not_found, parse_column, placeholders, require_changed,
    require_text, sql_limit,
};

const KNOWLEDGE_COLS: &str = "id, project_id, kind, status, title, body, aliases_json, lang, revision, \
     valid_from, valid_to, recorded_at, retired_at, superseded_by, needs_review, recall_count, \
     last_recalled_at, created_by, created_at, updated_at";
const VERSION_COLS: &str =
    "id, knowledge_id, revision, status, title, body, change_reason, changed_by, created_at";
const DEFAULT_LANG: &str = "zh-CN";
const DEFAULT_AUTHOR: &str = "human";

fn row_to_knowledge(r: &rusqlite::Row<'_>) -> rusqlite::Result<Knowledge> {
    Ok(Knowledge {
        id: r.get(0)?,
        project_id: r.get(1)?,
        kind: parse_column(r.get(2)?, KnowledgeKind::parse, "knowledge kind")?,
        status: parse_column(r.get(3)?, KnowledgeStatus::parse, "knowledge status")?,
        title: r.get(4)?,
        body: r.get(5)?,
        aliases: json_column(r.get(6)?),
        lang: r.get(7)?,
        revision: r.get(8)?,
        valid_from: r.get(9)?,
        valid_to: r.get(10)?,
        recorded_at: r.get(11)?,
        retired_at: r.get(12)?,
        superseded_by: r.get(13)?,
        needs_review: r.get(14)?,
        recall_count: r.get(15)?,
        last_recalled_at: r.get(16)?,
        created_by: r.get(17)?,
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
    })
}

fn row_to_version(r: &rusqlite::Row<'_>) -> rusqlite::Result<KnowledgeVersion> {
    Ok(KnowledgeVersion {
        id: r.get(0)?,
        knowledge_id: r.get(1)?,
        revision: r.get(2)?,
        status: parse_column(r.get(3)?, KnowledgeStatus::parse, "knowledge status")?,
        title: r.get(4)?,
        body: r.get(5)?,
        change_reason: r.get(6)?,
        changed_by: r.get(7)?,
        created_at: r.get(8)?,
    })
}

/// A piece of knowledge to add (`id` empty) or rewrite (`id` given).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeInput {
    pub id: Option<String>,
    /// `None` = global.
    pub project_id: Option<String>,
    pub kind: KnowledgeKind,
    pub status: KnowledgeStatus,
    pub title: String,
    pub body: String,
    pub aliases: Vec<String>,
    /// Empty = `zh-CN`.
    pub lang: String,
    /// When it became true; now when not given (kept as it was on a rewrite).
    pub valid_from: Option<String>,
    /// `human`, `tidy` or `bot:<id>`; empty = `human`.
    pub created_by: String,
    /// Why a rewrite was made; stored with the replaced state.
    pub change_reason: String,
}

impl Default for KnowledgeInput {
    fn default() -> Self {
        Self {
            id: None,
            project_id: None,
            kind: KnowledgeKind::Fact,
            status: KnowledgeStatus::Active,
            title: String::new(),
            body: String::new(),
            aliases: Vec::new(),
            lang: String::new(),
            valid_from: None,
            created_by: String::new(),
            change_reason: String::new(),
        }
    }
}

/// Which projects a knowledge list covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProjectFilter {
    #[default]
    Any,
    /// Only rows tied to no project.
    Global,
    Project(String),
    /// One project's rows plus the global ones.
    ProjectOrGlobal(String),
}

impl ProjectFilter {
    /// A SQL condition on `column` and the value bound to `?1` for it. The condition
    /// always names `?1` so the statement's parameter count does not depend on the filter.
    pub(crate) fn sql(&self, column: &str) -> (String, Option<String>) {
        match self {
            Self::Any => ("?1 IS NULL".into(), None),
            Self::Global => (format!("({column} IS NULL AND ?1 IS NULL)"), None),
            Self::Project(id) => (format!("{column} = ?1"), Some(id.clone())),
            Self::ProjectOrGlobal(id) => (
                format!("({column} = ?1 OR {column} IS NULL)"),
                Some(id.clone()),
            ),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnowledgeFilter {
    pub project: ProjectFilter,
    pub status: Option<KnowledgeStatus>,
    /// Default 200, never more than 1000.
    pub limit: Option<usize>,
}

fn non_empty_or(value: &str, fallback: &str) -> String {
    let v = value.trim();
    if v.is_empty() {
        fallback.to_string()
    } else {
        v.to_string()
    }
}

impl Store {
    /// Adds knowledge, or rewrites it (raising the revision) after keeping the replaced
    /// state as a version. Only active knowledge stays in the search index.
    pub fn save_knowledge(&self, input: &KnowledgeInput) -> StoreResult<Knowledge> {
        let title = require_text("knowledge title", &input.title)?;
        let project_id = given(input.project_id.as_deref());
        if let Some(pid) = &project_id {
            self.require_project(pid)?;
        }
        let aliases: Vec<String> = input
            .aliases
            .iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        let author = non_empty_or(&input.created_by, DEFAULT_AUTHOR);
        self.in_transaction(|s| {
            let now = now_rfc3339();
            let id = match given(input.id.as_deref()) {
                Some(id) => {
                    let current = s.require_knowledge(&id)?;
                    s.write_version_inner(&current, &input.change_reason, &author)?;
                    let retiring = input.status == KnowledgeStatus::Retired;
                    s.conn.execute(
                        "UPDATE knowledge SET project_id = ?2, kind = ?3, status = ?4, title = ?5, body = ?6,
                             aliases_json = ?7, lang = ?8, valid_from = COALESCE(?9, valid_from),
                             revision = revision + 1, updated_at = ?10,
                             retired_at = CASE WHEN ?11 THEN COALESCE(retired_at, ?10) ELSE NULL END,
                             valid_to = CASE WHEN ?11 THEN COALESCE(valid_to, ?10) ELSE valid_to END
                         WHERE id = ?1",
                        params![
                            id,
                            project_id,
                            input.kind.as_str(),
                            input.status.as_str(),
                            title,
                            input.body,
                            serde_json::to_string(&aliases)?,
                            non_empty_or(&input.lang, &current.lang),
                            given(input.valid_from.as_deref()),
                            now,
                            retiring,
                        ],
                    )?;
                    id
                }
                None => {
                    let id = new_id();
                    let retired_at = (input.status == KnowledgeStatus::Retired).then(|| now.clone());
                    s.conn.execute(
                        "INSERT INTO knowledge (id, project_id, kind, status, title, body, aliases_json, lang,
                             valid_from, valid_to, recorded_at, retired_at, created_by, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?10, ?12, ?11, ?11)",
                        params![
                            id,
                            project_id,
                            input.kind.as_str(),
                            input.status.as_str(),
                            title,
                            input.body,
                            serde_json::to_string(&aliases)?,
                            non_empty_or(&input.lang, DEFAULT_LANG),
                            given(input.valid_from.as_deref()).unwrap_or_else(|| now.clone()),
                            retired_at,
                            now,
                            author,
                        ],
                    )?;
                    id
                }
            };
            let saved = s.require_knowledge(&id)?;
            s.sync_knowledge_index(&saved)?;
            Ok(saved)
        })
    }

    pub fn get_knowledge(&self, id: &str) -> StoreResult<Option<Knowledge>> {
        self.conn
            .query_row(
                &format!("SELECT {KNOWLEDGE_COLS} FROM knowledge WHERE id = ?1"),
                [id],
                row_to_knowledge,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn require_knowledge(&self, id: &str) -> StoreResult<Knowledge> {
        self.get_knowledge(id)?
            .ok_or_else(|| not_found("knowledge", id))
    }

    /// Knowledge matching the filter, most recently changed first.
    pub fn list_knowledge(&self, filter: &KnowledgeFilter) -> StoreResult<Vec<Knowledge>> {
        let (project_sql, project_value) = filter.project.sql("project_id");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {KNOWLEDGE_COLS} FROM knowledge
             WHERE {project_sql} AND (?2 IS NULL OR status = ?2)
             ORDER BY updated_at DESC, rowid DESC LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(
                params![
                    project_value,
                    filter.status.map(|st| st.as_str()),
                    sql_limit(filter.limit, 200, 1000)
                ],
                row_to_knowledge,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every replaced state of a piece of knowledge, oldest first.
    pub fn knowledge_versions(&self, id: &str) -> StoreResult<Vec<KnowledgeVersion>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {VERSION_COLS} FROM knowledge_versions WHERE knowledge_id = ?1 ORDER BY revision"
        ))?;
        let rows = stmt
            .query_map([id], row_to_version)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Marks knowledge as no longer true: retired now, out of search, and linked to its
    /// replacement when one is named.
    pub fn retire_knowledge(
        &self,
        id: &str,
        reason: &str,
        by: &str,
        superseded_by: Option<&str>,
    ) -> StoreResult<Knowledge> {
        self.in_transaction(|s| s.retire_knowledge_inner(id, reason, by, superseded_by))
    }

    /// Assumes a transaction.
    pub(crate) fn retire_knowledge_inner(
        &self,
        id: &str,
        reason: &str,
        by: &str,
        superseded_by: Option<&str>,
    ) -> StoreResult<Knowledge> {
        let current = self.require_knowledge(id)?;
        let replacement = given(superseded_by);
        if let Some(other) = &replacement {
            if other == id {
                return Err(StoreError::InvalidInput(
                    "knowledge cannot replace itself".into(),
                ));
            }
            self.require_knowledge(other)?;
        }
        self.write_version_inner(&current, reason, &non_empty_or(by, DEFAULT_AUTHOR))?;
        let now = now_rfc3339();
        self.conn.execute(
            "UPDATE knowledge SET status = 'retired', retired_at = ?2, valid_to = COALESCE(valid_to, ?2),
                 superseded_by = COALESCE(?3, superseded_by), revision = revision + 1, updated_at = ?2
             WHERE id = ?1",
            params![id, now, replacement],
        )?;
        self.index_remove(HitKind::Knowledge, id)?;
        if let Some(other) = &replacement {
            self.add_edge_inner(
                TargetKind::Knowledge,
                other,
                TargetKind::Knowledge,
                id,
                EdgeKind::Supersedes,
                reason,
            )?;
        }
        self.require_knowledge(id)
    }

    /// Undoes a retire: the status before it comes back, and the replacement link goes.
    pub fn restore_knowledge(&self, id: &str) -> StoreResult<Knowledge> {
        self.in_transaction(|s| {
            let current = s.require_knowledge(id)?;
            if current.status != KnowledgeStatus::Retired {
                return Err(StoreError::InvalidInput(format!(
                    "knowledge {id} is not retired"
                )));
            }
            let before = s
                .knowledge_versions(id)?
                .into_iter()
                .rev()
                .map(|v| v.status)
                .find(|st| *st != KnowledgeStatus::Retired)
                .unwrap_or(KnowledgeStatus::Active);
            s.write_version_inner(&current, "restored", DEFAULT_AUTHOR)?;
            if let Some(other) = &current.superseded_by {
                s.conn.execute(
                    "DELETE FROM memory_edges WHERE kind = 'supersedes'
                     AND src_kind = 'knowledge' AND src_id = ?1 AND dst_kind = 'knowledge' AND dst_id = ?2",
                    params![other, id],
                )?;
            }
            s.conn.execute(
                "UPDATE knowledge SET status = ?2, retired_at = NULL, superseded_by = NULL,
                     valid_to = CASE WHEN valid_to = retired_at THEN NULL ELSE valid_to END,
                     revision = revision + 1, updated_at = ?3
                 WHERE id = ?1",
                params![id, before.as_str(), now_rfc3339()],
            )?;
            let restored = s.require_knowledge(id)?;
            s.sync_knowledge_index(&restored)?;
            Ok(restored)
        })
    }

    /// Removes knowledge for good, with its history, evidence, edges and index entry.
    /// Used to undo an add.
    pub fn delete_knowledge(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| {
            let changed = s
                .conn
                .execute("DELETE FROM knowledge WHERE id = ?1", [id])?;
            require_changed(changed, "knowledge", id)?;
            s.index_remove(HitKind::Knowledge, id)?;
            s.remove_links(TargetKind::Knowledge, id)
        })
    }

    pub fn set_knowledge_needs_review(&self, id: &str, needs_review: bool) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE knowledge SET needs_review = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, needs_review, now_rfc3339()],
        )?;
        require_changed(changed, "knowledge", id)
    }

    /// Counts one recall for each id. Unknown ids are skipped.
    pub fn note_recalled(&self, ids: &[String]) -> StoreResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let now = now_rfc3339();
        let mut values: Vec<&str> = vec![now.as_str()];
        values.extend(ids.iter().map(String::as_str));
        self.conn.execute(
            &format!(
                "UPDATE knowledge SET recall_count = recall_count + 1, last_recalled_at = ?1
                 WHERE id IN ({})",
                placeholders(ids.len())
            ),
            rusqlite::params_from_iter(values),
        )?;
        Ok(())
    }

    /// Keeps the state about to be replaced. Assumes a transaction.
    fn write_version_inner(&self, current: &Knowledge, reason: &str, by: &str) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO knowledge_versions (id, knowledge_id, revision, status, title, body,
                 change_reason, changed_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new_id(),
                current.id,
                current.revision,
                current.status.as_str(),
                current.title,
                current.body,
                reason.trim(),
                by,
                now_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub(crate) fn sync_knowledge_index(&self, k: &Knowledge) -> StoreResult<()> {
        if k.status != KnowledgeStatus::Active {
            return self.index_remove(HitKind::Knowledge, &k.id);
        }
        self.index_put(&IndexEntry {
            kind: HitKind::Knowledge,
            ref_id: &k.id,
            project_id: k.project_id.as_deref(),
            bot_id: None,
            title: &k.title,
            aliases: &k.aliases,
            body: &k.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexFilter;
    use crate::test_support::{project, store};

    fn fact(title: &str, body: &str, status: KnowledgeStatus) -> KnowledgeInput {
        KnowledgeInput {
            title: title.into(),
            body: body.into(),
            status,
            ..Default::default()
        }
    }

    fn found(s: &Store, query: &str) -> usize {
        s.index_search(query, &IndexFilter::default(), 10)
            .unwrap()
            .len()
    }

    #[test]
    fn a_rewrite_keeps_the_replaced_state_as_a_version() {
        let s = store();
        let k = s
            .save_knowledge(&fact("deploy port", "port 8080", KnowledgeStatus::Active))
            .unwrap();
        assert_eq!(
            (k.revision, k.lang.as_str(), k.created_by.as_str()),
            (1, "zh-CN", "human")
        );
        assert!(s.knowledge_versions(&k.id).unwrap().is_empty());
        let v2 = s
            .save_knowledge(&KnowledgeInput {
                id: Some(k.id.clone()),
                change_reason: "port moved".into(),
                created_by: "tidy".into(),
                ..fact("deploy port", "port 8443", KnowledgeStatus::Active)
            })
            .unwrap();
        assert_eq!(v2.revision, 2);
        assert_eq!(
            v2.created_by, "human",
            "the author of the first version stays"
        );
        assert_eq!(v2.valid_from, k.valid_from);
        let versions = s.knowledge_versions(&k.id).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(
            (versions[0].revision, versions[0].body.as_str()),
            (1, "port 8080")
        );
        assert_eq!(versions[0].change_reason, "port moved");
        assert_eq!(found(&s, "8443"), 1);
        assert_eq!(found(&s, "8080"), 0);
    }

    #[test]
    fn only_active_knowledge_is_searchable() {
        let s = store();
        let pending = s
            .save_knowledge(&fact("pending idea", "x", KnowledgeStatus::Pending))
            .unwrap();
        assert_eq!(found(&s, "pending"), 0);
        s.save_knowledge(&KnowledgeInput {
            id: Some(pending.id.clone()),
            ..fact("pending idea", "x", KnowledgeStatus::Active)
        })
        .unwrap();
        assert_eq!(found(&s, "pending"), 1);
        let retired = s
            .save_knowledge(&KnowledgeInput {
                id: Some(pending.id.clone()),
                ..fact("pending idea", "x", KnowledgeStatus::Retired)
            })
            .unwrap();
        assert_eq!(found(&s, "pending"), 0);
        assert!(retired.retired_at.is_some());
    }

    #[test]
    fn retire_and_restore_move_knowledge_out_of_and_back_into_search() {
        let s = store();
        let old = s
            .save_knowledge(&fact("build tool", "use make", KnowledgeStatus::Active))
            .unwrap();
        let new = s
            .save_knowledge(&fact("build tool v2", "use cargo", KnowledgeStatus::Active))
            .unwrap();
        let retired = s
            .retire_knowledge(&old.id, "switched tools", "human", Some(&new.id))
            .unwrap();
        assert_eq!(retired.status, KnowledgeStatus::Retired);
        assert!(retired.retired_at.is_some() && retired.valid_to.is_some());
        assert_eq!(retired.superseded_by.as_deref(), Some(new.id.as_str()));
        assert_eq!(found(&s, "make"), 0);
        let edges = s.edges_to(TargetKind::Knowledge, &old.id).unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(
            (edges[0].kind, edges[0].src_id.as_str()),
            (EdgeKind::Supersedes, new.id.as_str())
        );

        let back = s.restore_knowledge(&old.id).unwrap();
        assert_eq!(back.status, KnowledgeStatus::Active);
        assert_eq!(
            (
                back.retired_at.clone(),
                back.valid_to.clone(),
                back.superseded_by.clone()
            ),
            (None, None, None)
        );
        assert_eq!(found(&s, "make"), 1);
        assert!(
            s.edges_to(TargetKind::Knowledge, &old.id)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            s.restore_knowledge(&old.id),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(s.retire_knowledge(&old.id, "", "", Some(&old.id)).is_err());
    }

    #[test]
    fn restoring_pending_knowledge_brings_back_pending_not_active() {
        let s = store();
        let k = s
            .save_knowledge(&fact("draft", "x", KnowledgeStatus::Pending))
            .unwrap();
        s.retire_knowledge(&k.id, "", "", None).unwrap();
        assert_eq!(
            s.restore_knowledge(&k.id).unwrap().status,
            KnowledgeStatus::Pending
        );
        assert_eq!(found(&s, "draft"), 0);
    }

    #[test]
    fn lists_filter_by_project_and_status() {
        let s = store();
        let p = project(&s, "P");
        let q = project(&s, "Q");
        s.save_knowledge(&fact("global one", "x", KnowledgeStatus::Active))
            .unwrap();
        s.save_knowledge(&KnowledgeInput {
            project_id: Some(p.id.clone()),
            ..fact("p one", "x", KnowledgeStatus::Active)
        })
        .unwrap();
        s.save_knowledge(&KnowledgeInput {
            project_id: Some(q.id.clone()),
            ..fact("q one", "x", KnowledgeStatus::Pending)
        })
        .unwrap();
        let count = |project: ProjectFilter, status: Option<KnowledgeStatus>| {
            s.list_knowledge(&KnowledgeFilter {
                project,
                status,
                limit: None,
            })
            .unwrap()
            .len()
        };
        assert_eq!(count(ProjectFilter::Any, None), 3);
        assert_eq!(count(ProjectFilter::Global, None), 1);
        assert_eq!(count(ProjectFilter::Project(p.id.clone()), None), 1);
        assert_eq!(count(ProjectFilter::ProjectOrGlobal(p.id.clone()), None), 2);
        assert_eq!(count(ProjectFilter::Any, Some(KnowledgeStatus::Pending)), 1);
        assert!(matches!(
            s.save_knowledge(&KnowledgeInput {
                project_id: Some("missing".into()),
                ..fact("t", "b", KnowledgeStatus::Active)
            }),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn delete_review_flag_and_recall_counts() {
        let s = store();
        let k = s
            .save_knowledge(&fact("cache rule", "x", KnowledgeStatus::Active))
            .unwrap();
        s.set_knowledge_needs_review(&k.id, true).unwrap();
        s.note_recalled(&[k.id.clone(), "unknown".into()]).unwrap();
        s.note_recalled(std::slice::from_ref(&k.id)).unwrap();
        let k2 = s.get_knowledge(&k.id).unwrap().unwrap();
        assert!(k2.needs_review);
        assert_eq!(k2.recall_count, 2);
        assert!(k2.last_recalled_at.is_some());
        s.delete_knowledge(&k.id).unwrap();
        assert!(s.get_knowledge(&k.id).unwrap().is_none());
        assert_eq!(found(&s, "cache"), 0);
        assert!(matches!(
            s.delete_knowledge(&k.id),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_knowledge_needs_review(&k.id, false),
            Err(StoreError::NotFound(_))
        ));
    }
}
