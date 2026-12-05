//! The port every knowledge source implements, and the values it trades in.
//!
//! The codebase is synchronous: connectors block, and [`crate::federation`] runs them on
//! worker threads with a per-source deadline.

use std::time::{Duration, Instant};

use fuli_domain::SourceKind;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::scope::SourceScope;

/// Why a source could not answer one search. The search itself still succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DegradedReason {
    NeedsReauth,
    RateLimited,
    Offline,
    Timeout,
    Unsupported,
    Failed,
}

impl DegradedReason {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::NeedsReauth => "需要重新授权",
            Self::RateLimited => "请求太频繁，稍后再查",
            Self::Offline => "连不上网络",
            Self::Timeout => "响应太慢，这次先跳过",
            Self::Unsupported => "这个来源不支持检索",
            Self::Failed => "暂时出错",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConnectorError {
    /// Credentials missing, expired or revoked: the source needs reauthorizing.
    #[error("authorization required: {0}")]
    Auth(String),
    #[error("rate limited, retry after {retry_after:?}")]
    RateLimited { retry_after: Option<Duration> },
    #[error("source unreachable: {0}")]
    Offline(String),
    #[error("source did not answer in time")]
    Timeout,
    #[error("not supported by this source: {0}")]
    Unsupported(String),
    #[error("{0}")]
    Other(String),
}

impl ConnectorError {
    pub fn degraded_reason(&self) -> DegradedReason {
        match self {
            Self::Auth(_) => DegradedReason::NeedsReauth,
            Self::RateLimited { .. } => DegradedReason::RateLimited,
            Self::Offline(_) => DegradedReason::Offline,
            Self::Timeout => DegradedReason::Timeout,
            Self::Unsupported(_) => DegradedReason::Unsupported,
            Self::Other(_) => DegradedReason::Failed,
        }
    }

    /// Short plain-language note for the UI (never includes secrets or raw payloads).
    pub fn plain_note(&self) -> String {
        match self {
            Self::Other(msg) | Self::Offline(msg) | Self::Unsupported(msg) => {
                format!(
                    "{}：{}",
                    self.degraded_reason().label_zh(),
                    truncate(msg, 120)
                )
            }
            _ => self.degraded_reason().label_zh().to_string(),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub type ConnectorResult<T> = Result<T, ConnectorError>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub search: bool,
    pub fetch: bool,
    /// Can list changes since a cursor, so the source can run in cached mode.
    pub list_changes: bool,
}

/// What `validate` found: shown in the setup flow so the human sees they picked the
/// right thing ("Obsidian 库 · 312 篇笔记").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIdentity {
    pub display_name: String,
    pub detail: String,
    #[serde(default)]
    pub doc_count: Option<usize>,
}

/// Everything a connector needs for one call. `secret` comes from the OS keychain and
/// must never be logged or returned.
#[derive(Clone, Default)]
pub struct ConnectorCtx {
    pub config: serde_json::Value,
    pub secret: Option<String>,
    pub scope: SourceScope,
}

impl std::fmt::Debug for ConnectorCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectorCtx")
            .field("config", &self.config)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("scope", &self.scope)
            .finish()
    }
}

impl ConnectorCtx {
    pub fn config_str(&self, key: &str) -> Option<&str> {
        self.config
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct FederatedQuery {
    pub queries: Vec<String>,
    pub top_k: usize,
    pub deadline: Instant,
}

impl FederatedQuery {
    pub fn remaining(&self) -> ConnectorResult<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(ConnectorError::Timeout)
        } else {
            Ok(left)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalHit {
    pub uri: String,
    pub title: String,
    pub snippet: String,
    /// Normalized to 0..=1 within this source.
    pub score: f64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalDoc {
    pub uri: String,
    /// Path inside the source (`/`-separated), used for scope matching.
    pub rel_path: String,
    pub title: String,
    pub body: String,
    pub content_hash: String,
    /// Resolved outgoing links (URIs), e.g. Obsidian `[[wikilinks]]`.
    pub links: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub author: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChangePage {
    pub upserts: Vec<ExternalDoc>,
    pub deletes: Vec<String>,
    /// The page describes the whole source: anything cached but not listed is gone.
    pub full: bool,
    pub next_cursor: String,
    pub has_more: bool,
}

pub trait KnowledgeConnector: Send {
    fn kind(&self) -> SourceKind;
    fn capabilities(&self) -> Capabilities;
    /// Check config + secret and describe what was found. Used by "测试连接".
    fn validate(&self, ctx: &ConnectorCtx) -> ConnectorResult<SourceIdentity>;
    fn search(&self, ctx: &ConnectorCtx, q: &FederatedQuery) -> ConnectorResult<Vec<ExternalHit>>;
    fn fetch(&self, ctx: &ConnectorCtx, uri: &str) -> ConnectorResult<ExternalDoc>;
    /// Only for cached sources.
    fn list_changes(&self, _ctx: &ConnectorCtx, _cursor: &str) -> ConnectorResult<ChangePage> {
        Err(ConnectorError::Unsupported("list_changes".into()))
    }
}

/// Turn rank positions into 0..=1 scores for engines that do not return one.
pub fn rank_score(rank: usize) -> f64 {
    1.0 / (1.0 + 0.15 * rank as f64)
}
