//! Forgetting a memory and what was worked out from it.
//!
//! The forgotten memory goes (knowledge retired, habit disabled, workflow retired, bot
//! note or episode deleted). Then every memory derived from it is looked at, following
//! `derived_from` edges backwards: one with no live source left goes too, one that still
//! rests on something else is only marked for review.

use std::collections::{HashSet, VecDeque};

use fuli_domain::{EdgeKind, HabitStatus, KnowledgeStatus, TargetKind, WorkflowStatus};

use crate::error::{StoreError, StoreResult};
use crate::store::{Store, not_found};

/// What `forget` changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForgetReport {
    /// Retired, disabled or deleted, the forgotten memory first.
    pub removed: Vec<(TargetKind, String)>,
    /// Still resting on another live source; marked for review instead.
    pub flagged: Vec<(TargetKind, String)>,
}

type Node = (TargetKind, String);

/// Kinds that are memory and can therefore be forgotten.
fn forgettable(kind: TargetKind) -> bool {
    matches!(
        kind,
        TargetKind::Knowledge
            | TargetKind::Habit
            | TargetKind::Workflow
            | TargetKind::BotMemory
            | TargetKind::Episode
    )
}

impl Store {
    /// Forgets a memory and follows what was derived from it, all in one transaction.
    pub fn forget(
        &self,
        target_kind: TargetKind,
        target_id: &str,
        reason: &str,
        by: &str,
    ) -> StoreResult<ForgetReport> {
        if !forgettable(target_kind) {
            return Err(StoreError::InvalidInput(format!(
                "a {} is not memory and cannot be forgotten",
                target_kind.as_str()
            )));
        }
        if !self.target_exists(target_kind, target_id)? {
            return Err(not_found(target_kind.as_str(), target_id));
        }
        self.in_transaction(|s| s.forget_inner((target_kind, target_id.to_string()), reason, by))
    }

    fn forget_inner(&self, start: Node, reason: &str, by: &str) -> StoreResult<ForgetReport> {
        let mut report = ForgetReport::default();
        let mut gone: HashSet<Node> = HashSet::new();
        let mut queue: VecDeque<Node> = VecDeque::from([start]);

        while let Some(node) = queue.pop_front() {
            if gone.contains(&node) {
                continue;
            }
            // Read the dependents before the node goes: deleting a row drops its edges.
            let dependents = self.derived_from(&node)?;
            self.remove_memory_inner(&node, reason, by)?;
            gone.insert(node.clone());
            report.flagged.retain(|f| *f != node);
            report.removed.push(node);

            for dependent in dependents {
                if gone.contains(&dependent) || !forgettable(dependent.0) {
                    continue;
                }
                if self.has_live_source(&dependent, &gone)? {
                    if !report.flagged.contains(&dependent) {
                        self.flag_memory_inner(&dependent)?;
                        report.flagged.push(dependent);
                    }
                } else {
                    queue.push_back(dependent);
                }
            }
        }
        Ok(report)
    }

    /// Memories that name `node` as a `derived_from` source.
    fn derived_from(&self, node: &Node) -> StoreResult<Vec<Node>> {
        Ok(self
            .edges_to(node.0, &node.1)?
            .into_iter()
            .filter(|e| e.kind == EdgeKind::DerivedFrom)
            .map(|e| (e.src_kind, e.src_id))
            .collect())
    }

    /// True when `node` still rests on a source that exists and was not forgotten now.
    fn has_live_source(&self, node: &Node, gone: &HashSet<Node>) -> StoreResult<bool> {
        for edge in self.edges_from(node.0, &node.1)? {
            if edge.kind != EdgeKind::DerivedFrom {
                continue;
            }
            let source = (edge.dst_kind, edge.dst_id);
            if !gone.contains(&source) && self.target_exists(source.0, &source.1)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Assumes a transaction.
    fn remove_memory_inner(&self, node: &Node, reason: &str, by: &str) -> StoreResult<()> {
        let id = node.1.as_str();
        match node.0 {
            TargetKind::Knowledge => {
                if self.require_knowledge(id)?.status != KnowledgeStatus::Retired {
                    self.retire_knowledge_inner(id, reason, by, None)?;
                }
            }
            TargetKind::Habit => {
                self.set_habit_status_inner(id, HabitStatus::Disabled)?;
            }
            TargetKind::Workflow => {
                self.set_workflow_status_inner(id, WorkflowStatus::Retired)?;
            }
            TargetKind::BotMemory => self.delete_bot_memory_inner(id)?,
            TargetKind::Episode => self.delete_episode_inner(id)?,
            TargetKind::WorkItem | TargetKind::Proposal => {}
        }
        Ok(())
    }

    /// Marks a memory for the person to look at again. Assumes a transaction.
    fn flag_memory_inner(&self, node: &Node) -> StoreResult<()> {
        let id = node.1.as_str();
        match node.0 {
            TargetKind::Knowledge => self.set_knowledge_needs_review(id, true)?,
            TargetKind::Habit if self.require_habit(id)?.status == HabitStatus::Active => {
                self.set_habit_status_inner(id, HabitStatus::Pending)?;
            }
            TargetKind::Workflow if self.require_workflow(id)?.status == WorkflowStatus::Active => {
                self.set_workflow_status_inner(id, WorkflowStatus::Proposed)?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;
    use crate::{EpisodeStart, HabitInput, IndexFilter, KnowledgeInput};

    fn episode(s: &Store, session: &str) -> String {
        s.begin_episode(&EpisodeStart {
            client_id: "codex".into(),
            session_id: session.into(),
            prompt: format!("prompt of {session}"),
            ..Default::default()
        })
        .unwrap();
        s.finish_episode("codex", session, "reply", &[], None)
            .unwrap()
            .id
    }

    fn knowledge(s: &Store, title: &str) -> String {
        s.save_knowledge(&KnowledgeInput {
            title: title.into(),
            body: "b".into(),
            ..Default::default()
        })
        .unwrap()
        .id
    }

    fn derive(s: &Store, src: (TargetKind, &str), dst: (TargetKind, &str)) {
        s.add_edge(src.0, src.1, dst.0, dst.1, EdgeKind::DerivedFrom, "")
            .unwrap();
    }

    #[test]
    fn a_memory_resting_on_one_source_goes_and_one_with_two_sources_is_only_flagged() {
        let s = store();
        let e1 = episode(&s, "s1");
        let e2 = episode(&s, "s2");
        let single = knowledge(&s, "single source fact");
        let double = knowledge(&s, "double source fact");
        let habit = s
            .save_habit(&HabitInput {
                key: "k".into(),
                content: "derived habit".into(),
                ..Default::default()
            })
            .unwrap()
            .id;
        derive(
            &s,
            (TargetKind::Knowledge, &single),
            (TargetKind::Episode, &e1),
        );
        derive(
            &s,
            (TargetKind::Knowledge, &double),
            (TargetKind::Episode, &e1),
        );
        derive(
            &s,
            (TargetKind::Knowledge, &double),
            (TargetKind::Episode, &e2),
        );
        derive(
            &s,
            (TargetKind::Habit, &habit),
            (TargetKind::Knowledge, &double),
        );
        derive(&s, (TargetKind::Habit, &habit), (TargetKind::Episode, &e2));

        let report = s
            .forget(TargetKind::Episode, &e1, "asked to forget", "human")
            .unwrap();
        assert_eq!(
            report.removed,
            vec![
                (TargetKind::Episode, e1.clone()),
                (TargetKind::Knowledge, single.clone())
            ]
        );
        assert_eq!(
            report.flagged,
            vec![(TargetKind::Knowledge, double.clone())]
        );
        assert!(s.get_episode(&e1).unwrap().is_none());
        assert_eq!(
            s.get_knowledge(&single).unwrap().unwrap().status,
            KnowledgeStatus::Retired
        );
        let kept = s.get_knowledge(&double).unwrap().unwrap();
        assert_eq!(kept.status, KnowledgeStatus::Active);
        assert!(kept.needs_review);
        assert_eq!(
            s.get_habit(&habit).unwrap().unwrap().status,
            HabitStatus::Active
        );
        assert!(
            s.index_search("single", &IndexFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn forgetting_cascades_through_a_chain_and_flags_habits_as_pending() {
        let s = store();
        let e1 = episode(&s, "s1");
        let e2 = episode(&s, "s2");
        let base = knowledge(&s, "base");
        let derived = knowledge(&s, "derived");
        let habit = s
            .save_habit(&HabitInput {
                key: "k".into(),
                content: "c".into(),
                ..Default::default()
            })
            .unwrap()
            .id;
        derive(
            &s,
            (TargetKind::Knowledge, &base),
            (TargetKind::Episode, &e1),
        );
        derive(
            &s,
            (TargetKind::Knowledge, &derived),
            (TargetKind::Knowledge, &base),
        );
        derive(
            &s,
            (TargetKind::Habit, &habit),
            (TargetKind::Knowledge, &derived),
        );
        derive(&s, (TargetKind::Habit, &habit), (TargetKind::Episode, &e2));

        let report = s.forget(TargetKind::Episode, &e1, "", "human").unwrap();
        assert_eq!(report.removed.len(), 3);
        assert_eq!(report.flagged, vec![(TargetKind::Habit, habit.clone())]);
        assert_eq!(
            s.get_habit(&habit).unwrap().unwrap().status,
            HabitStatus::Pending
        );
        assert_eq!(
            s.get_knowledge(&derived).unwrap().unwrap().status,
            KnowledgeStatus::Retired
        );
    }

    #[test]
    fn a_memory_flagged_early_is_removed_once_its_last_source_goes() {
        let s = store();
        let e1 = episode(&s, "s1");
        let middle = knowledge(&s, "middle");
        let last = knowledge(&s, "last");
        derive(
            &s,
            (TargetKind::Knowledge, &last),
            (TargetKind::Episode, &e1),
        );
        derive(
            &s,
            (TargetKind::Knowledge, &last),
            (TargetKind::Knowledge, &middle),
        );
        derive(
            &s,
            (TargetKind::Knowledge, &middle),
            (TargetKind::Episode, &e1),
        );

        let report = s.forget(TargetKind::Episode, &e1, "", "human").unwrap();
        assert!(report.flagged.is_empty(), "{report:?}");
        assert_eq!(report.removed.len(), 3);
    }

    #[test]
    fn a_cycle_of_derived_memories_terminates() {
        let s = store();
        let e1 = episode(&s, "s1");
        let a = knowledge(&s, "a");
        let b = knowledge(&s, "b");
        derive(&s, (TargetKind::Knowledge, &a), (TargetKind::Episode, &e1));
        derive(&s, (TargetKind::Knowledge, &a), (TargetKind::Knowledge, &b));
        derive(&s, (TargetKind::Knowledge, &b), (TargetKind::Knowledge, &a));

        let from_episode = s.forget(TargetKind::Episode, &e1, "", "human").unwrap();
        assert_eq!(
            from_episode.flagged,
            vec![(TargetKind::Knowledge, a.clone())]
        );

        let from_a = s.forget(TargetKind::Knowledge, &a, "", "human").unwrap();
        assert_eq!(
            from_a.removed,
            vec![
                (TargetKind::Knowledge, a.clone()),
                (TargetKind::Knowledge, b.clone())
            ]
        );
        assert!(from_a.flagged.is_empty());
    }

    #[test]
    fn a_bot_note_is_deleted_and_non_memory_targets_are_refused() {
        let s = store();
        let b = crate::test_support::bot(&s, "B");
        let note = s
            .save_bot_memory(&b.id, None, "note", "body", false)
            .unwrap();
        let report = s
            .forget(TargetKind::BotMemory, &note.id, "", "human")
            .unwrap();
        assert_eq!(
            report.removed,
            vec![(TargetKind::BotMemory, note.id.clone())]
        );
        assert!(s.get_bot_memory(&note.id).unwrap().is_none());
        assert!(matches!(
            s.forget(TargetKind::Proposal, "x", "", ""),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            s.forget(TargetKind::Knowledge, "missing", "", ""),
            Err(StoreError::NotFound(_))
        ));
    }
}
