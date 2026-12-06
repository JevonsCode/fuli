//! A whole tidying run against a real (in-memory) store and a scripted model.
//! Synthetic data only.

use std::cell::RefCell;

use serde_json::{Value, json};

use fuli_domain::{
    ApplyPolicy, EpisodeOrigin, HabitAuthority, HabitScope, HabitStatus, KnowledgeStatus,
    ModelSourceKind, ProposalOp, ProposalStatus, TargetKind, TidyStatus,
};
use fuli_llm::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
use fuli_store::{EpisodeStart, HabitInput, KnowledgeInput, Store};
use fuli_tidy::{
    BY_HUMAN, TidyError, TidySettings, apply_proposal, give_up_on_turns, tidy_project,
    undo_proposal,
};

/// Answers with a fixed JSON value and remembers what it was shown.
struct Scripted {
    answer: Result<Value, LlmError>,
    shown: RefCell<Vec<String>>,
}

impl Scripted {
    fn answering(ops: Value) -> Self {
        Self {
            answer: Ok(json!({ "ops": ops })),
            shown: RefCell::new(Vec::new()),
        }
    }
}

impl DecisionModel for Scripted {
    fn name(&self) -> String {
        "scripted".into()
    }

    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        self.shown.borrow_mut().push(req.user.clone());
        self.answer.clone().map(|json| DecisionResponse {
            json,
            model: "small-model".into(),
            tokens_in: 800,
            tokens_out: 90,
        })
    }
}

fn turn(store: &Store, session: &str, project: Option<&str>, prompt: &str, reply: &str) {
    store
        .begin_episode(&EpisodeStart {
            client_id: "claude-code".into(),
            session_id: session.into(),
            project_id: project.map(str::to_string),
            prompt: prompt.into(),
            origin: EpisodeOrigin::User,
            ..Default::default()
        })
        .unwrap();
    store
        .finish_episode("claude-code", session, reply, &[], None)
        .unwrap();
}

fn run(store: &Store, model: &Scripted, project: Option<&str>) -> fuli_tidy::TidyOutcome {
    tidy_project(
        store,
        model,
        ModelSourceKind::ApiKey,
        project,
        &TidySettings::default(),
    )
    .unwrap()
    .expect("something was waiting")
}

const HABIT: &str = "发版前一定要先跑端到端测试，以后都这样。";

fn stated_habit() -> Value {
    json!({
        "op": "add_habit", "scope": "project", "habit_class": "preference",
        "habit_key": "release.checks", "body": "发版前先跑端到端测试",
        "spans": ["S1"], "excerpt": "发版前一定要先跑端到端测试", "basis": "stated", "reason": "你明确说过",
    })
}

#[test]
fn a_stated_habit_and_a_quoted_fact_take_effect_and_a_guess_waits() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "示例项目").unwrap().id;
    turn(
        &store,
        "s1",
        Some(&p),
        HABIT,
        "好的，测试环境在 staging.example.test。",
    );

    let model = Scripted::answering(json!([
        stated_habit(),
        {
            "op": "add_knowledge", "scope": "project", "kind": "fact", "title": "测试环境地址",
            "body": "测试环境在 staging.example.test", "aliases": ["staging"],
            "spans": ["S2"], "excerpt": "测试环境在 staging.example.test", "basis": "stated", "reason": "回答里给出的地址",
        },
        {
            "op": "add_knowledge", "scope": "project", "kind": "experience", "title": "发版节奏",
            "body": "大概每周发一版", "spans": ["S1"], "excerpt": "", "basis": "inferred", "reason": "猜的",
        },
        { "op": "add_knowledge", "title": "没有出处", "body": "x", "spans": ["S42"], "basis": "stated" },
    ]));
    let outcome = run(&store, &model, Some(&p));

    assert_eq!(outcome.turns_read, 1);
    assert_eq!(outcome.turns_left, 0);
    assert_eq!(outcome.applied.len(), 2);
    assert_eq!(outcome.waiting.len(), 1);
    assert_eq!(outcome.rejected.len(), 1);
    assert!(model.shown.borrow()[0].contains("PROJECT: alpha"));

    let run_row = &outcome.run;
    assert_eq!(run_row.status, TidyStatus::Done);
    assert_eq!(run_row.model, "small-model");
    assert_eq!(
        (
            run_row.episodes_seen,
            run_row.proposals_made,
            run_row.auto_applied,
            run_row.rejected_by_checks
        ),
        (1, 3, 2, 1)
    );
    assert_eq!((run_row.tokens_in, run_row.tokens_out), (800, 90));

    // The habit is in effect as the person's own, with their words as evidence.
    let habits = store
        .list_habits(
            Some(HabitScope::Project),
            Some(&p),
            Some(HabitStatus::Active),
        )
        .unwrap();
    assert_eq!(habits.len(), 1);
    assert_eq!(habits[0].authority, HabitAuthority::HumanExplicit);
    assert!(habits[0].in_effect());
    let evidence = store
        .evidence_for(TargetKind::Habit, &habits[0].id)
        .unwrap();
    assert_eq!(evidence[0].quote, HABIT);

    // The fact is active; the guess is stored but changes nothing yet.
    let active = store
        .list_knowledge(&fuli_store::KnowledgeFilter {
            status: Some(KnowledgeStatus::Active),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].title, "测试环境地址");
    assert_eq!(active[0].created_by, "tidy");
    let pending = store
        .list_proposals(Some(ProposalStatus::Pending), None, 10)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].payload["title"], "发版节奏");
    assert!(
        outcome
            .applied
            .iter()
            .all(|a| a.auto_applied && a.decided_by == "policy")
    );

    // The turn is read: a second run has nothing to do and asks no model.
    let again = tidy_project(
        &store,
        &model,
        ModelSourceKind::ApiKey,
        Some(&p),
        &TidySettings::default(),
    )
    .unwrap();
    assert!(again.is_none());
    assert_eq!(model.shown.borrow().len(), 1);
}

#[test]
fn a_stated_hard_rule_waits_for_the_person() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let mut rule = stated_habit();
    rule["habit_class"] = json!("hard_rule");
    let outcome = run(&store, &Scripted::answering(json!([rule])), Some(&p));
    assert!(outcome.applied.is_empty());
    assert_eq!(outcome.waiting[0].op, ProposalOp::AddHabit);
    assert!(
        store
            .list_habits(Some(HabitScope::Project), Some(&p), None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn what_was_applied_can_be_taken_back_and_what_waits_can_be_approved() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let old = store
        .save_habit(&HabitInput {
            scope: HabitScope::Project,
            scope_id: p.clone(),
            key: "release.checks".into(),
            content: "发版前不用测试".into(),
            ..Default::default()
        })
        .unwrap();
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let model = Scripted::answering(json!([
        stated_habit(),
        {
            "op": "add_workflow", "scope": "project", "title": "发版", "body": "每次发版的步骤",
            "steps": ["跑端到端测试", "打标签", "发版"], "spans": ["S1"], "basis": "inferred", "reason": "看起来是固定步骤",
        },
    ]));
    let outcome = run(&store, &model, Some(&p));

    // A habit that would replace one already in effect waits for the person.
    assert!(outcome.applied.is_empty());
    let habit = &outcome.waiting[0];
    assert_eq!(habit.op, ProposalOp::AddHabit);
    assert!(habit.reason.contains("replace a habit already in effect"));
    let habit = apply_proposal(&store, &habit.id, BY_HUMAN).unwrap();

    // Approved, the new habit replaced the old one about the same thing.
    let new_id = habit.applied_id.clone().unwrap();
    assert_eq!(
        store.get_habit(&old.id).unwrap().unwrap().status,
        HabitStatus::Disabled
    );
    assert_eq!(
        store.get_habit(&new_id).unwrap().unwrap().status,
        HabitStatus::Active
    );
    assert!(
        model.shown.borrow()[0].contains("release.checks"),
        "the model saw the known habit"
    );

    // Taking it back switches the new one off and the old one on again.
    let undone = undo_proposal(&store, &habit.id).unwrap();
    assert_eq!(undone.status, ProposalStatus::Undone);
    assert_eq!(
        store.get_habit(&new_id).unwrap().unwrap().status,
        HabitStatus::Disabled
    );
    assert_eq!(
        store.get_habit(&old.id).unwrap().unwrap().status,
        HabitStatus::Active
    );
    assert!(undo_proposal(&store, &habit.id).is_err(), "only once");

    // The workflow waited; the person approves it.
    let waiting = &outcome.waiting[1];
    assert_eq!(waiting.op, ProposalOp::AddWorkflow);
    let approved = apply_proposal(&store, &waiting.id, BY_HUMAN).unwrap();
    assert_eq!(approved.status, ProposalStatus::Applied);
    assert!(!approved.auto_applied);
    let workflow = store
        .get_workflow(approved.applied_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(workflow.steps.len(), 3);
    assert!(
        apply_proposal(&store, &waiting.id, BY_HUMAN).is_err(),
        "not twice"
    );
}

#[test]
fn an_update_keeps_the_old_text_and_undo_puts_it_back() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let known = store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            title: "测试环境地址".into(),
            body: "测试环境在 old.example.test".into(),
            created_by: "tidy".into(),
            ..Default::default()
        })
        .unwrap();
    turn(
        &store,
        "s1",
        Some(&p),
        "测试环境地址换了吗",
        "换了，测试环境现在在 staging.example.test。",
    );
    let model = Scripted::answering(json!([{
        "op": "update_knowledge", "target_id": known.id, "title": "", "body": "测试环境在 staging.example.test",
        "spans": ["S2"], "excerpt": "测试环境现在在 staging.example.test", "basis": "stated", "reason": "地址换了",
    }]));
    let outcome = run(&store, &model, Some(&p));
    assert_eq!(outcome.applied.len(), 1, "{:?}", outcome.rejected);

    let updated = store.get_knowledge(&known.id).unwrap().unwrap();
    assert_eq!(updated.body, "测试环境在 staging.example.test");
    assert_eq!(
        updated.title, "测试环境地址",
        "an empty title keeps the old one"
    );
    assert_eq!(store.knowledge_versions(&known.id).unwrap().len(), 1);

    undo_proposal(&store, &outcome.applied[0].id).unwrap();
    let restored = store.get_knowledge(&known.id).unwrap().unwrap();
    assert_eq!(restored.body, "测试环境在 old.example.test");
    assert_eq!(restored.status, KnowledgeStatus::Active);
}

#[test]
fn a_change_to_what_the_person_wrote_or_a_second_copy_waits_for_the_person() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let theirs = store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            title: "测试环境地址".into(),
            body: "测试环境在 old.example.test".into(),
            created_by: "person".into(),
            ..Default::default()
        })
        .unwrap();
    turn(
        &store,
        "s1",
        Some(&p),
        "测试环境地址换了吗",
        "换了，测试环境现在在 staging.example.test。",
    );
    let model = Scripted::answering(json!([
        {
            "op": "update_knowledge", "target_id": theirs.id, "title": "", "body": "测试环境在 staging.example.test",
            "spans": ["S2"], "excerpt": "测试环境现在在 staging.example.test", "basis": "stated", "reason": "地址换了",
        },
        {
            "op": "add_knowledge", "scope": "project", "kind": "fact", "title": " 测试环境地址 ",
            "body": "测试环境在 staging.example.test", "spans": ["S2"],
            "excerpt": "测试环境现在在 staging.example.test", "basis": "stated", "reason": "地址",
        },
    ]));
    let outcome = run(&store, &model, Some(&p));
    assert!(outcome.applied.is_empty(), "{:?}", outcome.applied);
    assert!(
        outcome.waiting[0]
            .reason
            .contains("changes what the person wrote")
    );
    assert!(outcome.waiting[1].reason.contains("already kept"));
    assert!(outcome.run.note.contains("waits for the person"));
    assert_eq!(
        store.get_knowledge(&theirs.id).unwrap().unwrap().body,
        "测试环境在 old.example.test"
    );
}

#[test]
fn what_the_person_turned_down_is_shown_and_never_applies_by_itself_again() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let model = Scripted::answering(json!([stated_habit()]));
    let first = run(&store, &model, Some(&p));
    assert_eq!(first.applied.len(), 1);
    undo_proposal(&store, &first.applied[0].id).unwrap();

    turn(&store, "s2", Some(&p), HABIT, "好的。");
    let second = run(&store, &model, Some(&p));
    assert!(second.applied.is_empty());
    assert!(second.waiting[0].reason.contains("turned down before"));
    let shown = model.shown.borrow();
    assert!(
        shown[1].contains("THE PERSON SAID NO TO:\n- add_habit: release.checks | "),
        "{}",
        shown[1]
    );
    assert!(!shown[0].contains("SAID NO"));
}

#[test]
fn memory_resting_on_the_turns_being_read_is_shown_even_in_other_words() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let episode = store.episodes_waiting(Some(&p), 1).unwrap().remove(0);
    let kept = store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            title: "Release checklist".into(),
            body: "Run the end-to-end suite before shipping.".into(),
            ..Default::default()
        })
        .unwrap();
    store
        .add_evidence(
            TargetKind::Knowledge,
            &kept.id,
            &[fuli_domain::QuoteRef {
                episode_id: episode.id.clone(),
                text: HABIT.into(),
            }],
        )
        .unwrap();
    let quiet = Scripted::answering(json!([]));
    run(&store, &quiet, Some(&p));
    assert!(
        quiet.shown.borrow()[0].contains(&format!("[{}] knowledge", kept.id)),
        "{}",
        quiet.shown.borrow()[0]
    );
}

#[test]
fn a_piece_folded_into_another_is_retired_naming_the_one_that_holds_it_now() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let save = |title: &str, body: &str| {
        store
            .save_knowledge(&KnowledgeInput {
                project_id: Some(p.clone()),
                title: title.into(),
                body: body.into(),
                created_by: "tidy".into(),
                ..Default::default()
            })
            .unwrap()
    };
    let host = save("测试环境地址", "测试环境在 staging.example.test");
    let port = save("测试环境端口", "测试环境端口 8080");
    turn(
        &store,
        "s1",
        Some(&p),
        "测试环境地址和端口记成一条",
        "好，测试环境在 staging.example.test:8080。",
    );
    let model = Scripted::answering(json!([
        {
            "op": "retire_knowledge", "target_id": port.id, "other_id": host.id,
            "spans": ["S1"], "excerpt": "测试环境地址和端口记成一条", "basis": "stated", "reason": "合并",
        },
    ]));
    let outcome = run(&store, &model, Some(&p));
    let shown = &model.shown.borrow()[0];
    assert!(
        shown.contains("--- turn 1, 20"),
        "each turn carries its day"
    );
    assert!(
        shown.contains(&format!("[{}] knowledge, 20", host.id)),
        "each known piece carries the day it last changed"
    );
    let retire = &outcome.waiting[0];
    apply_proposal(&store, &retire.id, BY_HUMAN).unwrap();
    let retired = store.get_knowledge(&port.id).unwrap().unwrap();
    assert_eq!(retired.status, KnowledgeStatus::Retired);
    assert_eq!(retired.superseded_by.as_deref(), Some(host.id.as_str()));
}

#[test]
fn ask_all_applies_nothing_and_turns_outside_a_project_only_propose_global() {
    let store = Store::open_in_memory().unwrap();
    turn(&store, "s1", None, HABIT, "好的。");
    let model = Scripted::answering(json!([stated_habit()]));
    let outcome = run(&store, &model, None);
    assert!(outcome.applied.is_empty(), "a global habit always waits");
    assert_eq!(outcome.waiting[0].project_id, None);
    assert!(model.shown.borrow()[0].contains("PROJECT: none"));

    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s2", Some(&p), HABIT, "好的。");
    let settings = TidySettings {
        policy: ApplyPolicy::AskAll,
        ..Default::default()
    };
    let outcome = tidy_project(&store, &model, ModelSourceKind::Client, Some(&p), &settings)
        .unwrap()
        .unwrap();
    assert!(outcome.applied.is_empty());
    assert_eq!(outcome.waiting.len(), 1);
}

#[test]
fn the_next_run_is_shown_what_already_waits_for_the_person() {
    let store = Store::open_in_memory().unwrap();
    turn(&store, "s1", None, HABIT, "好的。");
    let model = Scripted::answering(json!([stated_habit()]));
    let first = run(&store, &model, None);
    assert_eq!(first.waiting.len(), 1, "a global habit waits");
    assert!(!model.shown.borrow()[0].contains("ALREADY SUGGESTED"));

    // A later run in a project sees the suggestion that waits for everything the person
    // does; a suggestion waiting in another project is not its business.
    let other = store.create_project("beta", "").unwrap().id;
    turn(
        &store,
        "s2",
        Some(&other),
        "测试库的端口是 17699。",
        "记下了。",
    );
    let fact = json!({"op": "add_knowledge", "scope": "project", "kind": "fact",
        "title": "测试库端口", "body": "测试库的端口是 17699", "spans": ["S1"],
        "excerpt": "测试库的端口是 17699", "basis": "inferred"});
    let guess = Scripted::answering(json!([fact]));
    assert_eq!(run(&store, &guess, Some(&other)).waiting.len(), 1);

    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s3", Some(&p), HABIT, "好的。");
    let quiet = Scripted::answering(json!([]));
    run(&store, &quiet, Some(&p));
    let shown = quiet.shown.borrow();
    let line = shown[0]
        .lines()
        .skip_while(|l| !l.starts_with("ALREADY SUGGESTED"))
        .nth(1)
        .expect("the waiting suggestion is listed");
    assert!(line.starts_with("- add_habit: "), "{line}");
    assert!(!shown[0].contains("测试库端口"));
}

#[test]
fn a_habit_now_active_in_two_projects_is_offered_for_global_once() {
    let store = Store::open_in_memory().unwrap();
    let model = Scripted::answering(json!([stated_habit()]));
    let a = store.create_project("alpha", "").unwrap().id;
    let b = store.create_project("beta", "").unwrap().id;

    turn(&store, "s1", Some(&a), HABIT, "好的。");
    let first = run(&store, &model, Some(&a));
    assert!(first.waiting.is_empty(), "one project is not a pattern");

    turn(&store, "s2", Some(&b), HABIT, "好的。");
    let second = run(&store, &model, Some(&b));
    assert_eq!(second.applied.len(), 1);
    let offer = &second.waiting[0];
    assert_eq!(offer.op, ProposalOp::PromoteHabit);
    assert_eq!(offer.payload["projects"], 2);
    assert_eq!(offer.project_id, None);

    // Approving makes a global habit; both project habits stay as they are.
    let approved = apply_proposal(&store, &offer.id, BY_HUMAN).unwrap();
    let global = store
        .list_habits(Some(HabitScope::Global), None, Some(HabitStatus::Active))
        .unwrap();
    assert_eq!(global.len(), 1);
    assert_eq!(Some(global[0].id.as_str()), approved.applied_id.as_deref());
    assert_eq!(global[0].authority, HabitAuthority::HumanConfirmed);

    // With the setting, the same pattern is lifted without asking.
    let store = Store::open_in_memory().unwrap();
    let a = store.create_project("alpha", "").unwrap().id;
    let b = store.create_project("beta", "").unwrap().id;
    let settings = TidySettings {
        promote_global_after: 2,
        ..Default::default()
    };
    turn(&store, "s1", Some(&a), HABIT, "好的。");
    tidy_project(&store, &model, ModelSourceKind::ApiKey, Some(&a), &settings).unwrap();
    turn(&store, "s2", Some(&b), HABIT, "好的。");
    let outcome = tidy_project(&store, &model, ModelSourceKind::ApiKey, Some(&b), &settings)
        .unwrap()
        .unwrap();
    assert_eq!(outcome.applied.len(), 2);
    assert!(outcome.waiting.is_empty());
}

#[test]
fn a_habit_the_person_approves_in_a_second_project_is_offered_for_global_too() {
    let store = Store::open_in_memory().unwrap();
    let a = store.create_project("alpha", "").unwrap().id;
    let b = store.create_project("beta", "").unwrap().id;
    // Saved elsewhere with other capitals: still the same habit.
    store
        .save_habit(&HabitInput {
            scope: HabitScope::Project,
            scope_id: a.clone(),
            key: "Release.Checks".into(),
            content: "发版前先跑端到端测试".into(),
            ..Default::default()
        })
        .unwrap();

    turn(&store, "s1", Some(&b), HABIT, "好的。");
    let mut rule = stated_habit();
    rule["habit_class"] = json!("hard_rule");
    let model = Scripted::answering(json!([rule]));
    let outcome = run(&store, &model, Some(&b));
    assert!(
        model.shown.borrow()[0].contains(
            "HABITS IN OTHER PROJECTS (for their keys only, not to target):\n- release.checks | "
        ),
        "{}",
        model.shown.borrow()[0]
    );
    assert_eq!(outcome.waiting.len(), 1, "a hard rule waits");
    assert!(
        store
            .list_proposals(Some(ProposalStatus::Pending), None, 10)
            .unwrap()
            .iter()
            .all(|p| p.op != ProposalOp::PromoteHabit),
        "nothing to lift while it holds in one project"
    );

    apply_proposal(&store, &outcome.waiting[0].id, BY_HUMAN).unwrap();
    let offers: Vec<_> = store
        .list_proposals(Some(ProposalStatus::Pending), None, 10)
        .unwrap()
        .into_iter()
        .filter(|p| p.op == ProposalOp::PromoteHabit)
        .collect();
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].payload["projects"], 2);
}

#[test]
fn a_model_that_cannot_answer_leaves_the_turns_waiting_and_records_the_failure() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let model = Scripted {
        answer: Err(LlmError::RateLimited {
            retry_after_secs: Some(30),
        }),
        shown: RefCell::new(Vec::new()),
    };
    let err = tidy_project(
        &store,
        &model,
        ModelSourceKind::Client,
        Some(&p),
        &TidySettings::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        TidyError::Model(LlmError::RateLimited { .. })
    ));
    assert_eq!(store.episodes_waiting(Some(&p), 10).unwrap().len(), 1);
    let last = store.last_tidy_run().unwrap().unwrap();
    assert_eq!(last.status, TidyStatus::Failed);
    assert_eq!(last.episodes_seen, 1);
    assert!(store.list_proposals(None, None, 10).unwrap().is_empty());
}

#[test]
fn an_unusable_answer_leaves_the_turns_waiting_and_an_empty_list_does_not() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let tidy = |model: &Scripted| {
        tidy_project(
            &store,
            model,
            ModelSourceKind::ApiKey,
            Some(&p),
            &TidySettings::default(),
        )
    };

    let no_list = Scripted {
        answer: Ok(json!({"result": "done"})),
        shown: RefCell::new(Vec::new()),
    };
    let nothing_passed = Scripted::answering(json!([
        { "op": "add_knowledge", "title": "没有出处", "body": "x", "spans": ["S42"], "basis": "stated" },
    ]));
    for model in [&no_list, &nothing_passed] {
        let err = tidy(model).unwrap_err();
        assert!(
            matches!(err, TidyError::Model(LlmError::BadOutput(_))),
            "{err}"
        );
        assert_eq!(store.episodes_waiting(Some(&p), 10).unwrap().len(), 1);
        let last = store.last_tidy_run().unwrap().unwrap();
        assert_eq!(last.status, TidyStatus::Failed);
        assert!(last.note.contains("nothing in the answer could be used"));
    }

    let empty = Scripted::answering(json!([]));
    assert!(tidy(&empty).unwrap().is_some());
    assert!(store.episodes_waiting(Some(&p), 10).unwrap().is_empty());
}

#[test]
fn turns_given_up_on_are_marked_read_under_a_failed_run_that_says_so() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    for n in 0..3 {
        turn(
            &store,
            &format!("s{n}"),
            Some(&p),
            &format!("第 {n} 轮"),
            "好",
        );
    }
    let mut settings = TidySettings::default();
    settings.caps.max_turns_per_run = 2;
    let run = give_up_on_turns(
        &store,
        ModelSourceKind::Client,
        "codex",
        Some(&p),
        &settings,
        "the model call timed out",
    )
    .unwrap()
    .unwrap();
    assert_eq!(run.status, TidyStatus::Failed);
    assert_eq!(run.episodes_seen, 2);
    assert!(run.note.contains("skipped 2 turns"));
    assert!(run.note.contains("timed out"));
    assert_eq!(store.episodes_waiting(Some(&p), 10).unwrap().len(), 1);
}

/// A source that, like a client run, reports no token use.
struct Uncounted;

impl DecisionModel for Uncounted {
    fn name(&self) -> String {
        "client".into()
    }

    fn decide(&self, _req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        Ok(DecisionResponse {
            json: json!({ "ops": [] }),
            model: "client".into(),
            tokens_in: 0,
            tokens_out: 0,
        })
    }
}

#[test]
fn a_source_that_reports_no_tokens_gets_an_estimate_marked_as_one() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let outcome = tidy_project(
        &store,
        &Uncounted,
        ModelSourceKind::Client,
        Some(&p),
        &TidySettings::default(),
    )
    .unwrap()
    .unwrap();
    assert!(outcome.run.tokens_in > 100, "{}", outcome.run.tokens_in);
    assert!(outcome.run.tokens_out > 0);
    assert!(outcome.run.note.contains("estimated"));
}

#[test]
fn a_run_reads_only_as_many_turns_as_the_cap_and_says_how_many_are_left() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    for n in 0..5 {
        turn(
            &store,
            &format!("s{n}"),
            Some(&p),
            &format!("第 {n} 轮"),
            "好",
        );
    }
    let mut settings = TidySettings::default();
    settings.caps.max_turns_per_run = 3;
    let model = Scripted::answering(json!([]));
    let outcome = tidy_project(&store, &model, ModelSourceKind::ApiKey, Some(&p), &settings)
        .unwrap()
        .unwrap();
    assert_eq!((outcome.turns_read, outcome.turns_left), (3, 2));
    assert_eq!(store.episodes_waiting(Some(&p), 10).unwrap().len(), 2);
}
