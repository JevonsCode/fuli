//! The service's state and the one place a request from the pipe is answered.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use fuli_connectors::{KeyringSecrets, MemorySecrets, SecretStore};
use fuli_domain::paths;
use fuli_ipc::{IpcRequest, IpcResponse};
use fuli_store::{Store, StoreResult};

use crate::entry::EntryMemo;
use crate::scheduler::TidyRequest;
use crate::tools::ToolCall;
use crate::ui_process::UiProcess;
use crate::waking::{ActiveWake, Waker};
use crate::{git_remote, hooks, memory_probe, tools};

/// How long after a client's last use FULI still counts as "in use" (the tray's bars
/// keep moving this long, so a quick call is seen at all).
const BUSY_FOR: Duration = Duration::from_millis(1500);

pub struct App {
    store: Mutex<Store>,
    data_dir: PathBuf,
    db_path: Option<PathBuf>,
    /// The person's home folder, where their AI clients keep their own files.
    home: PathBuf,
    started: Instant,
    shutdown: Arc<AtomicBool>,
    /// Milliseconds after `started` when a client last used FULI; 0 = not yet.
    last_use_ms: AtomicU64,
    /// `origin` per folder. Read once: the file does not change while someone works there
    /// often enough to matter, and a restart refreshes it.
    remotes: Mutex<HashMap<String, Option<String>>>,
    entry_memos: Mutex<HashMap<String, EntryMemo>>,
    tidy_requests: Mutex<Option<Sender<TidyRequest>>>,
    ui: Mutex<UiProcess>,
    /// This service as others share it, once it is shared: a wake runs on its own thread
    /// and needs the service to outlive the call that asked for it.
    me: OnceLock<Weak<App>>,
    waker: Mutex<Option<Arc<dyn Waker>>>,
    /// Bots FULI woke that are still at work.
    wakes: Mutex<Vec<ActiveWake>>,
    /// Where the secrets of outside sources are kept: the system keychain, or memory in tests.
    secrets: Arc<dyn SecretStore>,
    /// How each browser sign-in to an outside source is going, by its id.
    source_logins: Mutex<HashMap<String, serde_json::Value>>,
    /// Sessions (client, session) in which a client began a turn by itself with no
    /// person's turn to add it to: the end of that turn is not recorded either.
    own_turns: Mutex<HashSet<(String, String)>>,
    /// The folder a bot said it works in, by (client, the folder its tool server runs in):
    /// for clients whose tool server runs outside every project and that have no hooks.
    said_folders: Mutex<HashMap<(String, String), String>>,
}

impl App {
    /// Opens (or creates) the database in `data_dir`.
    pub fn open(data_dir: &Path) -> StoreResult<Self> {
        let db_path = paths::db_path(data_dir);
        let store = Store::open_path(&db_path)?;
        Ok(Self::with_store(
            store,
            data_dir,
            Some(db_path),
            fuli_clients::process::home_dir(),
            Arc::new(KeyringSecrets),
        ))
    }

    /// A service over a database that lives only in memory. For tests.
    pub fn in_memory(data_dir: &Path) -> StoreResult<Self> {
        // A home of its own, so a test never looks into the real one.
        Ok(Self::with_store(
            Store::open_in_memory()?,
            data_dir,
            None,
            data_dir.join("home"),
            Arc::new(MemorySecrets::default()),
        ))
    }

    fn with_store(
        store: Store,
        data_dir: &Path,
        db_path: Option<PathBuf>,
        home: PathBuf,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            store: Mutex::new(store),
            data_dir: data_dir.to_path_buf(),
            db_path,
            home,
            started: Instant::now(),
            shutdown: Arc::new(AtomicBool::new(false)),
            last_use_ms: AtomicU64::new(0),
            remotes: Mutex::new(HashMap::new()),
            entry_memos: Mutex::new(HashMap::new()),
            tidy_requests: Mutex::new(None),
            ui: Mutex::new(UiProcess::default()),
            me: OnceLock::new(),
            waker: Mutex::new(None),
            wakes: Mutex::new(Vec::new()),
            secrets,
            source_logins: Mutex::new(HashMap::new()),
            own_turns: Mutex::new(HashSet::new()),
            said_folders: Mutex::new(HashMap::new()),
        }
    }

    /// Puts the service behind a shared handle its own background work can keep.
    pub fn into_shared(self) -> Arc<Self> {
        let shared = Arc::new(self);
        let _ = shared.me.set(Arc::downgrade(&shared));
        shared
    }

    /// The shared handle, when the service was shared (see [`App::into_shared`]).
    pub(crate) fn shared(&self) -> Option<Arc<App>> {
        self.me.get().and_then(Weak::upgrade)
    }

    /// Lets this service wake bots through `waker`.
    pub fn set_waker(&self, waker: Arc<dyn Waker>) {
        *lock(&self.waker) = Some(waker);
    }

    pub(crate) fn waker(&self) -> Option<Arc<dyn Waker>> {
        lock(&self.waker).clone()
    }

    pub(crate) fn wakes(&self) -> MutexGuard<'_, Vec<ActiveWake>> {
        lock(&self.wakes)
    }

    pub(crate) fn secrets(&self) -> Arc<dyn SecretStore> {
        self.secrets.clone()
    }

    pub(crate) fn set_source_login(&self, login_id: &str, state: serde_json::Value) {
        lock(&self.source_logins).insert(login_id.to_string(), state);
    }

    /// Remembers that the turn running in this session is the client's own and is not
    /// recorded.
    pub(crate) fn expect_own_turn_end(&self, client: &str, session_id: &str) {
        lock(&self.own_turns).insert((client.to_string(), session_id.to_string()));
    }

    /// True once for a session whose running turn was the client's own.
    pub(crate) fn own_turn_ended(&self, client: &str, session_id: &str) -> bool {
        lock(&self.own_turns).remove(&(client.to_string(), session_id.to_string()))
    }

    /// Remembers the folder a bot named for calls of `client` that come from `cwd`.
    pub(crate) fn remember_said_folder(&self, client: &str, cwd: &str, folder: &str) {
        lock(&self.said_folders).insert((client.to_string(), cwd.to_string()), folder.to_string());
    }

    /// The folder last named for calls of `client` that come from `cwd`.
    pub(crate) fn said_folder(&self, client: &str, cwd: &str) -> Option<String> {
        lock(&self.said_folders)
            .get(&(client.to_string(), cwd.to_string()))
            .cloned()
    }

    pub(crate) fn source_login(&self, login_id: &str) -> Option<serde_json::Value> {
        lock(&self.source_logins).get(login_id).cloned()
    }

    /// The database. Held for one request at a time; never across a wait.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    /// `None` when the database lives only in memory.
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// The same answer as [`Self::is_shutting_down`], for work that outlives a borrow of
    /// the service (a woken client's run).
    pub(crate) fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// True for a moment after a client used FULI (a hook or a bot's tool call).
    pub fn is_busy(&self) -> bool {
        match self.last_use_ms.load(Ordering::Relaxed) {
            0 => false,
            at => self.since_start_ms().saturating_sub(at) < BUSY_FOR.as_millis() as u64,
        }
    }

    fn note_use(&self) {
        // Never 0, which means "not yet".
        self.last_use_ms
            .store(self.since_start_ms().max(1), Ordering::Relaxed);
    }

    fn since_start_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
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
                    version: fuli_domain::version::name(env!("CARGO_PKG_VERSION")),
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
            } => {
                self.note_use();
                hooks::handle(self, &event_id, event, &trace, &received_at)
            }
            IpcRequest::Tool {
                tool,
                arguments,
                caller,
                trace,
                source,
            } => {
                // The window reading its own pages is not a client at work.
                if source != fuli_ipc::tools::SOURCE_UI {
                    self.note_use();
                }
                tools::call(
                    self,
                    ToolCall {
                        tool,
                        arguments,
                        caller,
                        trace,
                        source,
                    },
                )
            }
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
