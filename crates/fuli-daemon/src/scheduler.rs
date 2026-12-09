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
    source_answers, tidy_project,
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
/// Failed runs in a row on one project's oldest turns since the source last gave a usable
/// answer; the project id (or `none`) follows.
const PROJECT_FAILURES_PREFIX: &str = "tidy.failures.";
/// When one project's failures in a row began; the project id (or `none`) follows.
const FAILING_SINCE_PREFIX: &str = "tidy.failing_since.";
/// When the model source last gave a usable answer, for any project.
const LAST_ANSWER_KEY: &str = "tidy.last_answer_at";
/// After at least this many failures in a row on one project's turns, once a try was down
/// to a single turn, and only if the source then answers an empty batch, that one turn is
/// skipped.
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
///
/// A failure on a project's batch halves its next batch. The round stops and the source
/// is waited for when the source itself is in trouble, or when a batch failed before any
/// project got a usable answer in this round, so a broken source costs one try per round.
/// Projects take their turn in the order `waiting_batches` gives: oldest waiting first.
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

    // Projects take their turn oldest waiting first, whatever happened to them before, so
    // a project that failed once is not left behind the daily cap.
    let mut results = Vec::new();
    let mut answered_this_round = false;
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
        let since_key = failing_since_key(project_id);
        let earlier_failures = count(store, &failures_key)?;
        let batch_settings = smaller_after_failures(&tidy, earlier_failures);
        let run = tidy_project(
            store,
            picked.model.as_ref(),
            picked.kind,
            project_id,
            &batch_settings,
        );
        let mut stop_round = false;
        let outcome = match run {
            Ok(Some(done)) => {
                store.delete_setting(&failures_key)?;
                store.delete_setting(&since_key)?;
                note_usable_answer(store)?;
                answered_this_round = true;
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
                stop_round = true;
                back_off(store, &err)?;
                BatchOutcome::Failed(err.to_string())
            }
            Err(TidyError::Model(err)) => {
                runs_last_24h += 1;
                // Only failures since the source last gave a usable answer count: a count
                // that began before that answer (say, while the source was down) starts
                // over with this failure.
                let count_is_old = settings::text(store, &since_key)?.is_empty()
                    || answered_since(store, &since_key)?;
                let failures = if count_is_old {
                    store.set_setting(&since_key, &precise_now())?;
                    1
                } else {
                    earlier_failures + 1
                };
                let one_turn = batch_settings.caps.max_turns_per_run <= 1 || waiting_turns <= 1;
                // So nothing has answered since the count began. Before giving up on the
                // turn, ask the source the smallest question there is: only if it answers
                // that is the turn itself to blame.
                let check = (failures >= GIVE_UP_AFTER && one_turn)
                    .then(|| source_answers(picked.model.as_ref()));
                match &check {
                    Some(Ok(())) => {
                        note_usable_answer(store)?;
                        answered_this_round = true;
                    }
                    Some(Err(check_err)) => {
                        stop_round = true;
                        back_off(store, check_err)?;
                    }
                    None if !answered_this_round => {
                        // Nothing has answered in this round: the source may be what is
                        // broken (a wrong address, pages instead of JSON), so wait for it
                        // rather than spend a try on every project.
                        stop_round = true;
                        back_off(store, &err)?;
                    }
                    None => {}
                }
                let why = err.to_string();
                match check {
                    Some(Ok(())) => {
                        store.delete_setting(&failures_key)?;
                        store.delete_setting(&since_key)?;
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
                        BatchOutcome::Failed(format!(
                            "{why}; the source answered an empty batch, so this turn was skipped"
                        ))
                    }
                    Some(Err(check_err)) => {
                        // The source did not answer even the smallest question, so these
                        // failures were the source's, not the turn's: drop the count, skip
                        // nothing, and wait for the source.
                        store.delete_setting(&failures_key)?;
                        store.delete_setting(&since_key)?;
                        BatchOutcome::Failed(format!(
                            "{why}; the source did not answer an empty batch either: {check_err}"
                        ))
                    }
                    None => {
                        // Keep halving until the try holds a single turn.
                        store.set_setting(&failures_key, &failures.to_string())?;
                        BatchOutcome::Failed(why)
                    }
                }
            }
        };
        log_run(store, &picked.model.name(), project_id, &outcome, started);
        results.push(BatchResult {
            project_id: batch.project_id,
            outcome,
        });
        if stop_round {
            // Asking the source again for the next project only makes the wait longer.
            // Once it answered in this round, trouble with one batch does not stop the
            // others.
            break;
        }
    }
    Ok(results)
}

/// Records that the source just gave a usable answer: the wait for it ends.
fn note_usable_answer(store: &Store) -> StoreResult<()> {
    store.delete_setting(FAILURES_KEY)?;
    store.delete_setting(settings::TIDY_BACKOFF_UNTIL)?;
    store.set_setting(LAST_ANSWER_KEY, &precise_now())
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

fn failing_since_key(project_id: Option<&str>) -> String {
    format!("{FAILING_SINCE_PREFIX}{}", project_id.unwrap_or("none"))
}

/// Now, to the nanosecond, so an answer just after a failure still counts as after it.
fn precise_now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Whether the source gave a usable answer, for any project, after the time stored at
/// `since_key`. Unknown or unreadable times count as no.
fn answered_since(store: &Store, since_key: &str) -> StoreResult<bool> {
    let read = |key: &str| -> StoreResult<Option<chrono::DateTime<chrono::FixedOffset>>> {
        Ok(chrono::DateTime::parse_from_rfc3339(&settings::text(store, key)?).ok())
    };
    Ok(match (read(LAST_ANSWER_KEY)?, read(since_key)?) {
        (Some(answer), Some(since)) => answer > since,
        _ => false,
    })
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
#[path = "scheduler_tests.rs"]
mod tests;
