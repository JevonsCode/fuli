//! Decides when tidying runs and runs it, off the request path and on its own database
//! connection, because a model call can take minutes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::json;

use fuli_domain::{CallSource, TidyStatus, now_rfc3339, rfc3339_hours_ago};
use fuli_ipc::TraceCtx;
use fuli_llm::{LlmError, is_source_trouble, next_attempt_after};
use fuli_store::{Store, StoreResult};
use fuli_tidy::{
    Gate, GateInputs, TidyError, TidySettings, WaitReason, give_up_on_turns, should_run,
    tidy_project,
};

use crate::app::App;
use crate::calls::{self, CallNote};
use crate::context::Ctx;
use crate::model_source::{self, Picked};
use crate::{settings, source_sync, spool_pickup};

/// How often the thread looks when nobody asked.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// Failed runs in a row because of the source, kept so each wait is longer than the last.
const FAILURES_KEY: &str = "tidy.failures";
/// Failed runs in a row on one project's oldest turns; the project id (or `none`) follows.
const PROJECT_FAILURES_PREFIX: &str = "tidy.failures.";
/// After at least this many failures in a row on one project's turns, and only once a try
/// was down to a single turn, that one turn is skipped.
const GIVE_UP_AFTER: u32 = 3;
/// A run still marked running after this many timeouts was cut off by a stop.
const STALE_AFTER_TIMEOUTS: u64 = 4;
/// Handled-event ids older than this are dropped.
const SEEN_EVENTS_KEPT_HOURS: i64 = 7 * 24;

/// What a tool call can ask of the tidying thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TidyRequest {
    /// Look at what waits now. When the person asked, tidy it without waiting for the
    /// usual thresholds, even when tidying is switched off. When a bot asked, it is only an
    /// early look: tidying still has to be on, under the daily cap, and patient.
    RunNow { by_person: bool },
}

impl TidyRequest {
    /// Whether this request may skip the person's limits on tidying.
    pub fn by_person(self) -> bool {
        match self {
            Self::RunNow { by_person } => by_person,
        }
    }
}

/// What happened to one project's waiting turns.
#[derive(Debug, Clone, PartialEq)]
pub enum BatchOutcome {
    Waited(WaitReason),
    Ran {
        turns_read: usize,
        applied: usize,
        waiting: usize,
        rejected: usize,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchResult {
    pub project_id: Option<String>,
    pub outcome: BatchOutcome,
}

/// Looks at every project with waiting turns and tidies the ones that are due.
/// `pick` supplies the model (or `None` when there is no source).
pub fn tidy_due(
    store: &Store,
    pick: &dyn Fn(&Store) -> StoreResult<Option<Picked>>,
    manual: bool,
) -> StoreResult<Vec<BatchResult>> {
    if !manual && !settings::flag(store, settings::TIDY_ENABLED, true)? {
        return Ok(Vec::new());
    }
    let batches = store.waiting_batches()?;
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let tidy = settings::tidy_settings(store)?;
    let stale_secs = tidy.caps.timeout_secs.saturating_mul(STALE_AFTER_TIMEOUTS);
    let stale_before = (Utc::now()
        - chrono::Duration::seconds(i64::try_from(stale_secs).unwrap_or(i64::MAX / 1000)))
    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    store.fail_stale_tidy_runs(&stale_before)?;
    let picked = pick(store)?;
    let day_ago = rfc3339_hours_ago(24);
    let mut runs_last_24h = store
        .tidy_runs(200)?
        .iter()
        .filter(|run| run.started_at >= day_ago && run.status != TidyStatus::Skipped)
        .count();
    let backoff_until =
        Some(settings::text(store, settings::TIDY_BACKOFF_UNTIL)?).filter(|t| !t.is_empty());

    let mut results = Vec::new();
    for batch in batches {
        let gate = should_run(
            &GateInputs {
                waiting_turns: batch.turns,
                oldest_waiting_at: Some(batch.oldest_started_at.clone()),
                last_activity_at: Some(batch.last_activity_at.clone()),
                runs_last_24h,
                backoff_until: backoff_until.clone(),
                source_available: picked.is_some(),
                manual,
                now: now_rfc3339(),
            },
            &tidy.caps,
        );
        let (Gate::Run, Some(picked)) = (gate, picked.as_ref()) else {
            let reason = match gate {
                Gate::Wait(reason) => reason,
                Gate::Run => WaitReason::NoModelSource,
            };
            results.push(BatchResult {
                project_id: batch.project_id,
                outcome: BatchOutcome::Waited(reason),
            });
            continue;
        };

        let started = Instant::now();
        let waiting_turns = batch.turns;
        let project_id = batch.project_id.as_deref();
        let failures_key = project_failures_key(project_id);
        let earlier_failures = count(store, &failures_key)?;
        let batch_settings = smaller_after_failures(&tidy, earlier_failures);
        let run = tidy_project(
            store,
            picked.model.as_ref(),
            picked.kind,
            project_id,
            &batch_settings,
        );
        let mut source_trouble = false;
        let outcome = match run {
            Ok(Some(done)) => {
                store.delete_setting(FAILURES_KEY)?;
                store.delete_setting(&failures_key)?;
                store.delete_setting(settings::TIDY_BACKOFF_UNTIL)?;
                runs_last_24h += 1;
                BatchOutcome::Ran {
                    turns_read: done.turns_read,
                    applied: done.applied.len(),
                    waiting: done.waiting.len(),
                    rejected: done.rejected.len(),
                }
            }
            Ok(None) => BatchOutcome::Waited(WaitReason::NothingNew),
            Err(TidyError::Store(err)) => return Err(err),
            Err(TidyError::Model(err)) if is_source_trouble(&err) => {
                runs_last_24h += 1;
                source_trouble = true;
                back_off(store, &err)?;
                BatchOutcome::Failed(err.to_string())
            }
            Err(TidyError::Model(err)) => {
                runs_last_24h += 1;
                let failures = earlier_failures + 1;
                let one_turn = batch_settings.caps.max_turns_per_run <= 1 || waiting_turns <= 1;
                if failures < GIVE_UP_AFTER || !one_turn {
                    // Keep halving until the try holds a single turn, so only the turn
                    // that fails is ever given up on.
                    store.set_setting(&failures_key, &failures.to_string())?;
                    BatchOutcome::Failed(err.to_string())
                } else {
                    store.delete_setting(&failures_key)?;
                    let why = err.to_string();
                    let mut single = batch_settings.clone();
                    single.caps.max_turns_per_run = 1;
                    give_up_on_turns(
                        store,
                        picked.kind,
                        &picked.model.name(),
                        project_id,
                        &single,
                        &why,
                    )?;
                    BatchOutcome::Failed(format!("{why}; this turn was skipped"))
                }
            }
        };
        log_run(store, &picked.model.name(), project_id, &outcome, started);
        results.push(BatchResult {
            project_id: batch.project_id,
            outcome,
        });
        if source_trouble {
            // The source is in trouble; asking it again for the next project only makes
            // the wait longer. Trouble with one batch does not stop the others.
            break;
        }
    }
    Ok(results)
}

/// Starts or lengthens the wait for every project after the source failed.
fn back_off(store: &Store, err: &LlmError) -> StoreResult<()> {
    let failures = count(store, FAILURES_KEY)? + 1;
    let wait = next_attempt_after(failures, err);
    let until = Utc::now()
        + chrono::Duration::from_std(wait).unwrap_or_else(|_| chrono::Duration::days(365));
    store.set_setting(FAILURES_KEY, &failures.to_string())?;
    store.set_setting(
        settings::TIDY_BACKOFF_UNTIL,
        &until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    )
}

fn project_failures_key(project_id: Option<&str>) -> String {
    format!("{PROJECT_FAILURES_PREFIX}{}", project_id.unwrap_or("none"))
}

fn count(store: &Store, key: &str) -> StoreResult<u32> {
    Ok(settings::text(store, key)?.parse().unwrap_or(0))
}

/// After a failed try on a project's turns, the next try reads half as many, so one
/// over-long or confusing turn has less company and the rest get a chance.
fn smaller_after_failures(tidy: &TidySettings, failures: u32) -> TidySettings {
    let mut smaller = tidy.clone();
    smaller.caps.max_turns_per_run = (tidy.caps.max_turns_per_run >> failures.min(16)).max(1);
    smaller
}

fn log_run(
    store: &Store,
    model_name: &str,
    project_id: Option<&str>,
    outcome: &BatchOutcome,
    started: Instant,
) {
    let (ok, detail) = match outcome {
        BatchOutcome::Ran {
            turns_read,
            applied,
            waiting,
            rejected,
        } => (
            true,
            format!(
                "read {turns_read} turns: {applied} applied, {waiting} wait for you, {rejected} dropped"
            ),
        ),
        BatchOutcome::Failed(reason) => (false, reason.clone()),
        BatchOutcome::Waited(reason) => (true, reason.as_str().to_string()),
    };
    let ctx = Ctx {
        client: model_name.to_string(),
        project: project_id.and_then(|id| store.get_project(id).ok().flatten()),
        ..Default::default()
    };
    calls::log(
        store,
        &ctx,
        &TraceCtx::default(),
        CallNote {
            source: CallSource::Tidy,
            tool: "tidy.run",
            title: "tidy the waiting turns",
            detail: &detail,
            ok,
            started,
            returned_bytes: 0,
            body: Some(json!({ "model": model_name, "result": detail })),
        },
    );
}

/// The model the settings and this computer's clients give.
pub fn pick_from_settings(data_dir: PathBuf) -> impl Fn(&Store) -> StoreResult<Option<Picked>> {
    move |store| {
        let choice = model_source::choose(store, &model_source::installed_clients())?;
        model_source::build(store, &data_dir, &choice)
    }
}

/// Starts the background thread: it picks up events that waited while the service was
/// down, then tidies when due or when asked.
pub fn spawn(app: Arc<App>, db_path: &Path) -> std::io::Result<JoinHandle<()>> {
    let (sender, receiver) = channel();
    app.set_tidy_requests(sender);
    let db_path = db_path.to_path_buf();
    std::thread::Builder::new()
        .name("fuli-tidy".into())
        .spawn(move || background_loop(&app, &db_path, &receiver))
}

fn background_loop(app: &App, db_path: &Path, requests: &Receiver<TidyRequest>) {
    // Its own connection: the request path must never wait for a model.
    let Ok(store) = Store::open_path(db_path) else {
        return;
    };
    let pick = pick_from_settings(app.data_dir().to_path_buf());
    let mut manual = false;
    while !app.is_shutting_down() {
        spool_pickup::drain(app);
        let _ = store.forget_events_before(&rfc3339_hours_ago(SEEN_EVENTS_KEPT_HOURS));
        let _ = tidy_due(&store, &pick, manual);
        let _ = source_sync::refresh_due(&store);
        manual = match requests.recv_timeout(LOOK_EVERY) {
            Ok(request) => request.by_person(),
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

#[cfg(test)]
mod tests {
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
}
