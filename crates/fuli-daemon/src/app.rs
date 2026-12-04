//! The service's state and the one place a request from the pipe is answered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use fuli_domain::paths;
use fuli_ipc::{IpcRequest, IpcResponse};
use fuli_store::{Store, StoreResult};

use crate::entry::EntryMemo;
use crate::scheduler::TidyRequest;
use crate::tools::ToolCall;
use crate::ui_process::UiProcess;
use crate::{git_remote, hooks, memory_probe, tools};

pub struct App {
    store: Mutex<Store>,
    data_dir: PathBuf,
    db_path: Option<PathBuf>,
    started: Instant,
    shutdown: AtomicBool,
    /// `origin` per folder. Read once: the file does not change while someone works there
    /// often enough to matter, and a restart refreshes it.
    remotes: Mutex<HashMap<String, Option<String>>>,
    entry_memos: Mutex<HashMap<String, EntryMemo>>,
    tidy_requests: Mutex<Option<Sender<TidyRequest>>>,
    ui: Mutex<UiProcess>,
}

impl App {
    /// Opens (or creates) the database in `data_dir`.
    pub fn open(data_dir: &Path) -> StoreResult<Self> {
        let db_path = paths::db_path(data_dir);
        let store = Store::open_path(&db_path)?;
        Ok(Self::with_store(store, data_dir, Some(db_path)))
    }

    /// A service over a database that lives only in memory. For tests.
    pub fn in_memory(data_dir: &Path) -> StoreResult<Self> {
        Ok(Self::with_store(Store::open_in_memory()?, data_dir, None))
    }

    fn with_store(store: Store, data_dir: &Path, db_path: Option<PathBuf>) -> Self {
        Self {
            store: Mutex::new(store),
            data_dir: data_dir.to_path_buf(),
            db_path,
            started: Instant::now(),
            shutdown: AtomicBool::new(false),
            remotes: Mutex::new(HashMap::new()),
            entry_memos: Mutex::new(HashMap::new()),
            tidy_requests: Mutex::new(None),
            ui: Mutex::new(UiProcess::default()),
        }
    }

    /// The database. Held for one request at a time; never across a wait.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `None` when the database lives only in memory.
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// The `origin` address of the repository holding `cwd`, if it is in one.
    pub fn git_remote(&self, cwd: &str) -> Option<String> {
        if cwd.trim().is_empty() {
            return None;
        }
        lock(&self.remotes)
            .entry(cwd.to_string())
            .or_insert_with(|| git_remote::origin_url(Path::new(cwd)))
            .clone()
    }

    pub(crate) fn entry_memos(&self) -> MutexGuard<'_, HashMap<String, EntryMemo>> {
        lock(&self.entry_memos)
    }

    /// Connects the thread that tidies, so a tool call can ask it to run now.
    pub fn set_tidy_requests(&self, sender: Sender<TidyRequest>) {
        *lock(&self.tidy_requests) = Some(sender);
    }

    /// Asks the tidying thread to look now. `false` when no such thread is running.
    pub fn request_tidy(&self, request: TidyRequest) -> bool {
        lock(&self.tidy_requests)
            .as_ref()
            .is_some_and(|sender| sender.send(request).is_ok())
    }

    /// The pipe this service listens on, handed to the window when it is opened.
    pub fn set_ipc_name(&self, name: &str) {
        lock(&self.ui).set_ipc_name(name);
    }

    /// Ends the window if it is open. The service is leaving.
    pub fn stop_window(&self) {
        lock(&self.ui).stop();
    }

    /// Answers one request from the pipe.
    pub fn handle(&self, request: IpcRequest) -> IpcResponse {
        match request {
            IpcRequest::Ping => {
                let ui = lock(&self.ui).status();
                IpcResponse::Pong {
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    pid: std::process::id(),
                    memory: memory_probe::current_process_memory(),
                    ui_pid: ui.0,
                    ui_state: ui.1,
                    uptime_secs: self.started.elapsed().as_secs(),
                    db_path: self
                        .db_path
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                }
            }
            IpcRequest::OpenUi { page } => lock(&self.ui).open(page.as_deref(), &self.data_dir),
            IpcRequest::NotifyUiClosing { grace_secs } => {
                lock(&self.ui).note_closing(grace_secs);
                IpcResponse::Ack
            }
            IpcRequest::Hook {
                event_id,
                event,
                trace,
                received_at,
            } => hooks::handle(self, &event_id, event, &trace, &received_at),
            IpcRequest::Tool {
                tool,
                arguments,
                caller,
                trace,
                source,
            } => tools::call(
                self,
                ToolCall {
                    tool,
                    arguments,
                    caller,
                    trace,
                    source,
                },
            ),
            IpcRequest::Shutdown => {
                self.request_shutdown();
                IpcResponse::Ack
            }
        }
    }
}

/// A poisoned lock means another request panicked mid-way; the data behind it is still
/// the database connection or a cache, both safe to keep using.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
