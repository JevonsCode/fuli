//! Lifting a habit to global: found by counting, never by the model. Whenever a project
//! habit goes into effect, whoever decided it, FULI looks whether the same habit now
//! holds in several projects and, if so, suggests making it hold everywhere.

use fuli_domain::{EvidenceBasis, Habit, HabitScope, Proposal, ProposalOp, ProposalStatus};
use fuli_store::{ProposalInput, Store, StoreResult};

/// Habits FULI may suggest lifting to global are found from this many projects up.
const PROMOTION_MIN_PROJECTS: usize = 2;

/// A suggestion to lift this project habit to global, stored as waiting for the person,
/// when the same habit is in effect in several projects, has no global habit under its
/// key yet (one the person switched off counts) and nobody was asked already, said no,
/// or took a lifting back. `None` otherwise.
pub(crate) fn suggest_promotion(
    s: &Store,
    habit: &Habit,
    tidy_run_id: Option<&str>,
) -> StoreResult<Option<Proposal>> {
    if habit.scope != HabitScope::Project || !habit.in_effect() {
        return Ok(None);
    }
    let key = habit.key.trim().to_lowercase();
    let projects = s.habit_project_spread(&key)?;
    if projects < PROMOTION_MIN_PROJECTS {
        return Ok(None);
    }
    // Any status: a global habit the person switched off is their answer too.
    let already_global = s
        .list_habits(Some(HabitScope::Global), None, None)?
        .iter()
        .any(|h| h.key.trim().to_lowercase() == key);
    if already_global || asked_before(s, &key)? {
        return Ok(None);
    }
    s.add_proposal(&ProposalInput {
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
        tidy_run_id: tidy_run_id.map(str::to_string),
    })
    .map(Some)
}

/// Whether lifting this key is already waiting for the person, or the person said no or
/// took it back.
fn asked_before(s: &Store, key: &str) -> StoreResult<bool> {
    let statuses = [
        ProposalStatus::Pending,
        ProposalStatus::Rejected,
        ProposalStatus::Undone,
    ];
    Ok(s.proposals_in_reach(&statuses, None)?.iter().any(|p| {
        p.op == ProposalOp::PromoteHabit
            && p.payload["key"]
                .as_str()
                .is_some_and(|k| k.trim().to_lowercase() == key)
    }))
}
