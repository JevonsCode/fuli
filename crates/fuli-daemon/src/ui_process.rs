//! Starts FULI's window as its own process and keeps track of it. The window is heavy and
//! the service is not, so the window lives only while it is open.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use fuli_ipc::{IpcResponse, UiLifecycleState};

/// Overrides where the window's program is looked for.
pub const UI_BIN_ENV: &str = "FULI_UI_BIN";

#[derive(Default)]
pub struct UiProcess {
    child: Option<Child>,
    closing: bool,
    ipc_name: String,
}

impl UiProcess {
    /// The pipe the window should talk to.
    pub fn set_ipc_name(&mut self, name: &str) {
        self.ipc_name = name.to_string();
    }

    /// `(pid, state)` of the window right now.
    pub fn status(&mut self) -> (Option<u32>, UiLifecycleState) {
        self.reap();
        match &self.child {
            None => (None, UiLifecycleState::Stopped),
            Some(child) if self.closing => (Some(child.id()), UiLifecycleState::GraceClosing),
            Some(child) => (Some(child.id()), UiLifecycleState::Running),
        }
    }

    /// The window said it is about to close.
    pub fn note_closing(&mut self, _grace_secs: u64) {
        self.reap();
        self.closing = self.child.is_some();
    }

    /// Opens the window, or reports the one already open.
    pub fn open(&mut self, page: Option<&str>, data_dir: &Path) -> IpcResponse {
        self.reap();
        if let Some(child) = &self.child
            && !self.closing
        {
            return IpcResponse::UiOpened {
                pid: child.id(),
                already_running: true,
            };
        }
        // A window on its way out is ended so opening always gives a fresh one.
        self.stop();
        let program = ui_program();
        if !program.exists() {
            return IpcResponse::Error {
                code: "window_missing".into(),
                message: format!("the window program was not found at {}", program.display()),
            };
        }
        let mut command = Command::new(&program);
        command.arg("--data-dir").arg(data_dir);
        if !self.ipc_name.is_empty() {
            command.arg("--ipc-name").arg(&self.ipc_name);
        }
        if let Some(page) = page.map(str::trim).filter(|p| !p.is_empty()) {
            command.arg("--page").arg(page);
        }
        match command.spawn() {
            Ok(child) => {
                let pid = child.id();
                self.child = Some(child);
                self.closing = false;
                IpcResponse::UiOpened {
                    pid,
                    already_running: false,
                }
            }
            Err(err) => IpcResponse::Error {
                code: "window_failed".into(),
                message: format!("the window could not be started: {err}"),
            },
        }
    }

    /// Ends the window if one is open.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.closing = false;
    }

    fn reap(&mut self) {
        let gone = match self.child.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => false,
            Some(_) => true,
            None => false,
        };
        if gone {
            self.child = None;
            self.closing = false;
        }
    }
}

fn ui_program() -> PathBuf {
    if let Some(path) = std::env::var_os(UI_BIN_ENV).filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let name = if cfg!(windows) {
        "fuli-ui.exe"
    } else {
        "fuli-ui"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_open_at_first() {
        let mut ui = UiProcess::default();
        assert_eq!(ui.status(), (None, UiLifecycleState::Stopped));
        ui.note_closing(3);
        assert_eq!(ui.status(), (None, UiLifecycleState::Stopped));
    }
}
