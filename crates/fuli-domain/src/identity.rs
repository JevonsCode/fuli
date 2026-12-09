//! Deterministic identity & text normalization helpers (zero I/O).

/// Normalize a human-typed name (project/agent/KB) into a stable lookup key:
/// trim, collapse whitespace, lowercase. Preserves CJK, punctuation, and symbols.
pub fn normalize_name_key(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Canonicalize a Git remote URL so SSH and HTTPS forms of the same repository
/// always map to the exact same key across macOS and Windows.
///
/// Examples:
/// - `git@github.com:JevonsCode/fuli.git` -> `github.com/jevonscode/fuli`
/// - `https://github.com/JevonsCode/fuli.git/` -> `github.com/jevonscode/fuli`
/// - `ssh://git@github.com:22/JevonsCode/fuli` -> `github.com/jevonscode/fuli`
pub fn canonicalize_git_remote(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let without_scheme = if let Some(rest) = trimmed.strip_prefix("https://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("ssh://") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("git://") {
        rest
    } else {
        trimmed
    };

    // Strip optional user@ prefix (e.g. git@ or token@)
    let without_user = match without_scheme.find('@') {
        Some(at_idx) => {
            let slash_idx = without_scheme.find('/').unwrap_or(usize::MAX);
            if at_idx < slash_idx {
                &without_scheme[at_idx + 1..]
            } else {
                without_scheme
            }
        }
        None => without_scheme,
    };

    // Handle SCP-style `host:owner/repo` vs `host:port/owner/repo` vs `host/owner/repo`
    let normalized = if let Some(colon_idx) = without_user.find(':') {
        let before = &without_user[..colon_idx];
        let after = &without_user[colon_idx + 1..];
        if !before.contains('/') {
            // Check if `after` begins with digits followed by '/' (an explicit port)
            if let Some(slash_idx) = after.find('/') {
                let maybe_port = &after[..slash_idx];
                if !maybe_port.is_empty() && maybe_port.chars().all(|c| c.is_ascii_digit()) {
                    format!("{before}/{}", &after[slash_idx + 1..])
                } else {
                    format!("{before}/{after}")
                }
            } else {
                format!("{before}/{after}")
            }
        } else {
            without_user.to_string()
        }
    } else {
        without_user.to_string()
    };

    let cleaned = normalized
        .trim_matches('/')
        .trim_end_matches(".git")
        .trim_matches('/')
        .to_lowercase();

    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Canonicalize a local directory path for deterministic comparisons on Windows & Unix.
pub fn normalize_dir_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        // Keep `C:/` root intact
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    // Windows does not tell `T:/Work` from `t:/work`, so a path with a drive letter is
    // folded to lowercase whole. Other paths keep their case.
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        return s.to_lowercase();
    }
    s
}

/// A Windows folder written as a URI path (`/t:/work/shop`, how some clients name their
/// workspace) without the leading slash; anything else as it is.
pub fn dir_of_uri_path(path: &str) -> &str {
    let bytes = path.as_bytes();
    let drive_follows = bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && matches!(bytes.get(3), None | Some(b'/'));
    if drive_follows { &path[1..] } else { path }
}

/// The folder a `file://` URI names (`file:///t%3A/work/shop` is `t:/work/shop`,
/// `file:///home/mira/shop` is `/home/mira/shop`). `None` for any other kind of URI.
pub fn dir_of_file_uri(uri: &str) -> Option<String> {
    let rest = uri.trim().strip_prefix("file://")?;
    // What stands before the path is a host; only the local machine is a folder here.
    let path = match rest.find('/') {
        Some(0) => rest,
        Some(at) if rest[..at].eq_ignore_ascii_case("localhost") => &rest[at..],
        _ => return None,
    };
    let decoded = percent_decoded(path);
    let dir = dir_of_uri_path(&decoded);
    (!dir.is_empty()).then(|| dir.to_string())
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extract the final path segment (directory name) cleanly across `/` and `\`.
pub fn path_basename(raw: &str) -> Option<String> {
    // Not from the folded path: a folder's name is shown to the person as they wrote it.
    let cleaned = raw.trim().replace('\\', "/");
    let last = cleaned.rsplit('/').find(|seg| !seg.is_empty())?;
    if last.ends_with(':') {
        return None;
    }
    Some(last.to_string())
}

/// Deterministic zero-model detector for explicit user "remember / repeat" signals
/// so FULI knows when a user directly stated a rule/fact or reminded the AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RememberSignal {
    None,
    ExplicitRemember,
    RepeatReminder,
}

pub fn detect_remember_signal(user_text: &str) -> RememberSignal {
    let lower = user_text.to_lowercase();
    let repeat_phrases = [
        "上次就说过",
        "不是讲过了吗",
        "我已经说过",
        "怎么又忘了",
        "之前说过",
        "i already told you",
        "we already agreed",
        "told you before",
    ];
    if repeat_phrases.iter().any(|p| lower.contains(p)) {
        return RememberSignal::RepeatReminder;
    }

    let explicit_phrases = [
        "记住",
        "以后都",
        "永远不要",
        "以后不要",
        "定成规矩",
        "记下来",
        "remember this",
        "from now on",
        "always remember",
        "never do this again",
    ];
    if explicit_phrases.iter().any(|p| lower.contains(p)) {
        return RememberSignal::ExplicitRemember;
    }

    RememberSignal::None
}

/// Generate a time-ordered UUIDv7 string for stable cross-export entity IDs.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Current UTC timestamp in RFC3339 format.
pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// RFC 3339 timestamp `hours` before now, in the same format as [`now_rfc3339`].
pub fn rfc3339_hours_ago(hours: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::hours(hours))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_ssh_https_and_port_git_remotes_identically() {
        let expected = Some("github.com/jevonscode/fuli".to_string());
        assert_eq!(
            canonicalize_git_remote("git@github.com:JevonsCode/fuli.git"),
            expected
        );
        assert_eq!(
            canonicalize_git_remote("https://github.com/JevonsCode/fuli.git/"),
            expected
        );
        assert_eq!(
            canonicalize_git_remote("ssh://git@github.com:22/JevonsCode/fuli"),
            expected
        );
        assert_eq!(
            canonicalize_git_remote("https://token@github.com/JevonsCode/fuli"),
            expected
        );
    }

    #[test]
    fn normalizes_windows_and_unix_paths() {
        assert_eq!(
            normalize_dir_path(r"T:\workspace\fuli\"),
            "t:/workspace/fuli"
        );
        assert_eq!(
            normalize_dir_path("/Users/jevons/fuli/"),
            "/Users/jevons/fuli"
        );
        assert_eq!(
            normalize_dir_path(r"T:\Workspace\FULI"),
            normalize_dir_path("t:/workspace/fuli/")
        );
        assert_eq!(
            path_basename(r"T:\workspace\Fuli\").as_deref(),
            Some("Fuli")
        );
        assert_eq!(path_basename("T:/"), None);
    }

    #[test]
    fn folders_written_as_uris_are_read_back_as_folders() {
        assert_eq!(dir_of_uri_path("/t:/fb/next-dev"), "t:/fb/next-dev");
        assert_eq!(dir_of_uri_path("/C:"), "C:");
        // Not a drive: an ordinary Unix path, a Windows path, a folder named like a drive.
        assert_eq!(dir_of_uri_path("/home/mira/shop"), "/home/mira/shop");
        assert_eq!(dir_of_uri_path("T:/work"), "T:/work");
        assert_eq!(dir_of_uri_path("/t:x/work"), "/t:x/work");
        assert_eq!(dir_of_uri_path(""), "");

        assert_eq!(
            dir_of_file_uri("file:///t%3A/fb/next-dev").as_deref(),
            Some("t:/fb/next-dev")
        );
        assert_eq!(
            dir_of_file_uri("file:///C:/Users/mira/My%20Shop").as_deref(),
            Some("C:/Users/mira/My Shop")
        );
        assert_eq!(
            dir_of_file_uri("file:///home/mira/%E5%BA%97").as_deref(),
            Some("/home/mira/店")
        );
        assert_eq!(
            dir_of_file_uri("file://localhost/home/mira").as_deref(),
            Some("/home/mira")
        );
        assert_eq!(dir_of_file_uri("file://server/share"), None);
        assert_eq!(dir_of_file_uri("https://example.test/x"), None);
        assert_eq!(
            dir_of_file_uri("file:///100%zz").as_deref(),
            Some("/100%zz")
        );
    }

    #[test]
    fn detects_explicit_remember_and_repeat_signals() {
        assert_eq!(
            detect_remember_signal("以后都不加装饰阴影"),
            RememberSignal::ExplicitRemember
        );
        assert_eq!(
            detect_remember_signal("我上次就说过别推 main 分支"),
            RememberSignal::RepeatReminder
        );
        assert_eq!(
            detect_remember_signal("帮我看看这个函数哪里错了"),
            RememberSignal::None
        );
    }
}
