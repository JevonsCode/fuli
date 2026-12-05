//! Text helpers shared by the local connectors (folders and repos): titles, hashing,
//! file URIs, front matter, and a small term scorer for "测试连接" previews.

use std::path::Path;

use fuli_store::tokenize_query_terms;
use sha2::{Digest, Sha256};

/// Largest file a local connector reads (bigger files are skipped, not truncated).
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

pub fn content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// `file://` URI for an absolute path, with the characters that break Markdown links escaped.
pub fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    // Windows hands back resolved paths as `\\?\C:\…` (or `\\?\UNC\server\…`); a link
    // carries the plain form.
    let raw = match (raw.strip_prefix("//?/UNC/"), raw.strip_prefix("//?/")) {
        (Some(share), _) => format!("//{share}"),
        (None, Some(plain)) => plain.to_string(),
        (None, None) => raw,
    };
    let mut out = String::from("file://");
    if !raw.starts_with('/') {
        out.push('/');
    }
    for c in raw.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '%' => out.push_str("%25"),
            _ => out.push(c),
        }
    }
    out
}

pub fn path_from_file_uri(uri: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == b'%'
            && i + 2 < rest.len()
            && let Some(v) = std::str::from_utf8(&rest[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(rest[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&bytes).to_string();
    Some(std::path::PathBuf::from(without_slash_before_drive(
        &decoded,
    )))
}

/// `/C:/notes/a.md` names `C:/notes/a.md`; every other path is left as it is.
fn without_slash_before_drive(path: &str) -> &str {
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        &path[1..]
    } else {
        path
    }
}

/// Split YAML front matter (`---` … `---`) from the body. Returns (front matter, body).
pub fn split_front_matter(text: &str) -> (&str, &str) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(rest) = t
        .strip_prefix("---\n")
        .or_else(|| t.strip_prefix("---\r\n"))
    {
        for end in ["\n---\n", "\n---\r\n", "\n---"] {
            if let Some(idx) = rest.find(end) {
                let fm = &rest[..idx];
                let body = &rest[(idx + end.len()).min(rest.len())..];
                return (fm, body);
            }
        }
    }
    ("", t)
}

fn front_matter_value<'a>(fm: &'a str, key: &str) -> Option<&'a str> {
    fm.lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == key).then(|| v.trim().trim_matches('"').trim_matches('\''))
        })
        .filter(|v| !v.is_empty())
}

/// Title: front matter `title`, else the first `# ` heading, else the file stem.
pub fn derive_title(front_matter: &str, body: &str, path: &Path) -> String {
    if let Some(t) = front_matter_value(front_matter, "title") {
        return t.to_string();
    }
    for line in body.lines().take(40) {
        if let Some(h) = line.trim_start().strip_prefix("# ") {
            let h = h.trim();
            if !h.is_empty() {
                return h.to_string();
            }
        }
    }
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn front_matter_author(front_matter: &str) -> String {
    front_matter_value(front_matter, "author")
        .unwrap_or_default()
        .to_string()
}

/// Score a document for a set of queries: share of query terms present, title-weighted.
/// Only used where no index exists yet (connection test previews).
pub fn term_score(queries: &[String], title: &str, body: &str) -> f64 {
    let title_l = title.to_lowercase();
    let body_l = body.to_lowercase();
    let mut best = 0.0f64;
    for q in queries {
        let terms = tokenize_query_terms(q);
        if terms.is_empty() {
            continue;
        }
        let mut s = 0.0;
        for t in &terms {
            if title_l.contains(t.as_str()) {
                s += 2.0;
            } else if body_l.contains(t.as_str()) {
                s += 1.0;
            }
        }
        best = best.max(s / (2.0 * terms.len() as f64));
    }
    best
}

/// A one-paragraph snippet around the first matching term.
pub fn snippet(body: &str, queries: &[String], max_chars: usize) -> String {
    let lower = body.to_lowercase();
    let pos = queries
        .iter()
        .flat_map(|q| tokenize_query_terms(q))
        .filter_map(|t| lower.find(t.as_str()))
        .min()
        .unwrap_or(0);
    // Back up to a char boundary near the match.
    let mut start = pos.saturating_sub(60);
    while start > 0 && !body.is_char_boundary(start) {
        start -= 1;
    }
    let text: String = body[start..]
        .chars()
        .take(max_chars)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    text
}

pub fn rel_path_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_front_matter_and_uris() {
        let (fm, body) = split_front_matter("---\ntitle: 发版\nauthor: 小王\n---\n# 别的\n正文");
        assert_eq!(derive_title(fm, body, Path::new("x.md")), "发版");
        assert_eq!(front_matter_author(fm), "小王");
        assert_eq!(
            derive_title("", "正文\n# 标题一\n", Path::new("a/b.md")),
            "标题一"
        );
        assert_eq!(
            derive_title("", "无标题", Path::new("a/笔记 1.md")),
            "笔记 1"
        );
        let p = Path::new("/vault/笔记 (1).md");
        let uri = file_uri(p);
        assert_eq!(uri, "file:///vault/笔记%20%281%29.md");
        assert_eq!(path_from_file_uri(&uri).unwrap(), p);
    }

    #[test]
    fn windows_paths_make_plain_links_and_come_back() {
        let uri = file_uri(Path::new(r"\\?\C:\notes\发版 1.md"));
        assert_eq!(uri, "file:///C:/notes/发版%201.md");
        assert_eq!(
            path_from_file_uri(&uri).unwrap(),
            Path::new("C:/notes/发版 1.md")
        );
        assert_eq!(
            file_uri(Path::new(r"\\?\UNC\box\share\a.md")),
            "file:////box/share/a.md"
        );
        assert_eq!(
            path_from_file_uri("file:////box/share/a.md").unwrap(),
            Path::new("//box/share/a.md")
        );
    }

    #[test]
    fn term_score_prefers_title_matches() {
        let q = vec!["发版 流程".to_string()];
        assert!(term_score(&q, "发版流程", "") > term_score(&q, "其他", "发版流程"));
        assert_eq!(term_score(&q, "无关", "无关"), 0.0);
    }
}
