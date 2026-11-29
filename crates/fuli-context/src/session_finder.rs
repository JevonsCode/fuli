//! "之前我在哪做的 xxx": find the local AI session where a topic was worked on.
//!
//! The index lives next to the database (`session-finder.json`) and holds only small
//! summaries, never transcripts. It refreshes incrementally before each search.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fuli_session_finder::{
    Client, SessionIndex, default_terminal, detect_find_intent, execute_open, open_plan, search,
};
use fuli_store::{FuliStore, StoreError, StoreResult};
use serde_json::{Value, json};

static INDEX: Mutex<Option<(PathBuf, SessionIndex)>> = Mutex::new(None);

fn index_path(store: &FuliStore) -> Option<PathBuf> {
    store
        .db_path()
        .and_then(|p| p.parent())
        .map(|d| d.join("session-finder.json"))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Run `f` on a freshly refreshed index (loaded from disk on first use).
fn with_index<R>(store: &FuliStore, f: impl FnOnce(&SessionIndex) -> R) -> StoreResult<R> {
    let path = index_path(store).ok_or_else(|| StoreError::InvalidInput("没有数据目录".into()))?;
    let home = home().ok_or_else(|| StoreError::InvalidInput("找不到用户主目录".into()))?;
    let mut guard = INDEX
        .lock()
        .map_err(|_| StoreError::InvalidInput("会话索引被占用".into()))?;
    if guard.as_ref().is_none_or(|(p, _)| p != &path) {
        *guard = Some((path.clone(), SessionIndex::load(&path)));
    }
    let (p, index) = guard.as_mut().expect("index loaded above");
    let stats = index.refresh(&home);
    if stats.reread > 0 || stats.removed > 0 {
        let _ = index.save(Path::new(p));
    }
    Ok(f(index))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn handle(store: &FuliStore, action: &str, payload: &Value) -> Option<StoreResult<Value>> {
    match action {
        // A concierge message: answers only when it asks where something was worked on.
        "find_sessions_for_prompt" => Some((|| {
            let prompt = payload.get("prompt").and_then(Value::as_str).unwrap_or("");
            let Some(topic) = detect_find_intent(prompt) else {
                return Ok(json!({ "find": false }));
            };
            let matches = with_index(store, |idx| search(idx.sessions(), &topic, now_secs(), 5))?;
            Ok(json!({ "find": true, "topic": topic, "matches": matches }))
        })()),
        "find_sessions" => Some((|| {
            let query = payload.get("query").and_then(Value::as_str).unwrap_or("");
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
            let matches = with_index(store, |idx| {
                search(idx.sessions(), query, now_secs(), limit.clamp(1, 20))
            })?;
            Ok(json!({ "matches": matches }))
        })()),
        "open_found_session" => Some((|| {
            let client = payload
                .get("client")
                .and_then(Value::as_str)
                .and_then(Client::parse)
                .ok_or_else(|| StoreError::InvalidInput("不认识这个客户端".into()))?;
            let session_id = payload
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            // The command comes only from the indexed record, never from the request text.
            let plan = with_index(store, |idx| idx.find(client, session_id).map(open_plan))?
                .ok_or_else(|| StoreError::InvalidInput("这个会话已经找不到了".into()))?;
            execute_open(&plan, default_terminal()).map_err(StoreError::InvalidInput)?;
            Ok(json!({ "opened": true }))
        })()),
        _ => None,
    }
}
