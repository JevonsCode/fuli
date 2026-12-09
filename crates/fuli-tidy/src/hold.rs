//! Checks by program that turn "apply now" into "ask the person". They only ever make
//! tidying stricter: what is held still becomes a suggestion, with the reason attached.

use std::collections::HashSet;

use fuli_domain::{HabitScope, KnowledgeStatus, Proposal, ProposalOp};
use fuli_store::{KnowledgeFilter, ProjectFilter, Store, StoreResult};

use crate::check::{CheckedOp, dedupe_key, dedupe_key_of};

/// Authors that mean the person wrote it themselves (a save in the window, an edit).
const PERSON_AUTHORS: [&str; 2] = ["person", "human"];

/// What one run compares new operations with, read once.
pub(crate) struct Holds {
    /// Keys of what the person turned down or took back.
    said_no: HashSet<String>,
    /// Folded titles of active knowledge, of this project and global.
    project_titles: HashSet<String>,
    global_titles: HashSet<String>,
    /// Keys of habits in effect, of this project and global.
    project_habits: HashSet<String>,
    global_habits: HashSet<String>,
}

impl Holds {
    pub(crate) fn load(
        store: &Store,
        project_id: Option<&str>,
        said_no: &[Proposal],
    ) -> StoreResult<Self> {
        let titles = |project: ProjectFilter| -> StoreResult<HashSet<String>> {
            Ok(store
                .list_knowledge(&KnowledgeFilter {
                    project,
                    status: Some(KnowledgeStatus::Active),
                    limit: Some(1000),
                })?
                .iter()
                .map(|k| fold(&k.title))
                .collect())
        };
        let habits = |scope: HabitScope, scope_id: Option<&str>| -> StoreResult<HashSet<String>> {
            Ok(store
                .list_habits(Some(scope), scope_id, None)?
                .iter()
                .filter(|h| h.in_effect())
                .map(|h| fold(&h.key))
                .collect())
        };
        Ok(Self {
            said_no: said_no
                .iter()
                .map(|p| dedupe_key_of(p.op, p.project_id.is_none(), &p.payload))
                .collect(),
            project_titles: match project_id {
                Some(id) => titles(ProjectFilter::Project(id.to_string()))?,
                None => HashSet::new(),
            },
            global_titles: titles(ProjectFilter::Global)?,
            project_habits: match project_id {
                Some(id) => habits(HabitScope::Project, Some(id))?,
                None => HashSet::new(),
            },
            global_habits: habits(HabitScope::Global, None)?,
        })
    }

    /// Why this operation must wait for the person, if it must.
    pub(crate) fn reason(
        &self,
        store: &Store,
        op: &CheckedOp,
    ) -> StoreResult<Option<&'static str>> {
        if self.said_no.contains(&dedupe_key(op)) {
            return Ok(Some("turned down before"));
        }
        let field = |name: &str| fold(op.payload[name].as_str().unwrap_or(""));
        Ok(match op.op {
            ProposalOp::AddKnowledge => {
                let titles = match op.is_global {
                    true => &self.global_titles,
                    false => &self.project_titles,
                };
                titles
                    .contains(&field("title"))
                    .then_some("an entry with this title is already kept")
            }
            ProposalOp::AddHabit => {
                let keys = match op.is_global {
                    true => &self.global_habits,
                    false => &self.project_habits,
                };
                keys.contains(&field("key"))
                    .then_some("it would replace a habit already in effect")
            }
            ProposalOp::UpdateKnowledge => {
                let target = op.payload["target_id"].as_str().unwrap_or("");
                person_wrote(store, target)?.then_some("it changes what the person wrote")
            }
            _ => None,
        })
    }
}

/// Whether the person wrote this knowledge or any version of it: an entry tidying or a
/// bot started is the person's too once they corrected it.
fn person_wrote(store: &Store, knowledge_id: &str) -> StoreResult<bool> {
    let by_person = |author: &str| PERSON_AUTHORS.contains(&author);
    if store
        .get_knowledge(knowledge_id)?
        .is_some_and(|k| by_person(&k.created_by))
    {
        return Ok(true);
    }
    Ok(store
        .knowledge_versions(knowledge_id)?
        .iter()
        .any(|v| by_person(&v.changed_by)))
}

/// Trimmed and lower-cased, so spelling the same name differently does not count.
fn fold(text: &str) -> String {
    text.trim().to_lowercase()
}
