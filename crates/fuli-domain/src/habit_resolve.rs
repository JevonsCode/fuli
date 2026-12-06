//! Works out which habits apply to a turn. Pure and deterministic.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::habit::{Habit, HabitClass};
use crate::identity::normalize_name_key;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HabitConflict {
    pub key: String,
    /// Plain words for the person.
    pub reason: String,
    pub candidates: Vec<Habit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedHabits {
    pub hard_rules: Vec<Habit>,
    pub preferences: Vec<Habit>,
    pub conflicts: Vec<HabitConflict>,
    /// Wider preferences replaced by a narrower one on the same key.
    pub overridden_ids: Vec<String>,
    /// Preferences dropped because a hard rule governs the same key.
    pub suppressed_ids: Vec<String>,
    /// Habits left out because the turn's kind of work did not match.
    pub excluded_by_occasion: usize,
}

/// Rules of the resolution:
///
/// 1. Only habits `in_effect` (active and stood behind by a person) count.
/// 2. A habit tied to kinds of work stays out when the turn's kind is known and differs;
///    an unknown kind leaves it in.
/// 3. Hard rules: no preference overrides one. Two hard rules on one key with different
///    wording are both withheld and shown as a conflict; neither wins silently.
/// 4. Preferences: dropped when a hard rule governs the key. Otherwise the narrowest
///    range wins (bot over project over global). Two different wordings in that same
///    narrowest range are a conflict.
pub fn resolve_habits(items: &[Habit], work_kind: Option<&str>) -> ResolvedHabits {
    let mut out = ResolvedHabits::default();
    let mut hard_by_key: BTreeMap<String, Vec<Habit>> = BTreeMap::new();
    let mut soft_by_key: BTreeMap<String, Vec<Habit>> = BTreeMap::new();

    for item in items {
        if !item.in_effect() {
            continue;
        }
        if !item.applicability.matches(work_kind) {
            out.excluded_by_occasion += 1;
            continue;
        }
        let bucket = match item.class {
            HabitClass::HardRule => &mut hard_by_key,
            HabitClass::Preference => &mut soft_by_key,
        };
        bucket
            .entry(item.key.clone())
            .or_default()
            .push(item.clone());
    }

    let mut hard_keys: HashSet<String> = HashSet::new();
    for (key, mut group) in hard_by_key {
        hard_keys.insert(key.clone());
        group.sort_by(|a, b| a.id.cmp(&b.id));
        if distinct_wordings(&group) > 1 {
            out.conflicts.push(HabitConflict {
                key,
                reason: "两条红线规矩内容冲突，需要你二选一。".to_string(),
                candidates: group,
            });
        } else if let Some(first) = group.into_iter().next() {
            out.hard_rules.push(first);
        }
    }

    for (key, mut group) in soft_by_key {
        if hard_keys.contains(&key) {
            out.suppressed_ids.extend(group.into_iter().map(|h| h.id));
            continue;
        }
        group.sort_by(|a, b| a.id.cmp(&b.id));
        let narrowest = group
            .iter()
            .map(|h| h.scope.narrowness())
            .max()
            .unwrap_or(0);
        let (winners, wider): (Vec<Habit>, Vec<Habit>) = group
            .into_iter()
            .partition(|h| h.scope.narrowness() == narrowest);
        out.overridden_ids.extend(wider.into_iter().map(|h| h.id));

        if distinct_wordings(&winners) > 1 {
            out.conflicts.push(HabitConflict {
                key,
                reason: "同一范围内有两条不一致的习惯，需要你确认留哪条。".to_string(),
                candidates: winners,
            });
        } else if let Some(first) = winners.into_iter().next() {
            out.preferences.push(first);
        }
    }

    out
}

fn distinct_wordings(group: &[Habit]) -> usize {
    group
        .iter()
        .map(|h| normalize_name_key(&h.content))
        .collect::<HashSet<_>>()
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::habit::{Applicability, HabitAspect, HabitAuthority, HabitScope, HabitStatus};

    fn habit(id: &str, scope: HabitScope, class: HabitClass, key: &str, content: &str) -> Habit {
        Habit {
            id: id.into(),
            scope,
            scope_id: match scope {
                HabitScope::Global => String::new(),
                HabitScope::Project => "p1".into(),
                HabitScope::Bot => "b1".into(),
            },
            class,
            aspect: if class == HabitClass::HardRule {
                HabitAspect::HardRule
            } else {
                HabitAspect::Taste
            },
            key: key.into(),
            content: content.into(),
            rationale: String::new(),
            applicability: Applicability::default(),
            authority: HabitAuthority::HumanConfirmed,
            status: HabitStatus::Active,
            revision: 1,
            created_at: "2026-12-05T00:00:00Z".into(),
            updated_at: "2026-12-05T00:00:00Z".into(),
        }
    }

    #[test]
    fn a_preference_never_overrides_a_hard_rule_on_the_same_key() {
        let items = vec![
            habit(
                "r1",
                HabitScope::Global,
                HabitClass::HardRule,
                "ui.shadows",
                "禁止装饰性阴影",
            ),
            habit(
                "r2",
                HabitScope::Bot,
                HabitClass::Preference,
                "ui.shadows",
                "卡片加柔和投影",
            ),
        ];
        let res = resolve_habits(&items, None);
        assert_eq!(res.hard_rules.len(), 1);
        assert!(res.preferences.is_empty());
        assert_eq!(res.suppressed_ids, vec!["r2"]);
    }

    #[test]
    fn two_hard_rules_that_disagree_are_both_withheld_and_shown() {
        let items = vec![
            habit(
                "r1",
                HabitScope::Global,
                HabitClass::HardRule,
                "code.lang",
                "全部中文注释",
            ),
            habit(
                "r2",
                HabitScope::Project,
                HabitClass::HardRule,
                "code.lang",
                "公开源码英文注释",
            ),
        ];
        let res = resolve_habits(&items, None);
        assert!(res.hard_rules.is_empty());
        assert_eq!(res.conflicts.len(), 1);
        assert_eq!(res.conflicts[0].candidates.len(), 2);
    }

    #[test]
    fn the_narrowest_preference_wins_bot_over_project_over_global() {
        let items = vec![
            habit(
                "g",
                HabitScope::Global,
                HabitClass::Preference,
                "reply.style",
                "简洁直给",
            ),
            habit(
                "p",
                HabitScope::Project,
                HabitClass::Preference,
                "reply.style",
                "简洁，附图",
            ),
            habit(
                "b",
                HabitScope::Bot,
                HabitClass::Preference,
                "reply.style",
                "只说结论",
            ),
        ];
        let res = resolve_habits(&items, None);
        assert_eq!(res.preferences.len(), 1);
        assert_eq!(res.preferences[0].id, "b");
        assert_eq!(res.overridden_ids, vec!["g", "p"]);

        let without_bot = resolve_habits(&items[..2], None);
        assert_eq!(without_bot.preferences[0].id, "p");
    }

    #[test]
    fn ai_proposals_and_pending_habits_never_take_effect() {
        let mut proposal = habit(
            "a",
            HabitScope::Project,
            HabitClass::Preference,
            "reply.emoji",
            "多用表情",
        );
        proposal.authority = HabitAuthority::AiProposal;
        let mut pending = habit(
            "b",
            HabitScope::Project,
            HabitClass::Preference,
            "reply.len",
            "长一点",
        );
        pending.status = HabitStatus::Pending;
        let res = resolve_habits(&[proposal, pending], None);
        assert!(res.preferences.is_empty() && res.hard_rules.is_empty());
    }

    #[test]
    fn a_habit_tied_to_a_kind_of_work_stays_out_of_other_work() {
        let mut prd = habit(
            "p",
            HabitScope::Project,
            HabitClass::Preference,
            "prd.format",
            "PRD 含竞品对比",
        );
        prd.applicability.work_kinds = vec!["prd".into()];
        let coding = resolve_habits(std::slice::from_ref(&prd), Some("coding"));
        assert!(coding.preferences.is_empty());
        assert_eq!(coding.excluded_by_occasion, 1);
        // Nothing says what the work is: the habit stays in and the bot judges.
        let unknown = resolve_habits(std::slice::from_ref(&prd), None);
        assert_eq!(unknown.excluded_by_occasion, 0);
        assert_eq!(unknown.preferences.len(), 1);
        assert_eq!(resolve_habits(&[prd], Some("PRD")).preferences.len(), 1);
    }
}
