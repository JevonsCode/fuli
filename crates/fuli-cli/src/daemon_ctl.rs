//! Finding, starting and checking FULI's background service. The `fuli` command never waits
//! on the service longer than a few seconds, and a hook never waits at all.

use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fuli_ipc::{IpcRequest, IpcResponse, send_request};

use crate::context::Context;

/// How long `start`, `open` and an MCP tool call wait for a just-started service.
pub const START_WAIT: Duration = Duration::from_secs(3);
const POLL_EVERY: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub enum StartError {
    /// The service program is not where it should be.
    Missing(PathBuf),
    /// It is there but could not be started.
    Spawn(PathBuf, io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    AlreadyRunning,
    JustStarted,
}

#[derive(Debug)]
pub enum EnsureError {
    Start(StartError),
    /// Started, but it did not answer in time.
    NoAnswer,
}

/// Asks the service how it is.
pub fn ping(ctx: &Context) -> io::Result<IpcResponse> {
    send_request(&ctx.ipc_name, &IpcRequest::Ping)
}

pub fn is_running(ctx: &Context) -> bool {
    matches!(ping(ctx), Ok(IpcResponse::Pong { .. }))
}

/// Starts the service fully detached (no shared console, no inherited output), handing it
/// the same pipe name and data folder, and returns without waiting for it.
pub fn spawn_detached(ctx: &Context) -> Result<(), StartError> {
    let bin = &ctx.daemon_bin;
    if !bin.is_file() {
        return Err(StartError::Missing(bin.clone()));
    }
    let mut command = Command::new(bin);
    command
        .arg("--ipc-name")
        .arg(&ctx.ipc_name)
        .arg("--data-dir")
        .arg(&ctx.data_dir)
        // A long-lived process must not hold the caller's project folder open (on Windows
        // that blocks deleting or renaming it).
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    command
        .spawn()
        .map(drop)
        .map_err(|err| StartError::Spawn(bin.clone(), err))
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Its own process group, so a Ctrl-C in the client's terminal does not stop it.
    command.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn detach(_command: &mut Command) {}

/// Polls until the service answers or `timeout` passes.
pub fn wait_until_answering(ctx: &Context, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if is_running(ctx) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL_EVERY);
    }
}

/// Makes sure the service is running, starting it and waiting up to `timeout` if needed.
pub fn ensure_running(ctx: &Context, timeout: Duration) -> Result<Started, EnsureError> {
    if is_running(ctx) {
        return Ok(Started::AlreadyRunning);
    }
    spawn_detached(ctx).map_err(EnsureError::Start)?;
    if wait_until_answering(ctx, timeout) {
        Ok(Started::JustStarted)
    } else {
        Err(EnsureError::NoAnswer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::{TempDir, context};

    #[test]
    fn a_missing_service_program_is_reported_not_ignored() {
        let dir = TempDir::new("ctl");
        let ctx = context("ctl", dir.path());
        assert!(!is_running(&ctx));
        assert!(matches!(spawn_detached(&ctx), Err(StartError::Missing(_))));
        assert!(matches!(
            ensure_running(&ctx, Duration::from_millis(10)),
            Err(EnsureError::Start(StartError::Missing(_)))
        ));
    }
}
