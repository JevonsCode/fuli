//! Incremental session index.
//!
//! Each source unit (one transcript file, one SQLite DB, one Cursor workspace folder) is
//! cached with the mtime+size [`Stamp`] it had when read. [`SessionIndex::refresh`] lists
//! units (readdir + stat only), re-reads just the ones whose stamp changed, drops vanished
//! ones, then rebuilds the merged view. The cache can be persisted as one JSON file.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::sources::{self, Stamp};
use crate::text::union_terms;
use crate::{Client, SessionRecord};

/// Bump when the record shape or extraction rules change so stale caches are rebuilt.
const CACHE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedUnit {
    stamp: Stamp,
    records: Vec<SessionRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshStats {
    /// Units whose stamp changed (or were new) and were read again.
    pub reread: usize,
    /// Units served from the cache unchanged.
    pub cached: usize,
    /// Units that no longer exist.
    pub removed: usize,
    /// Sessions after merging duplicates.
    pub sessions: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SessionIndex {
    version: u32,
    units: BTreeMap<String, CachedUnit>,
    #[serde(skip)]
    merged: Vec<SessionRecord>,
}

impl SessionIndex {
    /// Load a cache written by [`SessionIndex::save`]; a missing, corrupt, or outdated file
    /// gives an empty index (the next refresh reads everything once).
    pub fn load(path: &Path) -> SessionIndex {
        let mut index = fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<SessionIndex>(&raw).ok())
            .filter(|i| i.version == CACHE_VERSION)
            .unwrap_or_default();
        index.rebuild();
        index
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_vec(&SessionIndexRef {
            version: CACHE_VERSION,
            units: &self.units,
        })?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, raw)?;
        fs::rename(tmp, path)
    }

    pub fn refresh(&mut self, home: &Path) -> RefreshStats {
        self.version = CACHE_VERSION;
        let mut stats = RefreshStats::default();
        let units = sources::enumerate(home);
        let mut next: BTreeMap<String, CachedUnit> = BTreeMap::new();
        for unit in units {
            match self.units.remove(&unit.key) {
                Some(cached) if cached.stamp == unit.stamp => {
                    stats.cached += 1;
                    next.insert(unit.key, cached);
                }
                _ => {
                    stats.reread += 1;
                    let records = sources::read(&unit.kind);
                    next.insert(
                        unit.key,
                        CachedUnit {
                            stamp: unit.stamp,
                            records,
                        },
                    );
                }
            }
        }
        stats.removed = self.units.len();
        self.units = next;
        self.rebuild();
        stats.sessions = self.merged.len();
        stats
    }

    /// Merged sessions, most recently active first.
    pub fn sessions(&self) -> &[SessionRecord] {
        &self.merged
    }

    pub fn find(&self, client: Client, session_id: &str) -> Option<&SessionRecord> {
        self.merged
            .iter()
            .find(|r| r.client == client && r.session_id == session_id)
    }

    fn rebuild(&mut self) {
        let all = self.units.values().flat_map(|u| u.records.iter().cloned());
        self.merged = merge(all);
    }
}

#[derive(Serialize)]
struct SessionIndexRef<'a> {
    version: u32,
    units: &'a BTreeMap<String, CachedUnit>,
}

/// Collapse records describing the same conversation:
/// - same client family + id (Codex rollout ↔ state DB ↔ rename log, Cursor search DB ↔
///   workspace, OpenCode `session` ↔ `session_v2`);
/// - a Claude Desktop entry and the Claude Code transcript it runs (`link_id`).
///
/// Records that still lack a folder and any text are dropped, as are Codex entries without
/// a folder.
pub(crate) fn merge(records: impl Iterator<Item = SessionRecord>) -> Vec<SessionRecord> {
    let mut by_key: HashMap<(u8, String), usize> = HashMap::new();
    let mut out: Vec<SessionRecord> = Vec::new();
    for rec in records {
        let key = (
            rec.client.family(),
            rec.link_id
                .clone()
                .unwrap_or_else(|| rec.session_id.clone()),
        );
        match by_key.get(&key) {
            Some(&i) => absorb(&mut out[i], rec),
            None => {
                by_key.insert(key, out.len());
                out.push(rec);
            }
        }
    }
    out.retain(|r| !(r.cwd.is_empty() && r.title.is_empty() && r.first_prompt.is_empty()));
    // A Codex rename-log entry that matched no thread or rollout (deleted or sub-agent
    // thread) cannot be resumed meaningfully.
    out.retain(|r| !(r.client.family() == Client::Codex.family() && r.cwd.is_empty()));
    out.sort_by_key(|r| std::cmp::Reverse(r.last_active_at));
    out
}

/// Desktop variants win over CLI ones: they were what the person actually used.
fn rank(c: Client) -> u8 {
    match c {
        Client::ClaudeDesktop | Client::CodexApp => 1,
        _ => 0,
    }
}

fn absorb(a: &mut SessionRecord, b: SessionRecord) {
    if rank(b.client) > rank(a.client) {
        a.client = b.client;
    }
    // Claude Desktop reopens by its own `local_…` id; keep the CLI id as the link.
    if b.session_id.starts_with("local_") && !a.session_id.starts_with("local_") {
        a.link_id = Some(std::mem::replace(&mut a.session_id, b.session_id));
    } else if a.link_id.is_none() {
        a.link_id = b.link_id;
    }
    if a.cwd.is_empty() {
        a.cwd = b.cwd;
    }
    if a.title.is_empty() {
        a.title = b.title;
    }
    if a.first_prompt.is_empty() {
        a.first_prompt = b.first_prompt;
    }
    if b.started_at > 0 && (a.started_at == 0 || b.started_at < a.started_at) {
        a.started_at = b.started_at;
    }
    a.last_active_at = a.last_active_at.max(b.last_active_at);
    a.archived = a.archived || b.archived;
    union_terms(&mut a.title_terms, &b.title_terms);
    union_terms(&mut a.text_terms, &b.text_terms);
    union_terms(&mut a.path_terms, &b.path_terms);
}
