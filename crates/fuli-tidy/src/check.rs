//! Checks the model's answer before anything is written. The model is trusted for
//! judgment only: every id it names must exist, every claim of "the person said so" is
//! re-checked against the cited words, and the evidence is copied from the numbered
//! pieces by code. What fails a check is dropped or made to wait for the person.

use std::collections::HashSet;

use serde_json::{Value, json};

use fuli_domain::{
    ApplyDecision, EvidenceBasis, HabitAspect, HabitClass, KNOWLEDGE_BODY_SOFT_LIMIT_CHARS,
    KnowledgeKind, ProposalOp, QuoteRef, TargetKind, contains_secret,
};

use crate::ops::{MODEL_OPS, RawOp};
use crate::prompt::ExistingMemory;
use crate::spans::{Span, SpanSheet, Speaker};

/// Size limits on one answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckLimits {
    /// Operations beyond this are dropped: one run should not flood the person.
    pub max_ops: usize,
    pub max_title_chars: usize,
    pub max_body_chars: usize,
    pub max_steps: usize,
    pub max_quotes_per_op: usize,
}

impl Default for CheckLimits {
    fn default() -> Self {
        Self {
            max_ops: 12,
            max_title_chars: 120,
            max_body_chars: KNOWLEDGE_BODY_SOFT_LIMIT_CHARS,
            max_steps: 20,
            max_quotes_per_op: 6,
        }
    }
}

/// An operation that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedOp {
    pub op: ProposalOp,
    pub is_global: bool,
    /// The fields of the thing to add or change; shape depends on `op`.
    pub payload: Value,
    /// Evidence, copied from the cited pieces.
    pub quotes: Vec<QuoteRef>,
    /// The basis after re-checking; may be weaker than the model claimed.
    pub basis: EvidenceBasis,
    pub reason: String,
    /// Set when the claimed basis did not hold up.
    pub downgraded: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// Position in the model's list.
    pub index: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checked {
    pub accepted: Vec<CheckedOp>,
    pub rejected: Vec<Rejected>,
}

/// Checks a whole answer. `existing` is exactly the list the model was shown; an id
/// outside it cannot be targeted. `batch_is_global` is true for turns outside any project.
pub fn check_answer(
    answer: &Value,
    sheet: &SpanSheet,
    existing: &[ExistingMemory],
    batch_is_global: bool,
    limits: &CheckLimits,
) -> Checked {
    let mut out = Checked::default();
    let Some(items) = answer.get("ops").and_then(Value::as_array) else {
        out.rejected.push(Rejected {
            index: 0,
            reason: "the answer has no `ops` list".into(),
        });
        return out;
    };
    let mut seen = HashSet::new();
    for (index, item) in items.iter().enumerate() {
        let verdict = if out.accepted.len() >= limits.max_ops {
            Err("over the per-run limit".to_string())
        } else {
            serde_json::from_value::<RawOp>(item.clone())
                .map_err(|e| format!("not an operation: {e}"))
                .and_then(|raw| check_one(&raw, sheet, existing, batch_is_global, limits))
        };
        match verdict {
            Ok(op) if seen.insert(dedupe_key(&op)) => out.accepted.push(op),
            Ok(_) => out.rejected.push(Rejected {
                index,
                reason: "says the same as an earlier operation".into(),
            }),
            Err(reason) => out.rejected.push(Rejected { index, reason }),
        }
    }
    out
}

fn check_one(
    raw: &RawOp,
    sheet: &SpanSheet,
    existing: &[ExistingMemory],
    batch_is_global: bool,
    limits: &CheckLimits,
) -> Result<CheckedOp, String> {
    let op = ProposalOp::parse(raw.op.trim())
        .filter(|op| MODEL_OPS.contains(op))
        .ok_or_else(|| format!("unknown operation `{}`", raw.op))?;

    let cited = cite(raw, sheet);
    if cited.is_empty() {
        return Err("cites no piece of the conversation that exists".into());
    }

    let title = clip(raw.title.trim(), limits.max_title_chars);
    let body = raw.body.trim();
    if body.chars().count() > limits.max_body_chars {
        return Err("too long; a memory should be one small piece".into());
    }
    let target = |kind: Option<TargetKind>| -> Result<&ExistingMemory, String> {
        existing
            .iter()
            .find(|m| m.id == raw.target_id.trim() && kind.is_none_or(|k| m.kind == k))
            .ok_or_else(|| {
                format!(
                    "targets `{}`, which was not among the known memory",
                    raw.target_id
                )
            })
    };
    let wants_global = batch_is_global || raw.scope.trim().eq_ignore_ascii_case("global");

    let (payload, is_global) = match op {
        ProposalOp::AddKnowledge => {
            let kind = match raw.kind.trim() {
                "" => KnowledgeKind::Fact,
                other => {
                    KnowledgeKind::parse(other).ok_or_else(|| format!("unknown kind `{other}`"))?
                }
            };
            require(&title, "title")?;
            require(body, "body")?;
            (
                json!({"kind": kind.as_str(), "title": title, "body": body, "aliases": clean_list(&raw.aliases, 8)}),
                wants_global,
            )
        }
        ProposalOp::UpdateKnowledge => {
            let known = target(Some(TargetKind::Knowledge))?;
            require(body, "body")?;
            (
                json!({"target_id": known.id, "title": title, "body": body}),
                known.is_global,
            )
        }
        ProposalOp::RetireKnowledge => {
            let known = target(Some(TargetKind::Knowledge))?;
            // The piece that now holds what this one said, when several are folded into one.
            let other = raw.other_id.trim();
            let replaced_by = match other {
                "" => None,
                _ => Some(
                    existing
                        .iter()
                        .find(|m| {
                            m.id == other && m.id != known.id && m.kind == TargetKind::Knowledge
                        })
                        .ok_or_else(|| {
                            format!("names `{other}` as the replacement, which is not other known knowledge")
                        })?,
                ),
            };
            (
                json!({"target_id": known.id, "replaced_by": replaced_by.map(|m| m.id.as_str())}),
                known.is_global,
            )
        }
        ProposalOp::AddHabit => {
            let class = match raw.habit_class.trim() {
                "" => HabitClass::Preference,
                other => HabitClass::parse(other)
                    .ok_or_else(|| format!("unknown habit class `{other}`"))?,
            };
            let aspect = match raw.habit_aspect.trim() {
                "" if class == HabitClass::HardRule => HabitAspect::HardRule,
                "" => HabitAspect::Judgment,
                other => HabitAspect::parse(other)
                    .ok_or_else(|| format!("unknown habit aspect `{other}`"))?,
            };
            let key = raw.habit_key.trim().to_lowercase();
            require(&key, "habit_key")?;
            require(body, "body")?;
            (
                json!({
                    "class": class.as_str(),
                    "aspect": aspect.as_str(),
                    "key": key,
                    "content": body,
                    "rationale": raw.reason.trim(),
                    "work_kinds": clean_list(&raw.work_kinds, 6),
                    "occasion": raw.occasion.trim(),
                }),
                wants_global,
            )
        }
        ProposalOp::AddWorkflow => {
            let steps = clean_list(&raw.steps, limits.max_steps);
            require(&title, "title")?;
            if steps.len() < 2 {
                return Err("a workflow needs at least two steps".into());
            }
            (
                json!({"title": title, "summary": body, "steps": steps}),
                wants_global,
            )
        }
        ProposalOp::FlagConflict => {
            let known = target(None)?;
            let other = raw.other_id.trim();
            let other = existing.iter().find(|m| !other.is_empty() && m.id == other);
            require(body, "body")?;
            (
                json!({
                    "target_kind": known.kind.as_str(),
                    "target_id": known.id,
                    "other_kind": other.map(|m| m.kind.as_str()),
                    "other_id": other.map(|m| m.id.as_str()),
                    "note": body,
                }),
                known.is_global,
            )
        }
        ProposalOp::PromoteHabit => unreachable!("filtered by MODEL_OPS"),
    };

    if contains_secret(&payload.to_string()) || contains_secret(&raw.reason) {
        return Err("looks like it holds a key or password".into());
    }

    let (basis, downgraded) = settle_basis(raw, op, &cited);
    let quotes = cited
        .iter()
        .take(limits.max_quotes_per_op)
        .map(|span| QuoteRef {
            episode_id: span.episode_id.clone(),
            text: span.text.clone(),
        })
        .collect();
    Ok(CheckedOp {
        op,
        is_global,
        payload,
        quotes,
        basis,
        reason: clip(raw.reason.trim(), 300),
        downgraded,
    })
}

/// The pieces an operation cites that really exist, each once, in the order given.
/// A piece holding a key or password is never used as evidence.
fn cite<'a>(raw: &RawOp, sheet: &'a SpanSheet) -> Vec<&'a Span> {
    let mut seen = HashSet::new();
    raw.spans
        .iter()
        .filter_map(|id| sheet.get(id))
        .filter(|span| !span.holds_secret())
        .filter(|span| seen.insert(span.id.as_str()))
        .collect()
}

/// Re-checks the claimed basis against the cited words.
///
/// `stated` holds only when the excerpt really appears in a cited piece (for a habit: in a
/// piece the person said); a misquoted `stated` falls to `inferred`, because a quote that
/// does not check out proves nothing. Only a claimed `repeated` may stay `repeated`, and
/// only when the pieces come from at least two turns.
fn settle_basis(raw: &RawOp, op: ProposalOp, cited: &[&Span]) -> (EvidenceBasis, Option<String>) {
    let claimed = EvidenceBasis::parse(raw.basis.trim()).unwrap_or(EvidenceBasis::Inferred);
    let turns: HashSet<&str> = cited.iter().map(|s| s.episode_id.as_str()).collect();
    let needs_person = op == ProposalOp::AddHabit;
    let carriers: Vec<&&Span> = cited
        .iter()
        .filter(|s| !needs_person || s.speaker == Speaker::Person)
        .collect();
    let excerpt = fold(&raw.excerpt);
    let carried = excerpt.chars().count() >= MIN_EXCERPT_CHARS
        && carriers
            .iter()
            .map(|s| fold(&s.text))
            .collect::<String>()
            .contains(&excerpt);

    let settled = match claimed {
        EvidenceBasis::Stated if carried => EvidenceBasis::Stated,
        EvidenceBasis::Repeated if turns.len() >= 2 => EvidenceBasis::Repeated,
        _ => EvidenceBasis::Inferred,
    };
    let note = (settled != claimed).then(|| {
        let why = match (claimed, needs_person) {
            (EvidenceBasis::Stated, true) => "the person's own cited words do not say it",
            (EvidenceBasis::Stated, false) => "the cited words do not say it",
            _ => "it was cited from a single turn",
        };
        format!("claimed {claimed}, kept as {settled}: {why}")
    });
    (settled, note)
}

/// Shorter excerpts match by accident too easily to prove anything.
const MIN_EXCERPT_CHARS: usize = 4;

/// Letters and digits only, lower-cased: a cheap model copying a sentence often changes
/// a comma or a space, and that should not count as a misquote.
fn fold(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn require(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("`{field}` is empty"));
    }
    Ok(())
}

fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte, _)) => text[..byte].trim_end().to_string(),
        None => text.to_string(),
    }
}

fn clean_list(items: &[String], max: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
        .take(max)
        .collect()
}

/// Two operations with the same key say the same thing.
pub(crate) fn dedupe_key(op: &CheckedOp) -> String {
    dedupe_key_of(op.op, op.is_global, &op.payload)
}

/// The same key for a stored proposal, so a new operation can be compared with what the
/// person already answered.
pub(crate) fn dedupe_key_of(op: ProposalOp, is_global: bool, payload: &Value) -> String {
    let pick = |name: &str| payload[name].as_str().unwrap_or("").trim().to_lowercase();
    let subject = match op {
        ProposalOp::AddHabit | ProposalOp::PromoteHabit => pick("key"),
        ProposalOp::AddKnowledge | ProposalOp::AddWorkflow => pick("title"),
        _ => pick("target_id"),
    };
    format!("{op}|{is_global}|{subject}")
}

impl CheckedOp {
    /// How many cited pieces back this operation.
    pub fn verified_quotes(&self) -> usize {
        self.quotes.len()
    }
}

/// Whether a checked operation may apply without the person, under their policy.
///
/// A hard rule always waits for the person, even when stated: the words in a prompt may
/// be pasted text or another bot's message, and a rule is pushed into every prompt.
pub fn decide(op: &CheckedOp, policy: fuli_domain::ApplyPolicy) -> ApplyDecision {
    let hard_rule = op.op == ProposalOp::AddHabit
        && op.payload["class"].as_str() == Some(HabitClass::HardRule.as_str());
    if hard_rule {
        return ApplyDecision::AskPerson;
    }
    fuli_domain::decide_apply(
        policy,
        op.op,
        op.is_global,
        op.basis,
        op.verified_quotes(),
        0,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spans::tests::episode;
    use crate::spans::{SpanLimits, number_spans};
    use fuli_domain::ApplyPolicy;

    /// S1 person (e1), S2 bot (e1), S3 person (e2), S4 bot (e2).
    fn sheet() -> SpanSheet {
        number_spans(
            &[
                episode(
                    "e1",
                    "发版前一定要先跑端到端测试，以后都这样。",
                    "好的，测试环境在 staging.example.test。",
                ),
                episode("e2", "再发一版", "先跑了端到端测试，通过后已发版。"),
            ],
            &SpanLimits::default(),
        )
    }

    fn known() -> Vec<ExistingMemory> {
        vec![
            ExistingMemory {
                id: "k-1".into(),
                kind: TargetKind::Knowledge,
                is_global: false,
                title: "测试环境地址".into(),
                gist: "旧地址".into(),
                updated: "2026-11-30".into(),
            },
            ExistingMemory {
                id: "k-2".into(),
                kind: TargetKind::Knowledge,
                is_global: false,
                title: "测试环境".into(),
                gist: "staging 环境".into(),
                updated: String::new(),
            },
            ExistingMemory {
                id: "h-1".into(),
                kind: TargetKind::Habit,
                is_global: true,
                title: "release.checks".into(),
                gist: "发版前不用测试".into(),
                updated: String::new(),
            },
        ]
    }

    fn run(ops: Value) -> Checked {
        check_answer(
            &json!({ "ops": ops }),
            &sheet(),
            &known(),
            false,
            &CheckLimits::default(),
        )
    }

    fn habit(spans: Value, excerpt: &str, basis: &str) -> Value {
        json!({
            "op": "add_habit", "scope": "project", "habit_class": "hard_rule",
            "habit_key": "Release.Checks", "body": "发版前先跑端到端测试",
            "spans": spans, "excerpt": excerpt, "basis": basis, "reason": "你明确说过",
        })
    }

    #[test]
    fn a_habit_the_person_stated_passes_and_carries_their_own_words_as_evidence() {
        let checked = run(json!([habit(
            json!(["S1"]),
            "发版前一定要先跑端到端测试,以后都这样",
            "stated"
        )]));
        assert!(checked.rejected.is_empty(), "{:?}", checked.rejected);
        let op = &checked.accepted[0];
        assert_eq!(op.basis, EvidenceBasis::Stated);
        assert_eq!(op.downgraded, None);
        assert_eq!(op.payload["key"], "release.checks");
        assert_eq!(op.payload["aspect"], "hard_rule");
        // The stored evidence is the original piece, not the model's slightly different copy.
        assert_eq!(
            op.quotes[0].text,
            "发版前一定要先跑端到端测试，以后都这样。"
        );
        assert_eq!(op.quotes[0].episode_id, "e1");
        // A hard rule reaches every prompt, so it waits for the person even when stated.
        assert_eq!(
            decide(op, ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );

        let mut preference = habit(json!(["S1"]), "发版前一定要先跑端到端测试", "stated");
        preference["habit_class"] = json!("preference");
        let checked = run(json!([preference]));
        let op = &checked.accepted[0];
        assert_eq!(op.payload["class"], "preference");
        assert_eq!(
            decide(op, ApplyPolicy::AutoRoutine),
            ApplyDecision::ApplyNow
        );
        assert_eq!(decide(op, ApplyPolicy::AskAll), ApplyDecision::AskPerson);
    }

    #[test]
    fn a_habit_claimed_as_stated_from_the_bots_words_waits_for_the_person() {
        // Only the bot said it (S4), in one turn.
        let checked = run(json!([habit(json!(["S4"]), "先跑了端到端测试", "stated")]));
        let op = &checked.accepted[0];
        assert_eq!(op.basis, EvidenceBasis::Inferred);
        assert!(
            op.downgraded
                .as_deref()
                .unwrap()
                .contains("person's own cited words")
        );
        assert_eq!(
            decide(op, ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );

        // Across two turns a failed "stated" is still only a guess, not "repeated".
        let checked = run(json!([habit(
            json!(["S2", "S4"]),
            "先跑了端到端测试",
            "stated"
        )]));
        assert_eq!(checked.accepted[0].basis, EvidenceBasis::Inferred);
        assert_eq!(
            decide(&checked.accepted[0], ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );
    }

    #[test]
    fn a_made_up_excerpt_does_not_count_as_stated() {
        let checked = run(json!([habit(
            json!(["S1"]),
            "永远不要在周五发版",
            "stated"
        )]));
        assert_eq!(checked.accepted[0].basis, EvidenceBasis::Inferred);
        let checked = run(json!([habit(json!(["S1"]), "测试", "stated")]));
        assert_eq!(
            checked.accepted[0].basis,
            EvidenceBasis::Inferred,
            "too short to prove anything"
        );
    }

    #[test]
    fn a_fact_quoted_from_the_conversation_applies_and_a_guess_waits() {
        let fact = |excerpt: &str, basis: &str| {
            json!({
                "op": "add_knowledge", "scope": "project", "kind": "fact", "title": "测试环境地址",
                "body": "测试环境在 staging.example.test", "aliases": ["staging", "Staging", " "],
                "spans": ["[S2]"], "excerpt": excerpt, "basis": basis, "reason": "bot 回答里给出的地址",
            })
        };
        let checked = run(json!([fact("测试环境在 staging.example.test", "stated")]));
        let op = &checked.accepted[0];
        assert_eq!(op.basis, EvidenceBasis::Stated);
        assert_eq!(op.payload["aliases"], json!(["staging"]));
        assert_eq!(
            decide(op, ApplyPolicy::AutoRoutine),
            ApplyDecision::ApplyNow
        );

        let checked = run(json!([fact("", "inferred")]));
        assert_eq!(
            decide(&checked.accepted[0], ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );
    }

    #[test]
    fn a_misquoted_fact_across_two_turns_is_a_guess_and_only_a_claimed_repeat_stays_repeated() {
        let fact = |basis: &str| {
            json!({
                "op": "add_knowledge", "scope": "project", "kind": "fact", "title": "发版检查",
                "body": "发版前跑端到端测试", "spans": ["S2", "S4"],
                "excerpt": "每次都要人工签字", "basis": basis,
            })
        };
        let misquoted = run(json!([fact("stated")]));
        let op = &misquoted.accepted[0];
        assert_eq!(op.basis, EvidenceBasis::Inferred);
        assert!(op.downgraded.as_deref().unwrap().contains("do not say it"));
        assert_eq!(
            decide(op, ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );

        let repeated = run(json!([fact("repeated")]));
        assert_eq!(repeated.accepted[0].basis, EvidenceBasis::Repeated);
        assert_eq!(repeated.accepted[0].downgraded, None);
    }

    #[test]
    fn operations_without_real_evidence_or_a_real_target_are_dropped() {
        let checked = run(json!([
            {"op": "add_knowledge", "title": "t", "body": "b", "spans": ["S99"], "basis": "stated"},
            {"op": "add_knowledge", "title": "t", "body": "b", "spans": [], "basis": "stated"},
            {"op": "update_knowledge", "target_id": "k-404", "body": "b", "spans": ["S1"]},
            {"op": "update_knowledge", "target_id": "h-1", "body": "b", "spans": ["S1"]},
            {"op": "promote_habit", "target_id": "h-1", "spans": ["S1"]},
            {"op": "delete_everything", "spans": ["S1"]},
            {"op": "add_workflow", "title": "发版", "steps": ["只有一步"], "spans": ["S1"]},
            {"op": "add_knowledge", "title": "", "body": "b", "spans": ["S1"]},
            "not an object",
        ]));
        assert!(checked.accepted.is_empty(), "{:?}", checked.accepted);
        let reasons: Vec<&str> = checked.rejected.iter().map(|r| r.reason.as_str()).collect();
        assert_eq!(checked.rejected.len(), 9);
        assert!(reasons[0].contains("cites no piece"));
        assert!(reasons[1].contains("cites no piece"));
        assert!(reasons[2].contains("k-404"));
        assert!(reasons[3].contains("h-1"), "a habit is not knowledge");
        assert!(reasons[4].contains("unknown operation"));
        assert!(reasons[5].contains("unknown operation"));
        assert!(reasons[6].contains("two steps"));
        assert!(reasons[7].contains("`title` is empty"));
        assert!(reasons[8].contains("not an operation"));
    }

    #[test]
    fn updates_retirements_and_conflicts_take_their_reach_from_the_target() {
        let checked = run(json!([
            {"op": "update_knowledge", "target_id": "k-1", "body": "测试环境在 staging.example.test", "spans": ["S2"], "excerpt": "staging.example.test", "basis": "stated"},
            {"op": "flag_conflict", "target_id": "h-1", "other_id": "k-404", "body": "你说发版前要测试，但全局习惯写的是不用", "spans": ["S1"], "basis": "stated", "excerpt": "先跑端到端测试"},
        ]));
        assert!(checked.rejected.is_empty(), "{:?}", checked.rejected);
        let update = &checked.accepted[0];
        assert!(!update.is_global);
        assert_eq!(
            decide(update, ApplyPolicy::AutoRoutine),
            ApplyDecision::ApplyNow
        );
        let conflict = &checked.accepted[1];
        assert!(conflict.is_global, "the target is a global habit");
        assert_eq!(conflict.payload["target_kind"], "habit");
        assert!(
            conflict.payload["other_id"].is_null(),
            "an unknown other side is left out"
        );
        assert_eq!(
            decide(conflict, ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );
    }

    #[test]
    fn a_retirement_may_name_the_known_piece_that_replaces_it_and_nothing_else() {
        let retire = |other: &str| {
            json!({"op": "retire_knowledge", "target_id": "k-1", "other_id": other,
                "spans": ["S2"], "basis": "stated", "excerpt": "staging.example.test"})
        };
        let checked = run(json!([
            retire("k-2"),
            retire(""),
            retire("k-1"),
            retire("h-1")
        ]));
        assert_eq!(checked.accepted[0].payload["replaced_by"], "k-2");
        assert!(checked.rejected[0].reason.contains("same as an earlier"));
        assert!(
            checked.rejected[1].reason.contains("replacement"),
            "not itself"
        );
        assert!(
            checked.rejected[2].reason.contains("replacement"),
            "not a habit"
        );
        let alone = run(json!([retire("")]));
        assert!(alone.accepted[0].payload["replaced_by"].is_null());
    }

    #[test]
    fn turns_outside_a_project_only_ever_produce_global_proposals() {
        let answer = json!({"ops": [habit(json!(["S1"]), "发版前一定要先跑端到端测试", "stated")]});
        let checked = check_answer(&answer, &sheet(), &[], true, &CheckLimits::default());
        let op = checked.accepted.into_iter().next().unwrap();
        assert!(op.is_global);
        assert_eq!(
            decide(&op, ApplyPolicy::AutoRoutine),
            ApplyDecision::AskPerson
        );
    }

    #[test]
    fn duplicates_secrets_oversize_and_overflow_are_dropped() {
        let fact = |title: &str, body: &str| json!({"op": "add_knowledge", "title": title, "body": body, "spans": ["S2"], "basis": "inferred"});
        let checked = run(json!([
            fact("地址", "a"),
            fact(" 地址 ", "b"),
            fact("密钥", "key 是 sk-test0000000000000000000000"),
            fact("长", &"字".repeat(KNOWLEDGE_BODY_SOFT_LIMIT_CHARS + 1)),
        ]));
        assert_eq!(checked.accepted.len(), 1);
        let reasons: Vec<&str> = checked.rejected.iter().map(|r| r.reason.as_str()).collect();
        assert!(reasons[0].contains("same as an earlier"));
        assert!(reasons[1].contains("key or password"));
        assert!(reasons[2].contains("too long"));

        let many: Vec<Value> = (0..15).map(|n| fact(&format!("事实 {n}"), "x")).collect();
        let limits = CheckLimits {
            max_ops: 3,
            ..Default::default()
        };
        let checked = check_answer(&json!({ "ops": many }), &sheet(), &[], false, &limits);
        assert_eq!(checked.accepted.len(), 3);
        assert_eq!(checked.rejected.len(), 12);
        assert!(checked.rejected[0].reason.contains("per-run limit"));
    }

    #[test]
    fn an_answer_without_an_ops_list_is_rejected_whole_and_an_empty_list_is_fine() {
        let none = check_answer(
            &json!({"result": []}),
            &sheet(),
            &[],
            false,
            &CheckLimits::default(),
        );
        assert!(none.accepted.is_empty());
        assert_eq!(none.rejected.len(), 1);
        let empty = run(json!([]));
        assert!(empty.accepted.is_empty() && empty.rejected.is_empty());
    }

    #[test]
    fn a_piece_holding_a_secret_is_never_evidence() {
        let sheet = number_spans(
            &[episode("e1", "密码是 hunter2x9a，别外传", "收到")],
            &SpanLimits::default(),
        );
        let answer = json!({"ops": [{"op": "add_knowledge", "title": "口令规则", "body": "口令不外传", "spans": ["S1"], "basis": "stated"}]});
        let checked = check_answer(&answer, &sheet, &[], false, &CheckLimits::default());
        assert!(checked.accepted.is_empty());
        assert!(checked.rejected[0].reason.contains("cites no piece"));
    }
}
