//! UI actions for connected knowledge sources ("添加知识来源"). Thin wiring over
//! `fuli-connectors`; long work (indexing, browser login) runs on background threads
//! with their own store handle so the IPC lock is not held.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use fuli_connectors::{
    ConnectorFederation, KeyringSecrets, NewSource, SecretStore, add_source, list_sources, oauth,
    reauthorize, remote_endpoint, remove_source, sync_cached_source, test_connection,
};
use fuli_domain::{KbSourceKind, KbSourceMode, MountScope};
use fuli_store::{FuliStore, StoreError, StoreResult};
use serde_json::{Value, json};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const PENDING_PREFIX: &str = "kb_source_pending:";

/// Federation used by `search_knowledge` (secrets from the OS keychain).
pub fn federation() -> ConnectorFederation {
    ConnectorFederation::new(std::sync::Arc::new(KeyringSecrets))
}

fn secrets() -> &'static dyn SecretStore {
    static S: KeyringSecrets = KeyringSecrets;
    &S
}

fn login_status() -> &'static Mutex<HashMap<String, Value>> {
    static M: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn invalid(e: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidInput(e.to_string())
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn req<'a>(p: &'a Value, k: &str) -> StoreResult<&'a str> {
    s(p, k).ok_or_else(|| StoreError::InvalidInput(format!("{k} is required")))
}

fn kind_arg(p: &Value) -> StoreResult<KbSourceKind> {
    KbSourceKind::parse(req(p, "kind")?).ok_or_else(|| invalid("unknown source kind"))
}

fn scope_arg(p: &Value) -> MountScope {
    p.get("scope")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// Secret from the payload: a pasted token, or the nonce of a finished browser login.
fn secret_arg(p: &Value, secrets: &dyn SecretStore) -> StoreResult<Option<String>> {
    if let Some(t) = s(p, "token") {
        return Ok(Some(t.to_string()));
    }
    if let Some(nonce) = s(p, "login_id") {
        return secrets
            .get(&format!("{PENDING_PREFIX}{nonce}"))
            .map_err(invalid);
    }
    Ok(None)
}

/// Returns `None` when `action` is not a knowledge-source action.
pub fn handle(store: &FuliStore, action: &str, payload: &Value) -> Option<StoreResult<Value>> {
    handle_with(store, secrets(), action, payload)
}

pub(crate) fn handle_with(
    store: &FuliStore,
    secrets: &dyn SecretStore,
    action: &str,
    p: &Value,
) -> Option<StoreResult<Value>> {
    let result = match action {
        "kb_sources_list" => list_sources(store, s(p, "agent_id"))
            .map(|v| json!({ "sources": v }))
            .map_err(invalid),
        "kb_source_test" => (|| {
            let kind = kind_arg(p)?;
            let secret = secret_arg(p, secrets)?;
            let config = p.get("config").cloned().unwrap_or_else(|| json!({}));
            let report = test_connection(
                kind,
                &config,
                secret.as_deref(),
                &scope_arg(p),
                s(p, "sample_query").unwrap_or(""),
            )
            .map_err(|e| invalid(e.plain_note()))?;
            Ok(serde_json::to_value(report)?)
        })(),
        "kb_source_add" => (|| {
            let kind = kind_arg(p)?;
            let secret = secret_arg(p, secrets)?;
            let config = p.get("config").cloned().unwrap_or_else(|| json!({}));
            let src = add_source(
                store,
                secrets,
                req(p, "agent_id")?,
                &NewSource {
                    name: req(p, "name")?,
                    kind,
                    config: &config,
                    secret: secret.as_deref(),
                    scope: &scope_arg(p),
                },
            )
            .map_err(invalid)?;
            if let Some(nonce) = s(p, "login_id") {
                let _ = secrets.delete(&format!("{PENDING_PREFIX}{nonce}"));
            }
            let indexing = src.mode == KbSourceMode::Cached;
            if indexing {
                start_sync(store, &src.kb_id);
            }
            Ok(json!({ "source": src, "indexing": indexing }))
        })(),
        "kb_source_attach" => (|| {
            store.mount_source_to_agent(req(p, "agent_id")?, req(p, "kb_id")?, &scope_arg(p))?;
            Ok(json!({ "attached": true }))
        })(),
        "kb_source_detach" => (|| {
            store.unmount_kb_from_agent(req(p, "agent_id")?, req(p, "kb_id")?)?;
            Ok(json!({ "detached": true }))
        })(),
        "kb_source_remove" => (|| {
            remove_source(store, secrets, req(p, "kb_id")?).map_err(invalid)?;
            Ok(json!({ "removed": true }))
        })(),
        "kb_source_sync" => (|| {
            let kb_id = req(p, "kb_id")?;
            start_sync(store, kb_id);
            Ok(json!({ "indexing": true }))
        })(),
        "kb_source_set_token" => (|| {
            reauthorize(store, secrets, req(p, "kb_id")?, req(p, "token")?).map_err(invalid)?;
            Ok(json!({ "saved": true }))
        })(),
        "kb_source_login" => (|| {
            let kind = kind_arg(p)?;
            let endpoint = remote_endpoint(kind).ok_or_else(|| invalid("这个来源不需要登录"))?;
            let nonce = oauth::random_state();
            start_login(
                endpoint,
                nonce.clone(),
                s(p, "kb_id").map(str::to_string),
                store,
            );
            Ok(json!({ "login_id": nonce, "state": "waiting" }))
        })(),
        "kb_source_login_status" => (|| {
            let nonce = req(p, "login_id")?;
            Ok(login_status()
                .lock()
                .ok()
                .and_then(|m| m.get(nonce).cloned())
                .unwrap_or_else(|| json!({ "state": "unknown" })))
        })(),
        _ => return None,
    };
    Some(result)
}

/// Index a cached source in the background. In-memory stores (tests) sync inline.
fn start_sync(store: &FuliStore, kb_id: &str) {
    match store.db_path() {
        Some(path) => {
            let path = path.to_path_buf();
            let kb_id = kb_id.to_string();
            std::thread::spawn(move || {
                if let Ok(bg) = FuliStore::open_path(&path) {
                    let _ = sync_cached_source(&bg, &kb_id);
                }
            });
        }
        None => {
            let _ = sync_cached_source(store, kb_id);
        }
    }
}

/// Browser login on a background thread. The token goes to the keychain only: under the
/// source's own entry when `kb_id` is given (reauthorize), else under a pending entry the
/// setup flow claims with `login_id`.
fn start_login(endpoint: &'static str, nonce: String, kb_id: Option<String>, store: &FuliStore) {
    let set = |nonce: &str, v: Value| {
        if let Ok(mut m) = login_status().lock() {
            m.insert(nonce.to_string(), v);
        }
    };
    set(&nonce, json!({ "state": "waiting" }));
    let db = store.db_path().map(|p| p.to_path_buf());
    std::thread::spawn(move || {
        let http = std::sync::Arc::new(fuli_connectors::http::UreqTransport);
        let outcome = oauth::authorize_interactive(http, endpoint, &open_browser, LOGIN_TIMEOUT)
            .and_then(|tok| {
                let secret = tok.to_secret();
                match (&kb_id, &db) {
                    (Some(kb), Some(db)) => {
                        let bg = FuliStore::open_path(db)
                            .map_err(|e| fuli_connectors::ConnectorError::Other(e.to_string()))?;
                        reauthorize(&bg, secrets(), kb, &secret)
                            .map_err(|e| fuli_connectors::ConnectorError::Other(e.to_string()))
                    }
                    _ => secrets().set(&format!("{PENDING_PREFIX}{nonce}"), &secret),
                }
            });
        let v = match outcome {
            Ok(()) => json!({ "state": "ok" }),
            Err(e) => json!({ "state": "failed", "message": e.plain_note() }),
        };
        set(&nonce, v);
    });
}

fn open_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(url).status().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_connectors::MemorySecrets;

    #[test]
    fn add_local_folder_indexes_lists_and_detaches() {
        let root = std::env::temp_dir().join(format!("fuli-ctx-src-{}", fuli_domain::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.md"), "# 发版流程\n先跑单测").unwrap();
        let store = FuliStore::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();

        let added = handle_with(
            &store,
            &secrets,
            "kb_source_add",
            &json!({
                "agent_id": agent.id, "name": "我的笔记", "kind": "local_markdown",
                "config": { "path": root.to_string_lossy() }, "scope": {}
            }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(added["indexing"], true);
        let kb_id = added["source"]["kb_id"].as_str().unwrap().to_string();

        let list = handle_with(
            &store,
            &secrets,
            "kb_sources_list",
            &json!({ "agent_id": agent.id }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(list["sources"][0]["doc_count"], 1);
        assert_eq!(list["sources"][0]["status_label"], "正常");

        handle_with(
            &store,
            &secrets,
            "kb_source_detach",
            &json!({ "agent_id": agent.id, "kb_id": kb_id }),
        )
        .unwrap()
        .unwrap();
        let list = handle_with(
            &store,
            &secrets,
            "kb_sources_list",
            &json!({ "agent_id": agent.id }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(list["sources"][0]["mounted"], false);
        assert!(handle_with(&store, &secrets, "not_ours", &json!({})).is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn pending_login_secret_is_claimed_by_add_and_never_returned() {
        let store = FuliStore::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
        secrets
            .set(&format!("{PENDING_PREFIX}n1"), "tok-secret")
            .unwrap();
        let added = handle_with(
            &store,
            &secrets,
            "kb_source_add",
            &json!({ "agent_id": agent.id, "name": "飞书", "kind": "feishu", "login_id": "n1" }),
        )
        .unwrap()
        .unwrap();
        assert!(!added.to_string().contains("tok-secret"));
        let account = added["source"]["secret_ref"].as_str().unwrap();
        assert_eq!(secrets.get(account).unwrap().as_deref(), Some("tok-secret"));
        assert!(
            secrets
                .get(&format!("{PENDING_PREFIX}n1"))
                .unwrap()
                .is_none()
        );
        let list = handle_with(&store, &secrets, "kb_sources_list", &json!({}))
            .unwrap()
            .unwrap();
        assert!(!list.to_string().contains("tok-secret"));
    }
}
