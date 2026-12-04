//! Local Markdown / Obsidian folder (cached mode).
//!
//! Walks the folder with `.gitignore` / `.ignore` rules and skips hidden folders
//! (`.obsidian`, `.trash`, `.git`). The cursor records `mtime:size:hash` per file, so a
//! refresh only reads files whose mtime or size changed and only re-indexes files whose
//! content hash changed. `[[wikilinks]]` resolve to the linked note's URI.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use fuli_domain::KbSourceKind;
use serde::{Deserialize, Serialize};

use crate::connector::{
    Capabilities, ChangePage, ConnectorCtx, ConnectorError, ConnectorResult, ExternalDoc,
    ExternalHit, FederatedQuery, KnowledgeConnector, SourceIdentity,
};
use crate::text::{
    MAX_FILE_BYTES, content_hash, derive_title, file_uri, front_matter_author, path_from_file_uri,
    rel_path_string, snippet, split_front_matter, term_score,
};

const EXTENSIONS: [&str; 3] = ["md", "markdown", "mdx"];
const MAX_FILES: usize = 20_000;

#[derive(Debug, Default)]
pub struct MarkdownFolderConnector;

#[derive(Debug, Default, Serialize, Deserialize)]
struct FolderCursor {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

struct FileEntry {
    path: PathBuf,
    rel: String,
    stamp: String,
}

fn root_of(ctx: &ConnectorCtx) -> ConnectorResult<PathBuf> {
    let raw = ctx
        .config_str("path")
        .ok_or_else(|| ConnectorError::Other("还没选文件夹".into()))?;
    let p = PathBuf::from(raw);
    if !p.is_dir() {
        return Err(ConnectorError::Offline(format!("找不到文件夹 {raw}")));
    }
    p.canonicalize()
        .map_err(|e| ConnectorError::Offline(e.to_string()))
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn walk(root: &Path) -> Vec<FileEntry> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .follow_links(false)
        .build();
    for entry in walker.flatten() {
        if out.len() >= MAX_FILES {
            break;
        }
        let path = entry.path();
        if !entry.file_type().is_some_and(|t| t.is_file()) || !is_markdown(path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.push(FileEntry {
            path: path.to_path_buf(),
            rel: rel_path_string(root, path),
            stamp: format!("{mtime}:{}", meta.len()),
        });
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// Note name (lowercase stem, and lowercase rel path without extension) -> rel path.
fn name_index(files: &[FileEntry]) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for f in files {
        let no_ext = f.rel.rsplit_once('.').map(|(a, _)| a).unwrap_or(&f.rel);
        map.entry(no_ext.to_lowercase())
            .or_insert_with(|| f.rel.clone());
        let stem = no_ext.rsplit('/').next().unwrap_or(no_ext).to_lowercase();
        // Obsidian picks the shortest path when names collide.
        match map.get(&stem) {
            Some(prev) if prev.len() <= f.rel.len() => {}
            _ => {
                map.insert(stem, f.rel.clone());
            }
        }
    }
    map
}

/// Replace `[[Target|Alias]]` / `![[Embed]]` with readable text and return resolved targets.
pub(crate) fn resolve_wikilinks(
    body: &str,
    names: &HashMap<String, String>,
) -> (String, Vec<String>) {
    let mut out = String::with_capacity(body.len());
    let mut links = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("[[") {
        let Some(end_rel) = rest[start + 2..].find("]]") else {
            break;
        };
        let inner = &rest[start + 2..start + 2 + end_rel];
        let mut prefix = &rest[..start];
        if let Some(p) = prefix.strip_suffix('!') {
            prefix = p;
        }
        out.push_str(prefix);
        let (target, alias) = match inner.split_once('|') {
            Some((t, a)) => (t.trim(), Some(a.trim())),
            None => (inner.trim(), None),
        };
        let note = target.split(['#', '^']).next().unwrap_or("").trim();
        out.push_str(alias.unwrap_or(if note.is_empty() { target } else { note }));
        if !note.is_empty() {
            let key = note
                .trim_end_matches(".md")
                .trim_end_matches(".markdown")
                .to_lowercase();
            if let Some(rel) = names.get(&key)
                && !links.contains(rel)
            {
                links.push(rel.clone());
            }
        }
        rest = &rest[start + 2 + end_rel + 2..];
    }
    out.push_str(rest);
    (out, links)
}

fn read_doc(
    root: &Path,
    f: &FileEntry,
    bytes: &[u8],
    hash: String,
    names: &HashMap<String, String>,
) -> ExternalDoc {
    let text = String::from_utf8_lossy(bytes);
    let (fm, body) = split_front_matter(&text);
    let title = derive_title(fm, body, &f.path);
    let (rendered, link_rels) = resolve_wikilinks(body, names);
    ExternalDoc {
        uri: file_uri(&f.path),
        rel_path: f.rel.clone(),
        title,
        body: rendered.trim().to_string(),
        content_hash: hash,
        links: link_rels
            .into_iter()
            .map(|rel| file_uri(&root.join(rel)))
            .collect(),
        updated_at: String::new(),
        author: front_matter_author(fm),
    }
}

impl KnowledgeConnector for MarkdownFolderConnector {
    fn kind(&self) -> KbSourceKind {
        KbSourceKind::LocalMarkdown
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            search: true,
            fetch: true,
            list_changes: true,
        }
    }

    fn validate(&self, ctx: &ConnectorCtx) -> ConnectorResult<SourceIdentity> {
        let root = root_of(ctx)?;
        let files = walk(&root);
        let in_scope = files
            .iter()
            .filter(|f| ctx.scope.allows_path(&f.rel))
            .count();
        let obsidian = root.join(".obsidian").is_dir();
        let name = root
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        Ok(SourceIdentity {
            display_name: name,
            detail: format!(
                "{} · {} 篇笔记",
                if obsidian {
                    "Obsidian 库"
                } else {
                    "本地文件夹"
                },
                in_scope
            ),
            doc_count: Some(in_scope),
        })
    }

    /// Unindexed scan, for previews before the first index finishes.
    fn search(&self, ctx: &ConnectorCtx, q: &FederatedQuery) -> ConnectorResult<Vec<ExternalHit>> {
        let root = root_of(ctx)?;
        let files = walk(&root);
        let names = name_index(&files);
        let mut hits = Vec::new();
        for f in files.iter().filter(|f| ctx.scope.allows_path(&f.rel)) {
            if Instant::now() >= q.deadline {
                break;
            }
            let Ok(bytes) = std::fs::read(&f.path) else {
                continue;
            };
            let doc = read_doc(&root, f, &bytes, String::new(), &names);
            let score = term_score(&q.queries, &doc.title, &doc.body);
            if score > 0.0 {
                hits.push(ExternalHit {
                    snippet: snippet(&doc.body, &q.queries, 160),
                    uri: doc.uri,
                    title: doc.title,
                    score,
                    updated_at: String::new(),
                    author: doc.author,
                });
            }
        }
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(q.top_k.max(1));
        Ok(hits)
    }

    fn fetch(&self, ctx: &ConnectorCtx, uri: &str) -> ConnectorResult<ExternalDoc> {
        let root = root_of(ctx)?;
        let path = path_from_file_uri(uri)
            .and_then(|p| p.canonicalize().ok())
            .filter(|p| p.starts_with(&root))
            .ok_or_else(|| ConnectorError::Other("这个链接不在所选文件夹里".into()))?;
        let files = walk(&root);
        let names = name_index(&files);
        let rel = rel_path_string(&root, &path);
        let bytes = std::fs::read(&path).map_err(|e| ConnectorError::Other(e.to_string()))?;
        let entry = FileEntry {
            path,
            rel,
            stamp: String::new(),
        };
        Ok(read_doc(
            &root,
            &entry,
            &bytes,
            content_hash(&bytes),
            &names,
        ))
    }

    fn list_changes(&self, ctx: &ConnectorCtx, cursor: &str) -> ConnectorResult<ChangePage> {
        let root = root_of(ctx)?;
        let prev: FolderCursor = serde_json::from_str(cursor).unwrap_or_default();
        let files = walk(&root);
        let names = name_index(&files);
        let mut next = FolderCursor::default();
        let mut page = ChangePage {
            full: cursor.trim().is_empty(),
            ..Default::default()
        };
        for f in &files {
            let prev_entry = prev.files.get(&f.rel);
            if let Some(p) = prev_entry
                && p.starts_with(&format!("{}:", f.stamp))
            {
                next.files.insert(f.rel.clone(), p.clone());
                continue;
            }
            let Ok(bytes) = std::fs::read(&f.path) else {
                continue;
            };
            let hash = content_hash(&bytes);
            next.files
                .insert(f.rel.clone(), format!("{}:{hash}", f.stamp));
            if prev_entry.is_some_and(|p| p.ends_with(&format!(":{hash}"))) {
                continue; // touched but unchanged
            }
            page.upserts.push(read_doc(&root, f, &bytes, hash, &names));
        }
        for rel in prev.files.keys() {
            if !next.files.contains_key(rel) {
                page.deletes.push(file_uri(&root.join(rel)));
            }
        }
        page.next_cursor =
            serde_json::to_string(&next).map_err(|e| ConnectorError::Other(e.to_string()))?;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fuli-conn-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn ctx(root: &Path) -> ConnectorCtx {
        ConnectorCtx {
            config: serde_json::json!({ "path": root.to_string_lossy() }),
            ..Default::default()
        }
    }

    fn vault() -> PathBuf {
        let root = temp_dir("vault");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/workspace.md"), "# 不该被读").unwrap();
        fs::create_dir_all(root.join("Saturn")).unwrap();
        fs::create_dir_all(root.join("drafts")).unwrap();
        fs::write(root.join(".gitignore"), "drafts/\n").unwrap();
        fs::write(root.join("drafts/secret.md"), "# 草稿").unwrap();
        fs::write(
            root.join("Saturn/发版流程.md"),
            "---\ntitle: 发版流程\n---\n先跑单测，参考 [[端口|预发布端口]] 和 ![[图]]。",
        )
        .unwrap();
        fs::write(root.join("端口.md"), "# 端口说明\n预发布环境固定 8443").unwrap();
        fs::write(root.join("notes.txt"), "不是 markdown").unwrap();
        root
    }

    #[test]
    fn indexes_vault_respecting_ignores_and_resolving_wikilinks() {
        let root = vault();
        let c = MarkdownFolderConnector;
        let id = c.validate(&ctx(&root)).unwrap();
        assert_eq!(id.doc_count, Some(2));
        assert!(id.detail.contains("Obsidian"));

        let page = c.list_changes(&ctx(&root), "").unwrap();
        assert!(page.full);
        let rels: Vec<&str> = page.upserts.iter().map(|d| d.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["Saturn/发版流程.md", "端口.md"]);
        let release = &page.upserts[0];
        assert_eq!(release.title, "发版流程");
        assert_eq!(release.body, "先跑单测，参考 预发布端口 和 图。");
        assert_eq!(release.links, vec![file_uri(&root.join("端口.md"))]);
        assert_eq!(page.upserts[1].title, "端口说明");

        // No changes -> empty page; touch without change -> still empty.
        let again = c.list_changes(&ctx(&root), &page.next_cursor).unwrap();
        assert!(again.upserts.is_empty() && again.deletes.is_empty() && !again.full);
        std::thread::sleep(Duration::from_millis(20));
        fs::write(root.join("端口.md"), "# 端口说明\n预发布环境固定 8443").unwrap();
        let touched = c.list_changes(&ctx(&root), &again.next_cursor).unwrap();
        assert!(touched.upserts.is_empty());

        // Edit + delete are picked up.
        fs::write(root.join("端口.md"), "# 端口说明\n改成 9443").unwrap();
        fs::remove_file(root.join("Saturn/发版流程.md")).unwrap();
        let changed = c.list_changes(&ctx(&root), &touched.next_cursor).unwrap();
        assert_eq!(changed.upserts.len(), 1);
        assert!(changed.upserts[0].body.contains("9443"));
        assert_eq!(
            changed.deletes,
            vec![file_uri(&root.join("Saturn/发版流程.md"))]
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn preview_search_scope_and_fetch_stay_inside_folder() {
        let root = vault();
        let c = MarkdownFolderConnector;
        let mut cx = ctx(&root);
        let q = FederatedQuery {
            queries: vec!["预发布 端口".into()],
            top_k: 5,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        let hits = c.search(&cx, &q).unwrap();
        assert_eq!(hits[0].title, "端口说明");
        cx.scope.path_globs = vec!["Saturn".into()];
        let scoped = c.search(&cx, &q).unwrap();
        assert!(scoped.iter().all(|h| h.uri.contains("Saturn")));

        let doc = c.fetch(&cx, &hits[0].uri).unwrap();
        assert!(doc.body.contains("8443"));
        let outside = file_uri(Path::new("/etc/hosts"));
        assert!(c.fetch(&cx, &outside).is_err());
        assert!(c.fetch(&cx, &file_uri(&root.join("../x.md"))).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn missing_folder_is_offline_not_a_panic() {
        let c = MarkdownFolderConnector;
        let err = c
            .validate(&ctx(Path::new("/definitely/not/here")))
            .unwrap_err();
        assert!(matches!(err, ConnectorError::Offline(_)));
    }
}
