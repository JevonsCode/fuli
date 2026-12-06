//! Waking a bot: when a message asks for it, FULI starts the client the bot lives in,
//! hands it the message, and stores what it answers. This file decides whether a wake may
//! start and keeps its books (the message, the call log, who is at work); starting and
//! driving the client is `fuli_wake`'s job.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;

use fuli_domain::{
    Bot, CallQuery, CallSource, Message, MessageStatus, normalize_client_id, paths,
    rfc3339_hours_ago,
};
use fuli_ipc::TraceCtx;
use fuli_store::{Store, StoreResult};
use fuli_wake::{WakeError, WakeMessage, WakeOutcome, WakeProject, WakeRequest};

use crate::app::App;
use crate::calls::{self, CallNote};
use crate::context::Ctx;
use crate::settings;
use crate::tools::Env;
use crate::tools::message::sender_name;

/// Clients started by FULI at the same time, at most. Each is a whole client process.
const MAX_AT_ONCE: usize = 2;
/// A woken bot may wake one more (depth 1); that one may wake nobody. Stops bots from
/// waking each other in circles on the person's quota.
const MAX_DEPTH: u8 = 1;

/// Starts a client for a bot. A trait so tests wake nobody.
pub trait Waker: Send + Sync {
    /// Ids of the clients installed on this computer.
    fn installed(&self) -> Vec<String>;
    fn wake(&self, request: &WakeRequest) -> Result<WakeOutcome, WakeError>;
}

/// The real thing: the person's installed clients.
pub struct ClientWaker;

impl Waker for ClientWaker {
    fn installed(&self) -> Vec<String> {
        crate::model_source::installed_clients()
    }

    fn wake(&self, request: &WakeRequest) -> Result<WakeOutcome, WakeError> {
        fuli_wake::wake_in_client(request, &mut |_| {})
    }
}

/// How long a stopping service waits for its woken clients to be stopped.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// A bot FULI woke that is still at work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWake {
    pub bot_id: String,
    /// The project the waking message is about.
    pub project_id: Option<String>,
    /// The call chain the wake belongs to; the woken client's own calls carry it.
    pub trace_id: String,
    pub depth: u8,
}

/// What became of a request to wake a bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Started {
        /// The client's display name.
        client: String,
    },
    /// Not woken, and why, in words for the sender. The message still waits in the inbox.
    NotStarted(String),
}

/// Everything the wake's own thread needs.
struct Job {
    message_id: String,
    bot: Bot,
    client_id: String,
    workdir: PathBuf,
    call_id: String,
    trace_id: String,
    timeout: Duration,
    started: Instant,
}

/// Wakes `to` for `message` if the rules allow it. Returns at once; the answer arrives
/// on the message.
pub fn ask(env: &Env<'_>, message: &Message, to: &Bot) -> StoreResult<Asked> {
    let store = env.store;
    let no = |why: &str| Ok(Asked::NotStarted(why.to_string()));
    let wake = settings::wake_settings(store)?;
    if !wake.enabled {
        return no("waking is switched off in the settings");
    }
    let (Some(app), Some(waker)) = (env.app.shared(), env.app.waker()) else {
        return no("this FULI is not running as a background service");
    };
    let depth = {
        let active = env.app.wakes();
        if active.iter().any(|w| w.bot_id == to.id) {
            return no("it is already at work on an earlier message");
        }
        if active.len() >= MAX_AT_ONCE {
            return no("FULI is already waking as many bots as it does at once");
        }
        depth_for(&active, env.trace.trace_id.as_deref())
    };
    if depth > MAX_DEPTH {
        return no("a bot that was itself woken by a woken bot cannot wake another");
    }
    if wakes_today(store)? >= wake.max_per_day {
        return no("today's number of wakes is used up");
    }
    let client_id = match pick_client(store, to, &wake.client, &waker.installed())? {
        Ok(id) => id,
        Err(why) => return Ok(Asked::NotStarted(why)),
    };
    let client_name = fuli_clients::get(&client_id)
        .map_or(client_id.as_str(), |c| c.info().name)
        .to_string();
    let workdir = paths::bot_dir(env.app.data_dir(), &to.id);
    if let Err(err) = std::fs::create_dir_all(&workdir) {
        return no(&format!("its folder could not be made: {err}"));
    }

    let project = message
        .project_id
        .as_deref()
        .map(|id| store.get_project(id))
        .transpose()?
        .flatten();
    let ctx = Ctx {
        client: client_id.clone(),
        project,
        bot: Some(to.clone()),
        ..Default::default()
    };
    let started = Instant::now();
    // Logged when it begins, so the woken client's own calls have a parent to hang under;
    // the result is filled in when it ends.
    let Some(call) = calls::log(
        store,
        &ctx,
        env.trace,
        CallNote {
            source: CallSource::Wake,
            tool: "wake",
            title: &format!("wake {} in {client_name}", to.name),
            detail: "started",
            ok: true,
            started,
            returned_bytes: 0,
            body: None,
        },
    ) else {
        return no("the call log could not be written");
    };
    env.app.wakes().push(ActiveWake {
        bot_id: to.id.clone(),
        project_id: message.project_id.clone(),
        trace_id: call.trace_id.clone(),
        depth,
    });
    let job = Job {
        message_id: message.id.clone(),
        bot: to.clone(),
        client_id,
        workdir,
        call_id: call.id.clone(),
        trace_id: call.trace_id,
        timeout: wake.timeout,
        started,
    };
    let bot_id = to.id.clone();
    let spawned = std::thread::Builder::new()
        .name("fuli-wake".into())
        .spawn(move || run(&app, waker.as_ref(), &job));
    if let Err(err) = spawned {
        env.app.wakes().retain(|w| w.bot_id != bot_id);
        let why = format!("the wake could not be started: {err}");
        calls::finish(store, &call.id, started, false, &why, 0, None);
        return Ok(Asked::NotStarted(why));
    }
    Ok(Asked::Started {
        client: client_name,
    })
}

/// How deep in a chain of wakes a call with this trace sits: 0 when the caller was not
/// woken by FULI, otherwise one more than the deepest wake of its chain.
fn depth_for(active: &[ActiveWake], trace_id: Option<&str>) -> u8 {
    trace_id
        .and_then(|trace| {
            active
                .iter()
                .filter(|w| w.trace_id == trace)
                .map(|w| w.depth)
                .max()
        })
        .map_or(0, |deepest| deepest.saturating_add(1))
}

fn wakes_today(store: &Store) -> StoreResult<usize> {
    let since = rfc3339_hours_ago(24);
    Ok(store
        .calls(&CallQuery {
            source: Some(CallSource::Wake),
            limit: Some(500),
            ..Default::default()
        })?
        .iter()
        .filter(|call| call.created_at >= since)
        .count())
}

/// The client to wake the bot in: the one the person gave the bot, else the one set for
/// all bots, else where the bot last worked, else the first installed one that can be
/// woken. A client the person named is never silently swapped for another.
fn pick_client(
    store: &Store,
    bot: &Bot,
    for_all_bots: &str,
    installed: &[String],
) -> StoreResult<Result<String, String>> {
    let can_wake = |id: &str| fuli_clients::get(id).is_some_and(|c| c.wake().is_some());
    let named = bot
        .home_client
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .or(Some(for_all_bots.trim()).filter(|c| !c.is_empty()));
    if let Some(named) = named {
        let id = normalize_client_id(named);
        return Ok(match (can_wake(&id), installed.contains(&id)) {
            (false, _) => Err(format!("FULI cannot wake a bot in {named}")),
            (true, false) => Err(format!("{named} is not installed on this computer")),
            (true, true) => Ok(id),
        });
    }
    let last_worked_in = store.latest_session_of_bot(&bot.id)?.map(|s| s.client_id);
    Ok(last_worked_in
        .into_iter()
        .chain(installed.iter().cloned())
        .find(|id| can_wake(id) && installed.contains(id))
        .ok_or_else(|| "no installed client can be woken".to_string()))
}

/// Gives the woken clients a moment to be stopped once the service is told to stop. Each
/// run looks at the stop flag several times a second and takes its client down with it;
/// leaving at once would let those clients work on with nobody to take their answer.
pub(crate) fn let_wakes_stop(app: &App) {
    let give_up = Instant::now() + STOP_WAIT;
    while !app.wakes().is_empty() && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The wake itself, on its own thread: it can take minutes, and the database is only
/// held before and after.
fn run(app: &App, waker: &dyn Waker, job: &Job) {
    let result = match request_for(app, job) {
        Ok(request) => waker.wake(&request).map_err(|err| err.to_string()),
        Err(err) => Err(format!("the message could not be read: {err}")),
    };
    settle(app, job, result);
    app.wakes().retain(|w| w.bot_id != job.bot.id);
}

fn request_for(app: &App, job: &Job) -> StoreResult<WakeRequest> {
    let store = app.store();
    let message = store
        .get_message(&job.message_id)?
        .ok_or_else(|| fuli_store::StoreError::NotFound(format!("message {}", job.message_id)))?;
    let project = message
        .project_id
        .as_deref()
        .map(|id| store.get_project(id))
        .transpose()?
        .flatten()
        .map(|p| WakeProject {
            name: p.name,
            description: p.description,
        });
    // Handing it to the client is delivery.
    store.mark_delivered(std::slice::from_ref(&message.id))?;
    Ok(WakeRequest {
        bot_name: job.bot.name.clone(),
        bot_duty: job.bot.duty.clone(),
        permissions: job.bot.permissions.clone(),
        client_id: job.client_id.clone(),
        // A fresh conversation each time: the bot gets what it needs from FULI, and a
        // long resumed one would be paid for again on every wake.
        client_session_id: None,
        workdir: job.workdir.clone(),
        message: WakeMessage {
            id: message.id.clone(),
            from: sender_name(&store, &message),
            kind: message.kind,
            body: message.body,
        },
        project,
        reply_lang: job.bot.reply_lang.clone(),
        extra_env: TraceCtx::child_env(&job.trace_id, &job.call_id)
            .map(|(name, value)| (name.to_string(), value))
            .to_vec(),
        timeout: job.timeout,
        config_home: None,
        stop: Some(app.shutdown_flag()),
    })
}

/// Writes the answer (or why there is none) onto the message and the call log.
fn settle(app: &App, job: &Job, result: Result<WakeOutcome, String>) {
    let (answer, problem, body) = match result {
        Ok(outcome) => {
            let problem = match outcome.problem() {
                Some(problem) => Some(problem.to_string()),
                None if outcome.answer.trim().is_empty() => {
                    Some("the bot finished without saying anything".to_string())
                }
                None => None,
            };
            let body = json!({
                "client": job.client_id,
                "ran": outcome.how_it_ran,
                "result": outcome.state,
                "answer": outcome.answer,
            });
            (outcome.answer, problem, body)
        }
        Err(why) => {
            let body = json!({ "client": job.client_id, "problem": why });
            (String::new(), Some(why), body)
        }
    };
    let store = app.store();
    // The bot may have answered through the message tool itself; that answer stands.
    let already_answered = store
        .get_message(&job.message_id)
        .ok()
        .flatten()
        .is_some_and(|m| m.status == MessageStatus::Answered);
    if !already_answered {
        let _ = match &problem {
            None => store.answer_message(&job.message_id, answer.trim()),
            Some(why) => store.fail_message(&job.message_id, why),
        };
    }
    calls::finish(
        &store,
        &job.call_id,
        job.started,
        problem.is_none(),
        problem.as_deref().unwrap_or("answered"),
        answer.len(),
        Some(body),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::testing::{app, bot_call, call_as, shop_with_mira};
    use fuli_domain::BotRole;
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_MESSAGE};
    use fuli_wake::WakeState;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    /// Wakes nobody: remembers what it was asked and answers as told.
    struct FakeWaker {
        installed: Vec<String>,
        answer: Result<WakeOutcome, WakeError>,
        seen: Mutex<Vec<WakeRequest>>,
    }

    impl FakeWaker {
        fn answering(text: &str) -> Arc<Self> {
            Arc::new(Self {
                installed: vec!["codex".into()],
                answer: Ok(WakeOutcome {
                    answer: text.into(),
                    client_session_id: Some("woken-1".into()),
                    state: WakeState::Finished,
                    how_it_ran: "fake client".into(),
                }),
                seen: Mutex::new(Vec::new()),
            })
        }

        fn failing(error: WakeError) -> Arc<Self> {
            Arc::new(Self {
                installed: vec!["codex".into()],
                answer: Err(error),
                seen: Mutex::new(Vec::new()),
            })
        }
    }

    impl Waker for FakeWaker {
        fn installed(&self) -> Vec<String> {
            self.installed.clone()
        }

        fn wake(&self, request: &WakeRequest) -> Result<WakeOutcome, WakeError> {
            self.seen.lock().unwrap().push(request.clone());
            self.answer.clone()
        }
    }

    /// A shop with Mira (lead) and Otto, and a service that wakes through `waker`.
    fn shop(tag: &str, waker: Arc<FakeWaker>) -> (Arc<App>, String) {
        let app = app(tag).into_shared();
        app.set_waker(waker);
        let (project_id, _) = shop_with_mira(&app);
        let otto = {
            let store = app.store();
            let otto = store.create_bot("Otto", "reviews", "en", None).unwrap();
            store
                .join_project(&otto.id, &project_id, BotRole::Member)
                .unwrap();
            otto
        };
        (app, otto.id)
    }

    fn send_waking(app: &App, body: &str) -> Value {
        bot_call(
            app,
            TOOL_MESSAGE,
            json!({"action": "send", "to": "Otto", "body": body, "wake": true}),
        )
        .unwrap()
    }

    fn wait_for(app: &App, id: &Value) -> Value {
        bot_call(
            app,
            TOOL_MESSAGE,
            json!({"action": "wait", "message_id": id}),
        )
        .unwrap()
    }

    fn clean(app: &App) {
        let _ = std::fs::remove_dir_all(app.data_dir());
    }

    #[test]
    fn a_waking_message_starts_the_bots_client_and_its_answer_comes_back() {
        let waker = FakeWaker::answering("  Passed, one nit on naming.  ");
        let (app, otto_id) = shop("wake-ok", waker.clone());
        let sent = send_waking(&app, "Did the API review pass?");
        assert_eq!(sent["woken"], true);
        assert!(sent["note"].as_str().unwrap().contains("Codex"));

        let answer = wait_for(&app, &sent["id"]);
        assert_eq!(answer["status"], "answered");
        assert_eq!(answer["reply"], "Passed, one nit on naming.");

        let seen = waker.seen.lock().unwrap();
        let request = &seen[0];
        assert_eq!(request.bot_name, "Otto");
        assert_eq!(request.client_id, "codex");
        assert_eq!(request.message.from, "Mira");
        assert_eq!(request.message.body, "Did the API review pass?");
        assert_eq!(request.project.as_ref().unwrap().name, "Shop");
        assert_eq!(request.workdir, paths::bot_dir(app.data_dir(), &otto_id));
        assert!(request.workdir.is_dir());
        assert_eq!(request.timeout, Duration::from_secs(600));
        assert_eq!(request.extra_env.len(), 2, "the call chain is handed down");

        // The thread clears its entry right after writing the answer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.wakes().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.wakes().is_empty());
        let store = app.store();
        let wakes = store
            .calls(&CallQuery {
                source: Some(CallSource::Wake),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].title, "wake Otto in Codex");
        assert_eq!(wakes[0].detail, "answered");
        assert!(wakes[0].ok);
        assert_eq!(request.extra_env[0].1, wakes[0].trace_id);
        assert_eq!(request.extra_env[1].1, wakes[0].id);
        let body = store.call_body(&wakes[0].id).unwrap().unwrap();
        assert!(body.contains("fake client") && body.contains("one nit on naming"));
        drop(store);
        clean(&app);
    }

    #[test]
    fn a_wake_that_fails_says_why_on_the_message() {
        let waker = FakeWaker::failing(WakeError::NotLoggedIn {
            login_command: Some("codex login".into()),
        });
        let (app, _) = shop("wake-fail", waker);
        let sent = send_waking(&app, "ping");
        assert_eq!(sent["woken"], true);
        let answer = wait_for(&app, &sent["id"]);
        assert_eq!(answer["status"], "failed");
        assert!(answer["reason"].as_str().unwrap().contains("codex login"));
        clean(&app);
    }

    #[test]
    fn a_wake_is_refused_with_a_reason_and_the_message_still_waits() {
        let waker = FakeWaker::answering("never asked");
        let (app, otto_id) = shop("wake-no", waker.clone());
        let refused = |why: &str| {
            let sent = send_waking(&app, "ping");
            assert_eq!(sent["woken"], false, "{sent}");
            assert_eq!(sent["status"], "queued");
            let note = sent["note"].as_str().unwrap().to_string();
            assert!(note.contains(why), "{note}");
        };
        let set = |key: &str, value: &str| {
            call_as(
                &app,
                "ui",
                "ui",
                None,
                "",
                TOOL_MANAGE,
                json!({"action": "settings.set", "args": {"key": key, "value": value}}),
            )
            .unwrap();
        };

        set(settings::WAKE_ENABLED, "false");
        refused("switched off");
        set(settings::WAKE_ENABLED, "");

        set(settings::WAKE_MAX_PER_DAY, "0");
        refused("used up");
        set(settings::WAKE_MAX_PER_DAY, "");

        set(settings::WAKE_CLIENT, "cursor");
        refused("not installed");
        set(settings::WAKE_CLIENT, "some-new-client");
        refused("cannot wake");
        set(settings::WAKE_CLIENT, "");

        app.wakes().push(ActiveWake {
            bot_id: otto_id,
            project_id: None,
            trace_id: "t-1".into(),
            depth: 0,
        });
        refused("already at work");
        app.wakes().clear();

        assert!(waker.seen.lock().unwrap().is_empty());
        clean(&app);
    }

    #[test]
    fn a_chain_of_wakes_stops_after_one_more() {
        let wake = |trace: &str, depth| ActiveWake {
            bot_id: format!("bot-{depth}"),
            project_id: None,
            trace_id: trace.into(),
            depth,
        };
        // Not woken by FULI: the first wake of a chain.
        assert_eq!(depth_for(&[], None), 0);
        assert_eq!(depth_for(&[wake("t-1", 0)], Some("other")), 0);
        // Sent from inside a wake: one deeper than the deepest of its chain.
        assert_eq!(depth_for(&[wake("t-1", 0)], Some("t-1")), 1);
        let two = [wake("t-1", 0), wake("t-1", 1)];
        assert!(depth_for(&two, Some("t-1")) > MAX_DEPTH);
    }

    #[test]
    fn the_client_is_the_persons_choice_then_where_the_bot_last_worked() {
        let app = app("wake-pick");
        let (project_id, mira_id) = shop_with_mira(&app);
        let store = app.store();
        let mira = store.get_bot(&mira_id).unwrap().unwrap();
        let installed = vec!["codex".to_string(), "claude-code".to_string()];
        let pick = |bot: &Bot, all: &str| pick_client(&store, bot, all, &installed).unwrap();

        assert_eq!(pick(&mira, ""), Ok("codex".into()), "first installed");
        store
            .touch_session(
                "claude-code",
                "s9",
                "/work/shop",
                "",
                Some(&project_id),
                Some(&mira_id),
            )
            .unwrap();
        assert_eq!(pick(&mira, ""), Ok("claude-code".into()), "last worked in");
        assert_eq!(pick(&mira, "Codex"), Ok("codex".into()), "set for all bots");
        let at_home = Bot {
            home_client: Some("claude-code".into()),
            ..mira.clone()
        };
        assert_eq!(pick(&at_home, "codex"), Ok("claude-code".into()));
        let elsewhere = Bot {
            home_client: Some("cursor".into()),
            ..mira
        };
        assert!(pick(&elsewhere, "").unwrap_err().contains("not installed"));
        assert!(
            pick_client(&store, &at_home, "", &[])
                .unwrap()
                .unwrap_err()
                .contains("not installed")
        );
    }

    #[test]
    fn a_client_in_a_bots_own_folder_is_that_bot_on_the_wakes_project() {
        let (app, otto_id) = shop("wake-ctx", FakeWaker::answering("ok"));
        let project_id = app.store().list_projects(false).unwrap()[0].id.clone();
        let folder = paths::bot_dir(app.data_dir(), &otto_id)
            .join("notes")
            .display()
            .to_string();
        let resolve =
            |cwd: &str| crate::context::resolve(&app, &app.store(), "codex", Some("w1"), cwd);

        let idle = resolve(&folder).unwrap();
        assert_eq!(idle.bot_id(), Some(otto_id.as_str()));
        assert_eq!(idle.project_id(), None, "no wake is running");

        app.wakes().push(ActiveWake {
            bot_id: otto_id.clone(),
            project_id: Some(project_id.clone()),
            trace_id: "t-1".into(),
            depth: 0,
        });
        let woken = resolve(&folder).unwrap();
        assert_eq!(woken.bot_id(), Some(otto_id.as_str()));
        assert_eq!(woken.project_id(), Some(project_id.as_str()));
        // Another folder is not Otto's just because Otto is awake.
        let elsewhere = resolve("/somewhere/else").unwrap();
        assert_ne!(elsewhere.bot_id(), Some(otto_id.as_str()));
    }
}
