//! Refreshing a source that is copied locally: pull what changed since its cursor into
//! `source_docs`. The caller picks the thread; one page is written in one transaction.

use std::collections::HashSet;

use fuli_domain::{SourceMode, SourceStatus};
use fuli_store::{SourceDocInput, Store, StoreError, StoreResult};
use serde::{Deserialize, Serialize};

use crate::connector::{ChangePage, ConnectorCtx, ConnectorError, ExternalDoc, KnowledgeConnector};
use crate::registry::connector_for;
use crate::scope::SourceScope;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub added_or_updated: usize,
    pub removed: usize,
    pub total: usize,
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

/// Syncs one cached source by id and records how it went on the source itself.
pub fn sync_cached_source(store: &Store, source_id: &str) -> Result<SyncReport, SyncError> {
    let source = store
        .get_source(source_id)?
        .ok_or_else(|| StoreError::NotFound(format!("source {source_id}")))?;
    if source.mode != SourceMode::Cached {
        return Err(ConnectorError::Unsupported("这个来源是实时查询的，不需要同步".into()).into());
    }
    let connector = connector_for(source.kind, None);
    let ctx = ConnectorCtx {
        config: source.config.clone(),
        secret: None,
        scope: SourceScope::of(&source),
    };
    store.set_source_status(source_id, SourceStatus::Indexing, "")?;
    match apply_changes(store, source_id, connector.as_ref(), &ctx, &source.cursor) {
        Ok(report) => {
            store.set_source_status(source_id, SourceStatus::Ok, "")?;
            Ok(report)
        }
        Err(SyncError::Connector(e)) => {
            let status = match e {
                ConnectorError::Auth(_) => SourceStatus::NeedsReauth,
                _ => SourceStatus::Error,
            };
            store.set_source_status(source_id, status, &e.plain_note())?;
            Err(e.into())
        }
        Err(e) => {
            store.set_source_status(source_id, SourceStatus::Error, "本地索引写入失败")?;
            Err(e)
        }
    }
}

pub fn apply_changes(
    store: &Store,
    source_id: &str,
    connector: &dyn KnowledgeConnector,
    ctx: &ConnectorCtx,
    cursor: &str,
) -> Result<SyncReport, SyncError> {
    let mut cursor = cursor.to_string();
    let mut report = SyncReport::default();
    loop {
        let mut page = connector.list_changes(ctx, &cursor)?;
        // Only what the source's scope lets in is ever copied.
        page.upserts.retain(|d| ctx.scope.allows_path(&d.rel_path));
        let (changed, removed) = store.in_transaction(|s| write_page(s, source_id, &page))?;
        report.added_or_updated += changed;
        report.removed += removed;
        cursor = page.next_cursor;
        if !page.has_more {
            break;
        }
    }
    report.total = store.count_source_docs(source_id)?;
    Ok(report)
}

/// Writes one page of changes; returns how many documents were written and removed.
fn write_page(store: &Store, source_id: &str, page: &ChangePage) -> StoreResult<(usize, usize)> {
    let (mut changed, mut removed) = (0, 0);
    if page.full {
        // The page describes the whole source: anything copied but not listed is gone.
        let listed: HashSet<&str> = page.upserts.iter().map(|d| d.uri.as_str()).collect();
        for uri in store.source_doc_hashes(source_id)?.keys() {
            if !listed.contains(uri.as_str()) && store.delete_source_doc(source_id, uri)? {
                removed += 1;
            }
        }
    }
    let existing = store.source_doc_hashes(source_id)?;
    for d in &page.upserts {
        if existing.get(&d.uri) == Some(&d.content_hash) {
            continue;
        }
        store.upsert_source_doc(source_id, &to_input(d))?;
        changed += 1;
    }
    for uri in &page.deletes {
        if store.delete_source_doc(source_id, uri)? {
            removed += 1;
        }
    }
    store.set_source_cursor(source_id, &page.next_cursor)?;
    Ok((changed, removed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{HitKind, RecallScope, SourceKind};
    use fuli_search::{RecallRequest, recall};
    use serde_json::json;
    use std::fs;

    #[test]
    fn folder_source_syncs_incrementally_and_becomes_searchable() {
        let root = std::env::temp_dir().join(format!("fuli-sync-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("发版.md"), "# 发版流程\n先跑单测再推 tag").unwrap();
        fs::write(root.join("端口.md"), "# 端口\n预发布 8443").unwrap();
        fs::create_dir_all(root.join("私人")).unwrap();
        fs::write(root.join("私人/日记.md"), "# 日记\n发版那天的心情").unwrap();

        let store = Store::open_in_memory().unwrap();
        let saturn = store.create_project("Saturn", "").unwrap();
        let jupiter = store.create_project("Jupiter", "").unwrap();
        let source = store
            .create_source(
                Some(&saturn.id),
                "我的笔记",
                SourceKind::LocalMarkdown,
                &json!({
                    "path": root.to_string_lossy(),
                    "scope": { "path_globs": ["*.md"] },
                }),
            )
            .unwrap();

        let r1 = sync_cached_source(&store, &source.id).unwrap();
        assert_eq!(
            (r1.added_or_updated, r1.removed, r1.total),
            (2, 0, 2),
            "the folder outside the scope is never copied"
        );
        let synced = store.get_source(&source.id).unwrap().unwrap();
        assert_eq!(synced.status, SourceStatus::Ok);
        assert!(!synced.cursor.is_empty());

        let look = |project: &str, kinds: Vec<HitKind>| {
            let scope = RecallScope {
                project_id: Some(project.to_string()),
                bot_id: None,
                kinds,
            };
            recall(&store, &RecallRequest::for_bot("发版 单测", scope))
                .unwrap()
                .hits
        };
        let hits = look(&saturn.id, vec![HitKind::SourceDoc]);
        assert_eq!(hits[0].title, "发版流程");
        assert!(
            hits[0].cite.starts_with("file:///") && hits[0].cite.ends_with("/发版.md"),
            "{}",
            hits[0].cite
        );
        assert!(
            look(&saturn.id, vec![]).is_empty(),
            "outside sources are searched only when named"
        );
        assert!(
            look(&jupiter.id, vec![HitKind::SourceDoc]).is_empty(),
            "another project does not see this project's source"
        );

        fs::remove_file(root.join("端口.md")).unwrap();
        let r2 = sync_cached_source(&store, &source.id).unwrap();
        assert_eq!((r2.added_or_updated, r2.removed, r2.total), (0, 1, 1));

        // A folder that disappeared marks the source instead of wiping the copy.
        fs::remove_dir_all(&root).unwrap();
        assert!(sync_cached_source(&store, &source.id).is_err());
        let gone = store.get_source(&source.id).unwrap().unwrap();
        assert_eq!(gone.status, SourceStatus::Error);
        assert!(gone.status_note.contains("找不到文件夹"));
        assert_eq!(store.count_source_docs(&source.id).unwrap(), 1);
    }
}
