//! Projects and the places they live in (directories and git remotes), and working out
//! which project a working directory belongs to. Only a person creates a project.

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    DirKind, Project, ProjectDir, ProjectResolution, canonicalize_git_remote, new_id,
    normalize_dir_path, normalize_name_key, now_rfc3339,
};

use crate::error::{StoreError, StoreResult};
use crate::store::{Store, not_found, parse_column, prefixed_cols, require_changed, require_text};

pub(crate) const PROJECT_COLS: &str =
    "id, name, name_key, description, archived, sort_order, created_at, updated_at";
const DIR_COLS: &str = "id, project_id, kind, canonical_key, label, created_at";

/// Placed projects first in the person's order, then the rest oldest first.
pub(crate) const PROJECT_ORDER: &str = "CASE WHEN sort_order > 0 THEN 0 ELSE 1 END, \
     CASE WHEN sort_order > 0 THEN sort_order ELSE 0 END, created_at, rowid";

pub(crate) fn row_to_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: r.get(0)?,
        name: r.get(1)?,
        name_key: r.get(2)?,
        description: r.get(3)?,
        archived: r.get(4)?,
        sort_order: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

fn row_to_dir(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectDir> {
    Ok(ProjectDir {
        id: r.get(0)?,
        project_id: r.get(1)?,
        kind: parse_column(r.get(2)?, DirKind::parse, "dir kind")?,
        canonical_key: r.get(3)?,
        label: r.get(4)?,
        created_at: r.get(5)?,
    })
}

/// True when `parent` is a strict ancestor of `child`, on a path-segment boundary.
fn is_ancestor_dir(parent: &str, child: &str) -> bool {
    if child.len() <= parent.len() || !child.starts_with(parent) {
        return false;
    }
    parent.ends_with('/') || child.as_bytes()[parent.len()] == b'/'
}

fn distinct_projects(mut projects: Vec<Project>) -> Vec<Project> {
    projects.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    projects.dedup_by(|a, b| a.id == b.id);
    projects
}

fn resolution(basis: &str, candidates: Vec<Project>) -> Option<ProjectResolution> {
    let mut candidates = distinct_projects(candidates);
    match candidates.len() {
        0 => None,
        1 => Some(ProjectResolution::Matched {
            basis: basis.to_string(),
            project: candidates.remove(0),
        }),
        _ => Some(ProjectResolution::Ambiguous { candidates }),
    }
}

impl Store {
    pub fn create_project(&self, name: &str, description: &str) -> StoreResult<Project> {
        let name = require_text("project name", name)?;
        let key = normalize_name_key(&name);
        if self.find_project_by_name(&name)?.is_some() {
            return Err(StoreError::InvalidInput(format!(
                "a project named \"{name}\" already exists"
            )));
        }
        let id = new_id();
        let now = now_rfc3339();
        self.conn.execute(
            "INSERT INTO projects (id, name, name_key, description, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, name, key, description.trim(), now],
        )?;
        self.require_project(&id)
    }

    pub fn get_project(&self, id: &str) -> StoreResult<Option<Project>> {
        self.conn
            .query_row(
                &format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"),
                [id],
                row_to_project,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn require_project(&self, id: &str) -> StoreResult<Project> {
        self.get_project(id)?
            .ok_or_else(|| not_found("project", id))
    }

    pub fn find_project_by_name(&self, name: &str) -> StoreResult<Option<Project>> {
        self.conn
            .query_row(
                &format!("SELECT {PROJECT_COLS} FROM projects WHERE name_key = ?1"),
                [normalize_name_key(name)],
                row_to_project,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Placed projects first in the person's order, then the rest oldest first.
    pub fn list_projects(&self, include_archived: bool) -> StoreResult<Vec<Project>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROJECT_COLS} FROM projects WHERE (?1 OR archived = 0) ORDER BY {PROJECT_ORDER}"
        ))?;
        let rows = stmt
            .query_map([include_archived], row_to_project)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_project(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> StoreResult<Project> {
        let current = self.require_project(id)?;
        let name = match name {
            Some(raw) => require_text("project name", raw)?,
            None => current.name.clone(),
        };
        let key = normalize_name_key(&name);
        if let Some(other) = self.find_project_by_name(&name)?
            && other.id != id
        {
            return Err(StoreError::InvalidInput(format!(
                "a project named \"{name}\" already exists"
            )));
        }
        let description = description
            .map(|d| d.trim().to_string())
            .unwrap_or(current.description);
        self.conn.execute(
            "UPDATE projects SET name = ?2, name_key = ?3, description = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, name, key, description, now_rfc3339()],
        )?;
        self.require_project(id)
    }

    pub fn set_project_archived(&self, id: &str, archived: bool) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE projects SET archived = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, archived, now_rfc3339()],
        )?;
        require_changed(changed, "project", id)
    }

    /// Places the given projects first, in the given order. Every id must exist.
    pub fn reorder_projects(&self, ids: &[String]) -> StoreResult<()> {
        self.in_transaction(|s| {
            for (i, id) in ids.iter().enumerate() {
                let changed = s.conn.execute(
                    "UPDATE projects SET sort_order = ?2 WHERE id = ?1",
                    params![id, i as i64 + 1],
                )?;
                require_changed(changed, "project", id)?;
            }
            Ok(())
        })
    }

    /// Deletes a project with its places, knowledge, project habits, sources, board and
    /// proposals. Raw words and workflows stay, no longer tied to a project.
    pub fn delete_project(&self, id: &str) -> StoreResult<()> {
        self.require_project(id)?;
        self.in_transaction(|s| {
            let owned = "(SELECT 'knowledge', id FROM knowledge WHERE project_id = ?1
                          UNION ALL SELECT 'habit', id FROM habits WHERE scope = 'project' AND scope_id = ?1
                          UNION ALL SELECT 'work_item', id FROM work_items WHERE project_id = ?1)";
            s.conn.execute(
                &format!("DELETE FROM evidence WHERE (target_kind, target_id) IN {owned}"),
                [id],
            )?;
            s.conn.execute(
                &format!(
                    "DELETE FROM memory_edges WHERE (src_kind, src_id) IN {owned} OR (dst_kind, dst_id) IN {owned}"
                ),
                [id],
            )?;
            s.conn.execute(
                "DELETE FROM memory_fts WHERE project_id = ?1 AND kind IN ('knowledge', 'habit', 'source_doc')",
                [id],
            )?;
            s.conn.execute(
                "UPDATE memory_fts SET project_id = '' WHERE project_id = ?1",
                [id],
            )?;
            s.conn.execute(
                "DELETE FROM habits WHERE scope = 'project' AND scope_id = ?1",
                [id],
            )?;
            s.conn.execute(
                "UPDATE sessions SET work_item_id = NULL
                 WHERE work_item_id IN (SELECT id FROM work_items WHERE project_id = ?1)",
                [id],
            )?;
            s.conn.execute("DELETE FROM projects WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ---- places -----------------------------------------------------------------------

    /// Adds a directory or git remote to a project. Adding the same place twice returns
    /// the row already stored.
    pub fn add_project_dir(
        &self,
        project_id: &str,
        kind: DirKind,
        raw: &str,
        label: &str,
    ) -> StoreResult<ProjectDir> {
        self.require_project(project_id)?;
        let key = match kind {
            DirKind::DirPath => normalize_dir_path(raw),
            DirKind::GitRemote => canonicalize_git_remote(raw).unwrap_or_default(),
        };
        if key.is_empty() {
            return Err(StoreError::InvalidInput(format!(
                "{} is empty",
                kind.as_str()
            )));
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO project_dirs (id, project_id, kind, canonical_key, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![new_id(), project_id, kind.as_str(), key, label.trim(), now_rfc3339()],
        )?;
        self.conn
            .query_row(
                &format!(
                    "SELECT {DIR_COLS} FROM project_dirs WHERE project_id = ?1 AND kind = ?2 AND canonical_key = ?3"
                ),
                params![project_id, kind.as_str(), key],
                row_to_dir,
            )
            .map_err(Into::into)
    }

    pub fn remove_project_dir(&self, id: &str) -> StoreResult<()> {
        let changed = self
            .conn
            .execute("DELETE FROM project_dirs WHERE id = ?1", [id])?;
        require_changed(changed, "project dir", id)
    }

    pub fn list_project_dirs(&self, project_id: &str) -> StoreResult<Vec<ProjectDir>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {DIR_COLS} FROM project_dirs WHERE project_id = ?1 ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map([project_id], row_to_dir)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Which project a working directory belongs to. Archived projects are ignored.
    ///
    /// An exact directory wins (`dir_path`), then the longest registered ancestor
    /// (`parent_dir`), then the git remote (`git_remote`). When the best level is claimed
    /// by several projects the answer is `Ambiguous`. FULI never creates a project here.
    pub fn resolve_project(
        &self,
        cwd: &str,
        git_remote: Option<&str>,
    ) -> StoreResult<ProjectResolution> {
        let cwd = normalize_dir_path(cwd);
        if !cwd.is_empty() {
            let dirs = self.places_of_live_projects(DirKind::DirPath, None)?;
            let exact: Vec<Project> = dirs
                .iter()
                .filter(|(key, _)| *key == cwd)
                .map(|(_, p)| p.clone())
                .collect();
            if let Some(found) = resolution("dir_path", exact) {
                return Ok(found);
            }
            let deepest = dirs
                .iter()
                .filter(|(key, _)| is_ancestor_dir(key, &cwd))
                .map(|(key, _)| key.len())
                .max();
            if let Some(depth) = deepest {
                let parents: Vec<Project> = dirs
                    .into_iter()
                    .filter(|(key, _)| key.len() == depth && is_ancestor_dir(key, &cwd))
                    .map(|(_, p)| p)
                    .collect();
                if let Some(found) = resolution("parent_dir", parents) {
                    return Ok(found);
                }
            }
        }
        if let Some(remote) = git_remote.and_then(canonicalize_git_remote) {
            let claimed = self
                .places_of_live_projects(DirKind::GitRemote, Some(&remote))?
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            if let Some(found) = resolution("git_remote", claimed) {
                return Ok(found);
            }
        }
        Ok(ProjectResolution::Unmatched)
    }

    /// `(canonical_key, project)` for every place of a kind claimed by a live project.
    fn places_of_live_projects(
        &self,
        kind: DirKind,
        key: Option<&str>,
    ) -> StoreResult<Vec<(String, Project)>> {
        let cols = prefixed_cols(PROJECT_COLS, "p");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {cols}, d.canonical_key FROM project_dirs d JOIN projects p ON p.id = d.project_id
             WHERE d.kind = ?1 AND p.archived = 0 AND (?2 IS NULL OR d.canonical_key = ?2)"
        ))?;
        let rows = stmt
            .query_map(params![kind.as_str(), key], |r| {
                Ok((r.get::<_, String>(8)?, row_to_project(r)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{project, store};

    fn matched(res: &ProjectResolution) -> (String, String) {
        match res {
            ProjectResolution::Matched { basis, project } => (basis.clone(), project.name.clone()),
            other => panic!("expected a match, got {other:?}"),
        }
    }

    #[test]
    fn names_are_unique_ignoring_case_and_spacing_and_never_empty() {
        let s = store();
        s.create_project("Alpha  Site", "first").unwrap();
        assert!(matches!(
            s.create_project("alpha site", ""),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.create_project("   ", ""),
            Err(StoreError::InvalidInput(_))
        ));
        assert_eq!(
            s.find_project_by_name("ALPHA SITE")
                .unwrap()
                .unwrap()
                .description,
            "first"
        );
    }

    #[test]
    fn renaming_onto_another_projects_name_is_refused_but_keeping_ones_own_is_fine() {
        let s = store();
        let a = project(&s, "Alpha");
        project(&s, "Beta");
        assert!(s.update_project(&a.id, Some("beta"), None).is_err());
        let renamed = s
            .update_project(&a.id, Some("ALPHA"), Some("desc"))
            .unwrap();
        assert_eq!(renamed.name, "ALPHA");
        assert_eq!(renamed.description, "desc");
        assert!(matches!(
            s.update_project("missing", None, None),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn placed_projects_list_first_and_archived_ones_only_when_asked() {
        let s = store();
        let a = project(&s, "A");
        let b = project(&s, "B");
        let c = project(&s, "C");
        s.reorder_projects(&[c.id.clone(), b.id.clone()]).unwrap();
        let names: Vec<String> = s
            .list_projects(false)
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["C", "B", "A"]);
        s.set_project_archived(&b.id, true).unwrap();
        assert_eq!(s.list_projects(false).unwrap().len(), 2);
        assert_eq!(s.list_projects(true).unwrap().len(), 3);
        assert!(
            s.reorder_projects(&[a.id.clone(), "missing".into()])
                .is_err()
        );
        assert_eq!(
            s.get_project(&a.id).unwrap().unwrap().sort_order,
            0,
            "a failed reorder changes nothing"
        );
    }

    #[test]
    fn adding_the_same_place_twice_returns_the_stored_row() {
        let s = store();
        let p = project(&s, "P");
        let first = s
            .add_project_dir(&p.id, DirKind::DirPath, r"T:\work\site\", "main")
            .unwrap();
        let again = s
            .add_project_dir(&p.id, DirKind::DirPath, "t:/work/site", "")
            .unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(first.canonical_key, "t:/work/site");
        let remote = s
            .add_project_dir(
                &p.id,
                DirKind::GitRemote,
                "git@example.com:team/site.git",
                "",
            )
            .unwrap();
        assert_eq!(remote.canonical_key, "example.com/team/site");
        assert_eq!(s.list_project_dirs(&p.id).unwrap().len(), 2);
        assert!(
            s.add_project_dir(&p.id, DirKind::GitRemote, "  ", "")
                .is_err()
        );
        s.remove_project_dir(&remote.id).unwrap();
        assert!(matches!(
            s.remove_project_dir(&remote.id),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn an_exact_directory_beats_a_parent_which_beats_the_remote() {
        let s = store();
        let outer = project(&s, "Outer");
        let inner = project(&s, "Inner");
        let by_remote = project(&s, "Remote");
        s.add_project_dir(&outer.id, DirKind::DirPath, "t:/a", "")
            .unwrap();
        s.add_project_dir(&inner.id, DirKind::DirPath, "t:/a/b", "")
            .unwrap();
        s.add_project_dir(
            &by_remote.id,
            DirKind::GitRemote,
            "https://example.com/team/repo",
            "",
        )
        .unwrap();
        let remote = Some("git@example.com:team/repo.git");

        assert_eq!(
            matched(&s.resolve_project("T:/a/b", remote).unwrap()),
            ("dir_path".into(), "Inner".into())
        );
        assert_eq!(
            matched(&s.resolve_project("t:/a/b/c/d", remote).unwrap()),
            ("parent_dir".into(), "Inner".into())
        );
        assert_eq!(
            matched(&s.resolve_project("t:/a/x", remote).unwrap()),
            ("parent_dir".into(), "Outer".into())
        );
        assert_eq!(
            matched(&s.resolve_project("t:/elsewhere", remote).unwrap()),
            ("git_remote".into(), "Remote".into())
        );
        assert_eq!(
            s.resolve_project("t:/elsewhere", None).unwrap(),
            ProjectResolution::Unmatched
        );
    }

    #[test]
    fn a_parent_directory_matches_only_on_a_path_segment_boundary() {
        let s = store();
        let p = project(&s, "P");
        s.add_project_dir(&p.id, DirKind::DirPath, "t:/a/b", "")
            .unwrap();
        assert_eq!(
            s.resolve_project("t:/a/bc", None).unwrap(),
            ProjectResolution::Unmatched
        );
        assert_eq!(
            matched(&s.resolve_project("t:/a/b/c", None).unwrap()).0,
            "parent_dir"
        );
        let root = project(&s, "Root");
        s.add_project_dir(&root.id, DirKind::DirPath, "c:/", "")
            .unwrap();
        assert_eq!(matched(&s.resolve_project("c:/x", None).unwrap()).1, "Root");
    }

    #[test]
    fn two_projects_claiming_the_best_level_are_ambiguous() {
        let s = store();
        let a = project(&s, "A");
        let b = project(&s, "B");
        s.add_project_dir(&a.id, DirKind::DirPath, "t:/shared", "")
            .unwrap();
        s.add_project_dir(&b.id, DirKind::DirPath, "t:/shared", "")
            .unwrap();
        match s.resolve_project("t:/shared/sub", None).unwrap() {
            ProjectResolution::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn archived_projects_are_ignored_when_resolving() {
        let s = store();
        let old = project(&s, "Old");
        let live = project(&s, "Live");
        s.add_project_dir(&old.id, DirKind::DirPath, "t:/x", "")
            .unwrap();
        s.add_project_dir(&live.id, DirKind::DirPath, "t:/x", "")
            .unwrap();
        s.set_project_archived(&old.id, true).unwrap();
        assert_eq!(matched(&s.resolve_project("t:/x", None).unwrap()).1, "Live");
        s.set_project_archived(&live.id, true).unwrap();
        assert_eq!(
            s.resolve_project("t:/x", None).unwrap(),
            ProjectResolution::Unmatched
        );
    }

    #[test]
    fn deleting_a_project_removes_its_searchable_memory_but_keeps_raw_words() {
        use fuli_domain::{EpisodeOrigin, HitKind, KnowledgeKind, KnowledgeStatus};
        let s = store();
        let p = project(&s, "P");
        s.save_knowledge(&crate::KnowledgeInput {
            project_id: Some(p.id.clone()),
            kind: KnowledgeKind::Fact,
            status: KnowledgeStatus::Active,
            title: "deploy port".into(),
            body: "staging uses port 8443".into(),
            ..Default::default()
        })
        .unwrap();
        let ep = s
            .begin_episode(&crate::EpisodeStart {
                client_id: "codex".into(),
                session_id: "s1".into(),
                project_id: Some(p.id.clone()),
                prompt: "which deploy port".into(),
                origin: EpisodeOrigin::User,
                ..Default::default()
            })
            .unwrap();
        s.finish_episode("codex", "s1", "port 8443", &[], None)
            .unwrap();
        s.delete_project(&p.id).unwrap();

        let hits = s
            .index_search("deploy", &crate::IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, HitKind::Episode);
        assert_eq!(hits[0].project_id, None);
        assert_eq!(s.get_episode(&ep.id).unwrap().unwrap().project_id, None);
        assert!(s.get_project(&p.id).unwrap().is_none());
    }
}
