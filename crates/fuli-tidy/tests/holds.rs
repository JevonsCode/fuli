//! What tidying must never apply by itself: changes to what the person wrote, what they
//! turned down however long ago, and a lifting to global they took back. Synthetic data
//! only.

use serde_json::json;

use fuli_domain::{
    EvidenceBasis, HabitScope, HabitStatus, ModelSourceKind, ProposalOp, ProposalStatus,
};
use fuli_store::{HabitInput, KnowledgeInput, ProposalInput, Store};
use fuli_tidy::{TidySettings, tidy_project, undo_proposal};

mod common;
use common::*;

#[test]
fn knowledge_the_person_corrected_is_theirs_even_when_tidying_started_it() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let started = store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            title: "测试环境地址".into(),
            body: "测试环境在 a.example.test".into(),
            created_by: "tidy".into(),
            ..Default::default()
        })
        .unwrap();
    // The person corrects it in the window; the entry still names tidying as its author.
    store
        .save_knowledge(&KnowledgeInput {
            id: Some(started.id.clone()),
            project_id: Some(p.clone()),
            title: "测试环境地址".into(),
            body: "测试环境在 old.example.test".into(),
            created_by: "human".into(),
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
        "op": "update_knowledge", "target_id": started.id, "title": "", "body": "测试环境在 staging.example.test",
        "spans": ["S2"], "excerpt": "测试环境现在在 staging.example.test", "basis": "stated", "reason": "地址换了",
    }]));
    let outcome = run(&store, &model, Some(&p));
    assert!(outcome.applied.is_empty(), "{:?}", outcome.applied);
    assert!(
        outcome.waiting[0]
            .reason
            .contains("changes what the person wrote"),
        "{}",
        outcome.waiting[0].reason
    );
    assert_eq!(
        store.get_knowledge(&started.id).unwrap().unwrap().body,
        "测试环境在 old.example.test"
    );
}

#[test]
fn an_old_no_still_holds_after_many_newer_ones() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    turn(&store, "s1", Some(&p), HABIT, "好的。");
    let model = Scripted::answering(json!([stated_habit()]));
    let first = run(&store, &model, Some(&p));
    undo_proposal(&store, &first.applied[0].id).unwrap();

    // Thirty newer suggestions turned down, in this project and globally.
    for n in 0..30 {
        let proposal = store
            .add_proposal(&ProposalInput {
                op: ProposalOp::AddKnowledge,
                project_id: (n % 2 == 0).then(|| p.clone()),
                payload: json!({ "title": format!("note {n}"), "body": "something" }),
                quotes: Vec::new(),
                basis: EvidenceBasis::Inferred,
                reason: String::new(),
                source: "tidy".into(),
                tidy_run_id: None,
            })
            .unwrap();
        store.reject_proposal(&proposal.id, "human").unwrap();
    }

    turn(&store, "s2", Some(&p), HABIT, "好的。");
    let second = run(&store, &model, Some(&p));
    assert!(second.applied.is_empty(), "{:?}", second.applied);
    assert!(second.waiting[0].reason.contains("turned down before"));
    // The model is still shown only the newest few.
    let shown = &model.shown.borrow()[1];
    let lines = shown
        .split("THE PERSON SAID NO TO:\n")
        .nth(1)
        .unwrap()
        .lines()
        .take_while(|line| line.starts_with("- "))
        .count();
    assert_eq!(lines, 20, "{shown}");
    assert!(!shown.contains("release.checks |"), "{shown}");
}

fn lifting_on_its_own() -> TidySettings {
    TidySettings {
        promote_global_after: 2,
        ..Default::default()
    }
}

fn tidy_habit_in(store: &Store, project: &str, session: &str) -> fuli_tidy::TidyOutcome {
    turn(store, session, Some(project), HABIT, "好的。");
    let model = Scripted::answering(json!([stated_habit()]));
    tidy_project(
        store,
        &model,
        ModelSourceKind::ApiKey,
        Some(project),
        &lifting_on_its_own(),
    )
    .unwrap()
    .unwrap()
}

fn promotions(store: &Store) -> Vec<fuli_domain::Proposal> {
    store
        .list_proposals(None, None, 100)
        .unwrap()
        .into_iter()
        .filter(|p| p.op == ProposalOp::PromoteHabit)
        .collect()
}

#[test]
fn a_lifting_to_global_the_person_took_back_is_not_offered_again() {
    let store = Store::open_in_memory().unwrap();
    let a = store.create_project("alpha", "").unwrap().id;
    let b = store.create_project("beta", "").unwrap().id;
    let c = store.create_project("gamma", "").unwrap().id;
    tidy_habit_in(&store, &a, "s1");
    let second = tidy_habit_in(&store, &b, "s2");
    let lifted = second
        .applied
        .iter()
        .find(|p| p.op == ProposalOp::PromoteHabit)
        .expect("lifted on its own")
        .clone();
    undo_proposal(&store, &lifted.id).unwrap();

    let third = tidy_habit_in(&store, &c, "s3");
    assert_eq!(third.applied.len(), 1, "only the project habit");
    let all = promotions(&store);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].status, ProposalStatus::Undone);
    assert!(
        store
            .list_habits(Some(HabitScope::Global), None, Some(HabitStatus::Active))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_global_habit_the_person_switched_off_is_not_lifted_again() {
    let store = Store::open_in_memory().unwrap();
    store
        .save_habit(&HabitInput {
            scope: HabitScope::Global,
            key: "release.checks".into(),
            content: "发版前先跑端到端测试".into(),
            status: HabitStatus::Disabled,
            ..Default::default()
        })
        .unwrap();
    let a = store.create_project("alpha", "").unwrap().id;
    let b = store.create_project("beta", "").unwrap().id;
    tidy_habit_in(&store, &a, "s1");
    let second = tidy_habit_in(&store, &b, "s2");
    assert_eq!(second.applied.len(), 1, "only the project habit");
    assert!(second.waiting.is_empty());
    assert!(promotions(&store).is_empty());
}
