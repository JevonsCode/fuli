//! `fuli-daemon`: starts the background service. Normally started by the `fuli` command
//! or the window, not by hand.
// No console window when started from the desktop.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use fuli_daemon::{daemon_log, server, tray};
use fuli_domain::paths;
use fuli_ipc::resolve_ipc_name;

/// Set (to anything) to run without the tray icon, like `--no-tray`. For servers and tests.
const NO_TRAY_ENV: &str = "FULI_NO_TRAY";

fn main() -> ExitCode {
    let mut ipc_name = None;
    let mut data_dir = None;
    let mut with_tray = std::env::var_os(NO_TRAY_ENV).is_none_or(|v| v.is_empty());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ipc-name" => ipc_name = args.next(),
            "--data-dir" => data_dir = args.next().map(PathBuf::from),
            "--no-tray" => with_tray = false,
            "--version" => {
                println!("{}", fuli_domain::version::name(env!("CARGO_PKG_VERSION")));
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    let data_dir = data_dir.unwrap_or_else(paths::data_dir);
    let endpoint = resolve_ipc_name(ipc_name.as_deref());
    let running = match server::start(&data_dir, &endpoint) {
        Ok(running) => running,
        Err(err) => {
            daemon_log::note(&data_dir, &format!("could not start: {err}"));
            return ExitCode::FAILURE;
        }
    };
    // The tray keeps this thread until the service is told to stop. Without one (no
    // desktop, or it failed) the service goes on answering all the same.
    if with_tray && let Err(err) = tray::run(running.app(), &endpoint) {
        daemon_log::note(&data_dir, &format!("no tray icon: {err}"));
    }
    match running.wait() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            daemon_log::note(&data_dir, &format!("stopped: {err}"));
            ExitCode::FAILURE
        }
    }
}
