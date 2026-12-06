//! One tidying run for one project, start to finish: read the waiting turns, ask the
//! model once, check its answer, store what passed as proposals, apply the routine ones
//! under the person's policy, and mark the turns as read.

use std::collections::HashSet;

use thiserror::Error;

use fuli_domain::{
    ApplyDecision, ApplyPolicy, EvidenceBasis, HabitScope, HabitStatus, HitKind, KnowledgeStatus,
    ModelSourceKind, Proposal, ProposalOp, ProposalStatus, TargetKind, TidyRun, TidyStatus,
    decide_apply,
};
use fuli_llm::{DecisionModel, LlmError};
use fuli_store::{IndexFilter, ProposalInput, Store, StoreError, StoreResult, TidyRunResult};

use crate::apply::{BY_POLICY, apply_proposal};
use crate::check::{CheckLimits, CheckedOp, Rejected, check_answer, decide};
use crate::gate::TidyCaps;
use crate::prompt::{BatchContext, ExistingMemory, build_request};
use crate::spans::{SpanLimits, SpanSheet, number_spans};

/// Everything the person can set about tidying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TidySettings {
    pub policy: ApplyPolicy,
    pub caps: TidyCaps,
    pub spans: SpanLimits,
    pub checks: CheckLimits,
    /// Known memories shown to the model so it updates instead of duplicating.
    pub max_known: usize,
    /// A habit active in this many projects is lifted to global without asking.
    /// 0 (the default) = always ask.
    pub promote_global_after: usize,
}

impl Default for TidySettings {
    fn default() -> Self {
        Self {
            policy: ApplyPolicy::AutoRoutine,
            caps: TidyCaps::default(),
            spans: SpanLimits::default(),
            checks: CheckLimits::default(),
            max_known: 40,
            promote_global_after: 0,
        }
    }
}

#[derive(Debug, Error)]
pub enum TidyError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The model could not answer, or its answer could not be used. The turns stay
    /// waiting; the caller decides from the kind of error whether to wait for the source
    /// or to retry this batch smaller (see `fuli_llm::is_source_trouble`).
    #[error("the tidying model could not answer: {0}")]
    Model(LlmError),
}

/// What one run did.
#[derive(Debug, Clone, PartialEq)]
pub struct TidyOutcome {
    pub run: TidyRun,
    /// In effect now; each can be undone.
    pub applied: Vec<Proposal>,
    /// Waiting for the person.
    pub waiting: Vec<Proposal>,
    /// Dropped by the checks.
    pub rejected: Vec<Rejected>,
    pub turns_read: usize,
    /// Turns that did not fit and wait for the next run.
    pub turns_left: usize,
}

/// Habits FULI may suggest lifting to global are found from this many projects up.
const PROMOTION_MIN_PROJECTS: usize = 2;
const KNOWN_SEARCH_SPANS: usize = 24;
const KNOWN_PER_SPAN: usize = 3;
/// Waiting suggestions looked at, and how many of them the model is shown.
const WAITING_SCAN: usize = 200;
const WAITING_SHOWN: usize = 30;

/// Tidies the waiting turns of one project (`None` = turns outside any project).
/// Returns `None` when nothing is waiting. The caller has already asked `gate::should_run`.
pub fn tidy_project(
    store: &Store,
    model: &dyn DecisionModel,
    source_kind: ModelSourceKind,
    project_id: Option<&str>,
    settings: &TidySettings,
) -> Result<Option<TidyOutcome>, TidyError> {
    let episodes = store.episodes_waiting(project_id, settings.caps.max_turns_per_run)?;
    if episodes.is_empty() {
        return Ok(None);
    }
    let sheet = number_spans(&episodes, &settings.spans);
    let turns_read = sheet.episode_ids.len();
    let turns_left = store
        .waiting_batches()?
        .iter()
        .find(|b| b.project_id.as_deref() == project_id)
        .map_or(0, |b| b.turns.saturating_sub(turns_read));
    let existing = known_memory(store, project_id, &sheet, settings.max_known)?;
    let mut batch = match project_id {
        Some(id) => store
            .get_project(id)?
            .map(|p| BatchContext {
                project_name: Some(p.name),
                project_description: p.description,
                waiting: Vec::new(),
            })
            .unwrap_or_default(),
        None => BatchContext::default(),
    };
    batch.waiting = waiting_suggestions(store, project_id)?;

    let run = store.start_tidy_run(source_kind, &model.name(), "")?;
    let result = |status, note: String| TidyRunResult {
        episodes_seen: turns_read as i64,
        proposals_made: 0,
        auto_applied: 0,
        rejected_by_checks: 0,
        tokens_in: 0,
        tokens_out: 0,
        status,
        note,
        model: String::new(),
    };

    let response = match model.decide(&build_request(&sheet, &existing, &batch)) {
        Ok(response) => response,
        Err(err) => {
            store.finish_tidy_run(&run.id, &result(TidyStatus::Failed, err.to_string()))?;
            return Err(TidyError::Model(err));
        }
    };
    let checked = check_answer(
        &response.json,
        &sheet,
        &existing,
        project_id.is_none(),
        &settings.checks,
    );
    // No list, or a list where nothing passed: the answer says nothing about the turns,
    // so they stay waiting. An empty list is a real answer ("nothing worth keeping").
    if checked.accepted.is_empty() && !checked.rejected.is_empty() {
        let why = unusable_answer(&checked.rejected);
        store.finish_tidy_run(&run.id, &result(TidyStatus::Failed, why.clone()))?;
        return Err(TidyError::Model(LlmError::BadOutput(why)));
    }

    let outcome = store.in_transaction(|s| {
        let mut applied = Vec::new();
        let mut waiting = Vec::new();
        let mut notes = Vec::new();
        for op in checked.accepted {
            let decision = decide(&op, settings.policy);
            let proposal = s.add_proposal(&proposal_input(op, project_id, &run.id))?;
            settle(
                s,
                proposal,
                decision,
                &mut applied,
                &mut waiting,
                &mut notes,
            );
        }
        for proposal in promotion_proposals(s, &applied, &run.id)? {
            let seen_in = proposal.payload["projects"].as_u64().unwrap_or(0) as usize;
            let decision = decide_apply(
                settings.policy,
                ProposalOp::PromoteHabit,
                true,
                proposal.basis,
                0,
                seen_in,
                settings.promote_global_after,
            );
            settle(
                s,
                proposal,
                decision,
                &mut applied,
                &mut waiting,
                &mut notes,
            );
        }
        s.mark_episodes_tidied(&sheet.episode_ids, &run.id)?;
        let run = s.finish_tidy_run(
            &run.id,
            &TidyRunResult {
                proposals_made: (applied.len() + waiting.len()) as i64,
                auto_applied: applied.len() as i64,
                rejected_by_checks: checked.rejected.len() as i64,
                tokens_in: response.tokens_in as i64,
                tokens_out: response.tokens_out as i64,
                model: response.model.clone(),
                ..result(TidyStatus::Done, notes.join("; "))
            },
        )?;
        Ok(TidyOutcome {
            run,
            applied,
            waiting,
            rejected: checked.rejected,
            turns_read,
            turns_left,
        })
    })?;
    Ok(Some(outcome))
}

/// Gives up on the turns tidying keeps failing on: the same turns a run would read now
/// are marked read under a Failed run whose note says why, so they show in the run
/// history instead of holding up the project for ever. Returns that run, or `None` when
/// nothing was waiting.
pub fn give_up_on_turns(
    store: &Store,
    source_kind: ModelSourceKind,
    source_name: &str,
    project_id: Option<&str>,
    settings: &TidySettings,
    why: &str,
) -> StoreResult<Option<TidyRun>> {
    let episodes = store.episodes_waiting(project_id, settings.caps.max_turns_per_run)?;
    if episodes.is_empty() {
        return Ok(None);
    }
    let sheet = number_spans(&episodes, &settings.spans);
    let run = store.start_tidy_run(source_kind, source_name, "")?;
    let note = format!(
        "skipped {} turns without tidying them, after failing on them several times: {why}",
        sheet.episode_ids.len()
    );
    store
        .in_transaction(|s| {
            s.mark_episodes_tidied(&sheet.episode_ids, &run.id)?;
            s.finish_tidy_run(
                &run.id,
                &TidyRunResult {
                    episodes_seen: sheet.episode_ids.len() as i64,
                    proposals_made: 0,
                    auto_applied: 0,
                    rejected_by_checks: 0,
                    tokens_in: 0,
                    tokens_out: 0,
                    status: TidyStatus::Failed,
                    note,
                    model: String::new(),
                },
            )
        })
        .map(Some)
}

/// Why an answer could not be used, short enough for a run note.
fn unusable_answer(rejected: &[Rejected]) -> String {
    let reasons: Vec<&str> = rejected.iter().take(3).map(|r| r.reason.as_str()).collect();
    format!(
        "nothing in the answer could be used ({} dropped: {})",
        rejected.len(),
        reasons.join("; ")
    )
}

/// Applies a stored proposal when the policy allows; one that cannot be applied (its
/// target changed meanwhile, say) is left for the person rather than failing the run.
fn settle(
    s: &Store,
    proposal: Proposal,
    decision: ApplyDecision,
    applied: &mut Vec<Proposal>,
    waiting: &mut Vec<Proposal>,
    notes: &mut Vec<String>,
) {
    if decision == ApplyDecision::AskPerson {
        waiting.push(proposal);
        return;
    }
    match apply_proposal(s, &proposal.id, BY_POLICY) {
        Ok(done) => applied.push(done),
        Err(err) => {
            notes.push(format!("{} left for the person: {err}", proposal.op));
            waiting.push(proposal);
        }
    }
}

fn proposal_input(op: CheckedOp, project_id: Option<&str>, run_id: &str) -> ProposalInput {
    ProposalInput {
        op: op.op,
        project_id: if op.is_global {
            None
        } else {
            project_id.map(str::to_string)
        },
        payload: op.payload,
        quotes: op.quotes,
        basis: op.basis,
        reason: op.reason,
        source: "tidy".into(),
        tidy_run_id: Some(run_id.to_string()),
    }
}

/// For each project habit this run put into effect: when the same habit is now active in
/// several projects, is not global yet and nobody was asked already, a proposal to lift it.
/// Found by counting, never by the model.
fn promotion_proposals(
    s: &Store,
    applied: &[Proposal],
    run_id: &str,
) -> StoreResult<Vec<Proposal>> {
    let mut out = Vec::new();
    for done in applied {
        if done.op != ProposalOp::AddHabit || done.project_id.is_none() {
            continue;
        }
        let Some(habit) = done
            .applied_id
            .as_deref()
            .map(|id| s.get_habit(id))
            .transpose()?
            .flatten()
        else {
            continue;
        };
        let projects = s.habit_project_spread(&habit.key)?;
        let already_global = s
            .list_habits(Some(HabitScope::Global), None, Some(HabitStatus::Active))?
            .iter()
            .any(|h| h.key.eq_ignore_ascii_case(&habit.key));
        let already_asked = s
            .list_proposals(Some(ProposalStatus::Pending), None, 500)?
            .iter()
            .any(|p| p.op == ProposalOp::PromoteHabit && p.payload["key"] == habit.key.as_str());
        if projects < PROMOTION_MIN_PROJECTS || already_global || already_asked {
            continue;
        }
        out.push(s.add_proposal(&ProposalInput {
            op: ProposalOp::PromoteHabit,
            project_id: None,
            payload: serde_json::json!({
                "target_id": habit.id,
                "key": habit.key,
                "content": habit.content,
                "projects": projects,
            }),
            quotes: Vec::new(),
            basis: EvidenceBasis::Repeated,
            // The window words this one from the payload (how many projects).
            reason: String::new(),
            source: "tidy".into(),
            tidy_run_id: Some(run_id.to_string()),
        })?);
    }
    Ok(out)
}

/// What already waits for the person's answer, for this project or for everything they
/// do, one line each. Without it a second run suggests again what the first one did.
fn waiting_suggestions(store: &Store, project_id: Option<&str>) -> StoreResult<Vec<String>> {
    let pending = store.list_proposals(Some(ProposalStatus::Pending), None, WAITING_SCAN)?;
    Ok(pending
        .iter()
        .filter(|p| p.project_id.is_none() || p.project_id.as_deref() == project_id)
        .filter_map(|p| {
            let text = |name: &str| p.payload[name].as_str().unwrap_or("").trim();
            let (name, rest) = match p.op {
                ProposalOp::AddHabit => (text("key"), text("content")),
                ProposalOp::AddKnowledge | ProposalOp::UpdateKnowledge => {
                    (text("title"), text("body"))
                }
                ProposalOp::AddWorkflow => (text("title"), text("summary")),
                _ => return None,
            };
            (!name.is_empty() || !rest.is_empty()).then(|| format!("{}: {name} | {rest}", p.op))
        })
        .take(WAITING_SHOWN)
        .collect())
}

/// Memory that already exists and is close to what the turns talk about, found by
/// searching with the pieces themselves. Only what is in effect is shown.
fn known_memory(
    store: &Store,
    project_id: Option<&str>,
    sheet: &SpanSheet,
    max: usize,
) -> StoreResult<Vec<ExistingMemory>> {
    let kinds = [HitKind::Knowledge, HitKind::Habit];
    let filter = IndexFilter {
        project_id,
        bot_id: None,
        kinds: &kinds,
        for_bot: true,
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for span in sheet.spans.iter().take(KNOWN_SEARCH_SPANS) {
        for found in store.index_search(&span.text, &filter, KNOWN_PER_SPAN)? {
            if out.len() >= max {
                return Ok(out);
            }
            if !seen.insert(found.ref_id.clone()) {
                continue;
            }
            let known = match found.kind {
                HitKind::Knowledge => store
                    .get_knowledge(&found.ref_id)?
                    .filter(|k| k.status == KnowledgeStatus::Active)
                    .map(|k| ExistingMemory {
                        is_global: k.is_global(),
                        id: k.id,
                        kind: TargetKind::Knowledge,
                        title: k.title,
                        gist: k.body,
                    }),
                HitKind::Habit => store
                    .get_habit(&found.ref_id)?
                    .filter(|h| h.in_effect())
                    .map(|h| ExistingMemory {
                        is_global: h.scope == HabitScope::Global,
                        id: h.id,
                        kind: TargetKind::Habit,
                        title: h.key,
                        gist: h.content,
                    }),
                _ => None,
            };
            out.extend(known);
        }
    }
    Ok(out)
}
