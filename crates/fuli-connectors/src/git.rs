//! Git repository from a local clone (cached mode).
//!
//! Indexes README / docs / ADRs (or the configured globs) as committed at `HEAD`, read
//! through one `git cat-file --batch` process. The cursor is the indexed commit SHA;
//! a refresh diffs `cursor..HEAD` and falls back to a full listing if history was
//! rewritten. Uses the `git` command line, which every supported platform ships with
//! the developer tools FULI already relies on.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use fuli_domain::{SourceKind, canonicalize_git_remote};

use crate::scope::glob_match;

use crate::connector::{
    Capabilities, ChangePage, ConnectorCtx, ConnectorError, ConnectorResult, ExternalDoc,
    ExternalHit, FederatedQuery, KnowledgeConnector, SourceIdentity,
};
use crate::text::{
    MAX_FILE_BYTES, content_hash, derive_title, file_uri, front_matter_author, snippet,
    split_front_matter, term_score,
};

/// What a repo contributes by default: its prose, not its code.
pub const DEFAULT_GLOBS: [&str; 7] = [
    "**/README*",
    "docs/**",
    "doc/**",
    "**/adr/**",
    "**/*.md",
    "**/*.mdx",
    "**/*.markdown",
];
const TEXT_EXTS: [&str; 6] = ["md", "mdx", "markdown", "txt", "rst", "adoc"];
const MAX_DOCS: usize = 5_000;

#[derive(Debug, Default)]
pub struct GitRepoConnector;

struct Repo {
    root: PathBuf,
    globs: Vec<String>,
    /// `https://host/owner/repo/blob` (or GitLab's `/-/blob`) when origin is a forge.
    web_blob: Option<String>,
}

fn git(root: &Path, args: &[&str]) -> ConnectorResult<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| ConnectorError::Offline(format!("找不到 git：{e}")))?;
    if !out.status.success() {
        return Err(ConnectorError::Other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn repo_of(ctx: &ConnectorCtx) -> ConnectorResult<Repo> {
    let raw = ctx
        .config_str("path")
        .ok_or_else(|| ConnectorError::Other("还没选仓库文件夹".into()))?;
    let p = PathBuf::from(raw);
    if !p.is_dir() {
        return Err(ConnectorError::Offline(format!("找不到文件夹 {raw}")));
    }
    let top = git(&p, &["rev-parse", "--show-toplevel"])
        .map_err(|_| ConnectorError::Other("这个文件夹不是 Git 仓库".into()))?;
    let globs: Vec<String> = ctx
        .config
        .get("globs")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|g| g.as_str().map(str::to_string))
                .filter(|g| !g.trim().is_empty())
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_GLOBS.iter().map(|s| s.to_string()).collect());
    let root = PathBuf::from(top.trim());
    let remote = git(&root, &["remote", "get-url", "origin"]).unwrap_or_default();
    let web_blob = canonicalize_git_remote(&remote).and_then(|canon| {
        if canon.contains("gitlab") {
            Some(format!("https://{canon}/-/blob"))
        } else if canon.starts_with("github.com/") || canon.contains("gitea") {
            Some(format!("https://{canon}/blob"))
        } else {
            None
        }
    });
    Ok(Repo {
        root,
        globs,
        web_blob,
    })
}

impl Repo {
    fn head(&self) -> ConnectorResult<String> {
        Ok(git(&self.root, &["rev-parse", "HEAD"])?.trim().to_string())
    }

    fn wanted(&self, rel: &str) -> bool {
        let ext_ok = rel
            .rsplit_once('.')
            .map(|(_, e)| TEXT_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
            .unwrap_or_else(|| {
                rel.rsplit('/')
                    .next()
                    .is_some_and(|n| n.starts_with("README"))
            });
        ext_ok && self.globs.iter().any(|g| glob_match(g, rel))
    }

    fn list_files(&self, sha: &str) -> ConnectorResult<Vec<String>> {
        let out = git(&self.root, &["ls-tree", "-r", "--name-only", "-z", sha])?;
        Ok(out
            .split('\0')
            .filter(|p| !p.is_empty() && self.wanted(p))
            .take(MAX_DOCS)
            .map(str::to_string)
            .collect())
    }

    /// Web link for citations when the remote is a known forge, else a file URI.
    fn uri_for(&self, sha: &str, rel: &str) -> String {
        match &self.web_blob {
            Some(base) => format!("{base}/{sha}/{rel}"),
            None => file_uri(&self.root.join(rel)),
        }
    }

    /// Read blobs at `sha` with one `git cat-file --batch` process.
    fn read_blobs(&self, sha: &str, rels: &[String]) -> ConnectorResult<Vec<(String, Vec<u8>)>> {
        if rels.is_empty() {
            return Ok(Vec::new());
        }
        let mut child = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| ConnectorError::Offline(e.to_string()))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let requests: Vec<String> = rels.iter().map(|r| format!("{sha}:{r}\n")).collect();
        let writer = std::thread::spawn(move || {
            for r in requests {
                if stdin.write_all(r.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut out = Vec::with_capacity(rels.len());
        for rel in rels {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                break;
            }
            let parts: Vec<&str> = header.split_whitespace().collect();
            if parts.len() < 3 || parts[1] != "blob" {
                continue; // "<obj> missing"
            }
            let size: u64 = parts[2].parse().unwrap_or(0);
            let mut buf = vec![0u8; size as usize];
            reader
                .read_exact(&mut buf)
                .map_err(|e| ConnectorError::Other(e.to_string()))?;
            let mut nl = [0u8; 1];
            let _ = reader.read_exact(&mut nl);
            if size <= MAX_FILE_BYTES && !buf.contains(&0) {
                out.push((rel.clone(), buf));
            }
        }
        let _ = writer.join();
        let _ = child.wait();
        Ok(out)
    }

    fn docs(&self, sha: &str, rels: &[String]) -> ConnectorResult<Vec<ExternalDoc>> {
        Ok(self
            .read_blobs(sha, rels)?
            .into_iter()
            .map(|(rel, bytes)| {
                let text = String::from_utf8_lossy(&bytes);
                let (fm, body) = split_front_matter(&text);
                ExternalDoc {
                    uri: self.uri_for(sha, &rel),
                    title: derive_title(fm, body, Path::new(&rel)),
                    body: body.trim().to_string(),
                    content_hash: content_hash(&bytes),
                    links: Vec::new(),
                    updated_at: String::new(),
                    author: front_matter_author(fm),
                    rel_path: rel,
                }
            })
            .collect())
    }
}

impl KnowledgeConnector for GitRepoConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::GitRepo
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search: true,
            fetch: true,
            list_changes: true,
        }
    }

    fn validate(&self, ctx: &ConnectorCtx) -> ConnectorResult<SourceIdentity> {
        let repo = repo_of(ctx)?;
        let head = repo
            .head()
            .map_err(|_| ConnectorError::Other("仓库还没有提交".into()))?;
        let files = repo.list_files(&head)?;
        let count = files.iter().filter(|f| ctx.scope.allows_path(f)).count();
        let branch = git(&repo.root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        Ok(SourceIdentity {
            display_name: repo
                .root
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            detail: format!("{} 分支 · {count} 篇文档", branch.trim()),
            doc_count: Some(count),
        })
    }

    fn search(&self, ctx: &ConnectorCtx, q: &FederatedQuery) -> ConnectorResult<Vec<ExternalHit>> {
        let repo = repo_of(ctx)?;
        let head = repo.head()?;
        let rels: Vec<String> = repo
            .list_files(&head)?
            .into_iter()
            .filter(|r| ctx.scope.allows_path(r))
            .take(1_000)
            .collect();
        q.remaining()?;
        let mut hits: Vec<ExternalHit> = repo
            .docs(&head, &rels)?
            .into_iter()
            .filter_map(|d| {
                let score = term_score(&q.queries, &d.title, &d.body);
                (score > 0.0).then(|| ExternalHit {
                    snippet: snippet(&d.body, &q.queries, 160),
                    uri: d.uri,
                    title: d.title,
                    score,
                    updated_at: String::new(),
                    author: d.author,
                })
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(q.top_k.max(1));
        Ok(hits)
    }

    fn fetch(&self, ctx: &ConnectorCtx, uri: &str) -> ConnectorResult<ExternalDoc> {
        let repo = repo_of(ctx)?;
        let head = repo.head()?;
        let rel = repo
            .list_files(&head)?
            .into_iter()
            .find(|r| repo.uri_for(&head, r) == uri || uri.ends_with(&format!("/{r}")))
            .ok_or_else(|| ConnectorError::Other("仓库里没有这篇文档".into()))?;
        repo.docs(&head, &[rel])?
            .pop()
            .ok_or_else(|| ConnectorError::Other("读不到这篇文档".into()))
    }

    fn list_changes(&self, ctx: &ConnectorCtx, cursor: &str) -> ConnectorResult<ChangePage> {
        let repo = repo_of(ctx)?;
        let head = repo.head()?;
        let old = cursor.trim();
        if old == head {
            return Ok(ChangePage {
                next_cursor: head,
                ..Default::default()
            });
        }
        let diff = if old.is_empty() {
            None
        } else {
            git(
                &repo.root,
                &["diff", "--name-status", "-z", "--no-renames", old, &head],
            )
            .ok()
        };
        let Some(diff) = diff else {
            // First index, or the old commit is gone (rebase / force push): list everything.
            let rels = repo.list_files(&head)?;
            return Ok(ChangePage {
                upserts: repo.docs(&head, &rels)?,
                deletes: Vec::new(),
                full: true,
                next_cursor: head,
                has_more: false,
            });
        };
        let fields: Vec<&str> = diff.split('\0').filter(|s| !s.is_empty()).collect();
        let mut changed = Vec::new();
        let mut deletes = Vec::new();
        for pair in fields.chunks(2) {
            let [status, rel] = pair else { continue };
            if !repo.wanted(rel) {
                continue;
            }
            if status.starts_with('D') {
                deletes.push(repo.uri_for(old, rel));
            } else {
                changed.push(rel.to_string());
            }
        }
        // URIs embed the commit, so every cached doc of an older commit gets a new URI.
        // Rewrite the whole set when the remote is a forge; otherwise URIs are stable.
        if repo.web_blob.is_some() {
            let rels = repo.list_files(&head)?;
            return Ok(ChangePage {
                upserts: repo.docs(&head, &rels)?,
                deletes: Vec::new(),
                full: true,
                next_cursor: head,
                has_more: false,
            });
        }
        Ok(ChangePage {
            upserts: repo.docs(&head, &changed)?,
            deletes,
            full: false,
            next_cursor: head,
            has_more: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant};

    fn run(root: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> PathBuf {
        let root = std::env::temp_dir().join(format!("fuli-git-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("docs/adr")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let root = root.canonicalize().unwrap();
        run(&root, &["init", "-q", "-b", "main"]);
        fs::write(root.join("README.md"), "# Saturn\n发版前先跑单测").unwrap();
        fs::write(root.join("docs/adr/001-sqlite.md"), "# 用 SQLite\n单库 WAL").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        run(&root, &["add", "."]);
        run(&root, &["commit", "-q", "-m", "init"]);
        root
    }

    fn ctx(root: &Path) -> ConnectorCtx {
        ConnectorCtx {
            config: serde_json::json!({ "path": root.to_string_lossy() }),
            ..Default::default()
        }
    }

    #[test]
    fn indexes_docs_at_head_and_follows_commits_by_sha() {
        let root = repo();
        let c = GitRepoConnector;
        let id = c.validate(&ctx(&root)).unwrap();
        assert_eq!(id.doc_count, Some(2), "code files are not indexed");

        let first = c.list_changes(&ctx(&root), "").unwrap();
        assert!(first.full);
        let mut rels: Vec<&str> = first.upserts.iter().map(|d| d.rel_path.as_str()).collect();
        rels.sort();
        assert_eq!(rels, vec!["README.md", "docs/adr/001-sqlite.md"]);
        assert_eq!(first.next_cursor.len(), 40);
        assert!(first.upserts.iter().any(|d| d.title == "用 SQLite"));

        // Uncommitted edits are not indexed: the cursor is the commit.
        fs::write(root.join("README.md"), "# Saturn\n未提交的改动").unwrap();
        let same = c.list_changes(&ctx(&root), &first.next_cursor).unwrap();
        assert!(same.upserts.is_empty());

        run(&root, &["commit", "-q", "-am", "edit"]);
        run(&root, &["rm", "-q", "docs/adr/001-sqlite.md"]);
        run(&root, &["commit", "-q", "-m", "rm adr"]);
        let next = c.list_changes(&ctx(&root), &first.next_cursor).unwrap();
        assert!(!next.full);
        assert_eq!(next.upserts.len(), 1);
        assert!(next.upserts[0].body.contains("未提交的改动"));
        assert_eq!(next.deletes.len(), 1);
        assert!(next.deletes[0].ends_with("001-sqlite.md"));

        // A vanished cursor commit (history rewrite) falls back to a full listing.
        let rewritten = c
            .list_changes(&ctx(&root), "0000000000000000000000000000000000000000")
            .unwrap();
        assert!(rewritten.full);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn preview_search_scope_and_non_repo_error() {
        let root = repo();
        let c = GitRepoConnector;
        let mut cx = ctx(&root);
        let q = FederatedQuery {
            queries: vec!["单测".into()],
            top_k: 3,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let hits = c.search(&cx, &q).unwrap();
        assert_eq!(hits[0].title, "Saturn");
        assert!(c.fetch(&cx, &hits[0].uri).unwrap().body.contains("单测"));
        cx.scope.path_globs = vec!["docs/**".into()];
        assert!(c.search(&cx, &q).unwrap().is_empty());

        let plain = std::env::temp_dir().join(format!("fuli-plain-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&plain).unwrap();
        assert!(c.validate(&ctx(&plain)).is_err());
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&plain).ok();
    }

    #[test]
    fn forge_remotes_produce_citable_web_links() {
        let root = repo();
        run(
            &root,
            &["remote", "add", "origin", "git@github.com:acme/saturn.git"],
        );
        let page = GitRepoConnector.list_changes(&ctx(&root), "").unwrap();
        let readme = page
            .upserts
            .iter()
            .find(|d| d.rel_path == "README.md")
            .unwrap();
        assert!(
            readme
                .uri
                .starts_with("https://github.com/acme/saturn/blob/")
                && readme.uri.ends_with("/README.md"),
            "{}",
            readme.uri
        );
        fs::remove_dir_all(&root).ok();
    }
}
