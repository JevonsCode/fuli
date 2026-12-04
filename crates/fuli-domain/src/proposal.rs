//! What tidying (or a bot) proposes. A proposal is a decision about memory in a fixed
//! shape; code checks it before anything is written, and every applied one can be undone.

use serde::{Deserialize, Serialize};

use crate::evidence::{QuoteRef, TargetKind};
use crate::text_enum;

text_enum! {
    pub enum ProposalOp {
        AddKnowledge => "add_knowledge",
        UpdateKnowledge => "update_knowledge",
        RetireKnowledge => "retire_knowledge",
        AddHabit => "add_habit",
        /// Lift a project habit to global. Never applied without the person.
        PromoteHabit => "promote_habit",
        AddWorkflow => "add_workflow",
        /// Two memories disagree; the person picks.
        FlagConflict => "flag_conflict",
    }
}

text_enum! {
    pub enum ProposalStatus {
        /// Waiting for the person.
        Pending => "pending",
        Applied => "applied",
        Rejected => "rejected",
        /// Was applied, then taken back.
        Undone => "undone",
    }
}

text_enum! {
    /// How sure the evidence is, as the proposer states it and code re-checks it.
    pub enum EvidenceBasis {
        /// The person said it in so many words (a quote carries it).
        Stated => "stated",
        /// Seen several times, never said outright.
        Repeated => "repeated",
        /// Worked out by the model.
        Inferred => "inferred",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub op: ProposalOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The fields of the thing to add or change; shape depends on `op`.
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<QuoteRef>,
    pub basis: EvidenceBasis,
    /// Why, in plain words, for the person.
    pub reason: String,
    /// `tidy` or `bot:<id>`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tidy_run_id: Option<String>,
    pub status: ProposalStatus,
    /// True when FULI applied it without asking (always undoable).
    pub auto_applied: bool,
    /// What applying it created or changed, so it can be taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_kind: Option<TargetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_id: Option<String>,
    /// `human`, `policy` or empty while pending.
    pub decided_by: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
}

text_enum! {
    /// How much FULI applies on its own. Set by the person.
    pub enum ApplyPolicy {
        /// Everything waits for the person.
        AskAll => "ask_all",
        /// Routine, well-evidenced, project-level changes apply at once (undoable);
        /// everything else waits. The default.
        AutoRoutine => "auto_routine",
    }
}

/// What to do with a checked proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyDecision {
    ApplyNow,
    AskPerson,
}

/// The one place that decides whether a proposal may apply without the person.
///
/// Under `AutoRoutine`: a project-level fact with a checked quote applies; a project-level
/// habit the person stated outright applies. Global scope, promotion, retiring, conflicts,
/// workflows and anything inferred always wait. `promote_global_after` is the person's
/// own "promote once seen in N projects" setting; 0 (the default) means always ask.
pub fn decide_apply(
    policy: ApplyPolicy,
    op: ProposalOp,
    is_global: bool,
    basis: EvidenceBasis,
    verified_quotes: usize,
    projects_seen_in: usize,
    promote_global_after: usize,
) -> ApplyDecision {
    if policy == ApplyPolicy::AskAll {
        return ApplyDecision::AskPerson;
    }
    match op {
        ProposalOp::AddKnowledge | ProposalOp::UpdateKnowledge
            if !is_global && verified_quotes > 0 && basis != EvidenceBasis::Inferred =>
        {
            ApplyDecision::ApplyNow
        }
        ProposalOp::AddHabit
            if !is_global && verified_quotes > 0 && basis == EvidenceBasis::Stated =>
        {
            ApplyDecision::ApplyNow
        }
        ProposalOp::PromoteHabit
            if promote_global_after > 0 && projects_seen_in >= promote_global_after =>
        {
            ApplyDecision::ApplyNow
        }
        _ => ApplyDecision::AskPerson,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(op: ProposalOp, global: bool, basis: EvidenceBasis, quotes: usize) -> ApplyDecision {
        decide_apply(ApplyPolicy::AutoRoutine, op, global, basis, quotes, 0, 0)
    }

    #[test]
    fn project_facts_with_a_checked_quote_apply_and_everything_riskier_waits() {
        use ApplyDecision::*;
        use EvidenceBasis::*;
        use ProposalOp::*;
        assert_eq!(decide(AddKnowledge, false, Stated, 1), ApplyNow);
        assert_eq!(decide(AddKnowledge, false, Repeated, 2), ApplyNow);
        assert_eq!(decide(AddKnowledge, false, Stated, 0), AskPerson);
        assert_eq!(decide(AddKnowledge, false, Inferred, 3), AskPerson);
        assert_eq!(decide(AddKnowledge, true, Stated, 1), AskPerson);
        assert_eq!(decide(AddHabit, false, Stated, 1), ApplyNow);
        assert_eq!(decide(AddHabit, false, Repeated, 5), AskPerson);
        assert_eq!(decide(RetireKnowledge, false, Stated, 1), AskPerson);
        assert_eq!(decide(FlagConflict, false, Stated, 1), AskPerson);
        assert_eq!(decide(AddWorkflow, false, Repeated, 3), AskPerson);
    }

    #[test]
    fn promotion_to_global_asks_unless_the_person_set_a_threshold() {
        use ApplyDecision::*;
        let ask = decide_apply(
            ApplyPolicy::AutoRoutine,
            ProposalOp::PromoteHabit,
            true,
            EvidenceBasis::Repeated,
            3,
            5,
            0,
        );
        assert_eq!(ask, AskPerson);
        let auto = decide_apply(
            ApplyPolicy::AutoRoutine,
            ProposalOp::PromoteHabit,
            true,
            EvidenceBasis::Repeated,
            3,
            3,
            3,
        );
        assert_eq!(auto, ApplyNow);
    }

    #[test]
    fn ask_all_never_applies_anything() {
        let d = decide_apply(
            ApplyPolicy::AskAll,
            ProposalOp::AddKnowledge,
            false,
            EvidenceBasis::Stated,
            2,
            0,
            0,
        );
        assert_eq!(d, ApplyDecision::AskPerson);
    }
}
