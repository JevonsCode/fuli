//! `fuli start`, `fuli stop` and `fuli open`: turning the background service and its window
//! on and off from the command line.

use std::io::Write;
use std::time::{Duration, Instant};

use fuli_ipc::{IpcRequest, IpcResponse, send_request};

use crate::context::Context;
use crate::daemon_ctl::{self, EnsureError, START_WAIT, StartError, Started};
use crate::strings::Strings;

const STOP_WAIT: Duration = Duration::from_secs(3);

pub fn start(ctx: &Context, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let strings = Strings::new(ctx.lang);
    match daemon_ctl::ensure_running(ctx, START_WAIT) {
        Ok(Started::AlreadyRunning) => say(out, &strings.already_running(), 0),
        Ok(Started::JustStarted) => say(out, &strings.started(), 0),
        Err(e) => say(err, &describe(&strings, &e), 1),
    }
}

pub fn stop(ctx: &Context, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let strings = Strings::new(ctx.lang);
    if !daemon_ctl::is_running(ctx) {
        return say(out, &strings.was_not_running(), 0);
    }
    match send_request(&ctx.ipc_name, &IpcRequest::Shutdown) {
        Ok(IpcResponse::Error { code, message }) => say(err, &format!("{code}: {message}"), 1),
        // A service that is going away may close the pipe before answering; what counts is
        // that it stops answering.
        _ if wait_until_stopped(ctx) => say(out, &strings.stopped(), 0),
        _ => say(err, &strings.no_answer("stop"), 1),
    }
}

pub fn open(ctx: &Context, page: Option<String>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let strings = Strings::new(ctx.lang);
    if let Err(e) = daemon_ctl::ensure_running(ctx, START_WAIT) {
        return say(err, &describe(&strings, &e), 1);
    }
    match send_request(&ctx.ipc_name, &IpcRequest::OpenUi { page }) {
        Ok(IpcResponse::UiOpened {
            already_running, ..
        }) => say(out, &strings.window_opened(already_running), 0),
        Ok(IpcResponse::Error { code, message }) => say(err, &format!("{code}: {message}"), 1),
        Ok(_) => say(err, &strings.unexpected_reply(), 1),
        Err(e) => say(err, &strings.no_answer(&e.to_string()), 1),
    }
}

/// Why the service could not be brought up, in plain words.
pub fn describe(strings: &Strings, err: &EnsureError) -> String {
    match err {
        EnsureError::Start(StartError::Missing(path)) => strings.service_missing(path),
        EnsureError::Start(StartError::Spawn(path, e)) => strings.service_spawn_failed(path, e),
        EnsureError::NoAnswer => strings.started_but_silent(),
    }
}

fn wait_until_stopped(ctx: &Context) -> bool {
    let deadline = Instant::now() + STOP_WAIT;
    while daemon_ctl::is_running(ctx) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn say(stream: &mut dyn Write, text: &str, code: i32) -> i32 {
    let _ = writeln!(stream, "{text}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::{TempDir, context};

    fn capture(f: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>) -> i32) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = f(&mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn without_a_service_program_start_and_open_say_what_is_missing() {
        let data = TempDir::new("life");
        let ctx = context("life", data.path());
        let (code, out, err) = capture(|o, e| start(&ctx, o, e));
        assert_eq!(code, 1);
        assert!(out.is_empty());
        assert!(err.contains("program is missing"), "{err}");
        let (code, _, err) = capture(|o, e| open(&ctx, Some("board".into()), o, e));
        assert_eq!(code, 1);
        assert!(err.contains("reinstall FULI"), "{err}");
    }

    #[test]
    fn stopping_a_service_that_is_not_running_is_fine() {
        let data = TempDir::new("life-stop");
        let ctx = context("life-stop", data.path());
        let (code, out, _) = capture(|o, e| stop(&ctx, o, e));
        assert_eq!(code, 0);
        assert_eq!(out, "FULI's background service was not running.\n");
    }
}
