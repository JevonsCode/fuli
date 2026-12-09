//! Outside knowledge the person connected: a folder, a repository, a Feishu or Notion
//! workspace. Read-only: FULI never writes back to a source, and nothing from one becomes
//! knowledge unless the person saves it. A source belongs to one project, or to none (global).

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    pub enum SourceKind {
        LocalMarkdown => "local_markdown",
        GitRepo => "git_repo",
        Feishu => "feishu",
        Notion => "notion",
    }
}

impl SourceKind {
    /// Short label bots put in citations, e.g. `[飞书: 标题](uri)`.
    pub fn cite_label(self) -> &'static str {
        match self {
            Self::LocalMarkdown => "本地笔记",
            Self::GitRepo => "仓库",
            Self::Feishu => "飞书",
            Self::Notion => "Notion",
        }
    }

    /// Local sources are copied into the local index; remote ones are asked on demand.
    pub fn default_mode(self) -> SourceMode {
        match self {
            Self::LocalMarkdown | Self::GitRepo => SourceMode::Cached,
            Self::Feishu | Self::Notion => SourceMode::Federated,
        }
    }

    /// Remote sources need a secret, kept in the OS keychain.
    pub fn needs_secret(self) -> bool {
        matches!(self, Self::Feishu | Self::Notion)
    }
}

text_enum! {
    pub enum SourceMode {
        /// Asked live on every search; nothing stored locally.
        Federated => "federated",
        /// Copied into `source_docs` and searched locally; refreshed by cursor.
        Cached => "cached",
    }
}

text_enum! {
    pub enum SourceStatus {
        Ok => "ok",
        Indexing => "indexing",
        NeedsReauth => "needs_reauth",
        Error => "error",
    }
}

impl SourceStatus {
    /// Plain-language status for the UI.
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Ok => "正常",
            Self::Indexing => "正在读取",
            Self::NeedsReauth => "需要重新授权",
            Self::Error => "暂时连不上",
        }
    }
}

/// One connection. `config` never holds secrets; the secret lives in the OS keychain
/// under `secret_ref`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    /// `None` = global: every project may search it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub name: String,
    pub kind: SourceKind,
    pub config: serde_json::Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_ref: String,
    pub mode: SourceMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
    pub status: SourceStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One document of a cached source, as stored locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDoc {
    pub id: String,
    pub source_id: String,
    pub uri: String,
    pub rel_path: String,
    pub title: String,
    pub body: String,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// When the document last changed at its origin, as the connector reported it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
    pub indexed_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_sources_are_cached_and_remote_ones_are_asked_live() {
        assert_eq!(SourceKind::GitRepo.default_mode(), SourceMode::Cached);
        assert_eq!(SourceKind::LocalMarkdown.default_mode(), SourceMode::Cached);
        assert_eq!(SourceKind::Notion.default_mode(), SourceMode::Federated);
        assert!(SourceKind::Feishu.needs_secret());
        assert!(!SourceKind::GitRepo.needs_secret());
        assert_eq!(
            SourceStatus::parse("needs_reauth"),
            Some(SourceStatus::NeedsReauth)
        );
    }
}
