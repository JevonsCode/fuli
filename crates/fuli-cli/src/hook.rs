//! `fuli hook`: the hot path, run by a client on every prompt and every turn end. It reads
//! the client's payload, hands it to the background service, and prints back only what the
//! client should add to the prompt. It must never break or slow the client: it always exits
//! 0, prints nothing else on stdout, and when the service is down it leaves the event in the
//! spool folder and moves on.

use std::io::{self, Write};
use std::time::Duration;

use fuli_clients::registry::{self, ClientHooks};
use fuli_domain::paths::{is_inside_sandbox, spool_dir};
use fuli_domain::{new_id, now_rfc3339};
use fuli_ipc::{IpcRequest, IpcResponse, TraceCtx, send_request_within, spool};

use crate::context::Context;
use crate::daemon_ctl::{self, StartError};

/// The longest a client is ever made to wait for the service. A normal answer takes a few
/// milliseconds; past this the turn goes on without FULI's lines and the event is kept.
const SERVICE_WAIT: Duration = Duration::from_millis(1500);

/// One hook call as the process received it.
pub struct HookInput<'a> {
    pub client: &'a str,
    pub event: &'a str,
    /// Everything the client wrote to stdin.
    pub payload: &'a str,
    /// This process's working directory, used when the client did not name one.
    pub process_cwd: String,
    /// The process runs inside a session FULI started itself (read from the environment by
    /// the caller, so tests never set it).
    pub internal_marker: bool,
}

/// What became of the event. Only for tests and diagnostics; the exit code is always 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookOutcome {
    /// Unknown client, or one FULI has no hooks for.
    NoHooks,
    /// The payload could not be read.
    BadPayload,
    /// A session FULI started itself: nothing is recorded.
    Internal,
    /// The service took it.
    Delivered,
    /// The service was not reachable; the event waits in the spool.
    Spooled,
    /// Neither the service nor the spool took it.
    Lost,
}

pub fn run(
    ctx: &Context,
    input: &HookInput,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> HookOutcome {
    let Some(hooks) = registry::get(input.client).and_then(|c| c.hooks()) else {
        debug(ctx, err, &format!("no hooks for client {:?}", input.client));
        return HookOutcome::NoHooks;
    };
    let mut added = false;
    let outcome = deliver(ctx, input, hooks, out, err, &mut added);
    if !added {
        // Some clients read every hook's output; they get their word for "nothing".
        let _ = out.write_all(hooks.render_nothing().as_bytes());
        let _ = out.flush();
    }
    outcome
}

/// Hands the event to the service and prints what it adds; `added` says whether it did.
fn deliver(
    ctx: &Context,
    input: &HookInput,
    hooks: &dyn ClientHooks,
    out: &mut dyn Write,
    err: &mut dyn Write,
    added: &mut bool,
) -> HookOutcome {
    let mut event = match hooks.parse(input.event, input.payload) {
        Ok(event) => event,
        Err(e) => {
            debug(ctx, err, &format!("payload not read: {e}"));
            return HookOutcome::BadPayload;
        }
    };
    if event.cwd.trim().is_empty() {
        event.cwd = input.process_cwd.clone();
    }
    if input.internal_marker || is_inside_sandbox(&ctx.data_dir, &event.cwd) {
        return HookOutcome::Internal;
    }
    let request = IpcRequest::Hook {
        event_id: new_id(),
        event: match serde_json::to_value(&event) {
            Ok(value) => value,
            Err(e) => {
                debug(ctx, err, &format!("event not encoded: {e}"));
                return HookOutcome::Lost;
            }
        },
        trace: TraceCtx::from_env(),
        received_at: now_rfc3339(),
    };
    match send_request_within(&ctx.ipc_name, &request, SERVICE_WAIT) {
        Ok(IpcResponse::HookReply { inject, .. }) => {
            if let Some(text) = inject.filter(|t| !t.trim().is_empty()) {
                let _ = out.write_all(hooks.render_injection(&text).as_bytes());
                let _ = out.flush();
                *added = true;
            }
            HookOutcome::Delivered
        }
        Ok(other) => {
            debug(ctx, err, &format!("service answered {other:?}"));
            HookOutcome::Delivered
        }
        // The service is there but slow. It may still take this event, so the copy kept
        // here carries the same id: the service records an id once.
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            debug(ctx, err, &format!("service too slow: {e}"));
            keep_for_later(ctx, &request, err)
        }
        // The service is running but this caller may not open its pipe (a client's sandbox,
        // say). Starting another one from here would only give it the sandbox's limits.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            debug(ctx, err, &format!("service refused this caller: {e}"));
            keep_for_later(ctx, &request, err)
        }
        Err(e) => {
            debug(ctx, err, &format!("service not reached: {e}"));
            let outcome = keep_for_later(ctx, &request, err);
            start_service(ctx, err);
            outcome
        }
    }
}

fn keep_for_later(ctx: &Context, request: &IpcRequest, err: &mut dyn Write) -> HookOutcome {
    match spool::write_event(&spool_dir(&ctx.data_dir), request) {
        Ok(_) => HookOutcome::Spooled,
        Err(e) => {
            debug(ctx, err, &format!("spool not written: {e}"));
            HookOutcome::Lost
        }
    }
}

/// Starts the service without waiting for it.
fn start_service(ctx: &Context, err: &mut dyn Write) {
    match daemon_ctl::spawn_detached(ctx) {
        Ok(()) => {}
        Err(StartError::Missing(path)) => debug(
            ctx,
            err,
            &format!("service program missing at {}", path.display()),
        ),
        Err(StartError::Spawn(path, e)) => debug(
            ctx,
            err,
            &format!("could not start {}: {e}", path.display()),
        ),
    }
}

fn debug(ctx: &Context, err: &mut dyn Write, message: &str) {
    if ctx.debug {
        let _ = writeln!(err, "fuli hook: {message}");
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use fuli_ipc::{ListenerExt, bind_listener, cleanup_endpoint, read_frame, write_frame};
    use serde_json::Value;

    use super::*;
    use crate::context::testing::{TempDir, context};

    fn input<'a>(client: &'a str, event: &'a str, payload: &'a str) -> HookInput<'a> {
        HookInput {
            client,
            event,
            payload,
            process_cwd: "/work/demo".into(),
            internal_marker: false,
        }
    }

    fn claude_prompt() -> String {
        serde_json::json!({
            "session_id": "s-1",
            "prompt": "what did we decide about the pipe?",
            "hook_event_name": "UserPromptSubmit"
        })
        .to_string()
    }

    #[test]
    fn a_prompt_event_prints_exactly_the_clients_injection() {
        let data = TempDir::new("hook-live");
        let ctx = context("hook-live", data.path());
        let listener = bind_listener(&ctx.ipc_name).expect("bind");
        let endpoint = ctx.ipc_name.clone();
        let server = thread::spawn(move || {
            let mut stream = listener.incoming().next().unwrap().expect("accept");
            let req: IpcRequest = read_frame(&mut stream).expect("read");
            write_frame(
                &mut stream,
                &IpcResponse::HookReply {
                    elapsed_us: 10,
                    inject: Some("The pipe name ends in -next.".into()),
                    note: String::new(),
                },
            )
            .expect("write");
            cleanup_endpoint(&endpoint);
            req
        });

        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(
            &ctx,
            &input("claude-code", "prompt", &payload),
            &mut out,
            &mut err,
        );
        assert_eq!(outcome, HookOutcome::Delivered);
        let expected = registry::get("claude-code")
            .unwrap()
            .hooks()
            .unwrap()
            .render_injection("The pipe name ends in -next.");
        assert_eq!(String::from_utf8(out).unwrap(), expected);
        assert!(err.is_empty());

        let IpcRequest::Hook {
            event, event_id, ..
        } = server.join().unwrap()
        else {
            panic!("not a hook request")
        };
        assert!(!event_id.is_empty());
        assert_eq!(event["client_id"], "claude-code");
        assert_eq!(event["event"], "prompt_submit");
        assert_eq!(
            event["cwd"], "/work/demo",
            "the process folder fills a missing cwd"
        );
        assert_eq!(event["fuli_internal"], Value::Bool(false));
        assert!(spool::pending(&spool_dir(data.path())).unwrap().is_empty());
    }

    #[test]
    fn with_nothing_listening_the_event_waits_in_the_spool() {
        let data = TempDir::new("hook-spool");
        let ctx = context("hook-spool", data.path());
        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(
            &ctx,
            &input("claude-code", "prompt", &payload),
            &mut out,
            &mut err,
        );
        assert_eq!(outcome, HookOutcome::Spooled);
        assert!(out.is_empty());
        assert!(err.is_empty(), "quiet unless debugging");
        let waiting = spool::pending(&spool_dir(data.path())).unwrap();
        assert_eq!(waiting.len(), 1);
        let IpcRequest::Hook { event, .. } = &waiting[0].request else {
            panic!("not a hook request")
        };
        assert_eq!(event["prompt"], "what did we decide about the pipe?");
    }

    #[test]
    fn a_dsh_turn_end_from_the_bridge_is_kept_in_the_session_folder() {
        let data = TempDir::new("hook-dsh");
        let ctx = context("hook-dsh", data.path());
        // The bridge's Stop payload has no reply; here it also has no `cwd`, so the folder
        // the hook runs in (the session's, as the bridge starts it) stands in.
        let payload = serde_json::json!({
            "session_id": "session-1",
            "transcript_path": "",
            "hook_event_name": "Stop",
            "stop_hook_active": false
        })
        .to_string();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(&ctx, &input("dsh", "stop", &payload), &mut out, &mut err);
        assert_eq!(outcome, HookOutcome::Spooled);
        assert!(out.is_empty() && err.is_empty());
        let waiting = spool::pending(&spool_dir(data.path())).unwrap();
        let IpcRequest::Hook { event, .. } = &waiting[0].request else {
            panic!("not a hook request")
        };
        assert_eq!(event["client_id"], "dsh");
        assert_eq!(event["event"], "stop");
        assert_eq!(event["session_id"], "session-1");
        assert_eq!(
            event["cwd"], "/work/demo",
            "the bridge runs it in the session folder"
        );
        assert_eq!(event["last_reply"], Value::Null);
    }

    #[test]
    fn a_client_that_reads_every_hooks_output_gets_its_word_for_nothing() {
        let data = TempDir::new("hook-nothing");
        let ctx = context("hook-nothing", data.path());
        let payload = serde_json::json!({
            "conversationId": "c-1",
            "cwd": "/work/demo",
            "lastUserInput": "hello",
            "invocationNum": 0
        })
        .to_string();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(
            &ctx,
            &input("antigravity", "prompt", &payload),
            &mut out,
            &mut err,
        );
        assert_eq!(outcome, HookOutcome::Spooled);
        assert_eq!(String::from_utf8(out).unwrap(), "{}");
        // A payload that cannot be read still answers in the client's own form.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let outcome = run(
            &ctx,
            &input("antigravity", "prompt", "not json"),
            &mut out,
            &mut err,
        );
        assert_eq!(outcome, HookOutcome::BadPayload);
        assert_eq!(String::from_utf8(out).unwrap(), "{}");
    }

    #[test]
    fn a_service_that_does_not_answer_holds_the_client_only_briefly() {
        let data = TempDir::new("hook-slow");
        let mut ctx = context("hook-slow", data.path());
        ctx.debug = true;
        let listener = bind_listener(&ctx.ipc_name).expect("bind");
        let (release, held) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let mut stream = listener.incoming().next().unwrap().expect("accept");
            let _: IpcRequest = read_frame(&mut stream).expect("read");
            let _ = held.recv();
        });

        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let started = std::time::Instant::now();
        let outcome = run(
            &ctx,
            &input("claude-code", "prompt", &payload),
            &mut out,
            &mut err,
        );
        assert!(started.elapsed() < SERVICE_WAIT + Duration::from_secs(2));
        assert_eq!(outcome, HookOutcome::Spooled);
        assert!(out.is_empty());
        let said = String::from_utf8(err).unwrap();
        assert!(said.contains("too slow"), "{said}");
        // A slow service is still a running one: no second one is started.
        assert!(!said.contains("service program missing"), "{said}");
        assert_eq!(spool::pending(&spool_dir(data.path())).unwrap().len(), 1);

        release.send(()).unwrap();
        server.join().unwrap();
        cleanup_endpoint(&ctx.ipc_name);
    }

    #[test]
    fn debugging_names_the_missing_service_program() {
        let data = TempDir::new("hook-debug");
        let mut ctx = context("hook-debug", data.path());
        ctx.debug = true;
        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        run(
            &ctx,
            &input("codex", "prompt", &payload),
            &mut out,
            &mut err,
        );
        assert!(out.is_empty());
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("service program missing")
        );
    }

    #[test]
    fn a_session_fuli_started_contacts_nobody_and_spools_nothing() {
        let data = TempDir::new("hook-internal");
        let ctx = context("hook-internal", data.path());
        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());

        let mut marked = input("claude-code", "prompt", &payload);
        marked.internal_marker = true;
        assert_eq!(
            run(&ctx, &marked, &mut out, &mut err),
            HookOutcome::Internal
        );

        let mut in_sandbox = input("claude-code", "prompt", &payload);
        in_sandbox.process_cwd = data
            .path()
            .join("sandbox")
            .join("run-1")
            .display()
            .to_string();
        assert_eq!(
            run(&ctx, &in_sandbox, &mut out, &mut err),
            HookOutcome::Internal
        );

        assert!(out.is_empty() && err.is_empty());
        assert!(!spool_dir(data.path()).exists());
    }

    #[test]
    fn clients_without_hooks_and_broken_payloads_exit_quietly() {
        let data = TempDir::new("hook-quiet");
        let ctx = context("hook-quiet", data.path());
        let payload = claude_prompt();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run(&ctx, &input("kiro", "prompt", &payload), &mut out, &mut err),
            HookOutcome::NoHooks
        );
        assert_eq!(
            run(
                &ctx,
                &input("no-such-client", "prompt", &payload),
                &mut out,
                &mut err
            ),
            HookOutcome::NoHooks
        );
        assert_eq!(
            run(
                &ctx,
                &input("claude-code", "prompt", "not json {"),
                &mut out,
                &mut err
            ),
            HookOutcome::BadPayload
        );
        assert!(out.is_empty() && err.is_empty());
        assert!(!spool_dir(data.path()).exists());
    }
}
