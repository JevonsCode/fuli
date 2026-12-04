//! `fuli-daemon`: starts the background service. Normally started by the `fuli` command
//! or the window, not by hand.
// No console window when started from the desktop.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fuli_domain::{now_rfc3339, paths};
use fuli_ipc::resolve_ipc_name;

fn main() -> ExitCode {
    let mut ipc_name = None;
    let mut data_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ipc-name" => ipc_name = args.next(),
            "--data-dir" => data_dir = args.next().map(PathBuf::from),
            "--version" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    let data_dir = data_dir.unwrap_or_else(paths::data_dir);
    let endpoint = resolve_ipc_name(ipc_name.as_deref());
    match fuli_daemon::server::run(&data_dir, &endpoint) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            note_failure(&data_dir, &err.to_string());
            ExitCode::FAILURE
        }
    }
}

/// A service without a console has nowhere to print; the reason it could not start goes
/// to a small file the `fuli` command can point at.
fn note_failure(data_dir: &Path, reason: &str) {
    eprintln!("fuli-daemon: {reason}");
    let _ = std::fs::create_dir_all(data_dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("daemon.log"))
    {
        let _ = writeln!(file, "{} could not start: {reason}", now_rfc3339());
    }
}
