//! Takes one event from a client's hook: records the turn and answers with the lines to
//! add to the prompt. Runs on every prompt of every client, so it does little.

use std::time::Instant;

use serde_json::{Value, json};

use fuli_clients::{HookEvent, HookEventKind};
use fuli_domain::{CallSource, EpisodeOrigin, SessionControl, paths, rfc3339_hours_ago};

use fuli_ipc::{IpcResponse, TraceCtx};
use fuli_store::{EpisodeStart, Store, StoreError, StoreResult};

use crate::app::App;
use crate::calls::{self, CallNote, clip_chars};
use crate::context;
use crate::entry;

/// A turn's text is kept up to this many characters: a pasted file is not memory.
const MAX_TURN_CHARS: usize = 48_000;
/// A session a client did not name.
const UNNAMED_SESSION: &str = "default";

/// A mid-turn message (DSH's steering, files read in, goal messages) joins the running turn
/// only when that turn began within this many hours. An older open turn is one whose end
/// never came (an interruption, a crash), and what comes next is the person's new turn.
const JOIN_RUNNING_TURN_HOURS: i64 = 1;

/// The earliest start of a running turn a mid-turn message may join: an hour before the
/// message itself (a message replayed late from the spool keeps its own time).
fn join_since(when: Option<&str>) -> String {
    when.and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| {
            (at.with_timezone(&chrono::Utc) - chrono::Duration::hours(JOIN_RUNNING_TURN_HOURS))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        })
        .unwrap_or_else(|| rfc3339_hours_ago(JOIN_RUNNING_TURN_HOURS))
}

/// Answers one hook event. Never an error: a hook must not get in the client's way.
pub fn handle(
    app: &App,
    event_id: &str,
    event: Value,
    trace: &TraceCtx,
    received_at: &str,
) -> IpcResponse {
    let started = Instant::now();
    let reply = |inject: Option<String>, note: &str| IpcResponse::HookReply {
        elapsed_us: started.elapsed().as_micros() as u64,
        inject,
        note: note.to_string(),
    };
    let event: HookEvent = match serde_json::from_value(event) {
        Ok(event) => event,
        Err(err) => return reply(None, &format!("unreadable event: {err}")),
    };
    if event.fuli_internal || paths::is_inside_sandbox(app.data_dir(), &event.cwd) {
        return reply(None, "own session, not recorded");
    }
    let store = app.store();
    match take(app, &store, event_id, &event, trace, received_at, started) {
        Ok((inject, note)) => reply(inject, note),
        Err(err) => reply(None, &format!("not recorded: {err}")),
    }
}

fn take(
    app: &App,
    store: &Store,
    event_id: &str,
    event: &HookEvent,
    trace: &TraceCtx,
    received_at: &str,
    started: Instant,
) -> StoreResult<(Option<String>, &'static str)> {
    if !store.mark_event_seen(event_id)? {
        return Ok((None, "seen before"));
    }
    let session_id = event.session_id.as_deref().unwrap_or(UNNAMED_SESSION);
    let mut ctx = context::resolve(app, store, &event.client_id, Some(session_id), &event.cwd)?;
    let control = ctx
        .session
        .as_ref()
        .map_or(SessionControl::Normal, |s| s.control);
    if control == SessionControl::Disabled {
        return Ok((None, "FULI is off in this session"));
    }
    let model = event.model.as_deref().unwrap_or("");
    ctx.session = Some(store.touch_session(
        &ctx.client,
        session_id,
        &event.cwd,
        model,
        ctx.project_id(),
        ctx.bot_id(),
    )?);
    let recording = control == SessionControl::Normal;
    let when = Some(received_at).filter(|t| !t.trim().is_empty());

    match &event.event {
        // A turn the client began by itself is not something the person asked. It goes on
        // answering their last question, so its reply is added there; with no such
        // question in the session (the client's side request) nothing is kept.
        HookEventKind::PromptSubmit if event.client_started => {
            if recording && !store.continue_episode(&ctx.client, session_id)? {
                app.expect_own_turn_end(&ctx.client, session_id);
            }
            Ok((None, "the client's own turn"))
        }
        HookEventKind::PromptSubmit => {
            let prompt = event.prompt.as_deref().unwrap_or("");
            let kept = clip_turn(prompt);
            if recording && told_twice(store, &ctx.client, session_id, &kept)? {
                return Ok((None, "same turn told twice"));
            }
            // DSH fires its prompt hook for steering, files it reads in and scheduled or
            // goal messages too. Such a prompt while the turn is still running joins that
            // turn as added text and is never kept as something the person asked.
            let joined = recording
                && !prompt.trim().is_empty()
                && prompt_may_repeat_in_turn(&ctx.client)
                && store.add_to_open_episode(&ctx.client, session_id, &kept, &join_since(when))?;
            if recording && !joined && !prompt.trim().is_empty() {
                // A client at work in a bot's own folder is a bot FULI woke: its prompt is
                // FULI's framing and another bot's message, never the person's words.
                let origin = match paths::bot_of_folder(app.data_dir(), &event.cwd) {
                    Some(_) => EpisodeOrigin::Bot,
                    None => EpisodeOrigin::User,
                };
                store.begin_episode(&EpisodeStart {
                    client_id: ctx.client.clone(),
                    session_id: session_id.to_string(),
                    project_id: ctx.project_id().map(str::to_string),
                    bot_id: ctx.bot_id().map(str::to_string),
                    model: model.to_string(),
                    cwd: event.cwd.clone(),
                    prompt: kept,
                    origin,
                    started_at: when.map(str::to_string),
                })?;
            }
            let inject = entry::for_prompt(app, store, &ctx)?;
            calls::log(
                store,
                &ctx,
                trace,
                CallNote {
                    source: CallSource::Hook,
                    tool: "hook.prompt",
                    title: &clip_chars(prompt, 80),
                    detail: match (&inject, recording, joined) {
                        (Some(_), _, true) => "added to the running turn, entry lines added",
                        (None, _, true) => "added to the running turn",
                        (Some(_), true, false) => "turn recorded, entry lines added",
                        (None, true, false) => "turn recorded",
                        (Some(_), false, _) => "entry lines added, recording paused",
                        (None, false, _) => "recording paused",
                    },
                    ok: true,
                    started,
                    returned_bytes: inject.as_ref().map_or(0, String::len),
                    body: inject.as_ref().map(|text| json!({ "added": text })),
                },
            );
            Ok((
                inject,
                if joined {
                    "added to the running turn"
                } else {
                    "prompt"
                },
            ))
        }
        HookEventKind::Stop => {
            let reply = clip_turn(event.last_reply.as_deref().unwrap_or(""));
            if app.own_turn_ended(&ctx.client, session_id) {
                return Ok((None, "the client's own turn"));
            }
            if recording && nothing_to_close(store, &ctx.client, session_id, &reply)? {
                return Ok((None, "nothing to close"));
            }
            if recording {
                // With no turn open (FULI was installed mid-turn, or recording was paused
                // when the turn began) the store keeps the reply as a turn of its own.
                match store.finish_episode(&ctx.client, session_id, &reply, &[], when) {
                    Ok(_) | Err(StoreError::NotFound(_)) => {}
                    Err(err) => return Err(err),
                }
            }
            Ok((None, "stop"))
        }
        HookEventKind::SessionStart => Ok((None, "session start")),
        // The client is about to shorten the conversation, and FULI's lines go with what it
        // drops: the next prompt gets them again.
        HookEventKind::Other(name) if name == fuli_clients::hook_event::EVENT_PRE_COMPACT => {
            entry::forget(app, &ctx);
            Ok((None, "compacting: lines again next turn"))
        }
        HookEventKind::Other(_) => Ok((None, "ignored")),
    }
}

/// Whether this client's prompt hook also fires for text that joins a turn already running.
fn prompt_may_repeat_in_turn(client: &str) -> bool {
    fuli_clients::get(client).is_some_and(|c| c.info().prompt_may_repeat_in_turn)
}

/// Some clients run two sets of hooks for one turn (Cursor runs its own and Claude
/// Code's), so the same prompt can arrive twice under different event ids. A turn that
/// is still running and has exactly this prompt is that turn, not a new one.
fn told_twice(store: &Store, client: &str, session_id: &str, prompt: &str) -> StoreResult<bool> {
    Ok(store
        .episodes_of_session(client, session_id, 1)?
        .last()
        .is_some_and(|turn| turn.ended_at.is_empty() && turn.prompt == prompt))
}

/// A stop that would add nothing: no turn is open, and the reply is empty or is the one
/// the last turn already ended with (the second set of hooks telling the same end).
fn nothing_to_close(
    store: &Store,
    client: &str,
    session_id: &str,
    reply: &str,
) -> StoreResult<bool> {
    let turns = store.episodes_of_session(client, session_id, 1)?;
    let last = turns.last();
    let open = last.is_some_and(|turn| turn.ended_at.is_empty());
    Ok(!open && (reply.trim().is_empty() || last.is_some_and(|turn| turn.reply == reply)))
}

fn clip_turn(text: &str) -> String {
    if text.chars().count() <= MAX_TURN_CHARS {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(MAX_TURN_CHARS).collect();
    cut.push_str("\n[…cut by FULI]");
    cut
}

/// Builds the event a client's hook would send. For tests across this crate.
#[cfg(test)]
pub(crate) fn test_event(
    client: &str,
    kind: HookEventKind,
    session: &str,
    cwd: &str,
    text: &str,
) -> Value {
    let is_stop = kind == HookEventKind::Stop;
    serde_json::to_value(HookEvent {
        client_id: client.into(),
        event: kind,
        session_id: Some(session.into()),
        cwd: cwd.into(),
        prompt: (!is_stop).then(|| text.to_string()),
        last_reply: is_stop.then(|| text.to_string()),
        transcript_path: None,
        model: Some("test-model".into()),
        fuli_internal: false,
        client_started: false,
    })
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{BotRole, CallQuery, DirKind};

    fn app(tag: &str) -> App {
        App::in_memory(&std::env::temp_dir().join(format!("fuli-daemon-test-hooks-{tag}"))).unwrap()
    }

    fn send(app: &App, id: &str, event: Value) -> (Option<String>, String) {
        match handle(app, id, event, &TraceCtx::default(), "2026-12-05T08:00:00Z") {
            IpcResponse::HookReply { inject, note, .. } => (inject, note),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn what_the_client_starts_by_itself_adds_to_the_persons_turn() {
        let app = app("own-turn");
        let event = |kind, session: &str, text: &str, own: bool| {
            let mut event = test_event("claude-code", kind, session, "/w", text);
            event["client_started"] = json!(own);
            event
        };
        send(
            &app,
            "e1",
            event(HookEventKind::PromptSubmit, "s1", "build it", false),
        );
        send(
            &app,
            "e2",
            event(
                HookEventKind::Stop,
                "s1",
                "Building in the background.",
                false,
            ),
        );
        // The background task ends: the client begins a turn nobody typed.
        let notice = event(
            HookEventKind::PromptSubmit,
            "s1",
            "<task-notification>done",
            true,
        );
        let (inject, note) = send(&app, "e3", notice);
        assert_eq!((inject, note.as_str()), (None, "the client's own turn"));
        send(
            &app,
            "e4",
            event(HookEventKind::Stop, "s1", "Built: 3 files.", false),
        );
        {
            let store = app.store();
            let turns = store.episodes_of_session("claude-code", "s1", 10).unwrap();
            assert_eq!(turns.len(), 1, "still the one thing the person asked");
            assert_eq!(turns[0].prompt, "build it");
            assert_eq!(
                turns[0].reply,
                "Building in the background.\n\nBuilt: 3 files."
            );
            assert!(!turns[0].ended_at.is_empty());
        }

        // A side request in a session of its own leaves nothing behind.
        let side = event(
            HookEventKind::PromptSubmit,
            "s2",
            "This is an app-generated request",
            true,
        );
        send(&app, "e5", side);
        let (_, note) = send(
            &app,
            "e6",
            event(HookEventKind::Stop, "s2", "Try: add tests", false),
        );
        assert_eq!(note, "the client's own turn");
        let store = app.store();
        assert!(
            store
                .episodes_of_session("claude-code", "s2", 10)
                .unwrap()
                .is_empty()
        );
        drop(store);
        // Only that one end is passed over.
        send(
            &app,
            "e7",
            event(
                HookEventKind::Stop,
                "s2",
                "A reply with no prompt seen",
                false,
            ),
        );
        let store = app.store();
        assert_eq!(
            store
                .episodes_of_session("claude-code", "s2", 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn after_the_client_shortens_the_conversation_the_lines_are_given_again() {
        let app = app("compact");
        {
            let store = app.store();
            let project = store.create_project("Shop", "").unwrap();
            store
                .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
                .unwrap();
            let bot = store.create_bot("Mira", "builds", "en", None).unwrap();
            store
                .join_project(&bot.id, &project.id, BotRole::Lead)
                .unwrap();
        }
        let prompt = |text: &str| {
            test_event(
                "claude-code",
                HookEventKind::PromptSubmit,
                "s1",
                "/work/shop",
                text,
            )
        };
        assert!(send(&app, "c1", prompt("one")).0.is_some());
        assert_eq!(send(&app, "c2", prompt("two")).0, None);
        let compact = test_event(
            "claude-code",
            HookEventKind::Other("pre_compact".into()),
            "s1",
            "/work/shop",
            "",
        );
        let (inject, note) = send(&app, "c3", compact);
        assert_eq!(
            (inject, note.as_str()),
            (None, "compacting: lines again next turn")
        );
        assert!(send(&app, "c4", prompt("three")).0.is_some());
    }

    #[test]
    fn a_prompt_and_its_stop_become_one_recorded_turn() {
        let app = app("turn");
        let (project_id, bot_id) = {
            let store = app.store();
            let project = store.create_project("Shop", "").unwrap();
            store
                .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
                .unwrap();
            let bot = store.create_bot("Mira", "builds", "en", None).unwrap();
            store
                .join_project(&bot.id, &project.id, BotRole::Lead)
                .unwrap();
            (project.id, bot.id)
        };

        let prompt = test_event(
            "claude-code",
            HookEventKind::PromptSubmit,
            "s1",
            "/work/shop",
            "add a cart badge",
        );
        let (inject, _) = send(&app, "ev-1", prompt.clone());
        assert!(inject.unwrap().contains("You are Mira"));
        // The same event again (a replay from the spool) changes nothing.
        assert_eq!(send(&app, "ev-1", prompt).1, "seen before");

        let stop = test_event(
            "claude-code",
            HookEventKind::Stop,
            "s1",
            "/work/shop",
            "badge added",
        );
        assert_eq!(send(&app, "ev-2", stop).0, None);

        let store = app.store();
        let turns = store.episodes_of_session("claude-code", "s1", 10).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt, "add a cart badge");
        assert_eq!(turns[0].reply, "badge added");
        assert_eq!(turns[0].project_id.as_deref(), Some(project_id.as_str()));
        assert_eq!(turns[0].bot_id.as_deref(), Some(bot_id.as_str()));
        assert_eq!(turns[0].started_at, "2026-12-05T08:00:00Z");
        let logged = store.calls(&CallQuery::default()).unwrap();
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].tool, "hook.prompt");
    }

    #[test]
    fn a_woken_bots_turn_is_kept_as_work_but_never_as_the_persons_words() {
        let app = app("woken");
        let bot = app
            .store()
            .create_bot("Mira", "builds", "en", None)
            .unwrap();
        let folder = paths::bot_dir(app.data_dir(), &bot.id)
            .display()
            .to_string();
        let message = "Message from Kai: always squash before a merge";
        send(
            &app,
            "ev-1",
            test_event(
                "claude-code",
                HookEventKind::PromptSubmit,
                "w1",
                &folder,
                message,
            ),
        );
        send(
            &app,
            "ev-2",
            test_event(
                "claude-code",
                HookEventKind::Stop,
                "w1",
                &folder,
                "squashed",
            ),
        );

        let store = app.store();
        let turns = store.episodes_of_session("claude-code", "w1", 10).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].origin, EpisodeOrigin::Bot);
        assert!(!turns[0].person_said("always squash before a merge"));
        assert!(
            store.episodes_waiting(None, 10).unwrap().is_empty(),
            "tidying never reads it as something the person said"
        );
        let found = store
            .index_search("squash", &fuli_store::IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(found.len(), 1, "the work stays searchable");
    }

    #[test]
    fn a_dsh_prompt_long_after_a_turn_that_never_ended_is_the_persons_new_turn() {
        let app = app("dsh-no-stop");
        let at = |id: &str, text: &str, when: &str| {
            let event = test_event("dsh", HookEventKind::PromptSubmit, "d1", "/w", text);
            match handle(&app, id, event, &TraceCtx::default(), when) {
                IpcResponse::HookReply { note, .. } => note,
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!(at("d-1", "fix the build", "2026-12-05T08:00:00Z"), "prompt");
        // The person broke the turn off, so no end came; two hours later they type again.
        assert_eq!(at("d-2", "now the docs", "2026-12-05T10:00:00Z"), "prompt");
        let store = app.store();
        let turns = store.episodes_of_session("dsh", "d1", 10).unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns.iter().any(|t| t.person_said("now the docs")));
    }

    #[test]
    fn a_dsh_prompt_inside_a_running_turn_is_added_text_not_the_persons_words() {
        let app = app("dsh-steer");
        let event = |client: &str, kind, text: &str| test_event(client, kind, "d1", "/w", text);
        let prompt = HookEventKind::PromptSubmit;
        assert_eq!(
            send(&app, "d-1", event("dsh", prompt.clone(), "fix the build")).1,
            "prompt"
        );
        // Steering, a file read in, or a goal message: the bridge fires the prompt hook again.
        let steer = event("dsh", prompt.clone(), "goal: keep the tests green");
        assert_eq!(send(&app, "d-2", steer).1, "added to the running turn");
        assert_eq!(
            send(&app, "d-3", event("dsh", HookEventKind::Stop, "")).1,
            "stop"
        );
        {
            let store = app.store();
            let turns = store.episodes_of_session("dsh", "d1", 10).unwrap();
            assert_eq!(turns.len(), 1);
            assert_eq!(turns[0].origin, EpisodeOrigin::User);
            assert_eq!(turns[0].prompt, "fix the build");
            assert_eq!(turns[0].added, "goal: keep the tests green");
            assert!(turns[0].person_said("fix the build"));
            assert!(!turns[0].person_said("keep the tests green"));
            assert!(!turns[0].ended_at.is_empty());
        }
        // After the turn's end, the next prompt is the person's again.
        assert_eq!(
            send(&app, "d-4", event("dsh", prompt.clone(), "now the docs")).1,
            "prompt"
        );
        assert_eq!(
            app.store()
                .episodes_of_session("dsh", "d1", 10)
                .unwrap()
                .len(),
            2
        );

        // Other clients' prompt hooks fire only for what the person typed: a second prompt
        // before the end is a new turn there.
        send(
            &app,
            "c-1",
            event("claude-code", prompt.clone(), "fix the build"),
        );
        send(&app, "c-2", event("claude-code", prompt, "and the docs"));
        let store = app.store();
        let turns = store.episodes_of_session("claude-code", "d1", 10).unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns.iter().all(|t| t.added.is_empty()));
    }

    #[test]
    fn one_turn_told_by_two_sets_of_hooks_is_recorded_once() {
        let app = app("twice");
        let ask = |id: &str, text: &str| {
            let event = test_event("cursor", HookEventKind::PromptSubmit, "c1", "/w", text);
            send(&app, id, event).1
        };
        assert_eq!(ask("ev-1", "rename the badge"), "prompt");
        // The second set of hooks tells the same prompt under its own event id.
        assert_eq!(ask("ev-2", "rename the badge"), "same turn told twice");
        let stop = test_event("cursor", HookEventKind::Stop, "c1", "/w", "renamed");
        assert_eq!(send(&app, "ev-3", stop.clone()).1, "stop");
        assert_eq!(send(&app, "ev-4", stop).1, "nothing to close");
        // Once the turn has ended, the same words again are a new turn.
        assert_eq!(ask("ev-5", "rename the badge"), "prompt");

        let store = app.store();
        let turns = store.episodes_of_session("cursor", "c1", 10).unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].reply, "renamed");
        assert!(turns[1].ended_at.is_empty());
        assert_eq!(store.calls(&CallQuery::default()).unwrap().len(), 2);
    }

    #[test]
    fn fulis_own_sessions_and_switched_off_sessions_leave_no_trace() {
        let app = app("quiet");
        let mut internal = test_event(
            "codex",
            HookEventKind::PromptSubmit,
            "s1",
            "/w",
            "tidy this",
        );
        internal["fuli_internal"] = json!(true);
        assert_eq!(send(&app, "ev-1", internal).1, "own session, not recorded");

        let sandbox = paths::sandbox_dir(app.data_dir());
        let inside = test_event(
            "codex",
            HookEventKind::PromptSubmit,
            "s2",
            &sandbox.join("run-1").display().to_string(),
            "tidy this",
        );
        assert_eq!(send(&app, "ev-2", inside).1, "own session, not recorded");

        {
            let store = app.store();
            store
                .touch_session("codex", "s3", "/w", "", None, None)
                .unwrap();
            store
                .set_session_control("codex", "s3", SessionControl::Disabled)
                .unwrap();
        }
        let off = test_event("codex", HookEventKind::PromptSubmit, "s3", "/w", "hello");
        assert_eq!(send(&app, "ev-3", off).1, "FULI is off in this session");

        {
            let store = app.store();
            store
                .touch_session("codex", "s4", "/w", "", None, None)
                .unwrap();
            store
                .set_session_control("codex", "s4", SessionControl::CapturePaused)
                .unwrap();
        }
        let paused = test_event("codex", HookEventKind::PromptSubmit, "s4", "/w", "private");
        send(&app, "ev-4", paused);

        let store = app.store();
        assert!(store.recent_episodes(None, None, 10).unwrap().is_empty());
    }

    #[test]
    fn a_stop_without_a_prompt_and_a_broken_event_are_harmless() {
        let app = app("odd");
        let stop = test_event("cursor", HookEventKind::Stop, "s1", "/w", "done");
        assert_eq!(send(&app, "ev-1", stop).1, "stop");
        let silent = test_event("cursor", HookEventKind::Stop, "s1", "/w", "");
        assert_eq!(send(&app, "ev-1b", silent).1, "nothing to close");
        let kept = app.store().episodes_of_session("cursor", "s1", 10).unwrap();
        assert_eq!(
            kept.len(),
            1,
            "the reply is kept; the empty stop adds nothing"
        );
        let (inject, note) = send(&app, "ev-2", json!({"nonsense": true}));
        assert!(inject.is_none() && note.starts_with("unreadable event"));
    }
}
