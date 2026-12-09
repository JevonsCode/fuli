//! Where each client keeps its sessions on disk, and the read-only readers for them.
//!
//! | client          | location (under `$HOME`)                                                   |
//! |-----------------|----------------------------------------------------------------------------|
//! | Claude Code     | `.claude/projects/<slug>/<session>.jsonl`                                  |
//! | Claude Desktop  | `<app support>/Claude/claude-code-sessions/*/*/local_*.json`  |
//! | Codex (CLI/app) | `.codex/sessions/**/rollout-*.jsonl`, `.codex/state_5.sqlite` (`threads`), `.codex/session_index.jsonl` |
//! | OpenCode        | `.local/share/opencode/opencode.db` (`session`, `session_v2`), legacy `storage/session/**.json` |
//! | Cursor          | `<app support>/Cursor/User/globalStorage/conversation-search.db`, `.../workspaceStorage/*/{workspace.json,state.vscdb}` |
//! | Kiro            | `.kiro/sessions/cli/*.json`, `.kiro/sessions/<hash>/sess_*/session.json`    |
//!
//! Every reader is bounded: JSONL transcripts are read as a head chunk plus a tail chunk,
//! SQLite files are opened `mode=ro&immutable=1` and only metadata columns are selected.

mod claude;
mod codex;
mod cursor;
mod kiro;
mod opencode;

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SessionRecord;

/// Change cursor for one source unit: modification time plus size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub mtime_ms: u64,
    pub size: u64,
}

impl Stamp {
    fn of(path: &Path) -> Stamp {
        let Ok(meta) = fs::metadata(path) else {
            return Stamp::default();
        };
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Stamp {
            mtime_ms,
            size: meta.len(),
        }
    }

    /// Combined stamp of several files (e.g. a SQLite file and its `-wal`).
    fn of_all(paths: &[PathBuf]) -> Stamp {
        paths
            .iter()
            .map(|p| Stamp::of(p))
            .fold(Stamp::default(), |a, b| Stamp {
                mtime_ms: a.mtime_ms.max(b.mtime_ms),
                size: a.size + b.size,
            })
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    ClaudeTranscript(PathBuf),
    ClaudeDesktop(PathBuf),
    CodexRollout(PathBuf),
    CodexState(PathBuf),
    CodexNames(PathBuf),
    OpenCodeDb(PathBuf),
    OpenCodeLegacy(PathBuf),
    CursorSearch(PathBuf),
    CursorWorkspace(PathBuf),
    KiroCli(PathBuf),
    KiroV3(PathBuf),
}

/// One independently re-readable piece of client data.
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub key: String,
    pub stamp: Stamp,
    pub kind: Kind,
}

/// List every source unit under `home` with its current stamp (cheap: readdir + stat).
/// Where desktop apps keep their per-user data on this system: `Library/Application
/// Support` on macOS, `AppData/Roaming` on Windows, `.config` elsewhere.
pub fn app_support_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else if cfg!(windows) {
        home.join("AppData").join("Roaming")
    } else {
        home.join(".config")
    }
}

pub(crate) fn enumerate(home: &Path) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut push = |kind: Kind, stamp_paths: Vec<PathBuf>| {
        let key = match &kind {
            Kind::ClaudeTranscript(p)
            | Kind::ClaudeDesktop(p)
            | Kind::CodexRollout(p)
            | Kind::CodexState(p)
            | Kind::CodexNames(p)
            | Kind::OpenCodeDb(p)
            | Kind::OpenCodeLegacy(p)
            | Kind::CursorSearch(p)
            | Kind::CursorWorkspace(p)
            | Kind::KiroCli(p)
            | Kind::KiroV3(p) => p.to_string_lossy().into_owned(),
        };
        units.push(Unit {
            key,
            stamp: Stamp::of_all(&stamp_paths),
            kind,
        });
    };

    // Claude Code: one transcript per session; `agent-*` and `subagents/` are sidechains.
    for dir in subdirs(&home.join(".claude").join("projects")) {
        for f in files_with_ext(&dir, "jsonl") {
            if !file_stem(&f).starts_with("agent-") {
                push(Kind::ClaudeTranscript(f.clone()), vec![f]);
            }
        }
    }

    let app_support = app_support_dir(home);

    // Claude Desktop "Code" sessions: <account>/<org>/local_<id>.json
    for account in subdirs(&app_support.join("Claude").join("claude-code-sessions")) {
        for org in subdirs(&account) {
            for f in files_with_ext(&org, "json") {
                if file_stem(&f).starts_with("local_") {
                    push(Kind::ClaudeDesktop(f.clone()), vec![f]);
                }
            }
        }
    }

    // Codex: live rollouts (compressed `.jsonl.zst` archives are covered by the state DB).
    let codex = home.join(".codex");
    let mut rollouts = Vec::new();
    collect_recursive(&codex.join("sessions"), "jsonl", 4, &mut rollouts);
    for f in rollouts {
        push(Kind::CodexRollout(f.clone()), vec![f]);
    }
    if let Some(db) = newest_matching(&codex, "state_", ".sqlite") {
        push(Kind::CodexState(db.clone()), sqlite_family(&db));
    }
    let names = codex.join("session_index.jsonl");
    if names.is_file() {
        push(Kind::CodexNames(names.clone()), vec![names]);
    }

    // OpenCode
    let oc = home.join(".local").join("share").join("opencode");
    let oc_db = oc.join("opencode.db");
    if oc_db.is_file() {
        push(Kind::OpenCodeDb(oc_db.clone()), sqlite_family(&oc_db));
    }
    let mut legacy = Vec::new();
    collect_recursive(&oc.join("storage").join("session"), "json", 3, &mut legacy);
    for f in legacy {
        push(Kind::OpenCodeLegacy(f.clone()), vec![f]);
    }

    // Cursor
    let cursor_user = app_support.join("Cursor").join("User");
    let search_db = cursor_user
        .join("globalStorage")
        .join("conversation-search.db");
    if search_db.is_file() {
        push(
            Kind::CursorSearch(search_db.clone()),
            sqlite_family(&search_db),
        );
    }
    for ws in subdirs(&cursor_user.join("workspaceStorage")) {
        let db = ws.join("state.vscdb");
        if db.is_file() {
            let mut stamp_paths = sqlite_family(&db);
            stamp_paths.push(ws.join("workspace.json"));
            push(Kind::CursorWorkspace(ws), stamp_paths);
        }
    }

    // Kiro: v1 CLI metadata files and v3 per-session folders.
    let kiro = home.join(".kiro").join("sessions");
    for f in files_with_ext(&kiro.join("cli"), "json") {
        push(Kind::KiroCli(f.clone()), vec![f]);
    }
    for store in subdirs(&kiro) {
        for sess in subdirs(&store) {
            let meta = sess.join("session.json");
            if file_stem(&sess).starts_with("sess_") && meta.is_file() {
                push(
                    Kind::KiroV3(sess.clone()),
                    vec![meta, sess.join("messages.jsonl")],
                );
            }
        }
    }

    units
}

/// Read one unit. Any unreadable or unexpected data yields no records, never an error.
pub(crate) fn read(kind: &Kind) -> Vec<SessionRecord> {
    match kind {
        Kind::ClaudeTranscript(p) => claude::read_transcript(p).into_iter().collect(),
        Kind::ClaudeDesktop(p) => claude::read_desktop(p).into_iter().collect(),
        Kind::CodexRollout(p) => codex::read_rollout(p).into_iter().collect(),
        Kind::CodexState(p) => codex::read_state_db(p),
        Kind::CodexNames(p) => codex::read_names(p),
        Kind::OpenCodeDb(p) => opencode::read_db(p),
        Kind::OpenCodeLegacy(p) => opencode::read_legacy(p).into_iter().collect(),
        Kind::CursorSearch(p) => cursor::read_search_db(p),
        Kind::CursorWorkspace(p) => cursor::read_workspace(p),
        Kind::KiroCli(p) => kiro::read_cli(p).into_iter().collect(),
        Kind::KiroV3(p) => kiro::read_v3(p).into_iter().collect(),
    }
}

// ---------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some(ext))
        .collect()
}

fn collect_recursive(dir: &Path, ext: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for p in entries.flatten().map(|e| e.path()) {
        if p.is_dir() {
            if depth > 0 {
                collect_recursive(&p, ext, depth - 1, out);
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

fn file_stem(p: &Path) -> &str {
    p.file_stem().and_then(|s| s.to_str()).unwrap_or("")
}

/// `state_5.sqlite` style versioned files: pick the highest-numbered one.
fn newest_matching(dir: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ver = name
                .strip_prefix(prefix)?
                .strip_suffix(suffix)?
                .parse::<u32>()
                .ok()?;
            Some((ver, e.path()))
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, p)| p)
}

fn sqlite_family(db: &Path) -> Vec<PathBuf> {
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    vec![db.to_path_buf(), PathBuf::from(wal)]
}

/// Open a SQLite file strictly read-only without touching its WAL/SHM
/// (`file:…?mode=ro&immutable=1`). Changes still sitting in the WAL are not visible; the
/// JSONL sources cover the most recent sessions for Codex.
pub(crate) fn open_ro(path: &Path) -> Option<Connection> {
    let mut uri = String::from("file:");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
}

pub(crate) fn has_table(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |_| Ok(()),
    )
    .is_ok()
}

/// Bytes read from each end of a JSONL transcript.
const CHUNK: u64 = 256 * 1024;
/// Lines longer than this (pasted images, huge tool output) are skipped unparsed.
const MAX_LINE: usize = 512 * 1024;

/// Parsed JSON lines from the head and the tail of a JSONL file (each ≤ 256 KiB).
/// Small files are read once and returned as the head with an empty tail.
pub(crate) struct JsonlEnds {
    pub head: Vec<Value>,
    pub tail: Vec<Value>,
}

pub(crate) fn read_jsonl_ends(path: &Path) -> Option<JsonlEnds> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut head_buf = Vec::new();
    (&mut file).take(CHUNK).read_to_end(&mut head_buf).ok()?;
    let head_complete = len <= CHUNK;
    let head = parse_lines(&head_buf, false, !head_complete);

    let tail = if len > CHUNK * 2 {
        let mut tail_buf = Vec::new();
        file.seek(SeekFrom::Start(len - CHUNK)).ok()?;
        file.take(CHUNK).read_to_end(&mut tail_buf).ok()?;
        parse_lines(&tail_buf, true, false)
    } else if len > CHUNK {
        let mut rest = Vec::new();
        file.read_to_end(&mut rest).ok()?;
        let mut all = head_buf;
        all.extend_from_slice(&rest);
        let all_lines = parse_lines(&all, false, false);
        return Some(JsonlEnds {
            head: all_lines,
            tail: Vec::new(),
        });
    } else {
        Vec::new()
    };
    Some(JsonlEnds { head, tail })
}

fn parse_lines(buf: &[u8], skip_first: bool, skip_last: bool) -> Vec<Value> {
    let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
    if skip_first && !lines.is_empty() {
        lines.remove(0);
    }
    if skip_last {
        lines.pop();
    }
    lines
        .into_iter()
        .filter(|l| !l.is_empty() && l.len() <= MAX_LINE)
        .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
        .collect()
}

/// Text of a chat `content` field: a plain string or the first `{"type":"text"}` items.
/// Returns `None` for tool results so they never count as the user's words.
pub(crate) fn content_text(content: Option<&Value>) -> Option<String> {
    let val = content?;
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    let arr = val.as_array()?;
    let mut out = String::new();
    for item in arr {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "tool_result" {
            return None;
        }
        if matches!(kind, "text" | "input_text")
            && let Some(t) = item.get("text").and_then(Value::as_str)
        {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(t);
        }
    }
    (!out.is_empty()).then_some(out)
}

pub(crate) fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}
