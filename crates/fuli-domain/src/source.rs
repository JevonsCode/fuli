//! Third-party knowledge sources: an external folder, repo, or workspace connected as a
//! read-only `KnowledgeBase`. FULI never writes back to a source, and nothing it returns
//! becomes a `KbItem` unless the human saves it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KbSourceKind {
    LocalMarkdown,
    GitRepo,
    Feishu,
    Notion,
}

impl KbSourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalMarkdown => "local_markdown",
            Self::GitRepo => "git_repo",
            Self::Feishu => "feishu",
            Self::Notion => "notion",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "local_markdown" => Some(Self::LocalMarkdown),
            "git_repo" => Some(Self::GitRepo),
            "feishu" => Some(Self::Feishu),
            "notion" => Some(Self::Notion),
            _ => None,
        }
    }

    /// Short label agents put in citations, e.g. `[飞书: 标题](uri)`.
    pub fn cite_label(self) -> &'static str {
        match self {
            Self::LocalMarkdown => "本地笔记",
            Self::GitRepo => "仓库",
            Self::Feishu => "飞书",
            Self::Notion => "Notion",
        }
    }

    /// Local sources are copied into a local index; remote ones are asked on demand.
    pub fn default_mode(self) -> KbSourceMode {
        match self {
            Self::LocalMarkdown | Self::GitRepo => KbSourceMode::Cached,
            Self::Feishu | Self::Notion => KbSourceMode::Federated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KbSourceMode {
    /// Queried live on every search, nothing stored locally.
    Federated,
    /// Indexed into `kb_source_docs` and searched locally; refreshed by cursor.
    Cached,
}

impl KbSourceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Federated => "federated",
            Self::Cached => "cached",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "federated" => Some(Self::Federated),
            "cached" => Some(Self::Cached),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KbSourceStatus {
    Ok,
    Indexing,
    NeedsReauth,
    Error,
}

impl KbSourceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Indexing => "indexing",
            Self::NeedsReauth => "needs_reauth",
            Self::Error => "error",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ok" => Some(Self::Ok),
            "indexing" => Some(Self::Indexing),
            "needs_reauth" => Some(Self::NeedsReauth),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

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
pub struct KbSource {
    pub kb_id: String,
    pub kind: KbSourceKind,
    pub config: serde_json::Value,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub secret_ref: String,
    pub mode: KbSourceMode,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub cursor: String,
    pub status: KbSourceStatus,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub status_note: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_ok_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// What part of a connection one project may see. Empty = everything the connection sees.
/// A single connection can be mounted by several projects with different scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountScope {
    /// Relative path globs for folders and repos (`docs/**`, `adr/*.md`, `Projects/Saturn/**`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_globs: Vec<String>,
    /// Remote container ids: Feishu wiki space / folder token, Notion root page URL or id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}

impl MountScope {
    pub fn is_empty(&self) -> bool {
        self.path_globs.is_empty() && self.roots.is_empty()
    }

    /// Whether a source-relative path (`/`-separated) is inside this scope.
    /// A glob without wildcards is a folder or file prefix (`Projects/Saturn`).
    pub fn allows_path(&self, rel_path: &str) -> bool {
        if self.path_globs.is_empty() {
            return true;
        }
        let path = rel_path.trim_start_matches("./").trim_start_matches('/');
        self.path_globs.iter().any(|g| {
            let g = g.trim().trim_start_matches("./").trim_start_matches('/');
            if g.is_empty() {
                return true;
            }
            if !g.contains('*') && !g.contains('?') {
                let prefix = g.trim_end_matches('/');
                return path == prefix || path.starts_with(&format!("{prefix}/"));
            }
            glob_match(g, path)
        })
    }

    /// Whether a remote document URI is under one of the scope roots.
    pub fn allows_uri(&self, uri: &str) -> bool {
        self.roots.is_empty()
            || self
                .roots
                .iter()
                .any(|r| !r.is_empty() && uri.contains(r.as_str()))
    }
}

/// Minimal glob: `**` spans folders, `*` stays inside one segment, `?` is one char.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = path.chars().collect();
    fn go(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') if p.get(1) == Some(&'*') => {
                let mut rest = &p[2..];
                if rest.first() == Some(&'/') {
                    // `**/x` also matches `x` at the root.
                    if go(&rest[1..], s) {
                        return true;
                    }
                    rest = &p[2..];
                }
                (0..=s.len()).any(|i| go(rest, &s[i..]))
            }
            Some('*') => {
                let rest = &p[1..];
                for i in 0..=s.len() {
                    if go(rest, &s[i..]) {
                        return true;
                    }
                    if i < s.len() && s[i] == '/' {
                        break;
                    }
                }
                false
            }
            Some('?') => !s.is_empty() && s[0] != '/' && go(&p[1..], &s[1..]),
            Some(c) => !s.is_empty() && s[0] == *c && go(&p[1..], &s[1..]),
        }
    }
    go(&p, &s)
}

/// Where an external hit came from, so agents can cite it as `[飞书: 标题](uri)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitSource {
    pub kind: KbSourceKind,
    pub uri: String,
    pub title: String,
    pub fetched_at: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

impl HitSource {
    pub fn citation(&self) -> String {
        format!("[{}: {}]({})", self.kind.cite_label(), self.title, self.uri)
    }
}

/// A source that could not answer this search. The search itself still succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DegradedSource {
    pub kb_id: String,
    pub kb_name: String,
    pub reason: DegradedReason,
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip_and_pick_mode() {
        for k in [
            KbSourceKind::LocalMarkdown,
            KbSourceKind::GitRepo,
            KbSourceKind::Feishu,
            KbSourceKind::Notion,
        ] {
            assert_eq!(KbSourceKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(KbSourceKind::GitRepo.default_mode(), KbSourceMode::Cached);
        assert_eq!(KbSourceKind::Notion.default_mode(), KbSourceMode::Federated);
    }

    #[test]
    fn scope_globs_and_prefixes() {
        assert!(glob_match("docs/**", "docs/a/b.md"));
        assert!(glob_match("**/*.md", "README.md"));
        assert!(glob_match("**/*.md", "a/b/c.md"));
        assert!(!glob_match("docs/*.md", "docs/a/b.md"));
        assert!(glob_match("adr/0??-*.md", "adr/001-x.md"));
        let scope = MountScope {
            path_globs: vec!["Projects/Saturn".into(), "adr/*.md".into()],
            roots: vec![],
        };
        assert!(scope.allows_path("Projects/Saturn/plan.md"));
        assert!(!scope.allows_path("Projects/Saturnus/plan.md"));
        assert!(scope.allows_path("adr/001.md"));
        assert!(!scope.allows_path("notes/x.md"));
        assert!(MountScope::default().allows_path("anything.md"));
        let remote = MountScope {
            path_globs: vec![],
            roots: vec!["wiki/SPACE1".into()],
        };
        assert!(remote.allows_uri("https://x.feishu.cn/wiki/SPACE1/abc"));
        assert!(!remote.allows_uri("https://x.feishu.cn/wiki/OTHER"));
    }

    #[test]
    fn citation_uses_plain_label() {
        let s = HitSource {
            kind: KbSourceKind::Feishu,
            uri: "https://x.feishu.cn/wiki/abc".into(),
            title: "发布流程".into(),
            fetched_at: String::new(),
            stale: false,
        };
        assert_eq!(
            s.citation(),
            "[飞书: 发布流程](https://x.feishu.cn/wiki/abc)"
        );
    }
}
