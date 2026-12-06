//! One tidying run for one project, start to finish: read the waiting turns, ask the
//! model once, check its answer, store what passed as proposals, apply the routine ones
//! under the person's policy, and mark the turns as read.

use thiserror::Error;

use fuli_domain::{
    ApplyDecision, ApplyPolicy, ModelSourceKind, Proposal, ProposalOp, TidyRun, TidyStatus,
    decide_apply,
};
use fuli_llm::{DecisionModel, LlmError};
use fuli_store::{ProposalInput, Store, StoreError, StoreResult, TidyRunResult};

use crate::apply::{BY_POLICY, apply_with_promotion};
use crate::check::{CheckLimits, CheckedOp, Rejected, check_answer, decide};
use crate::context::{
    known_memory, other_project_habits, said_no, suggestion_line, waiting_suggestions,
};
use crate::gate::TidyCaps;
use crate::hold::Holds;
use crate::prompt::{BatchContext, build_request};
use crate::spans::{SpanLimits, number_spans};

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
                ..Default::default()
            })
            .unwrap_or_default(),
        None => BatchContext::default(),
    };
    batch.waiting = waiting_suggestions(store, project_id, &sheet)?;
    batch.other_habits = other_project_habits(store, project_id, &sheet)?;
    let turned_down = said_no(store, project_id)?;
    batch.said_no = turned_down.iter().filter_map(suggestion_line).collect();
    let holds = Holds::load(store, project_id, &turned_down)?;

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

    let request = build_request(&sheet, &existing, &batch);
    let response = match model.decide(&request) {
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
        let mut settled = Settled::default();
        for op in checked.accepted {
            let mut decision = decide(&op, settings.policy);
            let held = holds.reason(s, &op)?;
            let mut input = proposal_input(op, project_id, &run.id);
            if let Some(why) = held {
                decision = ApplyDecision::AskPerson;
                settled
                    .notes
                    .push(format!("{} waits for the person: {why}", input.op));
                input.reason = format!("{} ({why})", input.reason).trim().to_string();
            }
            let proposal = s.add_proposal(&input)?;
            settle(s, proposal, decision, &mut settled);
        }
        // Lifting a habit to global applies by itself only from the person's own
        // "in this many projects" setting; by default it waits.
        for proposal in std::mem::take(&mut settled.promotions) {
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
            settle(s, proposal, decision, &mut settled);
        }
        let Settled {
            applied,
            waiting,
            mut notes,
            ..
        } = settled;
        let (tokens_in, tokens_out) = match (response.tokens_in, response.tokens_out) {
            (0, 0) => {
                notes.push("tokens estimated from the text size".into());
                (
                    estimate_tokens(&request.system) + estimate_tokens(&request.user),
                    estimate_tokens(&response.json.to_string()),
                )
            }
            (sent, got) => (sent as i64, got as i64),
        };
        s.mark_episodes_tidied(&sheet.episode_ids, &run.id)?;
        let run = s.finish_tidy_run(
            &run.id,
            &TidyRunResult {
                proposals_made: (applied.len() + waiting.len()) as i64,
                auto_applied: applied.len() as i64,
                rejected_by_checks: checked.rejected.len() as i64,
                tokens_in,
                tokens_out,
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

/// A rough token count for a source that reports none (a client run): about four bytes
/// a token, which is close for English and for Chinese in UTF-8 alike.
fn estimate_tokens(text: &str) -> i64 {
    text.len().div_ceil(4) as i64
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

/// Where the proposals of one run ended up.
#[derive(Default)]
struct Settled {
    applied: Vec<Proposal>,
    waiting: Vec<Proposal>,
    notes: Vec<String>,
    /// Suggestions to lift a habit to global that applying left behind.
    promotions: Vec<Proposal>,
}

/// Applies a stored proposal when the policy allows; one that cannot be applied (its
/// target changed meanwhile, say) is left for the person rather than failing the run.
fn settle(s: &Store, proposal: Proposal, decision: ApplyDecision, out: &mut Settled) {
    if decision == ApplyDecision::AskPerson {
        out.waiting.push(proposal);
        return;
    }
    match apply_with_promotion(s, &proposal.id, BY_POLICY) {
        Ok((done, promotion)) => {
            out.applied.push(done);
            out.promotions.extend(promotion);
        }
        Err(err) => {
            out.notes
                .push(format!("{} left for the person: {err}", proposal.op));
            out.waiting.push(proposal);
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
