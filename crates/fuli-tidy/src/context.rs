//! What the model is shown besides the turns: the memory that already exists near them,
//! what waits for the person, and what the person said no to. Without it a run adds a
//! second copy of what is kept, or suggests again what was turned down.

use std::collections::HashSet;

use fuli_domain::{
    HabitScope, HitKind, KnowledgeStatus, Proposal, ProposalOp, ProposalStatus, TargetKind,
};
use fuli_store::{IndexFilter, Store, StoreResult};

use crate::prompt::ExistingMemory;
use crate::spans::{SpanSheet, Speaker};

const KNOWN_PER_SPAN: usize = 3;
/// Waiting suggestions looked at, and how many of them the model is shown.
const WAITING_SCAN: usize = 200;
const WAITING_SHOWN: usize = 30;
/// Suggestions the person turned down or took back, looked at and shown.
const SAID_NO_SCAN: usize = 200;
const SAID_NO_SHOWN: usize = 20;
/// Habits of other projects shown so the same habit gets the same key everywhere.
const OTHER_HABITS_SHOWN: usize = 8;
const OTHER_HABITS_PER_TURN: usize = 6;

/// What already waits for the person's answer, for this project or for everything they
/// do, one line each. Those resting on the turns being read come first, so the model
/// sees what was already suggested from these very words.
pub(crate) fn waiting_suggestions(
    store: &Store,
    project_id: Option<&str>,
    sheet: &SpanSheet,
) -> StoreResult<Vec<String>> {
    let pending = store.list_proposals(Some(ProposalStatus::Pending), None, WAITING_SCAN)?;
    let mut related: Vec<&Proposal> = pending
        .iter()
        .filter(|p| p.project_id.is_none() || p.project_id.as_deref() == project_id)
        .collect();
    // A stable sort keeps newest first within each group.
    related.sort_by_key(|p| {
        !p.quotes
            .iter()
            .any(|q| sheet.episode_ids.contains(&q.episode_id))
    });
    Ok(related
        .into_iter()
        .filter_map(suggestion_line)
        .take(WAITING_SHOWN)
        .collect())
}

/// The suggestions the person rejected or took back, for this project or for
/// everything, newest first.
pub(crate) fn said_no(store: &Store, project_id: Option<&str>) -> StoreResult<Vec<Proposal>> {
    let mut out = Vec::new();
    for status in [ProposalStatus::Rejected, ProposalStatus::Undone] {
        out.extend(
            store
                .list_proposals(Some(status), None, SAID_NO_SCAN)?
                .into_iter()
                .filter(|p| p.project_id.is_none() || p.project_id.as_deref() == project_id),
        );
    }
    out.sort_by(|a, b| {
        let when = |p: &Proposal| p.decided_at.clone().unwrap_or_else(|| p.created_at.clone());
        when(b).cmp(&when(a))
    });
    out.truncate(SAID_NO_SHOWN);
    Ok(out)
}

/// One plain line for a suggestion: what it is, its name and the start of its text.
pub(crate) fn suggestion_line(p: &Proposal) -> Option<String> {
    let text = |name: &str| p.payload[name].as_str().unwrap_or("").trim();
    let (name, rest) = match p.op {
        ProposalOp::AddHabit => (text("key"), text("content")),
        ProposalOp::AddKnowledge | ProposalOp::UpdateKnowledge => (text("title"), text("body")),
        ProposalOp::AddWorkflow => (text("title"), text("summary")),
        _ => return None,
    };
    (!name.is_empty() || !rest.is_empty()).then(|| format!("{}: {name} | {rest}", p.op))
}

/// Memory that already exists and is close to what the turns talk about. First what
/// already rests on these very turns, then what a search with each turn's opening words
/// finds. Only what is in effect is shown.
pub(crate) fn known_memory(
    store: &Store,
    project_id: Option<&str>,
    sheet: &SpanSheet,
    max: usize,
) -> StoreResult<Vec<ExistingMemory>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (kind, id) in store.targets_citing_episodes(&sheet.episode_ids)? {
        if out.len() >= max {
            return Ok(out);
        }
        if seen.insert(id.clone())
            && let Some(known) = in_reach(store, kind, &id, project_id)?
        {
            out.push(known);
        }
    }

    let kinds = [HitKind::Knowledge, HitKind::Habit];
    let filter = IndexFilter {
        project_id,
        bot_id: None,
        kinds: &kinds,
        for_bot: true,
    };
    for query in turn_openings(sheet) {
        for found in store.index_search(query, &filter, KNOWN_PER_SPAN)? {
            if out.len() >= max {
                return Ok(out);
            }
            let kind = match found.kind {
                HitKind::Knowledge => TargetKind::Knowledge,
                HitKind::Habit => TargetKind::Habit,
                _ => continue,
            };
            if seen.insert(found.ref_id.clone())
                && let Some(known) = in_reach(store, kind, &found.ref_id, project_id)?
            {
                out.push(known);
            }
        }
    }
    Ok(out)
}

/// Habits in effect in OTHER projects that the turns' words come close to, one plain
/// line each (`key | first words`). The model may reuse their keys but never target them;
/// counting how many projects share a key stays with the program.
pub(crate) fn other_project_habits(
    store: &Store,
    project_id: Option<&str>,
    sheet: &SpanSheet,
) -> StoreResult<Vec<String>> {
    let kinds = [HitKind::Habit];
    let everywhere = IndexFilter {
        project_id: None,
        bot_id: None,
        kinds: &kinds,
        for_bot: false,
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for query in turn_openings(sheet) {
        for found in store.index_search(query, &everywhere, OTHER_HABITS_PER_TURN)? {
            if out.len() >= OTHER_HABITS_SHOWN {
                return Ok(out);
            }
            let elsewhere = found
                .project_id
                .as_deref()
                .is_some_and(|p| Some(p) != project_id);
            if !elsewhere || !seen.insert(found.ref_id.clone()) {
                continue;
            }
            let habit = store
                .get_habit(&found.ref_id)?
                .filter(|h| h.in_effect() && h.scope == HabitScope::Project);
            if let Some(h) = habit {
                out.push(format!("{} | {}", h.key, h.content));
            }
        }
    }
    Ok(out)
}

/// One search text per turn: the person's first piece, or the turn's first piece when
/// the person said nothing. A long first turn then cannot use up every search.
fn turn_openings(sheet: &SpanSheet) -> Vec<&str> {
    sheet
        .episode_ids
        .iter()
        .filter_map(|episode| {
            let mut pieces = sheet.spans.iter().filter(|s| &s.episode_id == episode);
            let first = pieces.clone().next()?;
            let person = pieces.find(|s| s.speaker == Speaker::Person);
            Some(person.unwrap_or(first).text.as_str())
        })
        .collect()
}

/// A known memory the model may target: in effect, and of this project or global.
fn in_reach(
    store: &Store,
    kind: TargetKind,
    id: &str,
    project_id: Option<&str>,
) -> StoreResult<Option<ExistingMemory>> {
    Ok(match kind {
        TargetKind::Knowledge => store
            .get_knowledge(id)?
            .filter(|k| k.status == KnowledgeStatus::Active)
            .filter(|k| k.project_id.is_none() || k.project_id.as_deref() == project_id)
            .map(|k| ExistingMemory {
                is_global: k.is_global(),
                id: k.id,
                kind: TargetKind::Knowledge,
                title: k.title,
                gist: k.body,
                updated: day(&k.updated_at),
            }),
        TargetKind::Habit => store
            .get_habit(id)?
            .filter(|h| h.in_effect())
            .filter(|h| match h.scope {
                HabitScope::Global => true,
                HabitScope::Project => Some(h.scope_id.as_str()) == project_id,
                HabitScope::Bot => false,
            })
            .map(|h| ExistingMemory {
                is_global: h.scope == HabitScope::Global,
                id: h.id,
                kind: TargetKind::Habit,
                title: h.key,
                gist: h.content,
                updated: day(&h.updated_at),
            }),
        _ => None,
    })
}

/// The date part of a stored time.
pub(crate) fn day(time: &str) -> String {
    time.get(..10).unwrap_or(time).to_string()
}
