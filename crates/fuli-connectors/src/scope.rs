//! Which part of a source FULI may read. Kept in the source's own settings under `scope`;
//! empty means everything the source shows.

use fuli_domain::Source;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceScope {
    /// Relative path globs for folders and repos (`docs/**`, `adr/*.md`, `Projects/Saturn/**`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_globs: Vec<String>,
    /// Remote container ids: Feishu wiki space / folder token, Notion root page URL or id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
}

impl SourceScope {
    pub const CONFIG_KEY: &'static str = "scope";

    /// The scope a source's settings carry; anything unreadable counts as "everything".
    pub fn of(source: &Source) -> Self {
        Self::from_config(&source.config)
    }

    pub fn from_config(config: &serde_json::Value) -> Self {
        config
            .get(Self::CONFIG_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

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
                let rest = &p[2..];
                // `**/x` also matches `x` at the root.
                if rest.first() == Some(&'/') && go(&rest[1..], s) {
                    return true;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn globs_and_prefixes_decide_which_paths_are_inside() {
        assert!(glob_match("docs/**", "docs/a/b.md"));
        assert!(glob_match("**/*.md", "README.md"));
        assert!(glob_match("**/*.md", "a/b/c.md"));
        assert!(!glob_match("docs/*.md", "docs/a/b.md"));
        assert!(glob_match("adr/0??-*.md", "adr/001-x.md"));

        let scope = SourceScope {
            path_globs: vec!["Projects/Saturn".into(), "adr/*.md".into()],
            roots: vec![],
        };
        assert!(scope.allows_path("Projects/Saturn/plan.md"));
        assert!(scope.allows_path("./adr/001.md"));
        assert!(!scope.allows_path("Projects/Saturnalia/x.md"));
        assert!(!scope.allows_path("notes/x.md"));
        assert!(SourceScope::default().allows_path("anything/at/all.md"));
    }

    #[test]
    fn roots_limit_remote_documents_and_the_scope_is_read_from_settings() {
        let scope = SourceScope::from_config(&json!({
            "path": "C:/notes",
            "scope": { "roots": ["SPACE9"] }
        }));
        assert_eq!(scope.roots, vec!["SPACE9".to_string()]);
        assert!(scope.allows_uri("https://example.test/wiki/SPACE9/page"));
        assert!(!scope.allows_uri("https://example.test/wiki/OTHER/page"));

        assert!(SourceScope::from_config(&json!({ "scope": "not an object" })).is_empty());
        assert!(SourceScope::from_config(&json!({})).is_empty());
    }
}
