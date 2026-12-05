//! Looking something up. Scope first (the asking bot's project plus global, and only its
//! own notes), then keyword search, then as many bodies as fit the size budget, and a
//! plain statement of whether what came back is enough. Only what is in effect now is
//! returned; what used to be true is history, read through its own calls.

use std::collections::HashMap;

use fuli_domain::{
    EvidenceStatus, HitKind, KnowledgeStatus, RECALL_BUDGET_BYTES, RecallHit, RecallResult,
    RecallScope, WorkflowStatus,
};
use fuli_store::{IndexFilter, IndexMatch, Store, StoreResult};

use crate::coverage::{Coverage, term_coverage};

/// One lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallRequest {
    pub query: String,
    pub scope: RecallScope,
    /// Pieces returned at most.
    pub limit: usize,
    /// Bytes of body text returned at most; pieces beyond it come as titles only.
    pub budget_bytes: usize,
    /// False for the person's own window: every project and every bot's notes are visible.
    pub for_bot: bool,
}

impl RecallRequest {
    /// A bot's lookup with the default limits.
    pub fn for_bot(query: &str, scope: RecallScope) -> Self {
        Self {
            query: query.to_string(),
            scope,
            limit: DEFAULT_LIMIT,
            budget_bytes: RECALL_BUDGET_BYTES,
            for_bot: true,
        }
    }
}

pub const DEFAULT_LIMIT: usize = 8;
const MAX_LIMIT: usize = 30;
/// Raw turns are long; only this much of one is ever returned.
const EPISODE_BODY_CHARS: usize = 1200;

pub fn recall(store: &Store, request: &RecallRequest) -> StoreResult<RecallResult> {
    let limit = request.limit.clamp(1, MAX_LIMIT);
    let kinds: Vec<HitKind> = HitKind::ALL
        .iter()
        .copied()
        .filter(|kind| request.scope.wants(*kind))
        .collect();
    let filter = IndexFilter {
        project_id: request.scope.project_id.as_deref(),
        bot_id: request.scope.bot_id.as_deref(),
        kinds: &kinds,
        for_bot: request.for_bot,
    };
    // Ask for extra: some matches are retired or stale and drop out below.
    let matches = store.index_search(&request.query, &filter, limit * 3)?;

    let mut hits = Vec::new();
    for found in &matches {
        if let Some(hit) = load(store, found)? {
            hits.push(hit);
        }
    }
    let omitted = hits.len().saturating_sub(limit);
    hits.truncate(limit);

    let conflicts = mark_conflicts(store, &mut hits)?;
    let coverage = term_coverage(&request.query, &hits);
    let bytes = apply_budget(&mut hits, request.budget_bytes);

    let knowledge_ids: Vec<String> = hits
        .iter()
        .filter(|h| h.kind == HitKind::Knowledge)
        .map(|h| h.id.clone())
        .collect();
    store.note_recalled(&knowledge_ids)?;

    let (status, note) = judge(&hits, conflicts, coverage);
    Ok(RecallResult {
        status,
        hits,
        omitted,
        bytes,
        note,
    })
}

/// Reads the row a match points at. `None` when it is gone or no longer in effect.
fn load(store: &Store, found: &IndexMatch) -> StoreResult<Option<RecallHit>> {
    let hit = |title: String, body: String| RecallHit {
        kind: found.kind,
        id: found.ref_id.clone(),
        title,
        body: Some(body),
        score: found.score,
        project_id: found.project_id.clone(),
        valid_to: None,
        conflicts_with: Vec::new(),
        cite: String::new(),
    };
    Ok(match found.kind {
        HitKind::Knowledge => store
            .get_knowledge(&found.ref_id)?
            .filter(|k| k.status == KnowledgeStatus::Active)
            .map(|k| RecallHit {
                valid_to: k.valid_to.clone(),
                ..hit(k.title, k.body)
            }),
        HitKind::Habit => store
            .get_habit(&found.ref_id)?
            .filter(|h| h.in_effect())
            .map(|h| {
                let body = match h.rationale.trim() {
                    "" => h.content,
                    why => format!("{}\n({why})", h.content),
                };
                hit(h.key, body)
            }),
        HitKind::BotMemory => store
            .get_bot_memory(&found.ref_id)?
            .map(|m| hit(m.title, m.body)),
        HitKind::Workflow => store
            .get_workflow(&found.ref_id)?
            .filter(|w| w.status == WorkflowStatus::Active)
            .map(|w| {
                let steps: Vec<String> = w
                    .steps
                    .iter()
                    .enumerate()
                    .map(|(n, step)| format!("{}. {step}", n + 1))
                    .collect();
                let body = [w.summary.trim(), &steps.join("\n")]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                hit(w.title, body)
            }),
        HitKind::Episode => store.get_episode(&found.ref_id)?.map(|e| {
            let title = first_chars(e.prompt.trim(), 60);
            let body = first_chars(
                &format!("问：{}\n答：{}", e.prompt.trim(), e.reply.trim()),
                EPISODE_BODY_CHARS,
            );
            hit(title, body)
        }),
        HitKind::SourceDoc => store.get_source_doc(&found.ref_id)?.map(|d| RecallHit {
            cite: d.uri.clone(),
            ..hit(d.title, d.body)
        }),
    })
}

/// Fills `conflicts_with` for pieces joined by a "these disagree" link. Returns whether
/// any were found.
fn mark_conflicts(store: &Store, hits: &mut [RecallHit]) -> StoreResult<bool> {
    let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
    let pairs = store.conflicts_among(&ids)?;
    let mut by_id: HashMap<&str, Vec<String>> = HashMap::new();
    for (a, b) in &pairs {
        by_id.entry(a).or_default().push(b.clone());
        by_id.entry(b).or_default().push(a.clone());
    }
    for hit in hits.iter_mut() {
        if let Some(others) = by_id.get(hit.id.as_str()) {
            hit.conflicts_with = others.clone();
        }
    }
    Ok(!pairs.is_empty())
}

/// Keeps bodies, best first, while they fit; the rest keep only their title. A piece too
/// large for what is left does not stop smaller ones after it. Returns the bytes kept.
fn apply_budget(hits: &mut [RecallHit], budget_bytes: usize) -> usize {
    let mut used = 0;
    for hit in hits.iter_mut() {
        let size = hit.body.as_deref().map_or(0, str::len);
        if used + size <= budget_bytes {
            used += size;
        } else {
            hit.body = None;
        }
    }
    used
}

fn judge(hits: &[RecallHit], conflicts: bool, coverage: Coverage) -> (EvidenceStatus, String) {
    if hits.is_empty() {
        return (
            EvidenceStatus::Insufficient,
            "Nothing matched. Say you do not know instead of guessing; try other words or the other language."
                .into(),
        );
    }
    if conflicts {
        return (
            EvidenceStatus::Conflicting,
            "Some pieces disagree (see conflicts_with). Show both and ask the person which holds."
                .into(),
        );
    }
    match coverage {
        Coverage::All => (EvidenceStatus::Sufficient, String::new()),
        Coverage::Some { missing } => (
            EvidenceStatus::Partial,
            format!("Nothing found for: {}.", missing.join(", ")),
        ),
        Coverage::None => (
            EvidenceStatus::Insufficient,
            "The matches do not mention what was asked. Treat them as loosely related.".into(),
        ),
    }
}

fn first_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte, _)) => format!("{}…", &text[..byte]),
        None => text.to_string(),
    }
}
