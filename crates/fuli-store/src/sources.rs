//! Storage for third-party knowledge sources: the connection row, per-project mount
//! scope, and the local copy of cached sources (`kb_source_docs` + its FTS5 index).

use std::collections::HashMap;

use fuli_domain::{
    KbSource, KbSourceKind, KbSourceMode, KbSourceStatus, KnowledgeBase, MountRole, MountScope,
    new_id, normalize_name_key, now_rfc3339,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{StoreError, StoreResult};
use crate::store::FuliStore;
use crate::tokenizer::{build_fts5_match_query, tokenize_for_index};

/// One document of a cached source as the connector hands it over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceDocInput {
    pub uri: String,
    pub rel_path: String,
    pub title: String,
    pub body: String,
    pub content_hash: String,
    pub links: Vec<String>,
    pub author: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceDoc {
    pub id: String,
    pub kb_id: String,
    pub uri: String,
    pub rel_path: String,
    pub title: String,
    pub body: String,
    pub content_hash: String,
    pub links: Vec<String>,
    pub author: String,
    pub updated_at: String,
    pub indexed_at: String,
}

/// Account name in the OS keychain (service `fuli`) for a source's secret.
pub fn source_secret_ref(kb_id: &str) -> String {
    format!("kb_source:{kb_id}")
}

const SOURCE_COLS: &str = "kb_id, kind, config_json, secret_ref, mode, cursor, status, status_note, last_ok_at, created_at, updated_at";
const DOC_COLS: &str = "id, kb_id, uri, rel_path, title, body, content_hash, links_json, author, updated_at, indexed_at";

impl FuliStore {
    /// Create a read-only KB backed by an external source. The name must be new so a
    /// source never silently attaches to a curated KB with the same name.
    pub fn create_kb_source(
        &self,
        name: &str,
        kind: KbSourceKind,
        config: &serde_json::Value,
    ) -> StoreResult<(KnowledgeBase, KbSource)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StoreError::InvalidInput(
                "source name cannot be empty".into(),
            ));
        }
        if self
            .find_kb_by_name_key(&normalize_name_key(trimmed))?
            .is_some()
        {
            return Err(StoreError::InvalidInput(format!(
                "已经有叫“{trimmed}”的知识库，换个名字"
            )));
        }
        reject_secret_like_config(config)?;
        let kb = self.create_kb(trimmed, kind.cite_label(), "zh-CN", true)?;
        let now = now_rfc3339();
        let secret_ref = match kind {
            KbSourceKind::Feishu | KbSourceKind::Notion => source_secret_ref(&kb.id),
            _ => String::new(),
        };
        self.conn.execute(
            "INSERT INTO kb_sources (kb_id, kind, config_json, secret_ref, mode, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'ok', ?6, ?6)",
            params![
                kb.id,
                kind.as_str(),
                serde_json::to_string(config)?,
                secret_ref,
                kind.default_mode().as_str(),
                now
            ],
        )?;
        let src = self
            .get_kb_source(&kb.id)?
            .ok_or_else(|| StoreError::NotFound(format!("kb_source {}", kb.id)))?;
        Ok((kb, src))
    }

    pub fn get_kb_source(&self, kb_id: &str) -> StoreResult<Option<KbSource>> {
        self.conn
            .query_row(
                &format!("SELECT {SOURCE_COLS} FROM kb_sources WHERE kb_id = ?1"),
                [kb_id],
                row_to_source,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_kb_sources(&self) -> StoreResult<Vec<KbSource>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SOURCE_COLS} FROM kb_sources ORDER BY created_at ASC"
        ))?;
        let rows = stmt.query_map([], row_to_source)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Sources among `kb_ids` (KBs without a source row are curated and skipped).
    pub fn kb_sources_for_kbs(&self, kb_ids: &[String]) -> StoreResult<Vec<KbSource>> {
        if kb_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; kb_ids.len()].join(",");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SOURCE_COLS} FROM kb_sources WHERE kb_id IN ({ph})"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(kb_ids.iter()), row_to_source)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Health after a sync or search. `Ok` also stamps `last_ok_at`.
    pub fn set_kb_source_status(
        &self,
        kb_id: &str,
        status: KbSourceStatus,
        note: &str,
    ) -> StoreResult<()> {
        let now = now_rfc3339();
        self.conn.execute(
            "UPDATE kb_sources SET status = ?2, status_note = ?3, updated_at = ?4,
                 last_ok_at = CASE WHEN ?2 = 'ok' THEN ?4 ELSE last_ok_at END
             WHERE kb_id = ?1",
            params![kb_id, status.as_str(), note, now],
        )?;
        Ok(())
    }

    pub fn set_kb_source_cursor(&self, kb_id: &str, cursor: &str) -> StoreResult<()> {
        self.conn.execute(
            "UPDATE kb_sources SET cursor = ?2, updated_at = ?3 WHERE kb_id = ?1",
            params![kb_id, cursor, now_rfc3339()],
        )?;
        Ok(())
    }

    pub fn update_kb_source_config(
        &self,
        kb_id: &str,
        config: &serde_json::Value,
    ) -> StoreResult<()> {
        reject_secret_like_config(config)?;
        self.conn.execute(
            "UPDATE kb_sources SET config_json = ?2, updated_at = ?3 WHERE kb_id = ?1",
            params![kb_id, serde_json::to_string(config)?, now_rfc3339()],
        )?;
        Ok(())
    }

    /// Remove a connection everywhere: its KB, mounts, cached docs and their index.
    /// The caller removes the keychain secret.
    pub fn delete_kb_source(&self, kb_id: &str) -> StoreResult<()> {
        self.conn
            .execute("DELETE FROM kb_source_docs_fts WHERE kb_id = ?1", [kb_id])?;
        self.conn
            .execute("DELETE FROM knowledge_bases WHERE id = ?1", [kb_id])?;
        Ok(())
    }

    /// Attach a source to a project as read-only with its own scope. Mounting the same
    /// connection into another project only adds a mount row.
    pub fn mount_source_to_agent(
        &self,
        agent_id: &str,
        kb_id: &str,
        scope: &MountScope,
    ) -> StoreResult<()> {
        if self.get_kb_source(kb_id)?.is_none() {
            return Err(StoreError::NotFound(format!("kb_source {kb_id}")));
        }
        self.mount_kb_to_agent(agent_id, kb_id, MountRole::AttachedReadonly)?;
        self.conn.execute(
            "UPDATE agent_kb_mounts SET scope_json = ?3 WHERE agent_id = ?1 AND kb_id = ?2",
            params![agent_id, kb_id, serde_json::to_string(scope)?],
        )?;
        Ok(())
    }

    pub fn unmount_kb_from_agent(&self, agent_id: &str, kb_id: &str) -> StoreResult<()> {
        self.conn.execute(
            "DELETE FROM agent_kb_mounts WHERE agent_id = ?1 AND kb_id = ?2 AND mount_role = 'attached_readonly'",
            params![agent_id, kb_id],
        )?;
        Ok(())
    }

    /// Per-KB mount scopes for one project. KBs reached only through `kb_links` have no
    /// entry and are unscoped.
    pub fn mount_scopes_for_agent(
        &self,
        agent_id: &str,
    ) -> StoreResult<HashMap<String, MountScope>> {
        let mut stmt = self
            .conn
            .prepare("SELECT kb_id, scope_json FROM agent_kb_mounts WHERE agent_id = ?1")?;
        let rows = stmt.query_map([agent_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (kb_id, raw) = row?;
            out.insert(kb_id, serde_json::from_str(&raw).unwrap_or_default());
        }
        Ok(out)
    }

    /// Projects that mount a source, for "reuse this connection" in another project.
    pub fn agents_mounting_kb(&self, kb_id: &str) -> StoreResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT agent_id FROM agent_kb_mounts WHERE kb_id = ?1 ORDER BY created_at")?;
        let rows = stmt.query_map([kb_id], |row| row.get(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // ---- cached documents ---------------------------------------------------

    pub fn upsert_source_doc(&self, kb_id: &str, doc: &SourceDocInput) -> StoreResult<SourceDoc> {
        let now = now_rfc3339();
        let existing_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM kb_source_docs WHERE kb_id = ?1 AND uri = ?2",
                params![kb_id, doc.uri],
                |r| r.get(0),
            )
            .optional()?;
        let id = existing_id.unwrap_or_else(new_id);
        self.conn.execute(
            "INSERT INTO kb_source_docs (id, kb_id, uri, rel_path, title, body, content_hash, links_json, author, updated_at, indexed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(kb_id, uri) DO UPDATE SET
               rel_path = excluded.rel_path, title = excluded.title, body = excluded.body,
               content_hash = excluded.content_hash, links_json = excluded.links_json,
               author = excluded.author, updated_at = excluded.updated_at,
               indexed_at = excluded.indexed_at",
            params![
                id,
                kb_id,
                doc.uri,
                doc.rel_path,
                doc.title,
                doc.body,
                doc.content_hash,
                serde_json::to_string(&doc.links)?,
                doc.author,
                doc.updated_at,
                now
            ],
        )?;
        self.conn
            .execute("DELETE FROM kb_source_docs_fts WHERE doc_id = ?1", [&id])?;
        self.conn.execute(
            "INSERT INTO kb_source_docs_fts (doc_id, kb_id, title_tokens, body_tokens) VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                kb_id,
                tokenize_for_index(&format!("{} {}", doc.title, doc.rel_path)),
                tokenize_for_index(&doc.body)
            ],
        )?;
        self.get_source_doc(&id)?
            .ok_or_else(|| StoreError::NotFound(format!("source doc {id}")))
    }

    pub fn delete_source_doc(&self, kb_id: &str, uri: &str) -> StoreResult<bool> {
        let id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM kb_source_docs WHERE kb_id = ?1 AND uri = ?2",
                params![kb_id, uri],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(false) };
        self.conn
            .execute("DELETE FROM kb_source_docs_fts WHERE doc_id = ?1", [&id])?;
        self.conn
            .execute("DELETE FROM kb_source_docs WHERE id = ?1", [&id])?;
        Ok(true)
    }

    pub fn get_source_doc(&self, id: &str) -> StoreResult<Option<SourceDoc>> {
        self.conn
            .query_row(
                &format!("SELECT {DOC_COLS} FROM kb_source_docs WHERE id = ?1"),
                [id],
                row_to_doc,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn find_source_doc_by_uri(&self, kb_id: &str, uri: &str) -> StoreResult<Option<SourceDoc>> {
        self.conn
            .query_row(
                &format!("SELECT {DOC_COLS} FROM kb_source_docs WHERE kb_id = ?1 AND uri = ?2"),
                params![kb_id, uri],
                row_to_doc,
            )
            .optional()
            .map_err(Into::into)
    }

    /// `uri -> content_hash` for every cached doc of a source (sync diffing).
    pub fn source_doc_hashes(&self, kb_id: &str) -> StoreResult<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT uri, content_hash FROM kb_source_docs WHERE kb_id = ?1")?;
        let rows = stmt.query_map([kb_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<HashMap<_, _>, _>>()
            .map_err(Into::into)
    }

    pub fn count_source_docs(&self, kb_id: &str) -> StoreResult<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM kb_source_docs WHERE kb_id = ?1",
                [kb_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
    }

    /// BM25 over cached docs of the given sources. Returns `(doc, raw score > 0)`.
    pub fn search_source_docs(
        &self,
        kb_ids: &[String],
        terms: &[String],
        limit: usize,
    ) -> StoreResult<Vec<(SourceDoc, f64)>> {
        let Some(match_expr) = build_fts5_match_query(terms) else {
            return Ok(Vec::new());
        };
        if kb_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; kb_ids.len()].join(",");
        let sql = format!(
            "SELECT f.doc_id, -bm25(kb_source_docs_fts, 0.0, 0.0, 3.0, 1.0) AS s
             FROM kb_source_docs_fts f
             WHERE kb_source_docs_fts MATCH ?1 AND f.kb_id IN ({ph})
             ORDER BY s DESC LIMIT {}",
            limit.clamp(1, 200)
        );
        let mut binds: Vec<String> = Vec::with_capacity(kb_ids.len() + 1);
        binds.push(match_expr);
        binds.extend(kb_ids.iter().cloned());
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = stmt
            .query_map(rusqlite::params_from_iter(binds.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(ids.len());
        for (id, score) in ids {
            if let Some(doc) = self.get_source_doc(&id)? {
                out.push((doc, score.max(0.01)));
            }
        }
        Ok(out)
    }
}

/// Defense in depth: secrets belong in the keychain, never in `config_json`.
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
                    "config must not contain secret field `{key}`"
                )));
            }
        }
    }
    Ok(())
}

fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<KbSource> {
    let kind_raw: String = row.get(1)?;
    let mode_raw: String = row.get(4)?;
    let status_raw: String = row.get(6)?;
    let config_raw: String = row.get(2)?;
    Ok(KbSource {
        kb_id: row.get(0)?,
        kind: KbSourceKind::parse(&kind_raw).unwrap_or(KbSourceKind::LocalMarkdown),
        config: serde_json::from_str(&config_raw).unwrap_or_else(|_| serde_json::json!({})),
        secret_ref: row.get(3)?,
        mode: KbSourceMode::parse(&mode_raw).unwrap_or(KbSourceMode::Cached),
        cursor: row.get(5)?,
        status: KbSourceStatus::parse(&status_raw).unwrap_or(KbSourceStatus::Error),
        status_note: row.get(7)?,
        last_ok_at: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn row_to_doc(row: &rusqlite::Row<'_>) -> rusqlite::Result<SourceDoc> {
    let links_raw: String = row.get(7)?;
    Ok(SourceDoc {
        id: row.get(0)?,
        kb_id: row.get(1)?,
        uri: row.get(2)?,
        rel_path: row.get(3)?,
        title: row.get(4)?,
        body: row.get(5)?,
        content_hash: row.get(6)?,
        links: serde_json::from_str(&links_raw).unwrap_or_default(),
        author: row.get(8)?,
        updated_at: row.get(9)?,
        indexed_at: row.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(uri: &str, title: &str, body: &str) -> SourceDocInput {
        SourceDocInput {
            uri: uri.into(),
            rel_path: uri.trim_start_matches("file:///vault/").into(),
            title: title.into(),
            body: body.into(),
            content_hash: format!("h-{body}"),
            links: vec![],
            author: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn source_is_read_only_kb_and_rejects_secrets_and_name_clash() {
        let store = FuliStore::open_in_memory().unwrap();
        let (kb, src) = store
            .create_kb_source("团队 Wiki", KbSourceKind::Feishu, &json!({"tenant": "x"}))
            .unwrap();
        assert!(kb.read_only);
        assert_eq!(src.mode, KbSourceMode::Federated);
        assert_eq!(src.secret_ref, format!("kb_source:{}", kb.id));
        assert!(
            store
                .create_kb_source("团队 Wiki", KbSourceKind::Notion, &json!({}))
                .is_err()
        );
        assert!(
            store
                .create_kb_source("N", KbSourceKind::Notion, &json!({"access_token": "s"}))
                .is_err()
        );
        let raw: String = store
            .connection()
            .query_row("SELECT config_json FROM kb_sources", [], |r| r.get(0))
            .unwrap();
        assert!(!raw.contains("token"));
    }

    #[test]
    fn one_connection_mounted_by_two_projects_with_different_scopes() {
        let store = FuliStore::open_in_memory().unwrap();
        let a = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
        let b = store.create_agent("Jupiter", "", "zh-CN", "").unwrap();
        let (kb, _) = store
            .create_kb_source(
                "笔记库",
                KbSourceKind::LocalMarkdown,
                &json!({"path": "/v"}),
            )
            .unwrap();
        let sa = MountScope {
            path_globs: vec!["Saturn".into()],
            roots: vec![],
        };
        let sb = MountScope {
            path_globs: vec!["Jupiter/**".into()],
            roots: vec![],
        };
        store.mount_source_to_agent(&a.id, &kb.id, &sa).unwrap();
        store.mount_source_to_agent(&b.id, &kb.id, &sb).unwrap();
        assert_eq!(store.mount_scopes_for_agent(&a.id).unwrap()[&kb.id], sa);
        assert_eq!(store.mount_scopes_for_agent(&b.id).unwrap()[&kb.id], sb);
        assert_eq!(store.agents_mounting_kb(&kb.id).unwrap().len(), 2);
        let auth = store.authorized_kbs_for_agent(&a.id).unwrap();
        assert!(auth.iter().any(|k| k.kb_id == kb.id && k.hop == 0));
        store.unmount_kb_from_agent(&a.id, &kb.id).unwrap();
        assert!(
            !store
                .authorized_kbs_for_agent(&a.id)
                .unwrap()
                .iter()
                .any(|k| k.kb_id == kb.id)
        );
    }

    #[test]
    fn cached_docs_index_search_update_delete_and_stay_out_of_kb_items() {
        let store = FuliStore::open_in_memory().unwrap();
        let (kb, _) = store
            .create_kb_source("笔记库", KbSourceKind::LocalMarkdown, &json!({}))
            .unwrap();
        store
            .upsert_source_doc(
                &kb.id,
                &doc("file:///vault/a.md", "发版流程", "先跑单测再推 tag"),
            )
            .unwrap();
        store
            .upsert_source_doc(
                &kb.id,
                &doc("file:///vault/b.md", "端口", "预发布环境用 8443"),
            )
            .unwrap();
        let hits = store
            .search_source_docs(std::slice::from_ref(&kb.id), &["发版".into()], 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.uri, "file:///vault/a.md");

        // Update replaces the index row instead of duplicating it.
        store
            .upsert_source_doc(
                &kb.id,
                &doc("file:///vault/a.md", "发版流程", "改成先打 tag"),
            )
            .unwrap();
        assert_eq!(store.count_source_docs(&kb.id).unwrap(), 2);
        assert!(
            store
                .search_source_docs(std::slice::from_ref(&kb.id), &["单测".into()], 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .delete_source_doc(&kb.id, "file:///vault/b.md")
                .unwrap()
        );
        assert_eq!(store.count_source_docs(&kb.id).unwrap(), 1);
        assert!(store.list_kb_items(Some(&kb.id), None).unwrap().is_empty());

        store
            .set_kb_source_status(&kb.id, KbSourceStatus::Ok, "")
            .unwrap();
        assert!(
            store
                .get_kb_source(&kb.id)
                .unwrap()
                .unwrap()
                .last_ok_at
                .is_some()
        );
        store.delete_kb_source(&kb.id).unwrap();
        assert!(store.get_kb_source(&kb.id).unwrap().is_none());
        let fts_left: i64 = store
            .connection()
            .query_row("SELECT COUNT(*) FROM kb_source_docs_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_left, 0);
    }
}
