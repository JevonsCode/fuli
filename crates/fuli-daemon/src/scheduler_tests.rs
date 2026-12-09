use super::*;
use fuli_domain::{EpisodeOrigin, ModelSourceKind, ProposalStatus};
use fuli_llm::{DecisionModel, DecisionRequest, DecisionResponse, LlmError};
use fuli_store::EpisodeStart;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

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

/// What a scripted model answers, from the project a request is about and how many
/// turns it carries: `Ok` gives an empty, usable answer.
type Script = dyn Fn(&str, usize) -> Result<(), LlmError>;

/// Answers by a script and remembers each request as (project name, turns carried).
struct ScriptedModel {
    script: Rc<Script>,
    asked: Rc<RefCell<Vec<(String, usize)>>>,
}

impl DecisionModel for ScriptedModel {
    fn name(&self) -> String {
        "scripted-model".into()
    }
    fn decide(&self, req: &DecisionRequest) -> Result<DecisionResponse, LlmError> {
        let project = req
            .user
            .split("PROJECT: ")
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .unwrap_or("")
            .trim()
            .to_string();
        let turns = req.user.matches("--- turn").count();
        self.asked.borrow_mut().push((project.clone(), turns));
        (self.script)(&project, turns)?;
        Ok(DecisionResponse {
            json: json!({ "ops": [] }),
            model: "scripted-model".into(),
            tokens_in: 1,
            tokens_out: 1,
        })
    }
}

type Asked = Rc<RefCell<Vec<(String, usize)>>>;

fn scripted(
    script: impl Fn(&str, usize) -> Result<(), LlmError> + 'static,
) -> (impl Fn(&Store) -> StoreResult<Option<Picked>>, Asked) {
    let script: Rc<Script> = Rc::new(script);
    let asked: Asked = Rc::default();
    let seen = asked.clone();
    let pick = move |_: &Store| {
        Ok(Some(Picked {
            kind: ModelSourceKind::ApiKey,
            model: Box::new(ScriptedModel {
                script: script.clone(),
                asked: seen.clone(),
            }),
        }))
    };
    (pick, asked)
}

/// How many turns each request about `project` carried, in order.
fn sizes(asked: &Asked, project: &str) -> Vec<usize> {
    asked
        .borrow()
        .iter()
        .filter(|(name, _)| name == project)
        .map(|(_, turns)| *turns)
        .collect()
}

fn waiting_total(store: &Store) -> usize {
    store
        .waiting_batches()
        .unwrap()
        .iter()
        .map(|b| b.turns)
        .sum()
}

fn backing_off(store: &Store) -> bool {
    !settings::text(store, settings::TIDY_BACKOFF_UNTIL)
        .unwrap()
        .is_empty()
}

/// The wait the person sees passes (or they press "tidy now" after it).
fn end_the_wait(store: &Store) {
    store.delete_setting(settings::TIDY_BACKOFF_UNTIL).unwrap();
}

fn skipped_turns(store: &Store) -> usize {
    store
        .tidy_runs(200)
        .unwrap()
        .iter()
        .filter(|run| run.note.contains("skipped"))
        .count()
}

fn failed(results: &[BatchResult]) -> usize {
    results
        .iter()
        .filter(|r| matches!(r.outcome, BatchOutcome::Failed(_)))
        .count()
}

#[test]
fn trouble_with_the_source_waits_and_never_costs_a_project_its_turns() {
    let errors = [
        LlmError::Unavailable("the client reported a failure: quota".into()),
        LlmError::Auth,
        LlmError::RateLimited {
            retry_after_secs: None,
        },
        LlmError::Network("connection refused".into()),
        LlmError::Http {
            status: 503,
            body_snippet: "overloaded".into(),
        },
    ];
    for error in errors {
        let store = Store::open_in_memory().unwrap();
        let shop = store.create_project("Shop", "").unwrap();
        let blog = store.create_project("Blog", "").unwrap();
        for n in 0..2 {
            record_turn(&store, &shop.id, n);
            record_turn(&store, &blog.id, n);
        }
        let (failing, _) = scripted(move |_, _| Err(error.clone()));
        for _ in 0..8 {
            let results = tidy_due(&store, &failing, true).unwrap();
            assert_eq!(
                failed(&results),
                1,
                "the second project is not asked: {results:?}"
            );
            assert!(backing_off(&store), "the source is waited for");
            for project in [&shop.id, &blog.id] {
                assert!(
                    settings::text(&store, &format!("tidy.failures.{project}"))
                        .unwrap()
                        .is_empty(),
                    "the project's tries are not spent"
                );
            }
            end_the_wait(&store);
        }
        assert_eq!(waiting_total(&store), 4, "no turn is skipped");
    }
}

#[test]
fn a_source_that_answers_with_a_web_page_costs_one_try_a_round_and_skips_nothing() {
    let store = Store::open_in_memory().unwrap();
    let shop = store.create_project("Shop", "").unwrap();
    let blog = store.create_project("Blog", "").unwrap();
    for n in 0..4 {
        record_turn(&store, &shop.id, n);
        record_turn(&store, &blog.id, n);
    }
    // What a wrong address gives: a 200 with a web page, every time.
    let (html, asked) = scripted(|_, _| {
        Err(LlmError::BadOutput(
            "response is not JSON: <!DOCTYPE html><html>".into(),
        ))
    });
    for round in 1..=12 {
        let results = tidy_due(&store, &html, true).unwrap();
        assert_eq!(failed(&results), 1, "round {round}: {results:?}");
        assert_eq!(asked.borrow().len(), round, "one try per round");
        assert!(
            backing_off(&store),
            "round {round}: the source is waited for"
        );
        end_the_wait(&store);
    }
    assert_eq!(waiting_total(&store), 8, "no turn is skipped");
    assert_eq!(skipped_turns(&store), 0);
    assert!(
        sizes(&asked, "Shop").contains(&1) && sizes(&asked, "Blog").contains(&1),
        "both projects got down to single turns and still kept them: {:?}",
        asked.borrow()
    );
}

#[test]
fn a_source_too_slow_for_big_batches_still_tidies_everything_in_smaller_ones() {
    let store = Store::open_in_memory().unwrap();
    let shop = store.create_project("Shop", "").unwrap();
    for n in 0..8 {
        record_turn(&store, &shop.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "8")
        .unwrap();
    let (slow, asked) = scripted(|_, turns| {
        if turns > 2 {
            Err(LlmError::Timeout)
        } else {
            Ok(())
        }
    });
    let first = tidy_due(&store, &slow, true).unwrap();
    assert_eq!(failed(&first), 1);
    assert!(
        backing_off(&store),
        "nothing answered, so the source is waited for"
    );
    for _ in 0..20 {
        if waiting_total(&store) == 0 {
            break;
        }
        end_the_wait(&store);
        tidy_due(&store, &slow, true).unwrap();
    }
    assert_eq!(waiting_total(&store), 0, "every turn was read in the end");
    assert_eq!(skipped_turns(&store), 0, "and none was given up on");
    assert_eq!(sizes(&asked, "Shop")[..3], [8, 4, 2], "batches shrink");
}

#[test]
fn a_single_bad_turn_on_a_working_source_is_skipped_after_the_tries() {
    let store = Store::open_in_memory().unwrap();
    let broken = store.create_project("Broken", "").unwrap();
    let fine = store.create_project("Fine", "").unwrap();
    for n in 0..8 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "8")
        .unwrap();
    let (picky, asked) = scripted(|project, _| {
        if project == "Broken" {
            Err(LlmError::BadOutput("cut off".into()))
        } else {
            Ok(())
        }
    });

    // Alone, the failure could be the source's: it is waited for.
    let first = tidy_due(&store, &picky, true).unwrap();
    assert_eq!(failed(&first), 1);
    assert!(backing_off(&store));

    // From now on another project gets answers every round, and goes first.
    let mut last = Vec::new();
    for n in 0..3 {
        end_the_wait(&store);
        record_turn(&store, &fine.id, 10 + n);
        last = tidy_due(&store, &picky, true).unwrap();
        assert_eq!(
            last[0].project_id.as_deref(),
            Some(fine.id.as_str()),
            "the failing project goes last"
        );
        assert!(matches!(last[0].outcome, BatchOutcome::Ran { .. }));
        assert!(!backing_off(&store), "one bad batch does not stop tidying");
    }
    assert_eq!(sizes(&asked, "Broken"), vec![8, 4, 2, 1]);
    let BatchOutcome::Failed(why) = &last[1].outcome else {
        panic!("{:?}", last[1].outcome);
    };
    assert!(why.contains("this turn was skipped"), "{why}");
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 20).unwrap().len(),
        7,
        "only the one failing turn is given up on"
    );
    let run = store.last_tidy_run().unwrap().unwrap();
    assert_eq!(run.status, TidyStatus::Failed);
    assert_eq!(run.episodes_seen, 1);
    assert!(run.note.contains("skipped 1 turns"), "{}", run.note);
    for key in ["tidy.failures.", "tidy.failing_since."] {
        assert!(
            settings::text(&store, &format!("{key}{}", broken.id))
                .unwrap()
                .is_empty(),
            "{key} starts over"
        );
    }
}

#[test]
fn an_answer_from_before_the_failures_began_does_not_let_a_turn_be_skipped() {
    let store = Store::open_in_memory().unwrap();
    let broken = store.create_project("Broken", "").unwrap();
    let fine = store.create_project("Fine", "").unwrap();
    record_turn(&store, &fine.id, 0);
    let (picky, asked) = scripted(|project, _| {
        if project == "Broken" {
            Err(LlmError::BadOutput("cut off".into()))
        } else {
            Ok(())
        }
    });
    tidy_due(&store, &picky, true).unwrap();
    assert!(!settings::text(&store, LAST_ANSWER_KEY).unwrap().is_empty());

    for n in 0..4 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "4")
        .unwrap();
    for _ in 0..6 {
        tidy_due(&store, &picky, true).unwrap();
        end_the_wait(&store);
    }
    assert_eq!(sizes(&asked, "Broken"), vec![4, 2, 1, 1, 1, 1]);
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 10).unwrap().len(),
        4,
        "no answer came since the failures began, so the source may be at fault"
    );
    assert_eq!(
        settings::text(&store, &format!("tidy.failures.{}", broken.id)).unwrap(),
        "6",
        "the count is kept"
    );

    record_turn(&store, &fine.id, 1);
    let results = tidy_due(&store, &picky, true).unwrap();
    let BatchOutcome::Failed(why) = &results[1].outcome else {
        panic!("{results:?}");
    };
    assert!(why.contains("this turn was skipped"), "{why}");
    assert_eq!(
        store.episodes_waiting(Some(&broken.id), 10).unwrap().len(),
        3
    );
}

#[test]
fn a_batch_the_endpoint_filters_is_halved_and_the_others_are_still_tidied() {
    let store = Store::open_in_memory().unwrap();
    let broken = store.create_project("Broken", "").unwrap();
    let fine = store.create_project("Fine", "").unwrap();
    for n in 0..4 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "4")
        .unwrap();
    let filtered = fuli_llm::refused(
        "the endpoint rejected the request",
        "The response was filtered due to the prompt triggering content management policy",
    );
    assert!(!fuli_llm::is_source_trouble(&filtered));
    let (picky, asked) = scripted(move |project, _| {
        if project == "Broken" {
            Err(filtered.clone())
        } else {
            Ok(())
        }
    });

    tidy_due(&store, &picky, true).unwrap();
    let until = settings::text(&store, settings::TIDY_BACKOFF_UNTIL).unwrap();
    let until = chrono::DateTime::parse_from_rfc3339(&until).unwrap();
    assert!(
        until < Utc::now() + chrono::Duration::hours(1),
        "a short wait, not one that lasts until the settings change"
    );

    end_the_wait(&store);
    record_turn(&store, &fine.id, 9);
    let second = tidy_due(&store, &picky, true).unwrap();
    assert_eq!(second.len(), 2);
    assert!(matches!(second[0].outcome, BatchOutcome::Ran { .. }));
    assert!(matches!(second[1].outcome, BatchOutcome::Failed(_)));
    assert!(!backing_off(&store), "the filtered batch stops nothing");
    assert_eq!(sizes(&asked, "Broken"), vec![4, 2], "the batch is halved");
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
