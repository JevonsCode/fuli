//! Spawn a launched client, feed its output through the driver, deliver the person's answers,
//! and settle the result on every way it can end (answer, error, exit, timeout, kill).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crate::live::{
    Answer, Driver, Launch, LiveEvent, LiveTracker, Out, STOPPED, WAKE_TIMEOUT, first_line,
};
use crate::policy::looks_like_login_problem;
use crate::process::{WAKE_ENV, kill_process_tree, os_command, resolve_cli_binary, wslenv};

/// How long a client may take to exit after its turn is over before it is stopped.
const EXIT_GRACE: Duration = Duration::from_secs(4);

/// Plain-text output: every line printed is part of the answer. Used as the fallback for
/// clients whose structured mode is not available on this machine.
#[derive(Debug, Default)]
pub struct PlainText {
    lines: Vec<String>,
}

impl Driver for PlainText {
    fn line(&mut self, line: &str) -> Vec<Out> {
        let line = line.trim_end();
        if line.trim().is_empty() && self.lines.is_empty() {
            return Vec::new();
        }
        self.lines.push(line.to_string());
        vec![
            Out::Event(LiveEvent::Delta(format!("{line}\n"))),
            Out::Event(LiveEvent::Answer(self.lines.join("\n"))),
        ]
    }

    fn uses_stdin(&self) -> bool {
        false
    }
}

/// Run one turn. `answers` carries `(ask id, answer)` from the person; `on_event` sees every
/// event together with the tracker after it was applied.
pub fn run_live(
    launch: Launch,
    cwd: Option<&str>,
    timeout: Duration,
    answers: &Receiver<(String, Answer)>,
    on_event: impl FnMut(&LiveEvent, &LiveTracker),
) -> LiveTracker {
    run_live_until(launch, cwd, timeout, answers, &|| false, on_event)
}

/// [`run_live`], ended early once `stopped` says so: the client and everything it started
/// are stopped with it, so nothing keeps working for a caller that is gone.
pub fn run_live_until(
    launch: Launch,
    cwd: Option<&str>,
    timeout: Duration,
    answers: &Receiver<(String, Answer)>,
    stopped: &dyn Fn() -> bool,
    mut on_event: impl FnMut(&LiveEvent, &LiveTracker),
) -> LiveTracker {
    let mut tracker = LiveTracker::default();
    let mut launch = launch;
    loop {
        let fallback = launch.fallback.take();
        let (established, exit_error) = run_once(
            launch,
            cwd,
            timeout,
            answers,
            stopped,
            &mut tracker,
            &mut on_event,
        );
        match fallback {
            Some(next) if !established && tracker.answer.is_none() && !stopped() => {
                // An older CLI without the protocol: start over with its plain mode.
                tracker = LiveTracker::default();
                launch = *next;
            }
            _ => {
                tracker.settle(exit_error);
                return tracker;
            }
        }
    }
}

fn run_once(
    mut launch: Launch,
    cwd: Option<&str>,
    timeout: Duration,
    answers: &Receiver<(String, Answer)>,
    stopped: &dyn Fn() -> bool,
    tracker: &mut LiveTracker,
    on_event: &mut impl FnMut(&LiveEvent, &LiveTracker),
) -> (bool, Option<String>) {
    let resolved: PathBuf =
        resolve_cli_binary(&launch.program).unwrap_or_else(|| PathBuf::from(&launch.program));
    let mut cmd = os_command(&resolved, &launch.args);
    cmd.env(WAKE_ENV, "1")
        .stdin(if launch.driver.uses_stdin() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &launch.env {
        cmd.env(k, v);
    }
    // A client inside WSL only sees the variables WSLENV names.
    if launch.program == crate::opencode::wake::WSL_PROGRAM {
        let keys = std::iter::once(WAKE_ENV).chain(launch.env.iter().map(|(k, _)| k.as_str()));
        cmd.env(
            "WSLENV",
            wslenv(keys, std::env::var("WSLENV").ok().as_deref()),
        );
    }
    if let Some(dir) = cwd.filter(|s| !s.trim().is_empty())
        && Path::new(dir).is_dir()
    {
        cmd.current_dir(dir);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, Some(format!("spawn_failed:{e}"))),
    };
    let mut stdin: Option<ChildStdin> = child.stdin.take();

    let (tx, rx) = mpsc::channel::<String>();
    let reader = child.stdout.take().map(|pipe| {
        thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
    });
    let (err_tx, err_rx) = mpsc::channel::<String>();
    if let Some(mut pipe) = child.stderr.take() {
        thread::spawn(move || {
            let mut buf = String::new();
            let _ = pipe.read_to_string(&mut buf);
            let n = buf.chars().count();
            let _ = err_tx.send(buf.chars().skip(n.saturating_sub(400)).collect::<String>());
        });
    }

    let mut finished = false;
    let mut finished_at: Option<Instant> = None;
    let deadline = Instant::now() + timeout;
    let mut apply = |outs: Vec<Out>,
                     stdin: &mut Option<ChildStdin>,
                     finished: &mut bool,
                     tracker: &mut LiveTracker| {
        for out in outs {
            match out {
                Out::Write(line) => {
                    if let Some(w) = stdin.as_mut()
                        && (w.write_all(line.as_bytes()).is_err()
                            || w.write_all(b"\n").is_err()
                            || w.flush().is_err())
                    {
                        *stdin = None;
                    }
                }
                Out::Event(ev) => {
                    tracker.apply(&ev);
                    on_event(&ev, tracker);
                }
                Out::Finish => {
                    *finished = true;
                    // Closing stdin tells stream clients the conversation is over.
                    *stdin = None;
                }
            }
        }
    };

    let start = launch.driver.start();
    apply(start, &mut stdin, &mut finished, tracker);

    let mut stdout_open = true;
    let mut timed_out = false;
    let mut told_to_stop = false;
    let status = loop {
        if stdout_open {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(line) => {
                    let outs = launch.driver.line(&line);
                    apply(outs, &mut stdin, &mut finished, tracker);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => stdout_open = false,
            }
        } else {
            thread::sleep(Duration::from_millis(40));
        }
        while let Ok((ask_id, answer)) = answers.try_recv() {
            let outs = launch.driver.answer(&ask_id, &answer);
            apply(outs, &mut stdin, &mut finished, tracker);
        }
        if finished && finished_at.is_none() {
            finished_at = Some(Instant::now());
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let grace_over = finished_at.is_some_and(|t| t.elapsed() >= EXIT_GRACE);
                told_to_stop = !grace_over && stopped();
                if grace_over || told_to_stop || Instant::now() >= deadline {
                    timed_out = !grace_over && !told_to_stop;
                    kill_process_tree(&mut child);
                    let _ = child.wait();
                    break None;
                }
            }
            Err(_) => {
                kill_process_tree(&mut child);
                let _ = child.wait();
                break None;
            }
        }
    };
    drop(stdin);
    // A killed client's own children may still hold its pipes open: never wait on them long.
    let exited = status.is_some();
    if let Some(h) = reader
        && exited
    {
        let _ = h.join();
    }
    for line in rx.try_iter() {
        let outs = launch.driver.line(&line);
        apply(outs, &mut None, &mut finished, tracker);
    }
    let err_tail = err_rx
        .recv_timeout(if exited {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(200)
        })
        .unwrap_or_default();
    let established = launch.driver.established();

    let exit_error = if timed_out {
        Some(WAKE_TIMEOUT.to_string())
    } else if told_to_stop {
        Some(STOPPED.to_string())
    } else {
        match status {
            // Killed after the turn was over: that is how stream clients end.
            None if finished => None,
            None => Some("wait_failed".to_string()),
            Some(s) if s.success() || finished => None,
            Some(s) => {
                let tail = err_tail.trim();
                if looks_like_login_problem(tail) && tracker.blocked_on.is_none() {
                    let ev = LiveEvent::NeedsLogin {
                        command: launch.login_command.clone(),
                    };
                    tracker.apply(&ev);
                    on_event(&ev, tracker);
                }
                Some(format!(
                    "exit_{}:{}",
                    s.code().unwrap_or(-1),
                    first_line(tail, 120)
                ))
            }
        }
    };
    (established, exit_error)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::acp::{AcpDriver, AcpPolicy};
    use crate::codex::Codex;
    use crate::live::{BlockReason, LaunchRequest, LiveState, ProviderAdapter};
    use crate::testutil::TempDir;
    use std::os::unix::fs::PermissionsExt;

    /// A fake CLI: a shell script on disk standing in for the real program.
    fn fake_cli(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    fn plain(program: String) -> Launch {
        Launch {
            program,
            args: vec![],
            env: vec![],
            display: "fake".into(),
            driver: Box::new(PlainText::default()),
            login_command: None,
            fallback: None,
        }
    }

    #[test]
    fn plain_text_client_streams_lines_and_settles_done() {
        let dir = TempDir::new("run-plain");
        let launch = plain(fake_cli(dir.path(), "fake-plain", "echo one; echo two"));
        let (_tx, rx) = mpsc::channel();
        let mut seen = Vec::new();
        let t = run_live(launch, None, Duration::from_secs(10), &rx, |ev, _| {
            seen.push(ev.clone())
        });
        assert_eq!(t.state, LiveState::Done);
        assert_eq!(t.answer.as_deref(), Some("one\ntwo"));
        assert!(seen.contains(&LiveEvent::Delta("one\n".into())));
    }

    #[test]
    fn crash_without_answer_settles_as_error_with_the_reason() {
        let dir = TempDir::new("run-crash");
        let launch = plain(fake_cli(dir.path(), "fake-crash", "echo boom >&2; exit 3"));
        let (_tx, rx) = mpsc::channel();
        let t = run_live(launch, None, Duration::from_secs(10), &rx, |_, _| {});
        assert_eq!(t.state, LiveState::Error);
        assert_eq!(t.error.as_deref(), Some("exit_3:boom"));
    }

    #[test]
    fn a_client_that_hangs_is_stopped_at_the_deadline() {
        let dir = TempDir::new("run-hang");
        let launch = plain(fake_cli(dir.path(), "fake-hang", "sleep 30"));
        let (_tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let t = run_live(launch, None, Duration::from_millis(600), &rx, |_, _| {});
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert_eq!(
            (t.state, t.error.as_deref()),
            (LiveState::Error, Some(WAKE_TIMEOUT))
        );
    }

    #[test]
    fn a_client_is_stopped_as_soon_as_its_caller_goes_away() {
        let dir = TempDir::new("run-stop");
        let launch = plain(fake_cli(dir.path(), "fake-long", "sleep 30"));
        let (_tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let going = || t0.elapsed() > Duration::from_millis(300);
        let t = run_live_until(
            launch,
            None,
            Duration::from_secs(20),
            &rx,
            &going,
            |_, _| {},
        );
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert_eq!(
            (t.state, t.error.as_deref()),
            (LiveState::Error, Some(STOPPED))
        );
    }

    #[test]
    fn an_old_cli_without_the_protocol_falls_back_to_plain_mode() {
        let dir = TempDir::new("run-fallback");
        let acp = fake_cli(
            dir.path(),
            "fake-acp",
            "echo 'unknown command acp' >&2; exit 2",
        );
        let old = fake_cli(dir.path(), "fake-old", "echo old version answers");
        let launch = Launch {
            program: acp,
            args: vec![],
            env: vec![],
            display: "fake acp".into(),
            driver: Box::new(AcpDriver::new(AcpPolicy::default(), "ask".into())),
            login_command: None,
            fallback: Some(Box::new(plain(old))),
        };
        let (_tx, rx) = mpsc::channel();
        let t = run_live(launch, None, Duration::from_secs(10), &rx, |_, _| {});
        assert_eq!(
            (t.state, t.answer.as_deref()),
            (LiveState::Done, Some("old version answers"))
        );
    }

    /// Fake `codex app-server`: replies to the handshake, asks for approval, then prints what
    /// FULI answered as the final message. Proves the answer travels back over stdin.
    #[test]
    fn approval_answer_travels_back_to_the_client_over_stdin() {
        let dir = TempDir::new("run-codex");
        let script = r#"
read init
echo '{"id":0,"result":{"userAgent":"fake"}}'
read initialized
read start
echo '{"id":1,"result":{"thread":{"id":"th-1"}}}'
read turn
echo '{"id":2,"result":{"turn":{"id":"tu-1","status":"inProgress"}}}'
echo '{"method":"item/commandExecution/requestApproval","id":7,"params":{"threadId":"th-1","turnId":"tu-1","itemId":"i1","command":"cargo test","reason":"run tests"}}'
read decision
esc=$(printf '%s' "$decision" | sed 's/"/\\"/g')
echo "{\"method\":\"item/completed\",\"params\":{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"got $esc\",\"phase\":\"final_answer\"}}}"
echo '{"method":"turn/completed","params":{"threadId":"th-1","turn":{"id":"tu-1","status":"completed","items":[]}}}'
read eof
"#;
        let prog = fake_cli(dir.path(), "codex", script);
        let mut launch = Codex.launch(&LaunchRequest {
            prompt: "run the tests".into(),
            allow_write: true,
            config_home: Some(dir.path().to_path_buf()),
            ..Default::default()
        });
        launch.program = prog;
        let (tx, rx) = mpsc::channel();
        let t = run_live(launch, None, Duration::from_secs(10), &rx, |ev, _| {
            if let LiveEvent::Ask(a) = ev {
                assert_eq!(a.reason, BlockReason::Permission);
                tx.send((a.id.clone(), Answer::Choose("accept".into())))
                    .unwrap();
            }
        });
        assert_eq!(t.state, LiveState::Done);
        assert_eq!(t.session_id.as_deref(), Some("th-1"));
        let answer = t.answer.unwrap();
        assert!(answer.contains(r#""id":7"#), "{answer}");
        assert!(answer.contains(r#""decision":"accept""#), "{answer}");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::live::LiveState;
    use crate::testutil::TempDir;

    /// A fake CLI that keeps working for half a minute: a batch file with a child of its own.
    fn slow_client(dir: &Path) -> Launch {
        let path = dir.join("fake-long.cmd");
        std::fs::write(&path, "@echo off\r\nping -n 30 127.0.0.1 > nul\r\n").unwrap();
        Launch {
            program: path.display().to_string(),
            args: vec![],
            env: vec![],
            display: "fake".into(),
            driver: Box::new(PlainText::default()),
            login_command: None,
            fallback: None,
        }
    }

    #[test]
    fn a_client_is_stopped_as_soon_as_its_caller_goes_away() {
        let dir = TempDir::new("run-stop-win");
        let (_tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let going = || t0.elapsed() > Duration::from_millis(400);
        let t = run_live_until(
            slow_client(dir.path()),
            None,
            Duration::from_secs(25),
            &rx,
            &going,
            |_, _| {},
        );
        assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
        assert_eq!(
            (t.state, t.error.as_deref()),
            (LiveState::Error, Some(STOPPED))
        );
    }

    #[test]
    fn a_client_that_hangs_is_stopped_at_the_deadline() {
        let dir = TempDir::new("run-hang-win");
        let (_tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let t = run_live(
            slow_client(dir.path()),
            None,
            Duration::from_millis(600),
            &rx,
            |_, _| {},
        );
        assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
        assert_eq!(
            (t.state, t.error.as_deref()),
            (LiveState::Error, Some(WAKE_TIMEOUT))
        );
    }
}
