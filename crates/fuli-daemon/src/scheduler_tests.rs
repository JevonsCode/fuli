use super::*;
use fuli_domain::{EpisodeOrigin, ModelSourceKind, ProposalStatus};
use fuli_llm::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
use fuli_store::EpisodeStart;
use std::cell::Cell;

/// Answers every request with one fixed JSON answer, or fails.
struct FakeModel {
    answer: Option<serde_json::Value>,
    asked: Cell<usize>,
}

impl DecisionModel for FakeModel {
    fn name(&self) -> String {
        "fake-model".into()
    }
    fn decide(&self, _req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        self.asked.set(self.asked.get() + 1);
        match &self.answer {
            Some(json) => Ok(DecisionResponse {
                json: json.clone(),
                model: "fake-model".into(),
                tokens_in: 10,
                tokens_out: 5,
            }),
            None => Err(LlmError::RateLimited {
                retry_after_secs: None,
            }),
        }
    }
}

fn picker(answer: Option<serde_json::Value>) -> impl Fn(&Store) -> StoreResult<Option<Picked>> {
    move |_| {
        Ok(Some(Picked {
            kind: ModelSourceKind::ApiKey,
            model: Box::new(FakeModel {
                answer: answer.clone(),
                asked: Cell::new(0),
            }),
        }))
    }
}

fn record_turn(store: &Store, project: &str, n: usize) {
    store
        .begin_episode(&EpisodeStart {
            client_id: "codex".into(),
            session_id: "s1".into(),
            project_id: Some(project.into()),
            prompt: format!("question {n} about the deploy script"),
            origin: EpisodeOrigin::User,
            started_at: Some("2026-12-01T08:00:00Z".into()),
            ..Default::default()
        })
        .unwrap();
    store
        .finish_episode(
            "codex",
            "s1",
            &format!("answer {n}"),
            &[],
            Some("2026-12-01T08:01:00Z"),
        )
        .unwrap();
}

#[test]
fn nothing_runs_without_a_source_and_a_manual_run_tidies_at_once() {
    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("Shop", "").unwrap();
    record_turn(&store, &project.id, 1);

    let none = |_: &Store| Ok(None);
    let waited = tidy_due(&store, &none, true).unwrap();
    assert_eq!(
        waited[0].outcome,
        BatchOutcome::Waited(WaitReason::NoModelSource)
    );

    let empty_answer = picker(Some(json!({ "ops": [] })));
    let ran = tidy_due(&store, &empty_answer, true).unwrap();
    assert_eq!(
        ran[0].outcome,
        BatchOutcome::Ran {
            turns_read: 1,
            applied: 0,
            waiting: 0,
            rejected: 0
        }
    );
    assert!(store.waiting_batches().unwrap().is_empty());
    assert!(
        store
            .list_proposals(Some(ProposalStatus::Pending), None, 10)
            .unwrap()
            .is_empty()
    );
    let logged = store.calls(&Default::default()).unwrap();
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].source, CallSource::Tidy);
}

#[test]
fn a_failing_source_starts_a_wait_that_the_next_look_respects() {
    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("Shop", "").unwrap();
    record_turn(&store, &project.id, 1);

    let failing = picker(None);
    let first = tidy_due(&store, &failing, true).unwrap();
    assert!(matches!(first[0].outcome, BatchOutcome::Failed(_)));
    assert!(
        !settings::text(&store, settings::TIDY_BACKOFF_UNTIL)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.waiting_batches().unwrap()[0].turns,
        1,
        "turns stay waiting"
    );

    let second = tidy_due(&store, &failing, true).unwrap();
    assert_eq!(
        second[0].outcome,
        BatchOutcome::Waited(WaitReason::BackingOff)
    );
}

/// Fails every request with one fixed error.
struct FailingModel {
    error: LlmError,
}

impl DecisionModel for FailingModel {
    fn name(&self) -> String {
        "failing-model".into()
    }
    fn decide(&self, _req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        Err(self.error.clone())
    }
}

#[test]
fn trouble_with_the_source_waits_and_never_costs_a_project_its_turns() {
    let errors = [
        LlmError::Timeout,
        LlmError::Unavailable(
            "the endpoint rejected both structured and plain JSON requests".into(),
        ),
        LlmError::Auth,
    ];
    for error in errors {
        let store = Store::open_in_memory().unwrap();
        let shop = store.create_project("Shop", "").unwrap();
        let blog = store.create_project("Blog", "").unwrap();
        for n in 0..2 {
            record_turn(&store, &shop.id, n);
            record_turn(&store, &blog.id, n);
        }
        let failing = move |_: &Store| {
            Ok(Some(Picked {
                kind: ModelSourceKind::ApiKey,
                model: Box::new(FailingModel {
                    error: error.clone(),
                }),
            }))
        };
        for _ in 0..8 {
            let results = tidy_due(&store, &failing, true).unwrap();
            let failed = results
                .iter()
                .filter(|r| matches!(r.outcome, BatchOutcome::Failed(_)))
                .count();
            assert_eq!(failed, 1, "the second project is not asked: {results:?}");
            assert!(
                !settings::text(&store, settings::TIDY_BACKOFF_UNTIL)
                    .unwrap()
                    .is_empty(),
                "the source is waited for"
            );
            for project in [&shop.id, &blog.id] {
                assert!(
                    settings::text(&store, &format!("tidy.failures.{project}"))
                        .unwrap()
                        .is_empty(),
                    "the project's tries are not spent"
                );
            }
            // The person presses "tidy now" after the wait, again and again.
            store.delete_setting(settings::TIDY_BACKOFF_UNTIL).unwrap();
        }
        let waiting: usize = store
            .waiting_batches()
            .unwrap()
            .iter()
            .map(|b| b.turns)
            .sum();
        assert_eq!(waiting, 4, "no turn is skipped");
    }
}

/// Gives an unusable answer for the project named `Broken` and an empty one otherwise,
/// and remembers how many turns each request carried.
struct PickyModel {
    turns_shown: std::rc::Rc<std::cell::RefCell<Vec<usize>>>,
}

impl DecisionModel for PickyModel {
    fn name(&self) -> String {
        "picky-model".into()
    }
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        if req.user.contains("PROJECT: Broken") {
            self.turns_shown
                .borrow_mut()
                .push(req.user.matches("--- turn").count());
            return Err(LlmError::BadOutput("cut off".into()));
        }
        Ok(DecisionResponse {
            json: json!({ "ops": [] }),
            model: "picky-model".into(),
            tokens_in: 1,
            tokens_out: 1,
        })
    }
}

#[test]
fn a_bad_batch_counts_against_its_project_only_and_is_skipped_on_the_third_failure() {
    let store = Store::open_in_memory().unwrap();
    let broken = store.create_project("Broken", "").unwrap();
    for n in 0..4 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "4")
        .unwrap();
    let turns_shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let shown = turns_shown.clone();
    let picky = move |_: &Store| {
        Ok(Some(Picked {
            kind: ModelSourceKind::ApiKey,
            model: Box::new(PickyModel {
                turns_shown: shown.clone(),
            }),
        }))
    };

    let first = tidy_due(&store, &picky, true).unwrap();
    assert!(matches!(first[0].outcome, BatchOutcome::Failed(_)));
    assert!(
        settings::text(&store, settings::TIDY_BACKOFF_UNTIL)
            .unwrap()
            .is_empty(),
        "a bad answer is no reason to stop tidying everything"
    );

    // Another project still gets its turn in the same round.
    let fine = store.create_project("Fine", "").unwrap();
    record_turn(&store, &fine.id, 9);
    let second = tidy_due(&store, &picky, true).unwrap();
    assert_eq!(second.len(), 2);
    let of = |id: &str| {
        second
            .iter()
            .find(|r| r.project_id.as_deref() == Some(id))
            .map(|r| r.outcome.clone())
            .unwrap()
    };
    assert!(matches!(of(&broken.id), BatchOutcome::Failed(_)));
    assert!(matches!(of(&fine.id), BatchOutcome::Ran { .. }));

    let third = tidy_due(&store, &picky, true).unwrap();
    let BatchOutcome::Failed(why) = &third[0].outcome else {
        panic!("{:?}", third[0].outcome);
    };
    assert!(why.contains("skipped"), "{why}");
    assert_eq!(
        *turns_shown.borrow(),
        vec![4, 2, 1],
        "each try reads half as many turns"
    );
    // Only the turn of the last try is given up on; it shows as a failed run.
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 10).unwrap().len(),
        3
    );
    let last = store.last_tidy_run().unwrap().unwrap();
    assert_eq!(last.status, TidyStatus::Failed);
    assert_eq!(last.episodes_seen, 1);
    assert!(last.note.contains("skipped 1 turns"), "{}", last.note);
    assert!(
        settings::text(&store, &format!("tidy.failures.{}", broken.id))
            .unwrap()
            .is_empty()
    );
    let fourth = tidy_due(&store, &picky, true).unwrap();
    assert_eq!(
        *turns_shown.borrow(),
        vec![4, 2, 1, 3],
        "a fresh start with what is left"
    );
    assert!(matches!(fourth[0].outcome, BatchOutcome::Failed(_)));
}

#[test]
fn a_big_batch_is_halved_down_to_one_turn_before_any_turn_is_skipped() {
    let store = Store::open_in_memory().unwrap();
    let broken = store.create_project("Broken", "").unwrap();
    for n in 0..8 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "8")
        .unwrap();
    let turns_shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let shown = turns_shown.clone();
    let picky = move |_: &Store| {
        Ok(Some(Picked {
            kind: ModelSourceKind::ApiKey,
            model: Box::new(PickyModel {
                turns_shown: shown.clone(),
            }),
        }))
    };
    for _ in 0..3 {
        tidy_due(&store, &picky, true).unwrap();
    }
    assert_eq!(*turns_shown.borrow(), vec![8, 4, 2]);
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 20).unwrap().len(),
        8,
        "three failures on a batch of two skip nothing"
    );
    let fourth = tidy_due(&store, &picky, true).unwrap();
    let BatchOutcome::Failed(why) = &fourth[0].outcome else {
        panic!("{:?}", fourth[0].outcome);
    };
    assert!(why.contains("this turn was skipped"), "{why}");
    assert_eq!(*turns_shown.borrow(), vec![8, 4, 2, 1]);
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 20).unwrap().len(),
        7,
        "only the one failing turn is given up on"
    );
    let last = store.last_tidy_run().unwrap().unwrap();
    assert_eq!(last.status, TidyStatus::Failed);
    assert!(last.note.contains("skipped 1 turns"), "{}", last.note);
}

#[test]
fn only_the_person_s_request_skips_the_limits() {
    assert!(TidyRequest::RunNow { by_person: true }.by_person());
    assert!(!TidyRequest::RunNow { by_person: false }.by_person());
}

#[test]
fn switched_off_tidying_does_nothing_unless_asked() {
    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("Shop", "").unwrap();
    record_turn(&store, &project.id, 1);
    store.set_setting(settings::TIDY_ENABLED, "false").unwrap();
    let ok = picker(Some(json!({ "ops": [] })));
    assert!(tidy_due(&store, &ok, false).unwrap().is_empty());
    assert_eq!(tidy_due(&store, &ok, true).unwrap().len(), 1);
}
