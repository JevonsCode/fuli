//! Putting a proposal into effect, and taking it back. Used the same way whether FULI
//! applied it under the person's policy, the person approved it, or a bot saved it.
//! Every change keeps what it replaced, so undo never has to guess.

use serde_json::Value;

use fuli_domain::{
    Applicability, EdgeKind, HabitAspect, HabitAuthority, HabitClass, HabitScope, HabitStatus,
    KnowledgeKind, Proposal, ProposalOp, ProposalStatus, TargetKind, WorkflowStatus,
};
use fuli_store::{HabitInput, KnowledgeInput, Store, StoreError, StoreResult, WorkflowInput};

use crate::promote::suggest_promotion;

/// `decided_by` when the person approved it.
pub const BY_HUMAN: &str = "human";
/// `decided_by` when FULI applied it under the person's standing policy.
pub const BY_POLICY: &str = "policy";

/// Applies a proposal that is pending (or was rejected or undone before), all or nothing.
/// A project habit put into effect may leave a new suggestion to lift it to global (see
/// `promote`), waiting for the person.
pub fn apply_proposal(store: &Store, proposal_id: &str, decided_by: &str) -> StoreResult<Proposal> {
    apply_with_promotion(store, proposal_id, decided_by).map(|(applied, _)| applied)
}

/// `apply_proposal`, also returning the suggestion to lift a habit to global that it
/// left, so tidying can apply that one too when the person's setting allows.
pub(crate) fn apply_with_promotion(
    store: &Store,
    proposal_id: &str,
    decided_by: &str,
) -> StoreResult<(Proposal, Option<Proposal>)> {
    store.in_transaction(|s| {
        let proposal = require(s, proposal_id)?;
        if proposal.status == ProposalStatus::Applied {
            return Err(invalid(format!(
                "proposal {proposal_id} is already applied"
            )));
        }
        let (kind, id) = apply_op(s, &proposal, decided_by)?;
        let applied = s.mark_proposal_applied(
            proposal_id,
            Some(kind),
            Some(&id),
            decided_by == BY_POLICY,
            decided_by,
        )?;
        let promotion = match (proposal.op, s.get_habit(&id)?) {
            (ProposalOp::AddHabit, Some(habit)) => {
                suggest_promotion(s, &habit, proposal.tidy_run_id.as_deref())?
            }
            _ => None,
        };
        Ok((applied, promotion))
    })
}

/// Takes an applied proposal back. What it made is switched off, not erased, so the
/// history still shows it; what it replaced is put back.
pub fn undo_proposal(store: &Store, proposal_id: &str) -> StoreResult<Proposal> {
    store.in_transaction(|s| {
        let proposal = require(s, proposal_id)?;
        if proposal.status != ProposalStatus::Applied {
            return Err(invalid(format!("proposal {proposal_id} is not applied")));
        }
        undo_op(s, &proposal)?;
        s.mark_proposal_undone(proposal_id)
    })
}

fn apply_op(s: &Store, proposal: &Proposal, decided_by: &str) -> StoreResult<(TargetKind, String)> {
    let p = &proposal.payload;
    match proposal.op {
        ProposalOp::AddKnowledge => {
            let kind = KnowledgeKind::parse(text(p, "kind")).unwrap_or(KnowledgeKind::Fact);
            let saved = s.save_knowledge(&KnowledgeInput {
                project_id: proposal.project_id.clone(),
                kind,
                title: text(p, "title").to_string(),
                body: text(p, "body").to_string(),
                aliases: list(p, "aliases"),
                created_by: proposal.source.clone(),
                ..Default::default()
            })?;
            s.add_evidence(TargetKind::Knowledge, &saved.id, &proposal.quotes)?;
            Ok((TargetKind::Knowledge, saved.id))
        }
        ProposalOp::UpdateKnowledge => {
            let current = s
                .get_knowledge(text(p, "target_id"))?
                .ok_or_else(|| missing("knowledge", text(p, "target_id")))?;
            let title = match text(p, "title") {
                "" => current.title.clone(),
                new => new.to_string(),
            };
            s.save_knowledge(&KnowledgeInput {
                id: Some(current.id.clone()),
                project_id: current.project_id.clone(),
                kind: current.kind,
                status: current.status,
                title,
                body: text(p, "body").to_string(),
                aliases: current.aliases.clone(),
                lang: current.lang.clone(),
                valid_from: None,
                created_by: proposal.source.clone(),
                change_reason: proposal.reason.clone(),
            })?;
            s.add_evidence(TargetKind::Knowledge, &current.id, &proposal.quotes)?;
            Ok((TargetKind::Knowledge, current.id))
        }
        ProposalOp::RetireKnowledge => {
            let id = text(p, "target_id");
            let replaced_by = Some(text(p, "replaced_by")).filter(|r| !r.is_empty());
            s.retire_knowledge(id, &proposal.reason, decided_by, replaced_by)?;
            s.add_evidence(TargetKind::Knowledge, id, &proposal.quotes)?;
            Ok((TargetKind::Knowledge, id.to_string()))
        }
        ProposalOp::AddHabit => {
            let (scope, scope_id) = match &proposal.project_id {
                Some(project) => (HabitScope::Project, project.clone()),
                None => (HabitScope::Global, String::new()),
            };
            let class = HabitClass::parse(text(p, "class")).unwrap_or(HabitClass::Preference);
            let input = HabitInput {
                id: None,
                scope,
                scope_id,
                class,
                aspect: HabitAspect::parse(text(p, "aspect")).unwrap_or(HabitAspect::Judgment),
                key: text(p, "key").to_string(),
                content: text(p, "content").to_string(),
                rationale: text(p, "rationale").to_string(),
                applicability: Applicability {
                    // Only suggestions made before kinds of work were dropped carry them.
                    work_kinds: list(p, "work_kinds"),
                    occasion: text(p, "occasion").to_string(),
                },
                // The policy only ever applies a habit the person said outright.
                authority: if decided_by == BY_POLICY {
                    HabitAuthority::HumanExplicit
                } else {
                    HabitAuthority::HumanConfirmed
                },
                status: HabitStatus::Active,
            };
            let saved = add_habit_replacing_same_key(s, &input)?;
            s.add_evidence(TargetKind::Habit, &saved, &proposal.quotes)?;
            Ok((TargetKind::Habit, saved))
        }
        ProposalOp::PromoteHabit => {
            let source = s
                .get_habit(text(p, "target_id"))?
                .ok_or_else(|| missing("habit", text(p, "target_id")))?;
            let input = HabitInput {
                id: None,
                scope: HabitScope::Global,
                scope_id: String::new(),
                class: source.class,
                aspect: source.aspect,
                key: source.key.clone(),
                content: source.content.clone(),
                rationale: source.rationale.clone(),
                applicability: source.applicability.clone(),
                authority: HabitAuthority::HumanConfirmed,
                status: HabitStatus::Active,
            };
            let saved = add_habit_replacing_same_key(s, &input)?;
            s.add_edge(
                TargetKind::Habit,
                &saved,
                TargetKind::Habit,
                &source.id,
                EdgeKind::DerivedFrom,
                "promoted",
            )?;
            Ok((TargetKind::Habit, saved))
        }
        ProposalOp::AddWorkflow => {
            let saved = s.save_workflow(&WorkflowInput {
                project_id: proposal.project_id.clone(),
                title: text(p, "title").to_string(),
                summary: text(p, "summary").to_string(),
                steps: list(p, "steps"),
                status: WorkflowStatus::Active,
                ..Default::default()
            })?;
            s.add_evidence(TargetKind::Workflow, &saved.id, &proposal.quotes)?;
            Ok((TargetKind::Workflow, saved.id))
        }
        ProposalOp::FlagConflict => {
            let (kind, id) = conflict_target(p)?;
            if let Some((other_kind, other_id)) = conflict_other(p) {
                s.add_edge(
                    kind,
                    &id,
                    other_kind,
                    &other_id,
                    EdgeKind::ConflictsWith,
                    text(p, "note"),
                )?;
            }
            if kind == TargetKind::Knowledge {
                s.set_knowledge_needs_review(&id, true)?;
            }
            Ok((kind, id))
        }
    }
}

fn undo_op(s: &Store, proposal: &Proposal) -> StoreResult<()> {
    let id = proposal.applied_id.as_deref().ok_or_else(|| {
        invalid(format!(
            "proposal {} does not say what it applied",
            proposal.id
        ))
    })?;
    let p = &proposal.payload;
    match proposal.op {
        ProposalOp::AddKnowledge => {
            s.retire_knowledge(id, "taken back", BY_HUMAN, None)?;
        }
        ProposalOp::UpdateKnowledge => {
            let current = s
                .get_knowledge(id)?
                .ok_or_else(|| missing("knowledge", id))?;
            if current.body != text(p, "body") {
                return Err(invalid(format!(
                    "knowledge {id} was changed again after this proposal; edit it directly"
                )));
            }
            let before = s
                .knowledge_versions(id)?
                .into_iter()
                .max_by_key(|v| v.revision)
                .ok_or_else(|| invalid(format!("knowledge {id} has no earlier version")))?;
            s.save_knowledge(&KnowledgeInput {
                id: Some(current.id.clone()),
                project_id: current.project_id.clone(),
                kind: current.kind,
                status: before.status,
                title: before.title,
                body: before.body,
                aliases: current.aliases.clone(),
                lang: current.lang.clone(),
                valid_from: None,
                created_by: BY_HUMAN.into(),
                change_reason: "taken back".into(),
            })?;
        }
        ProposalOp::RetireKnowledge => {
            s.restore_knowledge(id)?;
        }
        ProposalOp::AddHabit | ProposalOp::PromoteHabit => {
            s.set_habit_status(id, HabitStatus::Disabled)?;
            // Bring back the habit this one had replaced.
            for edge in s.edges_from(TargetKind::Habit, id)? {
                if edge.kind == EdgeKind::Supersedes && edge.dst_kind == TargetKind::Habit {
                    s.set_habit_status(&edge.dst_id, HabitStatus::Active)?;
                    s.remove_edge(&edge.id)?;
                }
            }
        }
        ProposalOp::AddWorkflow => {
            s.set_workflow_status(id, WorkflowStatus::Retired)?;
        }
        ProposalOp::FlagConflict => {
            let (kind, _) = conflict_target(p)?;
            if let Some((_, other_id)) = conflict_other(p) {
                let edges = s
                    .edges_from(kind, id)?
                    .into_iter()
                    .chain(s.edges_to(kind, id)?);
                for edge in edges {
                    let joins_other = edge.src_id == other_id || edge.dst_id == other_id;
                    if edge.kind == EdgeKind::ConflictsWith && joins_other {
                        s.remove_edge(&edge.id)?;
                    }
                }
            }
            if kind == TargetKind::Knowledge {
                s.set_knowledge_needs_review(id, false)?;
            }
        }
    }
    Ok(())
}

/// Adds a habit. An active habit with the same key in the same range is switched off and
/// linked as replaced, so two habits about one thing never both apply and undo can
/// bring the old one back. Returns the new habit's id.
fn add_habit_replacing_same_key(s: &Store, input: &HabitInput) -> StoreResult<String> {
    let scope_id = (input.scope != HabitScope::Global).then_some(input.scope_id.as_str());
    let replaced: Vec<String> = s
        .list_habits(Some(input.scope), scope_id, Some(HabitStatus::Active))?
        .into_iter()
        .filter(|h| h.key.eq_ignore_ascii_case(input.key.trim()))
        .map(|h| h.id)
        .collect();
    let saved = s.save_habit(input)?;
    for old in replaced {
        s.set_habit_status(&old, HabitStatus::Disabled)?;
        s.add_edge(
            TargetKind::Habit,
            &saved.id,
            TargetKind::Habit,
            &old,
            EdgeKind::Supersedes,
            "",
        )?;
    }
    Ok(saved.id)
}

fn conflict_target(p: &Value) -> StoreResult<(TargetKind, String)> {
    let kind = TargetKind::parse(text(p, "target_kind"))
        .ok_or_else(|| invalid("a conflict needs a target kind".into()))?;
    Ok((kind, text(p, "target_id").to_string()))
}

fn conflict_other(p: &Value) -> Option<(TargetKind, String)> {
    let kind = TargetKind::parse(text(p, "other_kind"))?;
    let id = text(p, "other_id");
    (!id.is_empty()).then(|| (kind, id.to_string()))
}

fn require(s: &Store, proposal_id: &str) -> StoreResult<Proposal> {
    s.get_proposal(proposal_id)?
        .ok_or_else(|| missing("proposal", proposal_id))
}

fn text<'a>(payload: &'a Value, field: &str) -> &'a str {
    payload
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
}

fn list(payload: &Value, field: &str) -> Vec<String> {
    payload
        .get(field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn invalid(message: String) -> StoreError {
    StoreError::InvalidInput(message)
}

fn missing(what: &str, id: &str) -> StoreError {
    StoreError::NotFound(format!("{what} {id}"))
}
