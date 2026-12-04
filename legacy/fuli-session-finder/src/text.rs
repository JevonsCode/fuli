//! Small text helpers shared by the source readers: prompt cleanup, term extraction,
//! project labels, and time parsing.

use std::collections::HashSet;

use fuli_store::{is_cjk, tokenize_for_index};

/// Max terms kept per field per session (keeps the index small on thousands of sessions).
pub(crate) const MAX_TERMS: usize = 400;

/// Keep characters, not bytes, so CJK text is never split mid-character.
pub(crate) fn clip(raw: &str, max_chars: usize) -> String {
    let single: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// A user prompt worth showing/matching, or `None` for injected context (system
/// reminders, environment blocks, slash-command wrappers, AGENTS.md dumps).
pub(crate) fn clean_prompt(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    const NOISE: [&str; 9] = [
        "<environment_context",
        "<system",
        "<command-",
        "<local-command",
        "<user_instructions",
        "<permissions",
        "# AGENTS.md",
        "Caveat:",
        "[Request interrupted",
    ];
    if NOISE.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    Some(t)
}

/// Lowercase search terms for a text sample: CJK bigrams plus ASCII identifiers and their
/// parts (via `fuli_store::tokenize_for_index`), minus single CJK characters.
pub(crate) fn terms_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    push_terms(&mut out, text);
    out
}

pub(crate) fn push_terms(out: &mut Vec<String>, text: &str) {
    if text.trim().is_empty() || out.len() >= MAX_TERMS {
        return;
    }
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for tok in tokenize_for_index(text).split(' ') {
        if out.len() >= MAX_TERMS {
            break;
        }
        if tok.is_empty() || is_single_cjk(tok) || seen.contains(tok) {
            continue;
        }
        seen.insert(tok.to_string());
        out.push(tok.to_string());
    }
}

fn is_single_cjk(tok: &str) -> bool {
    let mut chars = tok.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if is_cjk(c))
}

/// Merge `extra` into `base` without duplicates, keeping the cap.
pub(crate) fn union_terms(base: &mut Vec<String>, extra: &[String]) {
    if extra.is_empty() {
        return;
    }
    let mut seen: HashSet<String> = base.iter().cloned().collect();
    for t in extra {
        if base.len() >= MAX_TERMS {
            break;
        }
        if seen.insert(t.clone()) {
            base.push(t.clone());
        }
    }
}

/// Terms for touched files: the path relative to `cwd` (absolute paths elsewhere keep only
/// their last 3 components), so `crates/fuli-ui/src/concierge.rs` yields `concierge`, `fuli_ui`, ...
pub(crate) fn path_terms<'a>(paths: impl IntoIterator<Item = &'a str>, cwd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let cwd = cwd.trim_end_matches('/');
    for p in paths {
        let rel = if !cwd.is_empty() && p.starts_with(cwd) {
            p[cwd.len()..].trim_start_matches('/').to_string()
        } else {
            let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
            parts[parts.len().saturating_sub(3)..].join("/")
        };
        push_terms(&mut out, &rel.replace('/', " "));
    }
    out
}

/// Path components that say nothing about the project.
const GENERIC_DIRS: [&str; 12] = [
    "users",
    "home",
    "documents",
    "desktop",
    "workspace",
    "workspaces",
    "projects",
    "code",
    "src",
    "private",
    "tmp",
    "var",
];

/// Terms for the project directory: its last two meaningful components.
pub(crate) fn project_terms(cwd: &str) -> Vec<String> {
    let parts: Vec<&str> = cwd
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && !s.starts_with('.'))
        .filter(|s| !GENERIC_DIRS.contains(&s.to_ascii_lowercase().as_str()))
        .collect();
    let tail = parts[parts.len().saturating_sub(2)..].join(" ");
    terms_of(&tail)
}

pub(crate) fn project_label(cwd: &str) -> String {
    let cwd = cwd.trim_end_matches(['/', '\\']);
    if cwd.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = cwd.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    // <repo>/.claude/worktrees/<name> and <repo>/.codex/worktrees/<name>
    if parts.len() >= 4 && parts[parts.len() - 2] == "worktrees" {
        let repo = parts[parts.len() - 4];
        return format!("{repo}/{}", parts[parts.len() - 1]);
    }
    parts.last().map(|s| s.to_string()).unwrap_or_default()
}

/// RFC 3339 / ISO 8601 timestamp to unix seconds (0 when unparsable).
pub(crate) fn iso_secs(raw: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(raw.trim())
        .map(|d| d.timestamp().max(0) as u64)
        .unwrap_or(0)
}

/// Accept seconds or milliseconds and return seconds.
pub(crate) fn epoch_secs(raw: i64) -> u64 {
    if raw <= 0 {
        0
    } else if raw > 100_000_000_000 {
        (raw / 1000) as u64
    } else {
        raw as u64
    }
}

/// `file:///Users/me/My%20App` → `/Users/me/My App` (other schemes → `None`).
pub(crate) fn file_uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&rest[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_projects_and_worktrees() {
        assert_eq!(project_label("/Users/me/code/fuli/"), "fuli");
        assert_eq!(
            project_label("/Users/me/fuli/.claude/worktrees/next-finder"),
            "fuli/next-finder"
        );
        assert_eq!(project_label(""), "");
    }

    #[test]
    fn terms_drop_single_cjk_and_keep_identifiers() {
        let t = terms_of("修 GPUI 标题栏 session_finder");
        assert!(t.contains(&"标题".to_string()));
        assert!(t.contains(&"gpui".to_string()));
        assert!(t.contains(&"finder".to_string()));
        assert!(!t.contains(&"修".to_string()));
    }

    #[test]
    fn parses_times_and_uris() {
        assert_eq!(iso_secs("2026-11-28T09:36:36.855Z"), 1795858596);
        assert_eq!(epoch_secs(1795766936848), 1795766936);
        assert_eq!(epoch_secs(1795766936), 1795766936);
        assert_eq!(
            file_uri_to_path("file:///Users/me/My%20App").as_deref(),
            Some("/Users/me/My App")
        );
    }

    #[test]
    fn rejects_injected_context() {
        assert!(clean_prompt("<system-reminder>x</system-reminder>").is_none());
        assert_eq!(clean_prompt("  修一下登录 "), Some("修一下登录"));
    }
}
