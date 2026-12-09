//! Connecting a knowledge source: test a connection, save it (its secret goes to the
//! keychain), replace the secret, remove it, and list what is connected.

use std::time::{Duration, Instant};

use fuli_domain::{Source, SourceKind, SourceMode, SourceStatus};
use fuli_store::{ProjectFilter, Store, StoreError};
use serde::{Deserialize, Serialize};

use crate::connector::{ConnectorCtx, ConnectorError, ExternalHit, FederatedQuery, SourceIdentity};
use crate::registry::connector_for;
use crate::scope::SourceScope;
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
    /// A few hits for the sample query so the person sees it works.
    pub samples: Vec<ExternalHit>,
}

/// Checks the settings, then runs one preview search (within about 5 s).
pub fn test_connection(
    kind: SourceKind,
    config: &serde_json::Value,
    secret: Option<&str>,
    sample_query: &str,
) -> Result<ConnectionTest, ConnectorError> {
    let connector = connector_for(kind, None);
    let ctx = ConnectorCtx {
        config: config.clone(),
        secret: secret.map(str::to_string),
        scope: SourceScope::from_config(config),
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

/// A connection being saved.
pub struct NewSource<'a> {
    /// The project it belongs to; `None` lets every project search it.
    pub project_id: Option<&'a str>,
    pub name: &'a str,
    pub kind: SourceKind,
    /// Settings such as the folder path, and optionally `scope`. Never a secret.
    pub config: &'a serde_json::Value,
    pub secret: Option<&'a str>,
}

/// Saves a new connection. A cached source still needs a first sync, which the caller
/// starts.
pub fn add_source(
    store: &Store,
    secrets: &dyn SecretStore,
    new: &NewSource<'_>,
) -> Result<Source, SetupError> {
    let source = store.create_source(new.project_id, new.name, new.kind, new.config)?;
    if let Some(secret) = new.secret.filter(|s| !s.trim().is_empty()) {
        if source.secret_ref.is_empty() {
            // Local sources have no secret; refuse rather than drop it silently.
            store.delete_source(&source.id)?;
            return Err(ConnectorError::Other("本地来源不需要密钥".into()).into());
        }
        if let Err(e) = secrets.set(&source.secret_ref, secret) {
            store.delete_source(&source.id)?;
            return Err(e.into());
        }
    }
    Ok(source)
}

/// Replaces the stored secret after the person authorizes again.
pub fn reauthorize(
    store: &Store,
    secrets: &dyn SecretStore,
    source_id: &str,
    secret: &str,
) -> Result<(), SetupError> {
    let source = require(store, source_id)?;
    if source.secret_ref.is_empty() {
        return Err(ConnectorError::Other("本地来源不需要授权".into()).into());
    }
    secrets.set(&source.secret_ref, secret)?;
    store.set_source_status(source_id, SourceStatus::Ok, "")?;
    Ok(())
}

/// Removes a connection with its local copy and its keychain secret.
pub fn remove_source(
    store: &Store,
    secrets: &dyn SecretStore,
    source_id: &str,
) -> Result<(), SetupError> {
    let source = require(store, source_id)?;
    if !source.secret_ref.is_empty() {
        secrets.delete(&source.secret_ref)?;
    }
    store.delete_source(source_id)?;
    Ok(())
}

fn require(store: &Store, source_id: &str) -> Result<Source, StoreError> {
    store
        .get_source(source_id)?
        .ok_or_else(|| StoreError::NotFound(format!("source {source_id}")))
}

/// One connected source as it is shown. Never includes secrets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub name: String,
    pub kind: SourceKind,
    pub kind_label: String,
    pub mode: SourceMode,
    pub status_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status_note: String,
    pub needs_reauth: bool,
    /// Only for sources copied locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_at: Option<String>,
    #[serde(default, skip_serializing_if = "SourceScope::is_empty")]
    pub scope: SourceScope,
}

/// The sources a filter covers, in the order they were connected.
pub fn list_sources(store: &Store, project: &ProjectFilter) -> Result<Vec<SourceView>, SetupError> {
    let mut out = Vec::new();
    for source in store.list_sources(project)? {
        out.push(SourceView {
            kind_label: source.kind.cite_label().to_string(),
            status_label: source.status.label_zh().to_string(),
            status_note: source.status_note.clone(),
            needs_reauth: source.status == SourceStatus::NeedsReauth,
            doc_count: match source.mode {
                SourceMode::Cached => Some(store.count_source_docs(&source.id)?),
                SourceMode::Federated => None,
            },
            last_ok_at: source.last_ok_at.clone(),
            scope: SourceScope::of(&source),
            id: source.id,
            project_id: source.project_id,
            name: source.name,
            kind: source.kind,
            mode: source.mode,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use serde_json::json;

    #[test]
    fn add_reauthorize_and_remove_keep_secrets_out_of_the_database() {
        let store = Store::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        let saturn = store.create_project("Saturn", "").unwrap();

        let source = add_source(
            &store,
            &secrets,
            &NewSource {
                project_id: Some(&saturn.id),
                name: "飞书 Wiki",
                kind: SourceKind::Feishu,
                config: &json!({ "scope": { "roots": ["SPACE9"] } }),
                secret: Some("made-up-token-123"),
            },
        )
        .unwrap();
        assert_eq!(
            secrets.get(&source.secret_ref).unwrap().as_deref(),
            Some("made-up-token-123")
        );
        let dump: String = store
            .connection()
            .query_row(
                "SELECT group_concat(config_json || secret_ref || status_note) FROM sources",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!dump.contains("made-up-token-123"));

        let views = list_sources(&store, &ProjectFilter::Project(saturn.id.clone())).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].status_label, "正常");
        assert_eq!(views[0].scope.roots, vec!["SPACE9".to_string()]);
        assert_eq!(views[0].doc_count, None, "asked live, nothing copied");
        assert!(
            list_sources(&store, &ProjectFilter::Global)
                .unwrap()
                .is_empty(),
            "a project's source is not a global one"
        );

        store
            .set_source_status(&source.id, SourceStatus::NeedsReauth, "")
            .unwrap();
        assert!(list_sources(&store, &ProjectFilter::Any).unwrap()[0].needs_reauth);
        reauthorize(&store, &secrets, &source.id, "made-up-new-token").unwrap();
        assert!(!list_sources(&store, &ProjectFilter::Any).unwrap()[0].needs_reauth);

        remove_source(&store, &secrets, &source.id).unwrap();
        assert!(secrets.get(&source.secret_ref).unwrap().is_none());
        assert!(
            list_sources(&store, &ProjectFilter::Any)
                .unwrap()
                .is_empty()
        );
        assert!(remove_source(&store, &secrets, &source.id).is_err());
    }

    #[test]
    fn local_source_rejects_secret_and_test_connection_previews() {
        let root = std::env::temp_dir().join(format!("fuli-setup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("发版.md"), "# 发版流程\n先跑单测").unwrap();
        let cfg = json!({ "path": root.to_string_lossy() });

        let test = test_connection(SourceKind::LocalMarkdown, &cfg, None, "发版").unwrap();
        assert_eq!(test.identity.doc_count, Some(1));
        assert_eq!(test.samples[0].title, "发版流程");

        let store = Store::open_in_memory().unwrap();
        let secrets = MemorySecrets::default();
        assert!(
            add_source(
                &store,
                &secrets,
                &NewSource {
                    project_id: None,
                    name: "笔记",
                    kind: SourceKind::LocalMarkdown,
                    config: &cfg,
                    secret: Some("x"),
                },
            )
            .is_err()
        );
        assert!(
            store.list_sources(&ProjectFilter::Any).unwrap().is_empty(),
            "failed add leaves nothing behind"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
