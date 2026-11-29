//! Use cases behind "添加知识来源": test a connection, save it (secret to the keychain),
//! attach an existing connection to another project, remove one, and list them.

use std::time::{Duration, Instant};

use fuli_domain::{KbSource, KbSourceKind, KbSourceMode, MountScope};
use fuli_store::{FuliStore, StoreError};
use serde::{Deserialize, Serialize};

use crate::connector::{ConnectorCtx, ConnectorError, ExternalHit, FederatedQuery, SourceIdentity};
use crate::registry::connector_for;
use crate::secrets::SecretStore;

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Connector(#[from] ConnectorError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionTest {
    pub identity: SourceIdentity,
    /// A few hits for the sample query so the human sees it works.
    pub samples: Vec<ExternalHit>,
}

/// "测试连接": validate, then run one preview search (within ~5 s).
pub fn test_connection(
    kind: KbSourceKind,
    config: &serde_json::Value,
    secret: Option<&str>,
    scope: &MountScope,
    sample_query: &str,
) -> Result<ConnectionTest, ConnectorError> {
    let connector = connector_for(kind, None);
    let ctx = ConnectorCtx {
        config: config.clone(),
        secret: secret.map(str::to_string),
        scope: scope.clone(),
    };
    let identity = connector.validate(&ctx)?;
    let samples = if sample_query.trim().is_empty() {
        Vec::new()
    } else {
        connector.search(
            &ctx,
            &FederatedQuery {
                queries: vec![sample_query.trim().to_string()],
                top_k: 3,
                deadline: Instant::now() + Duration::from_secs(5),
            },
        )?
    };
    Ok(ConnectionTest { identity, samples })
}

/// Save a new connection and attach it to `agent_id`. Cached sources still need a sync
/// (the caller starts it in the background).
/// A connection being saved from the setup flow.
pub struct NewSource<'a> {
    pub name: &'a str,
    pub kind: KbSourceKind,
    pub config: &'a serde_json::Value,
    pub secret: Option<&'a str>,
    pub scope: &'a MountScope,
}

pub fn add_source(
    store: &FuliStore,
    secrets: &dyn SecretStore,
    agent_id: &str,
    new: &NewSource<'_>,
) -> Result<KbSource, SetupError> {
    let NewSource {
        name,
        kind,
        config,
        secret,
        scope,
    } = *new;
    let (kb, src) = store.create_kb_source(name, kind, config)?;
    if let Some(s) = secret.filter(|s| !s.trim().is_empty()) {
        if src.secret_ref.is_empty() {
            // Local sources have no secret; refuse rather than drop it silently.
            store.delete_kb_source(&kb.id)?;
            return Err(ConnectorError::Other("本地来源不需要密钥".into()).into());
        }
        if let Err(e) = secrets.set(&src.secret_ref, s) {
            store.delete_kb_source(&kb.id)?;
            return Err(e.into());
        }
    }
    store.mount_source_to_agent(agent_id, &kb.id, scope)?;
    Ok(src)
}

/// Replace the stored secret after "重新授权".
pub fn reauthorize(
    store: &FuliStore,
    secrets: &dyn SecretStore,
    kb_id: &str,
    secret: &str,
) -> Result<(), SetupError> {
    let src = store
        .get_kb_source(kb_id)?
        .ok_or_else(|| StoreError::NotFound(format!("kb_source {kb_id}")))?;
    if src.secret_ref.is_empty() {
        return Err(ConnectorError::Other("本地来源不需要授权".into()).into());
    }
    secrets.set(&src.secret_ref, secret)?;
    store.set_kb_source_status(kb_id, fuli_domain::KbSourceStatus::Ok, "")?;
    Ok(())
}

/// Remove a connection from every project, with its cache and keychain secret.
pub fn remove_source(
    store: &FuliStore,
    secrets: &dyn SecretStore,
    kb_id: &str,
) -> Result<(), SetupError> {
    if let Some(src) = store.get_kb_source(kb_id)?
        && !src.secret_ref.is_empty()
    {
        secrets.delete(&src.secret_ref)?;
    }
    store.delete_kb_source(kb_id)?;
    Ok(())
}

/// One row in the project's "也查这些来源" list. Never includes secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceView {
    pub kb_id: String,
    pub name: String,
    pub kind: KbSourceKind,
    pub kind_label: String,
    pub mode: KbSourceMode,
    pub status_label: String,
    pub status_note: String,
    pub needs_reauth: bool,
    pub doc_count: Option<i64>,
    pub last_ok_at: Option<String>,
    /// Attached to the project being viewed.
    pub mounted: bool,
    pub scope: MountScope,
    pub project_count: usize,
}

/// All connections, with the ones attached to `agent_id` first.
pub fn list_sources(
    store: &FuliStore,
    agent_id: Option<&str>,
) -> Result<Vec<SourceView>, SetupError> {
    let scopes = match agent_id {
        Some(a) => store.mount_scopes_for_agent(a)?,
        None => Default::default(),
    };
    let mut out = Vec::new();
    for src in store.list_kb_sources()? {
        let Some(kb) = store.get_kb(&src.kb_id)? else {
            continue;
        };
        let mounted = scopes.contains_key(&src.kb_id);
        out.push(SourceView {
            name: kb.name,
            kind: src.kind,
            kind_label: src.kind.cite_label().to_string(),
            mode: src.mode,
            status_label: src.status.label_zh().to_string(),
            status_note: src.status_note.clone(),
            needs_reauth: src.status == fuli_domain::KbSourceStatus::NeedsReauth,
            doc_count: match src.mode {
                KbSourceMode::Cached => Some(store.count_source_docs(&src.kb_id)?),
                KbSourceMode::Federated => None,
            },
            last_ok_at: src.last_ok_at.clone(),
            scope: scopes.get(&src.kb_id).cloned().unwrap_or_default(),
            project_count: store.agents_mounting_kb(&src.kb_id)?.len(),
            mounted,
            kb_id: src.kb_id,
        });
    }
    out.sort_by_key(|v| !v.mounted);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use serde_json::json;

    #[test]
    fn add_reuse_reauth_and_remove_keep_secrets_out_of_sqlite() {
        let store = FuliStore::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        let a = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
        let b = store.create_agent("Jupiter", "", "zh-CN", "").unwrap();

        let src = add_source(
            &store,
            &secrets,
            &a.id,
            &NewSource {
                name: "飞书 Wiki",
                kind: KbSourceKind::Feishu,
                config: &json!({}),
                secret: Some("user-token-123"),
                scope: &MountScope::default(),
            },
        )
        .unwrap();
        assert_eq!(
            secrets.get(&src.secret_ref).unwrap().as_deref(),
            Some("user-token-123")
        );
        let dump: String = store
            .connection()
            .query_row(
                "SELECT group_concat(config_json || secret_ref || status_note) FROM kb_sources",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!dump.contains("user-token-123"));

        // Reuse in another project: only the scope step.
        let scope = MountScope {
            path_globs: vec![],
            roots: vec!["SPACE9".into()],
        };
        store
            .mount_source_to_agent(&b.id, &src.kb_id, &scope)
            .unwrap();
        let views = list_sources(&store, Some(&b.id)).unwrap();
        assert_eq!(views[0].project_count, 2);
        assert!(views[0].mounted);
        assert_eq!(views[0].scope, scope);
        assert_eq!(views[0].status_label, "正常");

        store
            .set_kb_source_status(&src.kb_id, fuli_domain::KbSourceStatus::NeedsReauth, "")
            .unwrap();
        assert!(list_sources(&store, None).unwrap()[0].needs_reauth);
        reauthorize(&store, &secrets, &src.kb_id, "new-token").unwrap();
        assert!(!list_sources(&store, None).unwrap()[0].needs_reauth);

        remove_source(&store, &secrets, &src.kb_id).unwrap();
        assert!(secrets.get(&src.secret_ref).unwrap().is_none());
        assert!(list_sources(&store, None).unwrap().is_empty());
    }

    #[test]
    fn local_source_rejects_secret_and_test_connection_previews() {
        let root = std::env::temp_dir().join(format!("fuli-setup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("发版.md"), "# 发版流程\n先跑单测").unwrap();
        let cfg = json!({ "path": root.to_string_lossy() });

        let test = test_connection(
            KbSourceKind::LocalMarkdown,
            &cfg,
            None,
            &MountScope::default(),
            "发版",
        )
        .unwrap();
        assert_eq!(test.identity.doc_count, Some(1));
        assert_eq!(test.samples[0].title, "发版流程");

        let store = FuliStore::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        let a = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
        assert!(
            add_source(
                &store,
                &secrets,
                &a.id,
                &NewSource {
                    name: "笔记",
                    kind: KbSourceKind::LocalMarkdown,
                    config: &cfg,
                    secret: Some("x"),
                    scope: &MountScope::default(),
                },
            )
            .is_err()
        );
        assert!(
            store.list_kb_sources().unwrap().is_empty(),
            "failed add leaves nothing behind"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
