//! Resource intake: turn whatever the user drops or pastes (folders, files, links) into
//! ready-made entries, so nobody has to type a title or a description first.
//!
//! Links are recognised locally (GitHub and any GitLab host, including company ones).
//! Fetching a page title is optional, runs in the background with a short timeout,
//! and never blocks: if it fails, the locally derived label stays.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Platform {
    GitHub,
    GitLab,
    Web,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    Repo,
    PullRequest(u64),
    MergeRequest(u64),
    Issue(u64),
    /// A file inside a repository, optionally with a line number.
    File {
        path: String,
        line: Option<u32>,
    },
    Page,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkInfo {
    pub url: String,
    pub host: String,
    pub platform: Platform,
    /// `owner/repo` (GitLab may have nested groups: `group/sub/repo`).
    pub repo: Option<String>,
    pub kind: LinkKind,
}

impl LinkInfo {
    /// Short label shown on the entry card before (or instead of) a fetched title.
    pub fn label(&self) -> String {
        let repo = self.repo.clone().unwrap_or_else(|| self.host.clone());
        match &self.kind {
            LinkKind::Repo => repo,
            LinkKind::PullRequest(n) => format!("{repo} · PR #{n}"),
            LinkKind::MergeRequest(n) => format!("{repo} · MR !{n}"),
            LinkKind::Issue(n) => format!("{repo} · #{n}"),
            LinkKind::File { path, line } => {
                let name = path.rsplit('/').next().unwrap_or(path);
                match line {
                    Some(l) => format!("{repo} · {name}:{l}"),
                    None => format!("{repo} · {name}"),
                }
            }
            LinkKind::Page => self.url.clone(),
        }
    }

    /// Icon name (Lucide) matching the kind, so the card reads without words.
    pub fn icon(&self) -> &'static str {
        match self.kind {
            LinkKind::Repo => "folder-git-2",
            LinkKind::PullRequest(_) | LinkKind::MergeRequest(_) => "git-pull-request",
            LinkKind::Issue(_) => "circle-dot",
            LinkKind::File { .. } => "file-code",
            LinkKind::Page => "link",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intake {
    /// A folder: bind it as the project directory.
    Folder(PathBuf),
    /// A file: keep a reference to its path (contents are not copied).
    File(PathBuf),
    Link(LinkInfo),
}

impl Intake {
    pub fn label(&self) -> String {
        match self {
            Intake::Folder(p) | Intake::File(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            Intake::Link(l) => l.label(),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Intake::Folder(_) => "folder",
            Intake::File(_) => "file",
            Intake::Link(l) => l.icon(),
        }
    }
}

/// Classify dropped paths.
pub fn from_paths<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<Intake> {
    paths
        .into_iter()
        .map(|p| {
            if p.is_dir() {
                Intake::Folder(p.to_path_buf())
            } else {
                Intake::File(p.to_path_buf())
            }
        })
        .collect()
}

/// Pull every http(s) link out of pasted text (one paste may hold several), in order,
/// without duplicates.
pub fn from_text(text: &str) -> Vec<Intake> {
    let mut seen = Vec::<String>::new();
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest
        .find("http://")
        .into_iter()
        .chain(rest.find("https://"))
        .min()
    {
        let tail = &rest[start..];
        // A URL ends at the first whitespace, quote, angle bracket or non-ASCII char
        // (Chinese punctuation like `）` or `，` often touches the link directly).
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || !c.is_ascii() || matches!(c, '<' | '>' | '"' | '\'')
            })
            .unwrap_or(tail.len());
        let word = tail[..end].trim_end_matches([')', ']', ',', '.', ';']);
        if let Some(info) = parse_link(word)
            && !seen.contains(&info.url)
        {
            seen.push(info.url.clone());
            out.push(Intake::Link(info));
        }
        rest = &tail[end.max(1)..];
    }
    out
}

/// Recognise one URL. Returns `None` for anything that is not an http(s) link.
pub fn parse_link(raw: &str) -> Option<LinkInfo> {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let (host_port, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host_port.is_empty() || host_port.contains('@') {
        return None;
    }
    let host = host_port.split(':').next()?.to_ascii_lowercase();
    if !host.contains('.') && host != "localhost" {
        return None;
    }
    // Drop query string; keep the fragment for `#L42` line anchors.
    let (path, fragment) = path.split_once('#').unwrap_or((path, ""));
    let path = path.split('?').next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let url = raw.split_whitespace().next()?.to_string();
    let line = fragment
        .strip_prefix('L')
        .and_then(|l| l.split('-').next())
        .and_then(|l| l.parse().ok());

    let platform = if host == "github.com" || host == "www.github.com" {
        Platform::GitHub
    } else if host.starts_with("gitlab.") || host.contains(".gitlab.") || segs.contains(&"-") {
        Platform::GitLab
    } else {
        Platform::Web
    };

    let num = |s: Option<&&str>| s.and_then(|s| s.parse::<u64>().ok());
    let (repo, kind) = match platform {
        Platform::GitHub if segs.len() >= 2 => {
            let repo = format!("{}/{}", segs[0], segs[1]);
            let kind = match (segs.get(2).copied(), num(segs.get(3))) {
                (Some("pull"), Some(n)) => LinkKind::PullRequest(n),
                (Some("issues"), Some(n)) => LinkKind::Issue(n),
                (Some("blob"), _) if segs.len() > 4 => LinkKind::File {
                    path: segs[4..].join("/"),
                    line,
                },
                (None, _) => LinkKind::Repo,
                _ => LinkKind::Page,
            };
            (Some(repo), kind)
        }
        Platform::GitLab => {
            // GitLab puts `/-/` between the (possibly nested) project path and the route.
            match segs.iter().position(|s| *s == "-") {
                Some(dash) if dash >= 2 => {
                    let repo = segs[..dash].join("/");
                    let kind = match (segs.get(dash + 1).copied(), num(segs.get(dash + 2))) {
                        (Some("merge_requests"), Some(n)) => LinkKind::MergeRequest(n),
                        (Some("issues"), Some(n)) => LinkKind::Issue(n),
                        (Some("blob"), _) if segs.len() > dash + 3 => LinkKind::File {
                            path: segs[dash + 3..].join("/"),
                            line,
                        },
                        _ => LinkKind::Page,
                    };
                    (Some(repo), kind)
                }
                None if segs.len() >= 2 => (Some(segs.join("/")), LinkKind::Repo),
                _ => (None, LinkKind::Page),
            }
        }
        _ => (None, LinkKind::Page),
    };

    Some(LinkInfo {
        url,
        host,
        platform,
        repo,
        kind,
    })
}

/// Fetch a page's title with one short HTTP request. Uses the system `curl` (shipped
/// with macOS and Windows 10+) so the app needs no HTTP stack and never opens a browser.
/// Any failure — no network, timeout, login wall, no title — returns `None`.
/// Call it off the UI thread.
pub fn fetch_title(url: &str, timeout: Duration) -> Option<String> {
    let info = parse_link(url)?;
    let secs = timeout.as_secs().max(1).to_string();
    let mut child = Command::new("curl")
        .args([
            "-sSL",
            "--proto",
            "=http,https",
            "--max-time",
            &secs,
            "--max-filesize",
            "1048576",
        ])
        .args(["-A", "FULI-link-preview", "--"])
        .arg(&info.url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut buf = Vec::new();
    child
        .stdout
        .take()?
        .take(512 * 1024)
        .read_to_end(&mut buf)
        .ok()?;
    let _ = child.kill();
    let _ = child.wait();
    extract_title(&String::from_utf8_lossy(&buf))
}

/// Prefer `og:title`, then `<title>`. Unescapes the common entities and squashes
/// whitespace. GitHub's "… · Pull Request #12 · owner/repo · GitHub" style suffixes
/// are kept: they are informative and the card already shows the repo separately.
pub fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let og = lower.find("property=\"og:title\"").and_then(|i| {
        let tag_start = lower[..i].rfind('<')?;
        let tag_end = i + lower[i..].find('>')?;
        let tag = &html[tag_start..tag_end];
        let c = tag.find("content=\"")? + 9;
        let end = c + tag[c..].find('"')?;
        Some(tag[c..end].to_string())
    });
    let title = og.or_else(|| {
        let s = lower.find("<title")?;
        let s = s + lower[s..].find('>')? + 1;
        let e = s + lower[s..].find("</title>")?;
        Some(html[s..e].to_string())
    })?;
    let title = unescape(&title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!title.is_empty()).then(|| title.chars().take(200).collect())
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(u: &str) -> LinkInfo {
        parse_link(u).expect(u)
    }

    #[test]
    fn github_kinds() {
        let pr = link("https://github.com/JevonsCode/fuli/pull/12");
        assert_eq!(pr.platform, Platform::GitHub);
        assert_eq!(pr.kind, LinkKind::PullRequest(12));
        assert_eq!(pr.label(), "JevonsCode/fuli · PR #12");
        assert_eq!(
            link("https://github.com/a/b/issues/7").kind,
            LinkKind::Issue(7)
        );
        assert_eq!(link("https://github.com/a/b").kind, LinkKind::Repo);
        assert_eq!(
            link("https://github.com/a/b/blob/main/src/lib.rs#L42-L50").kind,
            LinkKind::File {
                path: "src/lib.rs".into(),
                line: Some(42)
            }
        );
        assert_eq!(
            link("https://github.com/a/b/blob/main/src/lib.rs#L42").label(),
            "a/b · lib.rs:42"
        );
    }

    #[test]
    fn gitlab_on_any_host_with_nested_groups() {
        let mr = link("https://git.corp.example/team/sub/app/-/merge_requests/3?tab=diffs");
        assert_eq!(mr.platform, Platform::GitLab);
        assert_eq!(mr.repo.as_deref(), Some("team/sub/app"));
        assert_eq!(mr.kind, LinkKind::MergeRequest(3));
        assert_eq!(mr.label(), "team/sub/app · MR !3");
        let issue = link("https://gitlab.com/g/p/-/issues/9");
        assert_eq!(issue.kind, LinkKind::Issue(9));
        assert_eq!(link("https://gitlab.com/g/p").kind, LinkKind::Repo);
    }

    #[test]
    fn plain_pages_and_rejects() {
        let p = link("https://www.notion.so/page-123");
        assert_eq!(p.platform, Platform::Web);
        assert_eq!(p.kind, LinkKind::Page);
        assert!(parse_link("ftp://x.y/z").is_none());
        assert!(parse_link("not a link").is_none());
        assert!(parse_link("https://user@evil.com/").is_none());
        assert!(parse_link("https://nodot/").is_none());
    }

    #[test]
    fn paste_with_several_links_and_noise() {
        let got = from_text(
            "看下这个（https://github.com/a/b/pull/1）和 https://gitlab.com/g/p/-/issues/2，\n\
             还有 https://github.com/a/b/pull/1 重复",
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].icon(), "git-pull-request");
        assert_eq!(got[1].icon(), "circle-dot");
    }

    #[test]
    fn dropped_paths() {
        let dir = std::env::temp_dir();
        let got = from_paths([dir.as_path()]);
        assert!(matches!(got[0], Intake::Folder(_)));
        assert_eq!(got[0].icon(), "folder");
        let file = Path::new("/definitely/not/here/设计稿.pdf");
        let got = from_paths([file]);
        assert_eq!(got[0].label(), "设计稿.pdf");
    }

    #[test]
    fn titles() {
        let html = r#"<html><head><meta property="og:title" content="Fix tray &amp; dock icon"/>
            <title>ignored</title></head></html>"#;
        assert_eq!(extract_title(html).as_deref(), Some("Fix tray & dock icon"));
        assert_eq!(
            extract_title("<TITLE>\n  Hello\n  World </TITLE>").as_deref(),
            Some("Hello World")
        );
        assert_eq!(extract_title("<html>no title</html>"), None);
        assert_eq!(extract_title("<title>   </title>"), None);
    }

    #[test]
    fn fetch_never_panics_on_bad_input() {
        assert_eq!(fetch_title("not a url", Duration::from_secs(1)), None);
    }
}
