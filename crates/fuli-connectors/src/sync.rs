//! Refresh a cached source: pull changes since its cursor into `kb_source_docs`.
//! Runs on a background thread with its own store handle (SQLite WAL allows it).

use fuli_domain::{KbSourceMode, KbSourceStatus};
use fuli_store::{FuliStore, SourceDocInput, StoreError};
use serde::{Deserialize, Serialize};

use crate::connector::{ConnectorCtx, ConnectorError, ExternalDoc, KnowledgeConnector};
use crate::registry::connector_for;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub added_or_updated: usize,
    pub removed: usize,
    pub total: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Connector(#[from] ConnectorError),
}

fn to_input(d: &ExternalDoc) -> SourceDocInput {
    SourceDocInput {
        uri: d.uri.clone(),
        rel_path: d.rel_path.clone(),
        title: d.title.clone(),
        body: d.body.clone(),
        content_hash: d.content_hash.clone(),
        links: d.links.clone(),
        author: d.author.clone(),
        updated_at: d.updated_at.clone(),
    }
}

/// Sync one cached source by id, recording status on the source row.
pub fn sync_cached_source(store: &FuliStore, kb_id: &str) -> Result<SyncReport, SyncError> {
    let src = store
        .get_kb_source(kb_id)?
        .ok_or_else(|| StoreError::NotFound(format!("kb_source {kb_id}")))?;
    if src.mode != KbSourceMode::Cached {
        return Err(ConnectorError::Unsupported("这个来源是实时查询的，不需要同步".into()).into());
    }
    let connector = connector_for(src.kind, None);
    let ctx = ConnectorCtx {
        config: src.config.clone(),
        secret: None,
        scope: Default::default(),
    };
    store.set_kb_source_status(kb_id, KbSourceStatus::Indexing, "")?;
    match apply_changes(store, kb_id, connector.as_ref(), &ctx, &src.cursor) {
        Ok(report) => {
            store.set_kb_source_status(kb_id, KbSourceStatus::Ok, "")?;
            Ok(report)
        }
        Err(SyncError::Connector(e)) => {
            let status = match e {
                ConnectorError::Auth(_) => KbSourceStatus::NeedsReauth,
                _ => KbSourceStatus::Error,
            };
            store.set_kb_source_status(kb_id, status, &e.plain_note())?;
            Err(e.into())
        }
        Err(e) => {
            store.set_kb_source_status(kb_id, KbSourceStatus::Error, "本地索引写入失败")?;
            Err(e)
        }
    }
}

pub fn apply_changes(
    store: &FuliStore,
    kb_id: &str,
    connector: &dyn KnowledgeConnector,
    ctx: &ConnectorCtx,
    cursor: &str,
) -> Result<SyncReport, SyncError> {
    let mut cursor = cursor.to_string();
    let mut report = SyncReport::default();
    loop {
        let page = connector.list_changes(ctx, &cursor)?;
        let conn = store.connection();
        conn.execute_batch("BEGIN").map_err(StoreError::from)?;
        let result = (|| -> Result<(), StoreError> {
            if page.full {
                let listed: std::collections::HashSet<&str> =
                    page.upserts.iter().map(|d| d.uri.as_str()).collect();
                for uri in store.source_doc_hashes(kb_id)?.keys() {
                    if !listed.contains(uri.as_str()) && store.delete_source_doc(kb_id, uri)? {
                        report.removed += 1;
                    }
                }
            }
            let existing = store.source_doc_hashes(kb_id)?;
            for d in &page.upserts {
                if existing.get(&d.uri) == Some(&d.content_hash) {
                    continue;
                }
                store.upsert_source_doc(kb_id, &to_input(d))?;
                report.added_or_updated += 1;
            }
            for uri in &page.deletes {
                if store.delete_source_doc(kb_id, uri)? {
                    report.removed += 1;
                }
            }
            store.set_kb_source_cursor(kb_id, &page.next_cursor)?;
            Ok(())
        })();
        match result {
            Ok(()) => conn.execute_batch("COMMIT").map_err(StoreError::from)?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e.into());
            }
        }
        cursor = page.next_cursor;
        if !page.has_more {
            break;
        }
    }
    report.total = store.count_source_docs(kb_id)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{KbSourceKind, MountScope};
    use fuli_search::{SearchOptions, search_knowledge};
    use serde_json::json;
    use std::fs;

    #[test]
    fn folder_source_syncs_incrementally_and_becomes_searchable() {
        let root = std::env::temp_dir().join(format!("fuli-sync-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("发版.md"), "# 发版流程\n先跑单测再推 tag").unwrap();
        fs::write(root.join("端口.md"), "# 端口\n预发布 8443").unwrap();

        let store = FuliStore::open_in_memory().unwrap();
        let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
        let (kb, _) = store
            .create_kb_source(
                "我的笔记",
                KbSourceKind::LocalMarkdown,
                &json!({ "path": root.to_string_lossy() }),
            )
            .unwrap();
        store
            .mount_source_to_agent(&agent.id, &kb.id, &MountScope::default())
            .unwrap();

        let r1 = sync_cached_source(&store, &kb.id).unwrap();
        assert_eq!((r1.added_or_updated, r1.removed, r1.total), (2, 0, 2));
        let src = store.get_kb_source(&kb.id).unwrap().unwrap();
        assert_eq!(src.status, KbSourceStatus::Ok);
        assert!(!src.cursor.is_empty());

        let res = search_knowledge(
            &store,
            &SearchOptions {
                query: "发版 单测".into(),
                agent_id: Some(agent.id.clone()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let src_hit = res.hits[0].source.as_ref().unwrap();
        assert_eq!(src_hit.title, "发版流程");
        assert!(
            src_hit
                .citation()
                .starts_with("[本地笔记: 发版流程](file://")
        );

        fs::remove_file(root.join("端口.md")).unwrap();
        let r2 = sync_cached_source(&store, &kb.id).unwrap();
        assert_eq!((r2.added_or_updated, r2.removed, r2.total), (0, 1, 1));

        // A folder that disappeared marks the source instead of wiping the cache.
        fs::remove_dir_all(&root).unwrap();
        assert!(sync_cached_source(&store, &kb.id).is_err());
        let src = store.get_kb_source(&kb.id).unwrap().unwrap();
        assert_eq!(src.status, KbSourceStatus::Error);
        assert!(src.status_note.contains("找不到文件夹"));
        assert_eq!(store.count_source_docs(&kb.id).unwrap(), 1);
    }
}
