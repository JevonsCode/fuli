//! [`FederationPort`] implementation: ask every federated source in parallel, each on
//! its own thread, and stop waiting at the deadline. A late source is reported as
//! "响应太慢" and its thread finishes on its own (its HTTP timeout equals the deadline).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fuli_domain::{DegradedReason, KbSourceKind};
use fuli_search::{ExternalCandidate, FederatedBatch, FederatedRequest, FederationPort};

use crate::connector::{ConnectorCtx, ConnectorError, FederatedQuery, KnowledgeConnector};
use crate::mcp::SecretSink;
use crate::registry::connector_for;
use crate::secrets::SecretStore;

pub const DEFAULT_DEADLINE: Duration = Duration::from_millis(1500);

pub type ConnectorFactory =
    Arc<dyn Fn(KbSourceKind, Option<SecretSink>) -> Box<dyn KnowledgeConnector> + Send + Sync>;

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
}

type Outcome = (
    String,
    Result<Vec<crate::connector::ExternalHit>, ConnectorError>,
);

impl FederationPort for ConnectorFederation {
    fn search(
        &self,
        requests: &[FederatedRequest],
        queries: &[String],
        top_k: usize,
    ) -> FederatedBatch {
        let deadline = Instant::now() + self.deadline;
        let (tx, rx) = mpsc::channel::<Outcome>();
        for req in requests {
            let tx = tx.clone();
            let secrets = self.secrets.clone();
            let factory = self.factory.clone();
            let req = req.clone();
            let q = FederatedQuery {
                queries: queries.to_vec(),
                top_k,
                deadline,
            };
            std::thread::spawn(move || {
                let account = req.source.secret_ref.clone();
                let secret = if account.is_empty() {
                    Ok(None)
                } else {
                    secrets.get(&account)
                };
                let result = secret.and_then(|secret| {
                    let sink = (!account.is_empty()).then(|| SecretSink {
                        store: secrets.clone(),
                        account,
                    });
                    let connector = factory(req.source.kind, sink);
                    let ctx = ConnectorCtx {
                        config: req.source.config.clone(),
                        secret,
                        scope: req.scope.clone(),
                    };
                    connector.search(&ctx, &q)
                });
                let _ = tx.send((req.kb_id, result));
            });
        }
        drop(tx);

        let mut batch = FederatedBatch::default();
        let mut pending: Vec<String> = requests.iter().map(|r| r.kb_id.clone()).collect();
        while !pending.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok((kb_id, result)) = rx.recv_timeout(left) else {
                break;
            };
            pending.retain(|p| p != &kb_id);
            match result {
                Ok(hits) => {
                    batch.answered.push(kb_id.clone());
                    batch
                        .hits
                        .extend(hits.into_iter().map(|h| ExternalCandidate {
                            kb_id: kb_id.clone(),
                            uri: h.uri,
                            title: h.title,
                            snippet: h.snippet,
                            score: h.score,
                            updated_at: h.updated_at,
                            author: h.author,
                        }));
                }
                Err(e) => batch.failed.push((kb_id, e.degraded_reason())),
            }
        }
        for kb_id in pending {
            batch.failed.push((kb_id, DegradedReason::Timeout));
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::{
        Capabilities, ConnectorResult, ExternalDoc, ExternalHit, SourceIdentity,
    };
    use crate::secrets::MemorySecrets;
    use fuli_domain::{KbSource, KbSourceMode, KbSourceStatus, MountScope};

    struct Fake {
        delay: Duration,
        fail: Option<ConnectorError>,
        expect_secret: Option<String>,
    }

    impl KnowledgeConnector for Fake {
        fn kind(&self) -> KbSourceKind {
            KbSourceKind::Feishu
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

    fn req(kb_id: &str, kind: KbSourceKind) -> FederatedRequest {
        FederatedRequest {
            kb_id: kb_id.into(),
            kb_name: kb_id.into(),
            source: KbSource {
                kb_id: kb_id.into(),
                kind,
                config: serde_json::json!({}),
                secret_ref: format!("kb_source:{kb_id}"),
                mode: KbSourceMode::Federated,
                cursor: String::new(),
                status: KbSourceStatus::Ok,
                status_note: String::new(),
                last_ok_at: None,
                created_at: String::new(),
                updated_at: String::new(),
            },
            scope: MountScope::default(),
        }
    }

    #[test]
    fn parallel_sources_with_deadline_errors_and_keychain_secrets() {
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set("kb_source:ok", "tok-ok").unwrap();
        let factory: ConnectorFactory = Arc::new(|kind, sink| {
            let account = sink.map(|s| s.account).unwrap_or_default();
            Box::new(match (kind, account.as_str()) {
                (_, "kb_source:slow") => Fake {
                    delay: Duration::from_secs(2),
                    fail: None,
                    expect_secret: None,
                },
                (_, "kb_source:auth") => Fake {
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
                req("ok", KbSourceKind::Feishu),
                req("slow", KbSourceKind::Notion),
                req("auth", KbSourceKind::Notion),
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
        assert_eq!(batch.hits[0].kb_id, "ok");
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
