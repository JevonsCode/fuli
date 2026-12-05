//! `fuli-ui`: the window. Its own process, started by the background service and gone
//! when the window closes.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod args;
mod daemon;
mod pages;
mod shell;
mod ui;
mod when;

fn main() {
    match args::parse(std::env::args().skip(1)) {
        Ok(args) => app::run(args),
        Err(problem) => {
            eprintln!("fuli-ui: {problem}");
            eprintln!("usage: fuli-ui --data-dir <path> --ipc-name <name> [--page <page>]");
            std::process::exit(2);
        }
    }
}
