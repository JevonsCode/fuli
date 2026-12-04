//! Asking the sources that are queried live (Feishu, Notion): every source in parallel,
//! each on its own thread, and no waiting past the deadline. A late source is reported as
//! "响应太慢" and its thread finishes on its own (its HTTP timeout equals the deadline).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fuli_domain::{Source, SourceKind};
use serde::{Deserialize, Serialize};

use crate::connector::{
    ConnectorCtx, ConnectorError, DegradedReason, ExternalHit, FederatedQuery, KnowledgeConnector,
};
use crate::mcp::SecretSink;
use crate::registry::connector_for;
use crate::scope::SourceScope;
use crate::secrets::SecretStore;

pub const DEFAULT_DEADLINE: Duration = Duration::from_millis(1500);

pub type ConnectorFactory =
    Arc<dyn Fn(SourceKind, Option<SecretSink>) -> Box<dyn KnowledgeConnector> + Send + Sync>;

/// A hit one live source returned. `score` is already normalized to 0..=1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalCandidate {
    pub source_id: String,
    pub uri: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub author: String,
}

/// What one round of asking brought back. A source that failed never fails the search.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FederatedBatch {
    pub hits: Vec<ExternalCandidate>,
    /// Sources that could not answer this time, with the reason.
    pub failed: Vec<(String, DegradedReason)>,
    /// Sources that answered (even with zero hits).
    pub answered: Vec<String>,
}

pub struct ConnectorFederation {
    secrets: Arc<dyn SecretStore>,
    factory: ConnectorFactory,
    deadline: Duration,
}

impl ConnectorFederation {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            secrets,
            factory: Arc::new(connector_for),
            deadline: DEFAULT_DEADLINE,
        }
    }

    pub fn with_factory(mut self, factory: ConnectorFactory) -> Self {
        self.factory = factory;
        self
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// Asks every given source and returns when all answered or the deadline passed.
    pub fn search(&self, sources: &[Source], queries: &[String], top_k: usize) -> FederatedBatch {
        let deadline = Instant::now() + self.deadline;
        let (tx, rx) = mpsc::channel::<Outcome>();
        for source in sources {
            let tx = tx.clone();
            let secrets = self.secrets.clone();
            let factory = self.factory.clone();
            let source = source.clone();
            let q = FederatedQuery {
                queries: queries.to_vec(),
                top_k,
                deadline,
            };
            std::thread::spawn(move || {
                let _ = tx.send((source.id.clone(), ask(&source, secrets, &factory, &q)));
            });
        }
        drop(tx);

        let mut batch = FederatedBatch::default();
        let mut pending: Vec<String> = sources.iter().map(|s| s.id.clone()).collect();
        while !pending.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok((source_id, result)) = rx.recv_timeout(left) else {
                break;
            };
            pending.retain(|p| p != &source_id);
            match result {
                Ok(hits) => {
                    batch.answered.push(source_id.clone());
                    batch
                        .hits
                        .extend(hits.into_iter().map(|h| ExternalCandidate {
                            source_id: source_id.clone(),
                            uri: h.uri,
                            title: h.title,
                            snippet: h.snippet,
                            score: h.score,
                            updated_at: h.updated_at,
                            author: h.author,
                        }));
                }
                Err(e) => batch.failed.push((source_id, e.degraded_reason())),
            }
        }
        for source_id in pending {
            batch.failed.push((source_id, DegradedReason::Timeout));
        }
        batch
    }
}

type Outcome = (String, Result<Vec<ExternalHit>, ConnectorError>);

fn ask(
    source: &Source,
    secrets: Arc<dyn SecretStore>,
    factory: &ConnectorFactory,
    q: &FederatedQuery,
) -> Result<Vec<ExternalHit>, ConnectorError> {
    let account = source.secret_ref.clone();
    let secret = if account.is_empty() {
        None
    } else {
        secrets.get(&account)?
    };
    let sink = (!account.is_empty()).then(|| SecretSink {
        store: secrets,
        account,
    });
    let connector = factory(source.kind, sink);
    let ctx = ConnectorCtx {
        config: source.config.clone(),
        secret,
        scope: SourceScope::of(source),
    };
    connector.search(&ctx, q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::{Capabilities, ConnectorResult, ExternalDoc, SourceIdentity};
    use crate::secrets::MemorySecrets;
    use fuli_domain::{SourceMode, SourceStatus};

    struct Fake {
        delay: Duration,
        fail: Option<ConnectorError>,
        expect_secret: Option<String>,
    }

    impl KnowledgeConnector for Fake {
        fn kind(&self) -> SourceKind {
            SourceKind::Feishu
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn validate(&self, _: &ConnectorCtx) -> ConnectorResult<SourceIdentity> {
            unreachable!()
        }
        fn fetch(&self, _: &ConnectorCtx, _: &str) -> ConnectorResult<ExternalDoc> {
            unreachable!()
        }
        fn search(
            &self,
            ctx: &ConnectorCtx,
            q: &FederatedQuery,
        ) -> ConnectorResult<Vec<ExternalHit>> {
            std::thread::sleep(self.delay);
            if let Some(e) = &self.fail {
                return Err(e.clone());
            }
            assert_eq!(ctx.secret, self.expect_secret);
            Ok(vec![ExternalHit {
                uri: format!("https://x/{}", q.queries[0]),
                title: "t".into(),
                snippet: String::new(),
                score: 1.0,
                updated_at: String::new(),
                author: String::new(),
            }])
        }
    }

    fn source(id: &str, kind: SourceKind) -> Source {
        Source {
            id: id.into(),
            project_id: None,
            name: id.into(),
            kind,
            config: serde_json::json!({}),
            secret_ref: format!("source:{id}"),
            mode: SourceMode::Federated,
            cursor: String::new(),
            status: SourceStatus::Ok,
            status_note: String::new(),
            last_ok_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn parallel_sources_with_deadline_errors_and_keychain_secrets() {
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set("source:ok", "tok-ok").unwrap();
        let factory: ConnectorFactory = Arc::new(|kind, sink| {
            let account = sink.map(|s| s.account).unwrap_or_default();
            Box::new(match (kind, account.as_str()) {
                (_, "source:slow") => Fake {
                    delay: Duration::from_secs(2),
                    fail: None,
                    expect_secret: None,
                },
                (_, "source:auth") => Fake {
                    delay: Duration::ZERO,
                    fail: Some(ConnectorError::Auth(String::new())),
                    expect_secret: None,
                },
                _ => Fake {
                    delay: Duration::from_millis(50),
                    fail: None,
                    expect_secret: Some("tok-ok".into()),
                },
            })
        });
        let fed = ConnectorFederation::new(secrets)
            .with_factory(factory)
            .with_deadline(Duration::from_millis(300));
        let started = Instant::now();
        let batch = fed.search(
            &[
                source("ok", SourceKind::Feishu),
                source("slow", SourceKind::Notion),
                source("auth", SourceKind::Notion),
            ],
            &["发版".into()],
            5,
        );
        assert!(
            started.elapsed() < Duration::from_millis(900),
            "did not wait for the slow one"
        );
        assert_eq!(batch.answered, vec!["ok".to_string()]);
        assert_eq!(batch.hits.len(), 1);
        assert_eq!(batch.hits[0].source_id, "ok");
        let mut failed = batch.failed.clone();
        failed.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            failed,
            vec![
                ("auth".to_string(), DegradedReason::NeedsReauth),
                ("slow".to_string(), DegradedReason::Timeout)
            ]
        );
    }
}
