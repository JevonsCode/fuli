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
    record_turn_at(store, project, n, 8);
}

/// Records a finished turn that started at `hour` o'clock on 2026-12-01, so a test can say
/// which project has waited longest.
fn record_turn_at(store: &Store, project: &str, n: usize, hour: u32) {
    store
        .begin_episode(&EpisodeStart {
            client_id: "codex".into(),
            session_id: "s1".into(),
            project_id: Some(project.into()),
            prompt: format!("question {n} about the deploy script"),
            origin: EpisodeOrigin::User,
            started_at: Some(format!("2026-12-01T{hour:02}:00:00Z")),
            ..Default::default()
        })
        .unwrap();
    store
        .finish_episode(
            "codex",
            "s1",
            &format!("answer {n}"),
            &[],
            Some(&format!("2026-12-01T{hour:02}:01:00Z")),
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
        let tries = sizes(&asked, "Shop").len() + sizes(&asked, "Blog").len();
        assert_eq!(tries, round, "one try per round");
        assert!(
            backing_off(&store),
            "round {round}: the source is waited for"
        );
        end_the_wait(&store);
    }
    assert_eq!(waiting_total(&store), 8, "no turn is skipped");
    assert_eq!(skipped_turns(&store), 0);
    assert!(
        sizes(&asked, "Shop").contains(&1) || sizes(&asked, "Blog").contains(&1),
        "a project got down to a single turn and still kept it: {:?}",
        asked.borrow()
    );
    assert!(
        !probes(&asked).is_empty(),
        "before giving up on that turn the source was asked an empty batch, which failed too"
    );
}

/// The empty batches asked to check that the source answers at all.
fn probes(asked: &Asked) -> Vec<usize> {
    sizes(asked, "")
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
    for n in 0..8 {
        record_turn(&store, &broken.id, n);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "8")
        .unwrap();
    // Only this project's turns fail; an empty batch gets an answer.
    let (picky, asked) = scripted(|project, _| {
        if project == "Broken" {
            Err(LlmError::BadOutput("cut off".into()))
        } else {
            Ok(())
        }
    });

    let mut last = Vec::new();
    for round in 1..=4 {
        last = tidy_due(&store, &picky, true).unwrap();
        assert_eq!(failed(&last), 1, "round {round}: {last:?}");
        if round < 4 {
            assert!(backing_off(&store), "round {round}: nothing answered yet");
            assert!(probes(&asked).is_empty(), "round {round}: no check yet");
        }
        end_the_wait(&store);
    }
    assert_eq!(sizes(&asked, "Broken"), vec![8, 4, 2, 1]);
    assert_eq!(probes(&asked), vec![0], "one empty batch, asked once");
    let BatchOutcome::Failed(why) = &last[0].outcome else {
        panic!("{:?}", last[0].outcome);
    };
    assert!(why.contains("this turn was skipped"), "{why}");
    assert!(
        !backing_off(&store),
        "the source answered, so it is not waited for"
    );
    assert!(!settings::text(&store, LAST_ANSWER_KEY).unwrap().is_empty());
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
fn an_outage_of_several_rounds_followed_by_one_flaky_failure_skips_nothing() {
    let store = Store::open_in_memory().unwrap();
    let shop = store.create_project("Shop", "").unwrap();
    let blog = store.create_project("Blog", "").unwrap();
    for n in 0..8 {
        record_turn_at(&store, &blog.id, n, 9);
    }
    store
        .set_setting(settings::TIDY_MAX_TURNS_PER_RUN, "8")
        .unwrap();
    // The source is down (it answers with a web page, which looks like a bad batch) until
    // `down` is cleared; after that Blog's next try fails once more, then all is well.
    let down = Rc::new(Cell::new(true));
    let flaky_left = Rc::new(Cell::new(1));
    let (source, asked) = scripted({
        let down = down.clone();
        move |project, _| {
            if down.get() {
                return Err(LlmError::BadOutput("<!DOCTYPE html><html>".into()));
            }
            if project == "Blog" && flaky_left.get() > 0 {
                flaky_left.set(flaky_left.get() - 1);
                return Err(LlmError::BadOutput("cut off".into()));
            }
            Ok(())
        }
    });

    for round in 1..=6 {
        tidy_due(&store, &source, true).unwrap();
        assert!(
            backing_off(&store),
            "round {round}: the source is waited for"
        );
        end_the_wait(&store);
    }
    // The failed empty batch shows the source is down, so the count starts over.
    assert_eq!(sizes(&asked, "Blog"), vec![8, 4, 2, 1, 8, 4]);
    assert_eq!(probes(&asked).len(), 1, "the empty batch failed too");
    assert_eq!(
        skipped_turns(&store),
        0,
        "nothing is skipped while the source is down"
    );

    // The source is back: Shop, waiting longer, gets an answer; Blog's try fails once.
    down.set(false);
    record_turn_at(&store, &shop.id, 0, 7);
    let results = tidy_due(&store, &source, true).unwrap();
    assert!(
        matches!(results[0].outcome, BatchOutcome::Ran { .. }),
        "{results:?}"
    );
    assert_eq!(
        results[1].outcome,
        BatchOutcome::Failed(LlmError::BadOutput("cut off".into()).to_string()),
        "the failure is not counted with the ones from the outage"
    );
    assert_eq!(
        settings::text(&store, &format!("tidy.failures.{}", blog.id)).unwrap(),
        "1",
        "the count starts over after the source answered"
    );
    assert!(!backing_off(&store));

    let results = tidy_due(&store, &source, true).unwrap();
    assert!(
        matches!(results[0].outcome, BatchOutcome::Ran { .. }),
        "{results:?}"
    );
    assert_eq!(skipped_turns(&store), 0);
    assert_eq!(
        store.episodes_waiting(Some(&blog.id), 20).unwrap().len(),
        4,
        "half the batch was read, none was given up on"
    );
}

#[test]
fn a_project_with_one_past_failure_still_gets_its_turn_within_the_daily_cap() {
    let store = Store::open_in_memory().unwrap();
    let older = store.create_project("Older", "").unwrap();
    let newer = store.create_project("Newer", "").unwrap();
    record_turn_at(&store, &older.id, 0, 7);
    record_turn_at(&store, &newer.id, 0, 9);
    store
        .set_setting(&format!("tidy.failures.{}", older.id), "1")
        .unwrap();
    store
        .set_setting(
            &format!("tidy.failing_since.{}", older.id),
            "2026-12-01T10:00:00Z",
        )
        .unwrap();
    store
        .set_setting(settings::TIDY_MAX_RUNS_PER_DAY, "1")
        .unwrap();
    let (fine, asked) = scripted(|_, _| Ok(()));

    let results = tidy_due(&store, &fine, false).unwrap();
    assert_eq!(results[0].project_id.as_deref(), Some(older.id.as_str()));
    assert!(
        matches!(results[0].outcome, BatchOutcome::Ran { .. }),
        "{results:?}"
    );
    assert_eq!(
        results[1].outcome,
        BatchOutcome::Waited(WaitReason::DailyCapReached)
    );
    assert_eq!(sizes(&asked, "Older"), vec![1]);
    assert!(sizes(&asked, "Newer").is_empty());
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
    // Fine has waited longer, so it goes first.
    record_turn_at(&store, &fine.id, 9, 7);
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
