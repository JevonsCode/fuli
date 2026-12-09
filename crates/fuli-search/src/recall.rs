//! Looking something up. Scope first (the asking bot's project plus global, and only its
//! own notes), then keyword search, then the bodies worth sending as far as the size
//! budget goes, and a plain statement of what the program can know: nothing matched,
//! pieces disagree, or which words of the question nothing returned mentions. Only what
//! is in effect now is returned; what used to be true is history, read through its own
//! calls.

use std::collections::HashMap;

use fuli_domain::{
    EvidenceStatus, HitKind, KnowledgeStatus, RECALL_BUDGET_BYTES, RecallHit, RecallResult,
    RecallScope, WorkflowStatus, redact_secrets,
};
use fuli_store::{IndexFilter, IndexMatch, Store, StoreResult};

use crate::coverage::{Coverage, term_coverage, unmentioned};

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
const TURN_TITLE_CHARS: usize = 60;
/// A match scoring below this share of the best one comes as a title only: it is kept, so
/// nothing is lost, but a loosely related body is not paid for.
const BODY_SCORE_SHARE: f64 = 0.25;
/// When the matches mention none of the question's words, only this many titles return.
const MISS_TITLES: usize = 3;
/// Recent turns offered when a default lookup finds nothing.
const RECENT_TURNS: usize = 3;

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
    // Ask for extra: some matches are retired, stale or ruled out and drop out below.
    let matches = store.index_search(&request.query, &filter, limit * 3)?;

    let mut authors = Authors::default();
    let mut hits = Vec::new();
    for found in &matches {
        if let Some(hit) = load(store, found, &mut authors)? {
            hits.push(hit);
        }
    }
    let habit_conflicts = match request.for_bot {
        true => settle_habits(store, &request.scope, &mut hits)?,
        false => Vec::new(),
    };
    let mut omitted = hits.len().saturating_sub(limit);
    hits.truncate(limit);

    let stored_conflicts = mark_conflicts(store, &mut hits)?;
    let conflicts = mark_habit_conflicts(&habit_conflicts, &mut hits) || stored_conflicts;
    // Judged on everything the matches hold, before a body is held back for size or cut
    // short: a piece withheld to save room still answers the question; it is read by id.
    let coverage = term_coverage(&request.query, &hits);
    let unmentioned_anywhere = unmentioned(&request.query, &hits);
    let cut_short = clip_turns(&mut hits);
    drop_weak_bodies(&mut hits);
    let mut bytes = apply_budget(&mut hits, request.budget_bytes);
    // What the bot is given leaves these words out; reading by id may fill them in.
    let mut not_mentioned = unmentioned(&request.query, &hits);
    if coverage == Coverage::None {
        for hit in hits.iter_mut() {
            hit.body = None;
        }
        omitted += hits.len().saturating_sub(MISS_TITLES);
        hits.truncate(MISS_TITLES);
        bytes = 0;
        not_mentioned.clear();
    }
    let more_by_id = worth_reading_by_id(&request.query, &hits, &cut_short, &unmentioned_anywhere);

    let (status, note) = judge(&Judged {
        hits: &hits,
        conflicts,
        coverage: &coverage,
        more_by_id,
        searched_turns: request.scope.wants(HitKind::Episode),
    });
    // Counted only where a bot was handed the words: a title or a miss is not a use, and
    // the person looking through the window is not a bot using it.
    if request.for_bot && status != EvidenceStatus::Insufficient {
        let used: Vec<String> = hits
            .iter()
            .filter(|h| h.kind == HitKind::Knowledge && h.body.is_some())
            .map(|h| h.id.clone())
            .collect();
        store.note_recalled(&used)?;
    }
    let recent_turns = match hits.is_empty() && request.scope.kinds.is_empty() {
        true => recent_turns(store, request)?,
        false => Vec::new(),
    };
    Ok(RecallResult {
        status,
        not_mentioned,
        hits,
        omitted,
        bytes,
        recent_turns,
        note,
    })
}

/// Who wrote a piece, in words a bot can use; bot names are looked up once per lookup.
#[derive(Default)]
struct Authors {
    bots: HashMap<String, String>,
}

impl Authors {
    fn name(&mut self, store: &Store, created_by: &str) -> StoreResult<String> {
        Ok(match created_by.split_once(':') {
            Some(("bot", id)) => {
                if !self.bots.contains_key(id) {
                    let name = store
                        .get_bot(id)?
                        .map_or_else(|| "a bot".to_string(), |b| b.name);
                    self.bots.insert(id.to_string(), name);
                }
                self.bots[id].clone()
            }
            Some(("client", client)) => client.to_string(),
            _ => match created_by {
                "human" => "person".to_string(),
                "tidy" => "tidying".to_string(),
                other => other.to_string(),
            },
        })
    }
}

/// The day part of a stored time.
fn day(at: &str) -> String {
    at.get(..10).unwrap_or(at).to_string()
}

/// Reads the row a match points at. `None` when it is gone or no longer in effect.
fn load(
    store: &Store,
    found: &IndexMatch,
    authors: &mut Authors,
) -> StoreResult<Option<RecallHit>> {
    let hit = |title: String, body: String, updated: &str| RecallHit {
        kind: found.kind,
        id: found.ref_id.clone(),
        title,
        body: Some(body),
        score: found.score,
        project_id: found.project_id.clone(),
        updated: day(updated),
        by: String::new(),
        review: false,
        conflicts_with: Vec::new(),
        cite: String::new(),
        aliases: Vec::new(),
    };
    Ok(match found.kind {
        HitKind::Knowledge => {
            match store
                .get_knowledge(&found.ref_id)?
                .filter(|k| k.status == KnowledgeStatus::Active)
            {
                Some(k) => Some(RecallHit {
                    by: authors.name(store, &k.created_by)?,
                    review: k.needs_review,
                    aliases: k.aliases,
                    ..hit(k.title, k.body, &k.updated_at)
                }),
                None => None,
            }
        }
        HitKind::Habit => store
            .get_habit(&found.ref_id)?
            .filter(|h| h.in_effect())
            .map(|h| {
                let mut body = h.content.clone();
                if !h.rationale.trim().is_empty() {
                    body.push_str(&format!("\n({})", h.rationale.trim()));
                }
                if !h.applicability.occasion.trim().is_empty() {
                    body.push_str(&format!("\n(when: {})", h.applicability.occasion.trim()));
                }
                hit(h.key, body, &h.updated_at)
            }),
        HitKind::BotMemory => store
            .get_bot_memory(&found.ref_id)?
            .map(|m| hit(m.title, m.body, &m.updated_at)),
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
                hit(w.title, body, &w.updated_at)
            }),
        HitKind::Episode => store.get_episode(&found.ref_id)?.map(|e| {
            // Raw words leave FULI only with secrets blanked out.
            let prompt = redact_secrets(e.prompt.trim()).into_owned();
            let reply = redact_secrets(e.reply.trim()).into_owned();
            let title = first_chars(&prompt, TURN_TITLE_CHARS);
            // Whole here, so the question is judged on all of it; clip_turns cuts it. What
            // the client put into the turn is named apart from the person's prompt.
            let mut body = format!(
                "prompt: {prompt}
reply: {reply}"
            );
            let added = redact_secrets(e.added.trim());
            if !added.is_empty() {
                body = format!(
                    "{body}
added by the client: {added}"
                );
            }
            RecallHit {
                by: e.client_id.clone(),
                ..hit(title, body, &e.started_at)
            }
        }),
        HitKind::SourceDoc => store.get_source_doc(&found.ref_id)?.map(|d| RecallHit {
            cite: d.uri.clone(),
            by: d.author.clone(),
            // The index also finds a document by its path.
            aliases: [d.rel_path]
                .into_iter()
                .filter(|p| !p.trim().is_empty())
                .collect(),
            ..hit(d.title, d.body, &d.updated_at)
        }),
    })
}

/// Applies to habit matches what `fuli_start` applies: a wider preference replaced by a
/// narrower one, or silenced by a hard rule, is not returned. Returns the groups of habit
/// ids that disagree, which the person has to settle.
fn settle_habits(
    store: &Store,
    scope: &RecallScope,
    hits: &mut Vec<RecallHit>,
) -> StoreResult<Vec<Vec<String>>> {
    if !hits.iter().any(|h| h.kind == HitKind::Habit) {
        return Ok(Vec::new());
    }
    let resolved =
        store.resolved_habits_for(scope.project_id.as_deref(), scope.bot_id.as_deref(), None)?;
    hits.retain(|h| {
        h.kind != HitKind::Habit
            || !(resolved.overridden_ids.contains(&h.id) || resolved.suppressed_ids.contains(&h.id))
    });
    Ok(resolved
        .conflicts
        .iter()
        .map(|c| c.candidates.iter().map(|h| h.id.clone()).collect())
        .collect())
}

/// Marks habits that disagree with each other. Returns whether any returned habit does.
fn mark_habit_conflicts(groups: &[Vec<String>], hits: &mut [RecallHit]) -> bool {
    let mut any = false;
    for hit in hits.iter_mut().filter(|h| h.kind == HitKind::Habit) {
        for group in groups.iter().filter(|g| g.contains(&hit.id)) {
            for other in group.iter().filter(|other| **other != hit.id) {
                if !hit.conflicts_with.contains(other) {
                    hit.conflicts_with.push(other.clone());
                }
                any = true;
            }
        }
    }
    any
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
            hit.conflicts_with.extend(others.iter().cloned());
        }
    }
    Ok(!pairs.is_empty())
}

/// Matches far weaker than the best keep their title only.
fn drop_weak_bodies(hits: &mut [RecallHit]) {
    let best = hits.iter().map(|h| h.score).fold(f64::MIN, f64::max);
    if best <= 0.0 {
        return;
    }
    for hit in hits
        .iter_mut()
        .filter(|h| h.score < best * BODY_SCORE_SHARE)
    {
        hit.body = None;
    }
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

/// Cuts raw turns down to what one is ever sent. Returns the ids of those cut.
fn clip_turns(hits: &mut [RecallHit]) -> Vec<String> {
    let mut cut = Vec::new();
    for hit in hits.iter_mut().filter(|h| h.kind == HitKind::Episode) {
        let Some(body) = hit.body.as_deref() else {
            continue;
        };
        if body.chars().count() > EPISODE_BODY_CHARS {
            hit.body = Some(first_chars(body, EPISODE_BODY_CHARS));
            cut.push(hit.id.clone());
        }
    }
    cut
}

/// How many pieces were sent as a title only or cut short, when reading them by id tells
/// more about the question than the bodies sent do (a word only in a title, or only in
/// the part held back); 0 when it would not.
fn worth_reading_by_id(
    query: &str,
    hits: &[RecallHit],
    cut_short: &[String],
    unmentioned_anywhere: &[String],
) -> usize {
    let not_whole = hits
        .iter()
        .filter(|h| h.body.is_none() || cut_short.contains(&h.id))
        .count();
    if not_whole == 0 {
        return 0;
    }
    let with_body: Vec<RecallHit> = hits.iter().filter(|h| h.body.is_some()).cloned().collect();
    match with_body.is_empty() || unmentioned(query, &with_body) != unmentioned_anywhere {
        true => not_whole,
        false => 0,
    }
}

struct Judged<'a> {
    hits: &'a [RecallHit],
    conflicts: bool,
    coverage: &'a Coverage,
    /// Pieces not sent whole that are worth reading by id.
    more_by_id: usize,
    /// Raw past conversation was part of this lookup.
    searched_turns: bool,
}

fn judge(j: &Judged<'_>) -> (EvidenceStatus, String) {
    let elsewhere = match j.searched_turns {
        false => "Try other words, or kinds [\"episode\"] for recent conversation.",
        true => {
            "Try other words; fuli_manage session.find also searches the clients' own past sessions."
        }
    };
    if j.hits.is_empty() {
        return (
            EvidenceStatus::Insufficient,
            format!("Nothing matched. Say you do not know instead of guessing. {elsewhere}"),
        );
    }
    if *j.coverage == Coverage::None {
        return (
            EvidenceStatus::Insufficient,
            format!(
                "The matches mention none of the words asked about; treat them as loosely related. {elsewhere}"
            ),
        );
    }
    let mut notes = Vec::new();
    let status = match j.conflicts {
        true => {
            notes.push(
                "Some pieces disagree (see conflicts_with). Show both and ask the person which holds."
                    .to_string(),
            );
            EvidenceStatus::Conflicting
        }
        false => EvidenceStatus::Found,
    };
    if *j.coverage == Coverage::Unknown {
        notes.push(
            "The words asked about are not near the start of a long piece; read it by id to see the rest."
                .to_string(),
        );
    }
    let review: Vec<&str> = j
        .hits
        .iter()
        .filter(|h| h.review)
        .map(|h| h.id.as_str())
        .collect();
    if !review.is_empty() {
        notes.push(format!(
            "Marked for checking: {}; ask the person before relying on it.",
            review.join(", ")
        ));
    }
    if j.more_by_id > 0 {
        notes.push(format!(
            "{} more sent as a title or cut short: read by id.",
            j.more_by_id
        ));
    }
    (status, notes.join(" "))
}

/// Recent turns that use the question's words, as titles only, for a default lookup that
/// found nothing in settled memory.
fn recent_turns(store: &Store, request: &RecallRequest) -> StoreResult<Vec<RecallHit>> {
    let filter = IndexFilter {
        project_id: request.scope.project_id.as_deref(),
        bot_id: request.scope.bot_id.as_deref(),
        kinds: &[HitKind::Episode],
        for_bot: request.for_bot,
    };
    let mut authors = Authors::default();
    let mut turns = Vec::new();
    for found in store.index_search(&request.query, &filter, RECENT_TURNS * 3)? {
        let Some(turn) = load(store, &found, &mut authors)? else {
            continue;
        };
        if term_coverage(&request.query, std::slice::from_ref(&turn)) == Coverage::None {
            continue;
        }
        turns.push(RecallHit { body: None, ..turn });
    }
    // Newest day first; within a day the better match first.
    turns.sort_by(|a, b| b.updated.cmp(&a.updated));
    turns.truncate(RECENT_TURNS);
    Ok(turns)
}

fn first_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte, _)) => format!("{}…", &text[..byte]),
        None => text.to_string(),
    }
}
