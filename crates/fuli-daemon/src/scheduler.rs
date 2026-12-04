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
use fuli_llm::next_attempt_after;
use fuli_store::{Store, StoreResult};
use fuli_tidy::{Gate, GateInputs, TidyError, WaitReason, should_run, tidy_project};

use crate::app::App;
use crate::calls::{self, CallNote};
use crate::context::Ctx;
use crate::model_source::{self, Picked};
use crate::{settings, source_sync, spool_pickup};

/// How often the thread looks when nobody asked.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// Failed runs in a row, kept so each wait is longer than the last.
const FAILURES_KEY: &str = "tidy.failures";
/// Handled-event ids older than this are dropped.
const SEEN_EVENTS_KEPT_HOURS: i64 = 7 * 24;

/// What a tool call can ask of the tidying thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TidyRequest {
    /// Tidy what waits now, without waiting for the usual thresholds.
    RunNow,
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
        let project_id = batch.project_id.as_deref();
        let run = tidy_project(store, picked.model.as_ref(), picked.kind, project_id, &tidy);
        let outcome = match run {
            Ok(Some(done)) => {
                store.delete_setting(FAILURES_KEY)?;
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
            Err(TidyError::Model(err)) => {
                let failures = settings::text(store, FAILURES_KEY)?
                    .parse::<u32>()
                    .unwrap_or(0)
                    + 1;
                let wait = next_attempt_after(failures, &err);
                let until = Utc::now()
                    + chrono::Duration::from_std(wait)
                        .unwrap_or_else(|_| chrono::Duration::days(365));
                store.set_setting(FAILURES_KEY, &failures.to_string())?;
                store.set_setting(
                    settings::TIDY_BACKOFF_UNTIL,
                    &until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                )?;
                BatchOutcome::Failed(err.to_string())
            }
        };
        log_run(store, &picked.model.name(), project_id, &outcome, started);
        let failed = matches!(outcome, BatchOutcome::Failed(_));
        results.push(BatchResult {
            project_id: batch.project_id,
            outcome,
        });
        if failed {
            // The source is in trouble; asking it again for the next project only makes
            // the wait longer.
            break;
        }
    }
    Ok(results)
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
            Ok(TidyRequest::RunNow) => true,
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
