//! Outside knowledge sources: the connection row, and the local copy of cached sources'
//! documents. A source belongs to one project or to none (global). Documents are searched
//! through the one index as `source_doc`, carrying their source's project.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};

use fuli_domain::{
    HitKind, Source, SourceDoc, SourceKind, SourceMode, SourceStatus, new_id, normalize_name_key,
    now_rfc3339,
};

use crate::error::{StoreError, StoreResult};
use crate::index::IndexEntry;
use crate::knowledge::ProjectFilter;
use crate::store::{
    Store, given, json_column, not_found, parse_column, placeholders, require_changed, require_text,
};

const SOURCE_COLS: &str = "id, project_id, name, kind, config_json, secret_ref, mode, cursor, status, \
     status_note, last_ok_at, created_at, updated_at";
const DOC_COLS: &str = "id, source_id, uri, rel_path, title, body, content_hash, links_json, author, \
     updated_at, indexed_at";

/// One document of a cached source as the connector hands it over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceDocInput {
    pub uri: String,
    pub rel_path: String,
    pub title: String,
    pub body: String,
    /// When equal to the stored hash (and not empty), the write is skipped.
    pub content_hash: String,
    pub links: Vec<String>,
    pub author: String,
    pub updated_at: String,
}

/// Account name in the OS keychain for a source's secret.
pub fn source_secret_ref(source_id: &str) -> String {
    format!("source:{source_id}")
}

fn row_to_source(r: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    let config: String = r.get(4)?;
    Ok(Source {
        id: r.get(0)?,
        project_id: r.get(1)?,
        name: r.get(2)?,
        kind: parse_column(r.get(3)?, SourceKind::parse, "source kind")?,
        config: serde_json::from_str(&config).unwrap_or_else(|_| serde_json::json!({})),
        secret_ref: r.get(5)?,
        mode: parse_column(r.get(6)?, SourceMode::parse, "source mode")?,
        cursor: r.get(7)?,
        status: parse_column(r.get(8)?, SourceStatus::parse, "source status")?,
        status_note: r.get(9)?,
        last_ok_at: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

fn row_to_doc(r: &rusqlite::Row<'_>) -> rusqlite::Result<SourceDoc> {
    Ok(SourceDoc {
        id: r.get(0)?,
        source_id: r.get(1)?,
        uri: r.get(2)?,
        rel_path: r.get(3)?,
        title: r.get(4)?,
        body: r.get(5)?,
        content_hash: r.get(6)?,
        links: json_column(r.get(7)?),
        author: r.get(8)?,
        updated_at: r.get(9)?,
        indexed_at: r.get(10)?,
    })
}

/// Secrets belong in the keychain, never in `config_json`.
fn reject_secret_like_config(config: &serde_json::Value) -> StoreResult<()> {
    const BANNED: [&str; 6] = [
        "token",
        "access_token",
        "refresh_token",
        "secret",
        "password",
        "api_key",
    ];
    if let Some(obj) = config.as_object() {
        for key in obj.keys() {
            let k = key.to_ascii_lowercase();
            if BANNED
                .iter()
                .any(|b| k == *b || k.ends_with(&format!("_{b}")))
            {
                return Err(StoreError::InvalidInput(format!(
                    "config must not contain the secret field `{key}`"
                )));
            }
        }
    }
    Ok(())
}

impl Store {
    /// Connects a source to a project (or to none, for every project). The name must be
    /// new within that project.
    pub fn create_source(
        &self,
        project_id: Option<&str>,
        name: &str,
        kind: SourceKind,
        config: &serde_json::Value,
    ) -> StoreResult<Source> {
        let name = require_text("source name", name)?;
        let project_id = given(project_id);
        if let Some(p) = &project_id {
            self.require_project(p)?;
        }
        reject_secret_like_config(config)?;
        self.ensure_source_name_free(project_id.as_deref(), &name, None)?;
        let id = new_id();
        let secret_ref = if kind.needs_secret() {
            source_secret_ref(&id)
        } else {
            String::new()
        };
        self.conn.execute(
            "INSERT INTO sources (id, project_id, name, kind, config_json, secret_ref, mode, status,
                 created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'ok', ?8, ?8)",
            params![
                id,
                project_id,
                name,
                kind.as_str(),
                serde_json::to_string(config)?,
                secret_ref,
                kind.default_mode().as_str(),
                now_rfc3339()
            ],
        )?;
        self.require_source(&id)
    }

    fn ensure_source_name_free(
        &self,
        project_id: Option<&str>,
        name: &str,
        except_id: Option<&str>,
    ) -> StoreResult<()> {
        let key = normalize_name_key(name);
        let taken = self
            .list_sources(&match project_id {
                Some(p) => ProjectFilter::Project(p.to_string()),
                None => ProjectFilter::Global,
            })?
            .into_iter()
            .any(|s| normalize_name_key(&s.name) == key && Some(s.id.as_str()) != except_id);
        if taken {
            return Err(StoreError::InvalidInput(format!(
                "a source named \"{name}\" already exists here"
            )));
        }
        Ok(())
    }

    pub fn get_source(&self, id: &str) -> StoreResult<Option<Source>> {
        self.conn
            .query_row(
                &format!("SELECT {SOURCE_COLS} FROM sources WHERE id = ?1"),
                [id],
                row_to_source,
            )
            .optional()
            .map_err(Into::into)
    }

    fn require_source(&self, id: &str) -> StoreResult<Source> {
        self.get_source(id)?.ok_or_else(|| not_found("source", id))
    }

    /// Sources of the given projects, oldest first.
    pub fn list_sources(&self, project: &ProjectFilter) -> StoreResult<Vec<Source>> {
        let (project_sql, value) = project.sql("project_id");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SOURCE_COLS} FROM sources WHERE {project_sql} ORDER BY created_at, rowid"
        ))?;
        let rows = stmt
            .query_map([value], row_to_source)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Renames a source and/or replaces its config; `None` leaves a field as it is.
    pub fn update_source(
        &self,
        id: &str,
        name: Option<&str>,
        config: Option<&serde_json::Value>,
    ) -> StoreResult<Source> {
        let current = self.require_source(id)?;
        let name = match name {
            Some(raw) => require_text("source name", raw)?,
            None => current.name.clone(),
        };
        self.ensure_source_name_free(current.project_id.as_deref(), &name, Some(id))?;
        let config = match config {
            Some(c) => {
                reject_secret_like_config(c)?;
                c.clone()
            }
            None => current.config,
        };
        self.conn.execute(
            "UPDATE sources SET name = ?2, config_json = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, name, serde_json::to_string(&config)?, now_rfc3339()],
        )?;
        self.require_source(id)
    }

    /// Health after a sync or search. `Ok` also stamps `last_ok_at`.
    pub fn set_source_status(&self, id: &str, status: SourceStatus, note: &str) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE sources SET status = ?2, status_note = ?3, updated_at = ?4,
                 last_ok_at = CASE WHEN ?2 = 'ok' THEN ?4 ELSE last_ok_at END
             WHERE id = ?1",
            params![id, status.as_str(), note.trim(), now_rfc3339()],
        )?;
        require_changed(changed, "source", id)
    }

    pub fn set_source_cursor(&self, id: &str, cursor: &str) -> StoreResult<()> {
        let changed = self.conn.execute(
            "UPDATE sources SET cursor = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, cursor, now_rfc3339()],
        )?;
        require_changed(changed, "source", id)
    }

    /// Removes a connection with its cached documents and their index entries.
    /// The caller removes the keychain secret.
    pub fn delete_source(&self, id: &str) -> StoreResult<()> {
        self.in_transaction(|s| {
            s.conn.execute(
                "DELETE FROM memory_fts WHERE kind = 'source_doc'
                 AND ref_id IN (SELECT id FROM source_docs WHERE source_id = ?1)",
                [id],
            )?;
            let changed = s.conn.execute("DELETE FROM sources WHERE id = ?1", [id])?;
            require_changed(changed, "source", id)
        })
    }

    // ---- cached documents -------------------------------------------------------------

    /// Stores or refreshes one cached document and its index entry. Returns the stored
    /// document and whether anything was written (`false` when the hash is unchanged).
    pub fn upsert_source_doc(
        &self,
        source_id: &str,
        doc: &SourceDocInput,
    ) -> StoreResult<(SourceDoc, bool)> {
        let uri = require_text("document uri", &doc.uri)?;
        let source = self.require_source(source_id)?;
        if let Some(existing) = self.find_source_doc_by_uri(source_id, &uri)?
            && !doc.content_hash.is_empty()
            && existing.content_hash == doc.content_hash
        {
            return Ok((existing, false));
        }
        self.in_transaction(|s| {
            s.conn.execute(
                "INSERT INTO source_docs (id, source_id, uri, rel_path, title, body, content_hash, links_json,
                     author, updated_at, indexed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(source_id, uri) DO UPDATE SET
                     rel_path = excluded.rel_path, title = excluded.title, body = excluded.body,
                     content_hash = excluded.content_hash, links_json = excluded.links_json,
                     author = excluded.author, updated_at = excluded.updated_at,
                     indexed_at = excluded.indexed_at",
                params![
                    new_id(),
                    source_id,
                    uri,
                    doc.rel_path,
                    doc.title,
                    doc.body,
                    doc.content_hash,
                    serde_json::to_string(&doc.links)?,
                    doc.author,
                    doc.updated_at,
                    now_rfc3339()
                ],
            )?;
            let stored = s
                .find_source_doc_by_uri(source_id, &uri)?
                .ok_or_else(|| not_found("source document", &uri))?;
            let aliases: Vec<String> = given(Some(&stored.rel_path)).into_iter().collect();
            s.index_put(&IndexEntry {
                kind: HitKind::SourceDoc,
                ref_id: &stored.id,
                project_id: source.project_id.as_deref(),
                bot_id: None,
                title: &stored.title,
                aliases: &aliases,
                body: &stored.body,
            })?;
            Ok((stored, true))
        })
    }

    /// Removes one cached document. Returns whether it was there.
    pub fn delete_source_doc(&self, source_id: &str, uri: &str) -> StoreResult<bool> {
        let Some(doc) = self.find_source_doc_by_uri(source_id, uri)? else {
            return Ok(false);
        };
        self.in_transaction(|s| {
            s.index_remove(HitKind::SourceDoc, &doc.id)?;
            s.conn
                .execute("DELETE FROM source_docs WHERE id = ?1", [&doc.id])?;
            Ok(true)
        })
    }

    /// After a full sync: removes every cached document whose uri is not in `keep_uris`.
    /// Returns how many were removed.
    pub fn delete_source_docs_missing(
        &self,
        source_id: &str,
        keep_uris: &[String],
    ) -> StoreResult<usize> {
        self.in_transaction(|s| {
            let mut values: Vec<&str> = vec![source_id];
            values.extend(keep_uris.iter().map(String::as_str));
            let keep = if keep_uris.is_empty() {
                String::new()
            } else {
                format!("AND uri NOT IN ({})", placeholders(keep_uris.len()))
            };
            let gone: Vec<String> = {
                let mut stmt = s.conn.prepare(&format!(
                    "SELECT id FROM source_docs WHERE source_id = ? {keep}"
                ))?;
                stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            for id in &gone {
                s.index_remove(HitKind::SourceDoc, id)?;
                s.conn
                    .execute("DELETE FROM source_docs WHERE id = ?1", [id])?;
            }
            Ok(gone.len())
        })
    }

    pub fn get_source_doc(&self, id: &str) -> StoreResult<Option<SourceDoc>> {
        self.conn
            .query_row(
                &format!("SELECT {DOC_COLS} FROM source_docs WHERE id = ?1"),
                [id],
                row_to_doc,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn find_source_doc_by_uri(
        &self,
        source_id: &str,
        uri: &str,
    ) -> StoreResult<Option<SourceDoc>> {
        self.conn
            .query_row(
                &format!("SELECT {DOC_COLS} FROM source_docs WHERE source_id = ?1 AND uri = ?2"),
                params![source_id, uri],
                row_to_doc,
            )
            .optional()
            .map_err(Into::into)
    }

    /// `uri -> content_hash` for every cached document of a source, for sync diffing.
    pub fn source_doc_hashes(&self, source_id: &str) -> StoreResult<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT uri, content_hash FROM source_docs WHERE source_id = ?1")?;
        let rows = stmt
            .query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<HashMap<_, _>, _>>()?;
        Ok(rows)
    }

    pub fn count_source_docs(&self, source_id: &str) -> StoreResult<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM source_docs WHERE source_id = ?1",
            [source_id],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IndexFilter;
    use crate::test_support::{project, store};
    use serde_json::json;

    fn doc(uri: &str, title: &str, body: &str) -> SourceDocInput {
        SourceDocInput {
            uri: uri.into(),
            rel_path: uri.trim_start_matches("file:///vault/").into(),
            title: title.into(),
            body: body.into(),
            content_hash: format!("h-{body}"),
            ..Default::default()
        }
    }

    fn docs_hits(s: &Store, query: &str, project: Option<&str>) -> Vec<String> {
        let filter = IndexFilter {
            project_id: project,
            kinds: &[HitKind::SourceDoc],
            ..Default::default()
        };
        s.index_search(query, &filter, 10)
            .unwrap()
            .into_iter()
            .map(|m| m.ref_id)
            .collect()
    }

    #[test]
    fn a_source_rejects_secrets_in_config_and_duplicate_names_in_one_project() {
        let s = store();
        let p = project(&s, "P");
        let wiki = s
            .create_source(
                Some(&p.id),
                "Team Wiki",
                SourceKind::Feishu,
                &json!({"tenant": "x"}),
            )
            .unwrap();
        assert_eq!(wiki.mode, SourceMode::Federated);
        assert_eq!(wiki.secret_ref, source_secret_ref(&wiki.id));
        assert!(matches!(
            s.create_source(Some(&p.id), "team wiki", SourceKind::Notion, &json!({})),
            Err(StoreError::InvalidInput(_))
        ));
        s.create_source(None, "Team Wiki", SourceKind::Notion, &json!({}))
            .unwrap();
        assert!(matches!(
            s.create_source(None, "N", SourceKind::Notion, &json!({"access_token": "x"})),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(
            s.update_source(&wiki.id, None, Some(&json!({"api_key": "x"})))
                .is_err()
        );
        let renamed = s
            .update_source(&wiki.id, Some("Docs"), Some(&json!({"space": "a"})))
            .unwrap();
        assert_eq!(
            (renamed.name.as_str(), renamed.config["space"].as_str()),
            ("Docs", Some("a"))
        );
        assert_eq!(s.list_sources(&ProjectFilter::Any).unwrap().len(), 2);
        assert_eq!(s.list_sources(&ProjectFilter::Global).unwrap().len(), 1);
        assert_eq!(
            s.list_sources(&ProjectFilter::ProjectOrGlobal(p.id.clone()))
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn status_and_cursor_are_kept_and_ok_stamps_the_time() {
        let s = store();
        let src = s
            .create_source(
                None,
                "Notes",
                SourceKind::LocalMarkdown,
                &json!({"path": "/v"}),
            )
            .unwrap();
        assert_eq!(
            (src.mode, src.secret_ref.as_str()),
            (SourceMode::Cached, "")
        );
        s.set_source_status(&src.id, SourceStatus::Error, "offline")
            .unwrap();
        assert_eq!(s.get_source(&src.id).unwrap().unwrap().last_ok_at, None);
        s.set_source_status(&src.id, SourceStatus::Ok, "").unwrap();
        s.set_source_cursor(&src.id, "rev-42").unwrap();
        let now = s.get_source(&src.id).unwrap().unwrap();
        assert!(now.last_ok_at.is_some());
        assert_eq!(now.cursor, "rev-42");
        assert!(matches!(
            s.set_source_cursor("missing", "x"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn cached_documents_are_indexed_with_the_source_project_and_skipped_when_unchanged() {
        let s = store();
        let p = project(&s, "P");
        let other = project(&s, "Other");
        let src = s
            .create_source(Some(&p.id), "Notes", SourceKind::LocalMarkdown, &json!({}))
            .unwrap();
        let (a, written) = s
            .upsert_source_doc(
                &src.id,
                &doc("file:///vault/a.md", "release steps", "tag first"),
            )
            .unwrap();
        assert!(written);
        s.upsert_source_doc(
            &src.id,
            &doc("file:///vault/b.md", "ports", "staging uses 8443"),
        )
        .unwrap();
        assert_eq!(docs_hits(&s, "release", Some(&p.id)), vec![a.id.clone()]);
        assert!(docs_hits(&s, "release", Some(&other.id)).is_empty());

        let (same, written) = s
            .upsert_source_doc(
                &src.id,
                &doc("file:///vault/a.md", "release steps", "tag first"),
            )
            .unwrap();
        assert!(!written);
        assert_eq!(same.id, a.id);
        let (changed, written) = s
            .upsert_source_doc(
                &src.id,
                &doc("file:///vault/a.md", "release steps", "build first"),
            )
            .unwrap();
        assert!(written);
        assert_eq!(changed.id, a.id, "a refreshed document keeps its id");
        assert!(docs_hits(&s, "tag", None).is_empty());
        assert_eq!(s.count_source_docs(&src.id).unwrap(), 2);
        assert_eq!(
            s.source_doc_hashes(&src.id).unwrap()["file:///vault/a.md"],
            "h-build first"
        );
    }

    #[test]
    fn documents_missing_from_a_sync_are_removed_and_deleting_a_source_clears_the_index() {
        let s = store();
        let src = s
            .create_source(None, "Notes", SourceKind::GitRepo, &json!({}))
            .unwrap();
        for (uri, body) in [("u1", "alpha"), ("u2", "beta"), ("u3", "gamma")] {
            s.upsert_source_doc(&src.id, &doc(uri, uri, body)).unwrap();
        }
        assert_eq!(
            s.delete_source_docs_missing(&src.id, &["u1".into(), "u3".into()])
                .unwrap(),
            1
        );
        assert!(docs_hits(&s, "beta", None).is_empty());
        assert!(s.delete_source_doc(&src.id, "u3").unwrap());
        assert!(!s.delete_source_doc(&src.id, "u3").unwrap());
        assert_eq!(s.count_source_docs(&src.id).unwrap(), 1);
        s.delete_source(&src.id).unwrap();
        assert!(s.get_source(&src.id).unwrap().is_none());
        assert!(docs_hits(&s, "alpha", None).is_empty());
        assert!(matches!(
            s.delete_source(&src.id),
            Err(StoreError::NotFound(_))
        ));
    }
}
