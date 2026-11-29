//! External knowledge in search: the port that remote sources plug into, the local
//! search over cached source docs, and the rank fusion with curated hits.
//!
//! The kernel only defines the port. Concrete connectors (folders, repos, Feishu, Notion)
//! live in the upper `fuli-connectors` crate and implement [`FederationPort`].

use std::collections::{HashMap, HashSet};

use fuli_domain::{
    AuthorizedKb, DegradedReason, DegradedSource, HitSource, KbItemStatus, KbItemType, KbSource,
    KbSourceKind, KbSourceMode, KbSourceStatus, MountScope, now_rfc3339,
};
use fuli_store::{FuliStore, StoreResult, tokenize_query_terms};
use serde::{Deserialize, Serialize};

use crate::SearchHit;

/// Curated local knowledge wins ties against external text.
pub const EXTERNAL_FACTOR: f64 = 0.9;
const RRF_K: f64 = 60.0;
const EXTERNAL_BODY_CHARS: usize = 600;

/// One remote source to ask during this search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederatedRequest {
    pub kb_id: String,
    pub kb_name: String,
    pub source: KbSource,
    pub scope: MountScope,
}

/// A hit returned by a remote source. `score` is already normalized to 0..=1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalCandidate {
    pub kb_id: String,
    pub uri: String,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub author: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FederatedBatch {
    pub hits: Vec<ExternalCandidate>,
    /// Sources that failed this time, with the reason.
    pub failed: Vec<(String, DegradedReason)>,
    /// Sources that answered (even with zero hits).
    pub answered: Vec<String>,
}

/// Implemented by the upper connector layer. Must return within its own deadline and
/// never fail the whole search: failures go into `FederatedBatch::failed`.
pub trait FederationPort {
    fn search(
        &self,
        requests: &[FederatedRequest],
        queries: &[String],
        top_k: usize,
    ) -> FederatedBatch;
}

/// External hits for one search, plus the sources that could not answer.
#[derive(Debug, Default)]
pub(crate) struct ExternalResults {
    pub hits: Vec<(SearchHit, f64)>,
    pub degraded: Vec<DegradedSource>,
}

/// Collect external hits from cached sources (local FTS) and federated sources (port).
pub(crate) fn collect_external(
    store: &FuliStore,
    auth_kbs: &[AuthorizedKb],
    agent_id: Option<&str>,
    queries: &[String],
    top_k: usize,
    federation: Option<&dyn FederationPort>,
) -> StoreResult<ExternalResults> {
    let kb_ids: Vec<String> = auth_kbs.iter().map(|k| k.kb_id.clone()).collect();
    let sources = store.kb_sources_for_kbs(&kb_ids)?;
    let mut out = ExternalResults::default();
    if sources.is_empty() || queries.is_empty() {
        return Ok(out);
    }
    let auth: HashMap<&str, &AuthorizedKb> =
        auth_kbs.iter().map(|k| (k.kb_id.as_str(), k)).collect();
    let scopes = match agent_id {
        Some(aid) => store.mount_scopes_for_agent(aid)?,
        None => HashMap::new(),
    };
    let scope_of = |kb_id: &str| scopes.get(kb_id).cloned().unwrap_or_default();

    // Cached sources: BM25 over their local copy, scope-filtered, normalized per source.
    let cached: Vec<&KbSource> = sources
        .iter()
        .filter(|s| s.mode == KbSourceMode::Cached)
        .collect();
    for src in &cached {
        let Some(a) = auth.get(src.kb_id.as_str()) else {
            continue;
        };
        let scope = scope_of(&src.kb_id);
        let mut best: HashMap<String, (fuli_store::SourceDoc, f64)> = HashMap::new();
        for q in queries {
            let terms = tokenize_query_terms(q);
            for (doc, s) in
                store.search_source_docs(std::slice::from_ref(&src.kb_id), &terms, 40)?
            {
                if !scope.allows_path(&doc.rel_path) {
                    continue;
                }
                let e = best.entry(doc.uri.clone()).or_insert((doc, 0.0));
                if s > e.1 {
                    e.1 = s;
                }
            }
        }
        let max = best.values().map(|(_, s)| *s).fold(0.0, f64::max);
        let stale = src.status != KbSourceStatus::Ok;
        for (doc, s) in best.into_values() {
            let norm = if max > 0.0 { s / max } else { 0.0 };
            let source = HitSource {
                kind: src.kind,
                uri: doc.uri.clone(),
                title: doc.title.clone(),
                fetched_at: doc.indexed_at.clone(),
                stale,
            };
            out.hits.push((
                external_hit(a, src.kind, &doc.uri, &doc.title, &doc.body, source),
                norm,
            ));
        }
    }

    // Federated sources: ask the port once for all of them (it fans out with deadlines).
    let requests: Vec<FederatedRequest> = sources
        .iter()
        .filter(|s| s.mode == KbSourceMode::Federated)
        .filter_map(|s| {
            let a = auth.get(s.kb_id.as_str())?;
            Some(FederatedRequest {
                kb_id: s.kb_id.clone(),
                kb_name: a.kb_name.clone(),
                source: s.clone(),
                scope: scope_of(&s.kb_id),
            })
        })
        .collect();
    if requests.is_empty() {
        return Ok(out);
    }
    let Some(port) = federation else {
        // No connector layer wired in (e.g. tests, CLI-only builds): say so plainly.
        for r in &requests {
            out.degraded.push(DegradedSource {
                kb_id: r.kb_id.clone(),
                kb_name: r.kb_name.clone(),
                reason: DegradedReason::Unsupported,
            });
        }
        return Ok(out);
    };
    let batch = port.search(&requests, queries, top_k);
    let fetched_at = now_rfc3339();
    let kinds: HashMap<&str, KbSourceKind> = requests
        .iter()
        .map(|r| (r.kb_id.as_str(), r.source.kind))
        .collect();
    for c in batch.hits {
        let (Some(a), Some(kind)) = (auth.get(c.kb_id.as_str()), kinds.get(c.kb_id.as_str()))
        else {
            continue;
        };
        let source = HitSource {
            kind: *kind,
            uri: c.uri.clone(),
            title: c.title.clone(),
            fetched_at: fetched_at.clone(),
            stale: false,
        };
        let hit = external_hit(a, *kind, &c.uri, &c.title, &c.snippet, source);
        out.hits.push((hit, c.score.clamp(0.0, 1.0)));
    }
    for (kb_id, reason) in batch.failed {
        if reason == DegradedReason::NeedsReauth {
            store.set_kb_source_status(&kb_id, KbSourceStatus::NeedsReauth, reason.label_zh())?;
        }
        if let Some(r) = requests.iter().find(|r| r.kb_id == kb_id) {
            out.degraded.push(DegradedSource {
                kb_id,
                kb_name: r.kb_name.clone(),
                reason,
            });
        }
    }
    for kb_id in batch.answered {
        if let Some(r) = requests.iter().find(|r| r.kb_id == kb_id)
            && r.source.status != KbSourceStatus::Ok
        {
            store.set_kb_source_status(&kb_id, KbSourceStatus::Ok, "")?;
        }
    }
    Ok(out)
}

fn external_hit(
    auth: &AuthorizedKb,
    _kind: KbSourceKind,
    uri: &str,
    title: &str,
    body: &str,
    source: HitSource,
) -> SearchHit {
    let body: String = body.chars().take(EXTERNAL_BODY_CHARS).collect();
    SearchHit {
        id: uri.to_string(),
        kb_id: auth.kb_id.clone(),
        kb_name: auth.kb_name.clone(),
        hop: auth.hop,
        item_type: KbItemType::Fact,
        status: KbItemStatus::Confirmed,
        lang: String::new(),
        title: title.to_string(),
        body,
        context_summary: String::new(),
        rev: 0,
        score: 0.0,
        needs_review: false,
        source: Some(source),
    }
}

/// Reciprocal-rank fusion of the curated list (already ranked) and each external
/// source's list. Scores inside each list only modulate (0.5..1.0) the rank term, so
/// differently scaled engines stay comparable. External hits get [`EXTERNAL_FACTOR`],
/// the existing hop decay and link weight; duplicate URIs keep their best copy, and a
/// URI the human already saved as curated knowledge is dropped.
pub(crate) fn fuse_with_external(
    local: Vec<SearchHit>,
    external: Vec<(SearchHit, f64)>,
    auth_kbs: &[AuthorizedKb],
    saved_uris: &HashSet<String>,
) -> Vec<SearchHit> {
    let weight: HashMap<&str, f64> = auth_kbs
        .iter()
        .map(|k| (k.kb_id.as_str(), k.weight.clamp(0.2, 2.0)))
        .collect();
    let mut fused: Vec<SearchHit> = Vec::with_capacity(local.len() + external.len());

    let max_local = local.iter().map(|h| h.score).fold(0.0, f64::max);
    for (i, mut h) in local.into_iter().enumerate() {
        let norm = if max_local > 0.0 {
            h.score / max_local
        } else {
            0.0
        };
        h.score = rrf(i + 1, norm);
        fused.push(h);
    }

    let mut by_kb: HashMap<String, Vec<(SearchHit, f64)>> = HashMap::new();
    for (h, s) in external {
        if saved_uris.contains(&h.id) {
            continue;
        }
        by_kb.entry(h.kb_id.clone()).or_default().push((h, s));
    }
    let mut best_by_uri: HashMap<String, SearchHit> = HashMap::new();
    for (kb_id, mut list) in by_kb {
        list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let w = weight.get(kb_id.as_str()).copied().unwrap_or(1.0);
        for (i, (mut h, s)) in list.into_iter().enumerate() {
            h.score = rrf(i + 1, s) * EXTERNAL_FACTOR * hop_decay(h.hop) * w;
            match best_by_uri.get(&h.id) {
                Some(prev) if prev.score >= h.score => {}
                _ => {
                    best_by_uri.insert(h.id.clone(), h);
                }
            }
        }
    }
    fused.extend(best_by_uri.into_values());
    for h in &mut fused {
        h.score = (h.score * 100.0 * 1000.0).round() / 1000.0;
    }
    fused.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.source.is_some().cmp(&b.source.is_some()))
            .then_with(|| a.hop.cmp(&b.hop))
            .then_with(|| a.id.cmp(&b.id))
    });
    fused
}

fn rrf(rank: usize, norm: f64) -> f64 {
    (1.0 / (RRF_K + rank as f64)) * (0.5 + 0.5 * norm.clamp(0.0, 1.0))
}

/// Same decay the curated path applies per hop.
pub(crate) fn hop_decay(hop: u8) -> f64 {
    match hop {
        0 => 1.0,
        1 => 0.85,
        _ => 0.72,
    }
}

/// URIs a curated item says it was saved from (`evidence.source_uri` / `evidence.uri`).
pub(crate) fn saved_uri(evidence: &serde_json::Value) -> Option<String> {
    ["source_uri", "uri"]
        .iter()
        .find_map(|k| evidence.get(*k).and_then(|v| v.as_str()))
        .map(str::to_string)
}
