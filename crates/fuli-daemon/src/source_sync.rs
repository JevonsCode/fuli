//! Keeping the local copies of outside sources (folders, repositories) fresh: once right
//! after a source is connected or the person asks, and again every so often.

use std::path::Path;

use chrono::{DateTime, Duration, Utc};

use fuli_connectors::sync_cached_source;
use fuli_domain::{Source, SourceMode, SourceStatus};
use fuli_store::{ProjectFilter, Store, StoreResult};

use crate::app::App;
use crate::settings;

/// Reads one source again. With a database on disk this runs on its own thread with its
/// own connection, so the call that asked returns at once; a database in memory (tests)
/// is read inline.
pub fn start(app: &App, store: &Store, source_id: &str) {
    match app.db_path() {
        Some(path) => {
            let path = path.to_path_buf();
            let id = source_id.to_string();
            let started = std::thread::Builder::new()
                .name("fuli-source-sync".into())
                .spawn(move || sync_on_own_connection(&path, &id));
            if started.is_err() {
                let _ = store.set_source_status(source_id, SourceStatus::Error, "没能开始读取");
            }
        }
        None => {
            let _ = sync_cached_source(store, source_id);
        }
    }
}

fn sync_on_own_connection(db_path: &Path, source_id: &str) {
    if let Ok(store) = Store::open_path(db_path) {
        // How it went is written on the source itself.
        let _ = sync_cached_source(&store, source_id);
    }
}

/// Reads again every copied source that was last looked at longer ago than the person
/// set. Called from the background thread, on its connection. Returns how many it read.
pub fn refresh_due(store: &Store) -> StoreResult<usize> {
    let minutes = settings::number(store, settings::SOURCES_REFRESH_MINUTES, 30i64)?;
    if minutes <= 0 {
        return Ok(0);
    }
    let before = Utc::now() - Duration::minutes(minutes);
    let mut read = 0;
    for source in store.list_sources(&ProjectFilter::Any)? {
        if is_due(&source, before) {
            let _ = sync_cached_source(store, &source.id);
            read += 1;
        }
    }
    Ok(read)
}

/// A copied source nobody is reading right now, last touched before `before`.
fn is_due(source: &Source, before: DateTime<Utc>) -> bool {
    source.mode == SourceMode::Cached
        && source.status != SourceStatus::Indexing
        && DateTime::parse_from_rfc3339(&source.updated_at)
            .map(|at| at.with_timezone(&Utc) < before)
            .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::SourceKind;
    use serde_json::json;

    #[test]
    fn only_old_copied_sources_are_read_again() {
        let root = std::env::temp_dir().join(format!("fuli-refresh-{}", fuli_domain::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("端口.md"), "# 端口\n预发布 8443").unwrap();
        let store = Store::open_in_memory().unwrap();
        let folder = store
            .create_source(
                None,
                "笔记",
                SourceKind::LocalMarkdown,
                &json!({ "path": root.to_string_lossy() }),
            )
            .unwrap();
        store
            .create_source(None, "团队 Wiki", SourceKind::Feishu, &json!({}))
            .unwrap();

        // Just connected: not old enough yet.
        assert_eq!(refresh_due(&store).unwrap(), 0);
        assert_eq!(store.count_source_docs(&folder.id).unwrap(), 0);

        let long_ago = Utc::now() + Duration::minutes(1);
        let listed = store.list_sources(&ProjectFilter::Any).unwrap();
        let due: Vec<&str> = listed
            .iter()
            .filter(|s| is_due(s, long_ago))
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(
            due,
            vec!["笔记"],
            "a source asked live has no copy to refresh"
        );

        store
            .set_setting(settings::SOURCES_REFRESH_MINUTES, "0")
            .unwrap();
        assert_eq!(refresh_due(&store).unwrap(), 0, "0 switches refreshing off");
        std::fs::remove_dir_all(&root).ok();
    }
}
