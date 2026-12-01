use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use fuli_domain::{new_id, now_rfc3339};
use fuli_dreaming::{DreamingReport, run_layer1_scan};
use fuli_ipc::{
    IpcRequest, IpcResponse, ListenerExt as _, bind_listener, cleanup_endpoint, read_frame,
    send_request, write_frame,
};
use fuli_roundtable::providers::{Answer, LiveEvent, LiveState, adapter_for, run::run_live};
use fuli_roundtable::{
    AskAgentPlan, ConciergeDispatchPrep, ConciergeTask, ConciergeTaskStatus, RoundtableTier,
    attach_files, client_display_name, execute_native_wake, execute_native_wake_live,
    finalize_native_wake, finalize_native_wake_as, for_live_progress, memory_done_words,
    new_concierge_task, prepare_concierge_dispatch, preview_concierge_route, queued_words,
    record_concierge_route_correction, run_done_words, run_failed_words, wake_failure_label,
};
use fuli_search::{DEFAULT_VECTOR_IDLE_TTL_SECS, IdleUnloadVectorCache};
use fuli_store::FuliStore;

use crate::dispatch::{
    build_dashboard_snapshot, dispatch_tool, handle_hook_event, handle_ui_action,
    parse_concierge_preview_request, prepare_ask_agent_request,
};
use crate::memory::current_process_memory;
use crate::ui_process::UiProcessManager;

const DREAMING_INTERVAL_SECS: u64 = 6 * 3600;
/// How long the tray keeps animating after the last hook or tool call.
const BUSY_WINDOW_MS: u64 = 3_000;

pub struct DaemonState {
    pub endpoint: String,
    pub started_at: Instant,
    pub shutting_down: AtomicBool,
    pub ui: UiProcessManager,
    pub store: Mutex<FuliStore>,
    pub vector_cache: IdleUnloadVectorCache,
    pub last_dreaming: Mutex<Option<(Instant, DreamingReport)>>,
    pub concierge_tasks: Mutex<Vec<ConciergeTask>>,
    /// Running turns that can take an answer (a permission or a question), by task id.
    pub concierge_answers: Mutex<HashMap<String, mpsc::Sender<(String, Answer)>>>,
    pub db_path_display: String,
    /// Milliseconds since `started_at` of the last hook or tool call; drives the tray animation.
    last_activity_ms: AtomicU64,
    /// Git state at the start of each open AI turn, to say what the turn changed.
    pub open_turns: crate::git_turn::OpenTurns,
    on_shutdown: Box<dyn Fn() + Send + Sync>,
}

impl DaemonState {
    pub fn new(
        endpoint: String,
        ui: UiProcessManager,
        store: FuliStore,
        on_shutdown: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        let db_path_display = store
            .db_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ":memory:".to_string());
        let vector_cache = crate::embedding::build_vector_cache(&store);
        // The concierge chat survives a restart: rebuild it from the stored exchanges.
        let restored = fuli_roundtable::restore_concierge_tasks(&store, 30).unwrap_or_default();
        Self {
            endpoint,
            started_at: Instant::now(),
            shutting_down: AtomicBool::new(false),
            ui,
            store: Mutex::new(store),
            vector_cache,
            last_dreaming: Mutex::new(None),
            concierge_tasks: Mutex::new(restored),
            concierge_answers: Mutex::new(HashMap::new()),
            db_path_display,
            last_activity_ms: AtomicU64::new(0),
            open_turns: crate::git_turn::OpenTurns::default(),
            on_shutdown,
        }
    }

    /// Record that an AI client just asked FULI for something.
    pub fn mark_activity(&self) {
        let ms = self.started_at.elapsed().as_millis() as u64;
        self.last_activity_ms.store(ms.max(1), Ordering::Relaxed);
    }

    /// True while FULI is working for someone: a hook or tool call in the last
    /// `BUSY_WINDOW_MS`, or a background task still queued or running.
    pub fn is_busy(&self) -> bool {
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        let now = self.started_at.elapsed().as_millis() as u64;
        if last != 0 && now.saturating_sub(last) < BUSY_WINDOW_MS {
            return true;
        }
        self.concierge_tasks.lock().is_ok_and(|tasks| {
            tasks.iter().any(|t| {
                matches!(
                    t.status,
                    ConciergeTaskStatus::Queued | ConciergeTaskStatus::Running
                )
            })
        })
    }

    pub fn push_concierge_task(&self, task: ConciergeTask) {
        if let Ok(mut guard) = self.concierge_tasks.lock() {
            guard.insert(0, task);
            guard.truncate(30);
        }
    }

    pub fn update_concierge_task(&self, id: &str, update: impl FnOnce(&mut ConciergeTask)) {
        if let Ok(mut guard) = self.concierge_tasks.lock()
            && let Some(t) = guard.iter_mut().find(|t| t.id == id)
        {
            update(t);
        }
    }

    /// Fill in what happened in the thread a concierge message continues (`thread_id`), so the
    /// router can hand over to another client with a short summary of it.
    pub fn with_thread_context(&self, payload: &serde_json::Value) -> serde_json::Value {
        let mut payload = payload.clone();
        let tid = payload
            .get("thread_id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned);
        if let Some(tid) = tid {
            let tasks = self.snapshot_concierge_tasks();
            let ctx = fuli_roundtable::thread_context(&tasks, &tid)
                .unwrap_or_else(|| thread_from_hint(&tid, &payload["thread_hint"]));
            if let Ok(v) = serde_json::to_value(ctx) {
                payload["thread"] = v;
            }
        }
        payload
    }

    /// Pass the person's answer to the running turn that asked. False when nothing is waiting.
    pub fn answer_concierge(&self, task_id: &str, ask_id: &str, answer: Answer) -> bool {
        let sent = self
            .concierge_answers
            .lock()
            .ok()
            .and_then(|m| m.get(task_id).cloned())
            .is_some_and(|tx| tx.send((ask_id.to_string(), answer)).is_ok());
        if sent {
            // Show it as settled right away; the stream confirms it.
            self.update_concierge_task(task_id, |t| {
                if t.pending_ask.as_ref().is_some_and(|a| a.id == ask_id) {
                    t.pending_ask = None;
                    t.live = LiveState::Working;
                    t.blocked_on = None;
                }
            });
        }
        sent
    }

    pub fn snapshot_concierge_tasks(&self) -> Vec<ConciergeTask> {
        self.concierge_tasks
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn request_shutdown(&self) {
        if !self.shutting_down.swap(true, Ordering::SeqCst) {
            self.ui.terminate_if_running();
            (self.on_shutdown)();
            // Wake blocking accept() cleanly with a quick self-connection.
            let _ = send_request(&self.endpoint, &IpcRequest::Ping);
        }
    }

    /// Spawn a featherweight maintenance ticker:
    /// - Evicts on-demand vector cache after 60s idle (0 MiB retained)
    /// - Runs zero-model Layer-1 Dreaming periodically (every 6h) without blocking IPC
    pub fn spawn_background_maintenance(self: &Arc<Self>) -> thread::JoinHandle<()> {
        let state = Arc::clone(self);
        thread::spawn(move || {
            let vector_ttl = Duration::from_secs(DEFAULT_VECTOR_IDLE_TTL_SECS);
            let mut ticks = 0u64;
            while !state.shutting_down.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_secs(1));
                ticks += 1;
                if state.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                if ticks.is_multiple_of(15) {
                    state.vector_cache.evict_if_idle(vector_ttl);
                }
                // Embed new or edited knowledge (no-op without a local model).
                if ticks % 120 == 45
                    && let Ok(guard) = state.store.lock()
                {
                    let _ = crate::embedding::sync_pending(&guard, &state.vector_cache);
                }
                // Keep the run log small (hourly; first pass shortly after start).
                if ticks % 3600 == 30
                    && let Ok(guard) = state.store.lock()
                {
                    let _ = guard.prune_run_steps(
                        fuli_store::run_log::RUN_STEPS_KEEP_DAYS,
                        fuli_store::run_log::RUN_STEPS_KEEP_ROWS,
                    );
                    let _ = guard.prune_session_turns(fuli_store::turns::TURNS_KEEP_PER_BOT);
                    let _ =
                        guard.prune_recall_stats(fuli_store::recall_stats::RECALL_STATS_KEEP_DAYS);
                }
                if ticks.is_multiple_of(300) {
                    let should_scan =
                        state
                            .last_dreaming
                            .lock()
                            .ok()
                            .is_some_and(|g| match g.as_ref() {
                                None => true,
                                Some((at, _)) => at.elapsed().as_secs() >= DREAMING_INTERVAL_SECS,
                            });
                    if should_scan && let Ok(guard) = state.store.lock() {
                        // Projects whose knowledge keeps naming each other get a dashed
                        // "suggested" link for the person to confirm.
                        if let Err(err) = guard.suggest_kb_links() {
                            eprintln!("fuli-context link suggestions failed: {err}");
                        }
                        if let Ok(report) = run_layer1_scan(&guard)
                            && let Ok(mut dguard) = state.last_dreaming.lock()
                        {
                            *dguard = Some((Instant::now(), report));
                        }
                    }
                }
            }
        })
    }
}

pub fn run_ipc_loop(state: Arc<DaemonState>) -> io::Result<()> {
    let listener = bind_listener(&state.endpoint)?;

    for incoming in listener.incoming() {
        if state.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        let mut stream = match incoming {
            Ok(s) => s,
            Err(err) => {
                if state.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("fuli-context accept warning: {err}");
                continue;
            }
        };

        let request: IpcRequest = match read_frame(&mut stream) {
            Ok(req) => req,
            Err(_) => continue,
        };

        // Non-blocking FULI Concierge dispatch (from both `fuli-ui` AND `fuli ask` CLI!):
        // returns live `ConciergeTask` in <5ms so the UI orb and running-tasks panel update
        // immediately while Tier-1 CLI wake/launch runs lock-free in the target Bot's `cwd`.
        // The person answered a running client's question or permission request.
        if let IpcRequest::UiAction { action, payload } = &request
            && action == "concierge_answer"
        {
            let s = |k: &str| {
                payload
                    .get(k)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
            };
            let resp = match serde_json::from_value::<Answer>(payload["answer"].clone()) {
                Ok(answer) => IpcResponse::Json {
                    elapsed_us: 0,
                    data: serde_json::json!({
                        "delivered": state.answer_concierge(s("task_id"), s("ask_id"), answer)
                    }),
                },
                Err(err) => IpcResponse::Error {
                    code: "ui_action_error".into(),
                    message: err.to_string(),
                },
            };
            let _ = write_frame(&mut stream, &resp);
            continue;
        }
        // A preview inside a thread needs the thread's history, which lives here.
        let request = match request {
            IpcRequest::UiAction { action, payload } if action == "concierge_preview" => {
                let payload = state.with_thread_context(&payload);
                IpcRequest::UiAction { action, payload }
            }
            other => other,
        };

        if let Some(payload) = match &request {
            IpcRequest::UiAction { action, payload } if action == "concierge_dispatch" => {
                Some(payload)
            }
            IpcRequest::ToolCall {
                tool, arguments, ..
            } if tool == "concierge_dispatch" => Some(arguments),
            _ => None,
        } {
            let t0 = Instant::now();
            let resp = handle_concierge_dispatch(&state, payload, t0);
            let _ = write_frame(&mut stream, &resp);
            continue;
        }

        // A client connected for chosen projects only: other conversations get nothing and
        // nothing about them is recorded.
        if let IpcRequest::HookPrompt {
            client,
            cwd,
            session_id,
            event,
            user_prompt,
            ..
        } = &request
        {
            let t0 = Instant::now();
            let admit = state.store.lock().map(|g| {
                crate::hook_scope::admit_hook(
                    &g,
                    client,
                    session_id.as_deref(),
                    cwd,
                    event.as_deref().unwrap_or("prompt"),
                    user_prompt.as_deref(),
                )
            });
            if matches!(admit, Ok(false)) {
                let _ = write_frame(
                    &mut stream,
                    &IpcResponse::HookReply {
                        elapsed_us: t0.elapsed().as_micros() as u64,
                        summary: String::new(),
                        packet: None,
                    },
                );
                continue;
            }
        }

        // Git snapshots for "what did this turn change" run beside the hook, never in it.
        if let IpcRequest::HookPrompt {
            client,
            cwd,
            session_id,
            event,
            last_reply,
            transcript_path,
            model,
            ..
        } = &request
        {
            track_turn(
                &state,
                client,
                session_id.as_deref().unwrap_or("default"),
                event.as_deref().unwrap_or("prompt"),
                cwd,
                last_reply.clone(),
                transcript_path.clone(),
                model.clone(),
            );
        }

        // Client setup may wait on an external CLI (`claude mcp add-json`) and needs no
        // database: run it off the accept loop and outside the store lock.
        if let IpcRequest::UiAction { action, payload } = &request
            && (action == "setup_client" || action == "remove_client")
        {
            let (action, payload) = (action.clone(), payload.clone());
            thread::spawn(move || {
                let t0 = Instant::now();
                let resp = match crate::dispatch::client_setup_action(&action, &payload) {
                    Ok(data) => IpcResponse::Json {
                        elapsed_us: t0.elapsed().as_micros() as u64,
                        data,
                    },
                    Err(err) => IpcResponse::Error {
                        code: "ui_action_error".into(),
                        message: err.to_string(),
                    },
                };
                let _ = write_frame(&mut stream, &resp);
            });
            continue;
        }

        // Non-blocking fast-path for `ask_agent`: release SQLite lock and accept loop before
        // spawning any external Tier-1 CLI wake process so concurrent Hooks/MCP calls NEVER stall!
        if let Some((default_client, default_session, args, err_code)) = match &request {
            IpcRequest::ToolCall {
                tool,
                client,
                session_id,
                arguments,
            } if tool == "ask_agent" => Some((
                client.as_deref().unwrap_or("mcp").to_string(),
                session_id.as_deref().unwrap_or("default").to_string(),
                arguments.clone(),
                "tool_error",
            )),
            IpcRequest::UiAction { action, payload } if action == "ask_agent" => Some((
                "fuli-ui".to_string(),
                "ui".to_string(),
                payload.clone(),
                "ui_action_error",
            )),
            _ => None,
        } {
            let t0 = Instant::now();
            let plan_res = match state.store.lock() {
                Ok(guard) => prepare_ask_agent_request(
                    &guard,
                    &state.vector_cache,
                    &default_client,
                    &default_session,
                    &args,
                ),
                Err(_) => {
                    let _ = write_frame(
                        &mut stream,
                        &IpcResponse::Error {
                            code: "store_lock_poisoned".into(),
                            message: "database lock poisoned".into(),
                        },
                    );
                    continue;
                }
            };
            match plan_res {
                Ok(AskAgentPlan::Immediate(outcome)) => {
                    let resp = match serde_json::to_value(outcome) {
                        Ok(data) => IpcResponse::Json {
                            elapsed_us: t0.elapsed().as_micros() as u64,
                            data,
                        },
                        Err(err) => IpcResponse::Error {
                            code: err_code.into(),
                            message: err.to_string(),
                        },
                    };
                    let _ = write_frame(&mut stream, &resp);
                }
                Ok(AskAgentPlan::RunNativeWake(pending)) => {
                    let bg_state = Arc::clone(&state);
                    let code_owned = err_code.to_string();
                    thread::spawn(move || {
                        let exec = execute_native_wake(&pending);
                        let resp = match bg_state.store.lock() {
                            Ok(guard) => match finalize_native_wake(&guard, pending, exec) {
                                Ok(outcome) => match serde_json::to_value(outcome) {
                                    Ok(data) => IpcResponse::Json {
                                        elapsed_us: t0.elapsed().as_micros() as u64,
                                        data,
                                    },
                                    Err(err) => IpcResponse::Error {
                                        code: code_owned,
                                        message: err.to_string(),
                                    },
                                },
                                Err(err) => IpcResponse::Error {
                                    code: code_owned,
                                    message: err.to_string(),
                                },
                            },
                            Err(_) => IpcResponse::Error {
                                code: "store_lock_poisoned".into(),
                                message: "database lock poisoned".into(),
                            },
                        };
                        let _ = write_frame(&mut stream, &resp);
                    });
                }
                Err(err) => {
                    let _ = write_frame(
                        &mut stream,
                        &IpcResponse::Error {
                            code: err_code.into(),
                            message: err.to_string(),
                        },
                    );
                }
            }
            continue;
        }

        let response = handle_request(&state, request);
        let _ = write_frame(&mut stream, &response);

        if state.shutting_down.load(Ordering::SeqCst) {
            break;
        }
    }

    cleanup_endpoint(&state.endpoint);
    Ok(())
}

pub fn handle_request(state: &DaemonState, request: IpcRequest) -> IpcResponse {
    match request {
        IpcRequest::Ping => {
            let (ui_pid, ui_state) = state.ui.snapshot();
            IpcResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                pid: std::process::id(),
                memory: current_process_memory(),
                ui_pid,
                ui_state,
                uptime_secs: state.started_at.elapsed().as_secs(),
                db_path: state.db_path_display.clone(),
            }
        }
        IpcRequest::OpenUi => match state.ui.open_or_focus() {
            Ok((pid, already_running)) => IpcResponse::UiOpened {
                pid,
                already_running,
            },
            Err(err) => IpcResponse::Error {
                code: "ui_spawn_failed".into(),
                message: err.to_string(),
            },
        },
        IpcRequest::NotifyUiClosing { .. } => {
            state.ui.mark_grace_closing();
            IpcResponse::Ack
        }
        IpcRequest::HookPrompt {
            client,
            cwd,
            session_id,
            event,
            user_prompt,
            model,
            ..
        } => {
            state.mark_activity();
            let t0 = Instant::now();
            let guard = match state.store.lock() {
                Ok(g) => g,
                Err(_) => {
                    return IpcResponse::Error {
                        code: "store_lock_poisoned".into(),
                        message: "database lock poisoned".into(),
                    };
                }
            };
            let ev = event.as_deref().unwrap_or("prompt");
            match handle_hook_event(
                &guard,
                &client,
                ev,
                &cwd,
                session_id.as_deref(),
                user_prompt.as_deref(),
            ) {
                Ok((summary, packet)) => {
                    if ev == "prompt" {
                        record_turn_start(
                            &guard,
                            &client,
                            session_id.as_deref().unwrap_or("default"),
                            &cwd,
                            user_prompt.as_deref(),
                            model.as_deref(),
                            &packet,
                        );
                    }
                    let elapsed_us = t0.elapsed().as_micros() as u64;
                    crate::run_trace::record_hook(
                        &guard,
                        &crate::run_trace::HookCall {
                            client: &client,
                            session: session_id.as_deref(),
                            event: ev,
                            cwd: &cwd,
                            user_prompt: user_prompt.as_deref(),
                        },
                        &packet,
                        elapsed_us,
                    );
                    IpcResponse::HookReply {
                        elapsed_us,
                        summary,
                        packet: Some(packet),
                    }
                }
                Err(err) => IpcResponse::Error {
                    code: "hook_error".into(),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::ToolCall {
            tool,
            client,
            session_id,
            arguments,
        } => {
            state.mark_activity();
            let t0 = Instant::now();
            let guard = match state.store.lock() {
                Ok(g) => g,
                Err(_) => {
                    return IpcResponse::Error {
                        code: "store_lock_poisoned".into(),
                        message: "database lock poisoned".into(),
                    };
                }
            };
            let client_id = client.as_deref().unwrap_or("mcp");
            let session = session_id.as_deref().unwrap_or("default");
            let res = dispatch_tool(
                &guard,
                &state.vector_cache,
                &tool,
                client_id,
                session,
                &arguments,
            );
            let res = match (tool.as_str(), res) {
                ("run_doctor", Ok(mut report)) => {
                    let window = match state.ui.snapshot() {
                        (Some(p), fuli_ipc::UiLifecycleState::Running) => {
                            format!("开着（进程 {p}）")
                        }
                        (Some(p), fuli_ipc::UiLifecycleState::GraceClosing) => {
                            format!("正在关闭（进程 {p}）")
                        }
                        _ => "没打开，不占内存".to_string(),
                    };
                    crate::ai_control::add_daemon_checks(
                        &mut report,
                        state.started_at.elapsed().as_secs(),
                        window,
                    );
                    Ok(report)
                }
                (_, res) => res,
            };
            let elapsed_us = t0.elapsed().as_micros() as u64;
            // The UI's own reads (dashboard, run log) are not part of an AI turn.
            if client_id != "fuli-ui" {
                let err_text = res.as_ref().err().map(ToString::to_string);
                crate::run_trace::record_tool(
                    &guard,
                    client_id,
                    session,
                    &tool,
                    &arguments,
                    match (&res, &err_text) {
                        (Ok(v), _) => Ok(v),
                        (Err(_), Some(m)) => Err(m.as_str()),
                        (Err(_), None) => Err(""),
                    },
                    elapsed_us,
                );
            }
            match res {
                Ok(data) => IpcResponse::Json { elapsed_us, data },
                Err(err) => IpcResponse::Error {
                    code: "tool_error".into(),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::DashboardSnapshot => {
            let t0 = Instant::now();
            let tasks = state.snapshot_concierge_tasks();
            let guard = match state.store.lock() {
                Ok(g) => g,
                Err(_) => {
                    return IpcResponse::Error {
                        code: "store_lock_poisoned".into(),
                        message: "database lock poisoned".into(),
                    };
                }
            };
            match build_dashboard_snapshot(&guard, &state.vector_cache, &tasks) {
                Ok(data) => IpcResponse::Json {
                    elapsed_us: t0.elapsed().as_micros() as u64,
                    data,
                },
                Err(err) => IpcResponse::Error {
                    code: "snapshot_error".into(),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::UiAction { action, payload } => {
            let t0 = Instant::now();
            let guard = match state.store.lock() {
                Ok(g) => g,
                Err(_) => {
                    return IpcResponse::Error {
                        code: "store_lock_poisoned".into(),
                        message: "database lock poisoned".into(),
                    };
                }
            };
            match handle_ui_action(&guard, &state.vector_cache, &action, &payload) {
                Ok(data) => IpcResponse::Json {
                    elapsed_us: t0.elapsed().as_micros() as u64,
                    data,
                },
                Err(err) => IpcResponse::Error {
                    code: "ui_action_error".into(),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::Shutdown => {
            state.shutting_down.store(true, Ordering::SeqCst);
            state.ui.terminate_if_running();
            (state.on_shutdown)();
            IpcResponse::Ack
        }
    }
}

/// A thread this process has not seen run (it is only in history): rebuild it from what the
/// window shows, so its conversation still continues.
fn thread_from_hint(thread_id: &str, hint: &serde_json::Value) -> fuli_roundtable::ThreadContext {
    let s = |k: &str| {
        hint.get(k)
            .and_then(serde_json::Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(ToOwned::to_owned)
    };
    let mut ctx = fuli_roundtable::ThreadContext {
        thread_id: thread_id.to_string(),
        client: s("client"),
        last_client: s("last_client").or_else(|| s("client")),
        ..Default::default()
    };
    if let (Some(c), Some(sid)) = (ctx.last_client.clone(), s("session"))
        && sid != "*"
    {
        ctx.sessions.insert(c, sid);
    }
    ctx
}

/// Share the person's message with the Bot's other sessions (unless this session turned
/// recording off). Never fails the hook.
fn record_turn_start(
    store: &FuliStore,
    client: &str,
    session: &str,
    cwd: &str,
    prompt: Option<&str>,
    model: Option<&str>,
    packet: &serde_json::Value,
) {
    if packet["control_mode"] != "normal" || packet["session_command"] == true {
        return;
    }
    let Some(prompt) = prompt.map(str::trim).filter(|p| !p.is_empty()) else {
        return;
    };
    let agent = packet
        .pointer("/agent_resolution/agent/id")
        .and_then(serde_json::Value::as_str);
    if let Err(err) = store.start_session_turn(client, session, agent, cwd, prompt, model) {
        eprintln!("fuli-context turn start not saved: {err}");
    }
}

/// End of a turn: the reply, changed files and model, shared with the Bot's other sessions.
#[allow(clippy::too_many_arguments)]
fn record_turn_finish(
    store: &FuliStore,
    client: &str,
    session: &str,
    cwd: &str,
    reply: Option<&str>,
    diff: Option<&crate::git_turn::TurnDiff>,
    model: Option<&str>,
) {
    let paused = store
        .get_session(client, session)
        .ok()
        .flatten()
        .is_some_and(|s| s.control_mode != fuli_domain::SessionControlMode::Normal);
    if paused {
        return;
    }
    let agent = match store.resolve_agent_by_cwd(cwd).map(|r| r.0) {
        Ok(fuli_domain::AgentResolution::Matched { agent, .. }) => Some(agent.id),
        _ => None,
    };
    let files = diff.map(|d| d.files.clone()).unwrap_or_default();
    if let Err(err) = store.finish_session_turn(
        client,
        session,
        agent.as_deref(),
        cwd,
        reply.unwrap_or_default(),
        &files,
        model,
    ) {
        eprintln!("fuli-context turn end not saved: {err}");
    }
}

/// Note the repository at the start of a turn; at its end, record what changed and the
/// last reply. Git runs on a background thread so the hook answers at once.
#[allow(clippy::too_many_arguments)]
fn track_turn(
    state: &Arc<DaemonState>,
    client: &str,
    session: &str,
    event: &str,
    cwd: &str,
    last_reply: Option<String>,
    transcript_path: Option<String>,
    model: Option<String>,
) {
    let (state, client, session, cwd) = (
        Arc::clone(state),
        client.to_string(),
        session.to_string(),
        cwd.to_string(),
    );
    match event {
        "prompt" => {
            thread::spawn(move || state.open_turns.start(&client, &session, &cwd));
        }
        "stop" => {
            thread::spawn(move || {
                let diff = state.open_turns.finish(&client, &session);
                if diff.is_none() && last_reply.is_none() {
                    return;
                }
                // Read outside the lock: the transcript can be large.
                let model = model.or_else(|| {
                    transcript_path
                        .as_deref()
                        .and_then(crate::transcript::latest_model)
                });
                if let Ok(guard) = state.store.lock() {
                    record_turn_finish(
                        &guard,
                        &client,
                        &session,
                        &cwd,
                        last_reply.as_deref(),
                        diff.as_ref(),
                        model.as_deref(),
                    );
                    crate::run_trace::record_turn_end(
                        &guard,
                        &client,
                        &session,
                        diff.as_ref(),
                        last_reply.as_deref(),
                        transcript_path.as_deref(),
                    );
                }
            });
        }
        _ => {}
    }
}

fn handle_concierge_dispatch(
    state: &Arc<DaemonState>,
    payload: &serde_json::Value,
    t0: Instant,
) -> IpcResponse {
    let payload = state.with_thread_context(payload);
    dispatch_concierge(state, &payload, t0, new_id(), true)
}

/// What the concierge needs to think a message through with one of the person's clients.
struct BrainSetup {
    client: String,
    session: Option<String>,
    model: Option<String>,
    cwd: String,
    projects: Vec<fuli_roundtable::brain::BrainProject>,
    clients: Vec<String>,
}

/// The concierge thinks with a client when nothing was picked by hand, the message does not
/// continue a thread, and a client for it is installed.
/// The client the concierge will think with for this message, or `None` when the rules
/// decide (the person picked a project, a thread continues, an overview, or no client).
pub(crate) fn brain_client(
    store: &FuliStore,
    req: &fuli_roundtable::ConciergePreviewRequest,
    preview: &fuli_roundtable::ConciergeRoutePreview,
) -> Option<String> {
    use fuli_roundtable::brain::{BRAIN_CLIENTS, SETTING_CONCIERGE_BRAIN};
    // Tests never start a real client.
    if cfg!(test)
        || req.override_agent_id.is_some()
        || req.thread.is_some()
        || preview.is_global_overview
    {
        return None;
    }
    let choice = store
        .get_setting(SETTING_CONCIERGE_BRAIN)
        .ok()
        .flatten()
        .unwrap_or_else(|| "auto".into());
    if choice == "off" {
        return None;
    }
    let installed = |c: &str| fuli_adapters::is_client_cli_available(c);
    if BRAIN_CLIENTS.contains(&choice.as_str()) && installed(&choice) {
        Some(choice)
    } else {
        BRAIN_CLIENTS.iter().find(|c| installed(c)).map(|c| c.to_string())
    }
}

fn brain_setup(
    store: &FuliStore,
    req: &fuli_roundtable::ConciergePreviewRequest,
    preview: &fuli_roundtable::ConciergeRoutePreview,
) -> Option<BrainSetup> {
    use fuli_roundtable::brain::brain_session_key;
    let client = brain_client(store, req, preview)?;
    let ledgers = fuli_roundtable::build_bot_session_ledgers(store).ok()?;
    if ledgers.is_empty() {
        return None;
    }
    let projects = ledgers
        .into_iter()
        .map(|ledger| {
            let places = store
                .list_agent_bindings(&ledger.agent_id)
                .unwrap_or_default()
                .into_iter()
                .map(|b| b.canonical_key)
                .collect();
            let subs = store
                .list_agent_mounts(&ledger.agent_id)
                .unwrap_or_default()
                .into_iter()
                .filter(|m| m.mount_role != fuli_domain::MountRole::Primary)
                .map(|m| m.kb_name)
                .collect();
            let agent = store.get_agent(&ledger.agent_id).ok().flatten();
            let parent = agent
                .as_ref()
                .and_then(|a| a.parent_id.as_deref())
                .and_then(|p| store.get_agent(p).ok().flatten())
                .map(|p| p.name);
            fuli_roundtable::brain::BrainProject {
                ledger,
                places,
                subs,
                parent,
                temp: agent.is_some_and(|a| a.is_temp()),
            }
        })
        .collect();
    let clients = fuli_roundtable::providers::adapters()
        .iter()
        .map(|a| a.id().to_string())
        .filter(|c| fuli_adapters::is_client_cli_available(c))
        .collect();
    let cwd = store
        .db_path()
        .and_then(|p| p.parent().map(|d| d.display().to_string()))
        .unwrap_or_else(|| std::env::temp_dir().display().to_string());
    Some(BrainSetup {
        session: store
            .get_setting(&brain_session_key(&client))
            .ok()
            .flatten(),
        model: req.model.clone(),
        client,
        cwd,
        projects,
        clients,
    })
}

/// Ask the concierge's own conversation where the message goes, then dispatch it there.
/// Falls back to the rule-based route when the client gives nothing usable.
fn think_then_dispatch(
    state: Arc<DaemonState>,
    payload: serde_json::Value,
    prompt: String,
    setup: BrainSetup,
    t0: Instant,
    task_id: String,
) {
    use fuli_roundtable::brain::{brain_prompt, brain_session_key, parse_brain_decision};
    use fuli_roundtable::providers::LaunchRequest;
    let decision = adapter_for(&setup.client).and_then(|adapter| {
        let req = LaunchRequest {
            prompt: brain_prompt(&prompt, &setup.projects, &setup.clients),
            session_id: setup.session.clone(),
            allow_write: false,
            model: setup.model.clone(),
            attachments: Vec::new(),
            cwd: Some(setup.cwd.clone()),
        };
        let (_tx, rx) = mpsc::channel::<(String, Answer)>();
        let tracker = run_live(
            adapter.launch(&req),
            Some(&setup.cwd),
            Duration::from_secs(90),
            &rx,
            |_, _| {},
        );
        // Each turn continues from the last, so the concierge remembers earlier calls.
        if let (Some(sid), Ok(guard)) = (tracker.session_id.as_deref(), state.store.lock()) {
            let _ = guard.set_setting(&brain_session_key(&setup.client), sid);
        }
        let text = tracker.answer.clone().unwrap_or(tracker.live_text.clone());
        parse_brain_decision(&text, &setup.projects, &setup.clients)
    });

    if let Some(d) = &decision
        && d.agent_id.is_none()
        && let Some(q) = &d.question
    {
        let q = q.clone();
        state.update_concierge_task(&task_id, |t| {
            t.status = ConciergeTaskStatus::NeedsAttention;
            t.live = LiveState::Done;
            t.step_label = "大管家想先问你一句".into();
            t.result_preview = Some(q);
            t.finished_at = Some(now_rfc3339());
            t.elapsed_ms = t0.elapsed().as_millis() as u64;
        });
        return;
    }

    let mut next = payload;
    if let Some(d) = &decision {
        // A new piece of work: a temporary FULI Bot under the one it belongs to.
        let target = match (&d.agent_id, &d.new_temp_name) {
            (Some(parent), Some(name)) => state
                .store
                .lock()
                .ok()
                .and_then(|g| {
                    g.create_child_agent(parent, name, &prompt, fuli_domain::LIFESPAN_TEMP)
                        .ok()
                })
                .map(|a| a.id)
                .or_else(|| Some(parent.clone())),
            (aid, _) => aid.clone(),
        };
        if let Some(aid) = &target {
            next["override_agent_id"] = serde_json::json!(aid);
        }
        if next
            .get("override_client")
            .is_none_or(serde_json::Value::is_null)
            && let Some(c) = &d.client
        {
            next["override_client"] = serde_json::json!(c);
        }
        if next
            .get("session_choice")
            .is_none_or(serde_json::Value::is_null)
            && let Some(r) = d.resume
        {
            next["session_choice"] = serde_json::json!(if r { "resume" } else { "new" });
        }
    }
    let reason = decision.map(|d| d.reason).unwrap_or_default();
    // The thinking card hands over to the real run under the same id.
    if let Ok(mut tasks) = state.concierge_tasks.lock() {
        tasks.retain(|t| t.id != task_id);
    }
    match dispatch_concierge(&state, &next, t0, task_id.clone(), false) {
        IpcResponse::Json { data, .. } if data["needs_choice"].as_bool() == Some(true) => {
            let names: Vec<String> = data["preview"]["candidate_bots"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["agent_name"].as_str().map(String::from))
                .collect();
            let preview: Option<fuli_roundtable::ConciergeRoutePreview> =
                serde_json::from_value(data["preview"].clone()).ok();
            if let Some(p) = preview {
                let mut t = new_concierge_task(task_id, &p, false);
                t.status = ConciergeTaskStatus::NeedsAttention;
                t.live = LiveState::Done;
                t.step_label = "拿不准交给哪个项目".into();
                t.result_preview = Some(format!(
                    "可能是：{}。在输入框上面选一个项目再发一次。",
                    names.join("、")
                ));
                t.finished_at = Some(now_rfc3339());
                state.push_concierge_task(t);
            }
        }
        IpcResponse::Error { message, .. } => {
            eprintln!("concierge dispatch after thinking failed: {message}");
        }
        _ => {
            if !reason.is_empty() {
                eprintln!("concierge picked: {reason}");
            }
        }
    }
}

fn dispatch_concierge(
    state: &Arc<DaemonState>,
    payload: &serde_json::Value,
    t0: Instant,
    task_id: String,
    think: bool,
) -> IpcResponse {
    let mut req = match parse_concierge_preview_request(payload) {
        Ok(r) => r,
        Err(err) => {
            return IpcResponse::Error {
                code: "ui_action_error".into(),
                message: err.to_string(),
            };
        }
    };
    let was_corrected = payload
        .get("was_corrected")
        .or_else(|| payload.get("wasCorrected"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let (preview, prep) = {
        let guard = match state.store.lock() {
            Ok(g) => g,
            Err(_) => {
                return IpcResponse::Error {
                    code: "store_lock_poisoned".into(),
                    message: "database lock poisoned".into(),
                };
            }
        };
        if let Some(dir) = guard
            .db_path()
            .and_then(|p| p.parent().map(ToOwned::to_owned))
        {
            req.attachments = fuli_roundtable::stage_attachments(&dir, &task_id, &req.attachments);
        }
        if let Err(err) = crate::ai_control::apply_concierge_defaults(&guard, &mut req) {
            return IpcResponse::Error {
                code: "ui_action_error".into(),
                message: err.to_string(),
            };
        }
        let preview = match preview_concierge_route(&guard, Some(&state.vector_cache), &req) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::Error {
                    code: "ui_action_error".into(),
                    message: err.to_string(),
                };
            }
        };
        // Let the concierge's own client read the message and decide; the card shows it
        // thinking and turns into the real run.
        if think && let Some(setup) = brain_setup(&guard, &req, &preview) {
            let mut task = new_concierge_task(task_id.clone(), &preview, was_corrected);
            task.agent_id = None;
            task.agent_name = "大管家".into();
            task.target_client = setup.client.clone();
            task.status = ConciergeTaskStatus::Running;
            task.live = LiveState::Working;
            task.step_label = "大管家在想交给谁".into();
            state.push_concierge_task(task.clone());
            let bg = Arc::clone(state);
            let mut next = payload.clone();
            next["attachments"] = serde_json::json!(req.attachments);
            let prompt = req.prompt.clone();
            let id = task_id.clone();
            thread::spawn(move || think_then_dispatch(bg, next, prompt, setup, t0, id));
            return IpcResponse::Json {
                elapsed_us: t0.elapsed().as_micros() as u64,
                data: serde_json::json!({ "task": task, "async": true }),
            };
        }
        // A close call between projects: ask the person instead of guessing.
        if preview.needs_choice {
            return IpcResponse::Json {
                elapsed_us: t0.elapsed().as_micros() as u64,
                data: serde_json::json!({ "needs_choice": true, "preview": preview, "async": false }),
            };
        }
        if was_corrected && let Some(ref aid) = preview.selected_agent_id {
            let _ = record_concierge_route_correction(&guard, &preview.prompt, aid);
        }
        let prep = match prepare_concierge_dispatch(&guard, Some(&state.vector_cache), &preview) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::Error {
                    code: "ui_action_error".into(),
                    message: err.to_string(),
                };
            }
        };
        (preview, prep)
    };

    let mut task = new_concierge_task(task_id.clone(), &preview, was_corrected);

    match prep {
        ConciergeDispatchPrep::ImmediateOverview {
            exchange_id,
            answer,
        } => {
            task.status = ConciergeTaskStatus::Completed;
            task.step_label = "汇总了所有项目".to_string();
            task.result_preview = Some(answer);
            task.exchange_id = Some(exchange_id);
            task.finished_at = Some(now_rfc3339());
            task.elapsed_ms = t0.elapsed().as_millis() as u64;
            state.push_concierge_task(task.clone());
            IpcResponse::Json {
                elapsed_us: t0.elapsed().as_micros() as u64,
                data: serde_json::json!({ "task": task, "async": false }),
            }
        }
        ConciergeDispatchPrep::Live(live) => {
            let Some(adapter) = adapter_for(&task.target_client) else {
                return IpcResponse::Error {
                    code: "ui_action_error".into(),
                    message: format!("unknown client {}", task.target_client),
                };
            };
            let launch = adapter.launch(&live.launch_req);
            let (tx, rx) = mpsc::channel::<(String, Answer)>();
            if let Ok(mut m) = state.concierge_answers.lock() {
                m.insert(task_id.clone(), tx);
            }
            state.push_concierge_task(task.clone());
            let bg_state = Arc::clone(state);
            let bg_task_id = task_id.clone();
            let client_id = task.target_client.clone();
            thread::spawn(move || {
                let live = *live;
                let mut last_push = Instant::now() - Duration::from_secs(1);
                let tracker = run_live(
                    launch,
                    live.pending.resolved_cwd.as_deref(),
                    live.pending.timeout,
                    &rx,
                    |ev, t| {
                        // Text streams at most ~6 updates a second; anything else at once.
                        let urgent = !matches!(ev, LiveEvent::Delta(_));
                        if urgent || last_push.elapsed() >= Duration::from_millis(160) {
                            last_push = Instant::now();
                            bg_state.update_concierge_task(&bg_task_id, |task| task.apply_live(t));
                        }
                    },
                );
                if let Ok(mut m) = bg_state.concierge_answers.lock() {
                    m.remove(&bg_task_id);
                }
                let exec = fuli_roundtable::live_execution(&tracker);
                let reason = exec.fallback_reason.clone();
                let finalized = bg_state.store.lock().ok().and_then(|guard| {
                    finalize_native_wake_as(&guard, live.pending, exec, true).ok()
                });
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let done_at = now_rfc3339();
                bg_state.update_concierge_task(&bg_task_id, |t| {
                    t.apply_live(&tracker);
                    t.elapsed_ms = elapsed_ms;
                    t.finished_at = Some(done_at);
                    if let Some(ref o) = finalized {
                        t.exchange_id = Some(o.exchange.id.clone());
                    }
                    t.step_label = match tracker.state {
                        LiveState::Done if tracker.answer.is_none() => {
                            fuli_roundtable::refused_words(&client_id, &tracker.denied)
                        }
                        LiveState::Done => run_done_words(&client_id),
                        LiveState::Blocked => tracker
                            .error
                            .clone()
                            .unwrap_or_else(|| run_failed_words(&client_id, reason.as_deref())),
                        _ if finalized.is_none() => "结果没存上，再试一次".to_string(),
                        _ => run_failed_words(&client_id, reason.as_deref()),
                    };
                    if tracker.state == LiveState::Done && tracker.answer.is_none() {
                        t.result_preview = Some(t.step_label.clone());
                    }
                });
            });
            IpcResponse::Json {
                elapsed_us: t0.elapsed().as_micros() as u64,
                data: serde_json::json!({ "task": task, "async": true }),
            }
        }
        ConciergeDispatchPrep::Roundtable(plan) => match *plan {
            AskAgentPlan::Immediate(outcome) => {
                let answered = outcome.exchange.answer.is_some();
                task.status = if answered {
                    ConciergeTaskStatus::Completed
                } else {
                    ConciergeTaskStatus::NeedsAttention
                };
                task.step_label = match outcome.tier {
                    RoundtableTier::MemoryFastPath => memory_done_words().to_string(),
                    RoundtableTier::NativeCliWake => run_done_words(&task.target_client),
                    RoundtableTier::QueuedInbox => queued_words(
                        &task.agent_name,
                        &task.target_client,
                        preview.client_cli_available,
                        preview.allow_write,
                    ),
                    RoundtableTier::Failed => format!(
                        "没能交给 {}：{}",
                        client_display_name(&task.target_client),
                        wake_failure_label(&outcome.exchange.fail_reason)
                    ),
                };
                if outcome.tier == RoundtableTier::Failed {
                    task.status = ConciergeTaskStatus::Failed;
                }
                task.result_preview = outcome.exchange.answer.clone();
                task.exchange_id = Some(outcome.exchange.id.clone());
                task.finished_at = Some(now_rfc3339());
                task.elapsed_ms = t0.elapsed().as_millis() as u64;
                state.push_concierge_task(task.clone());
                IpcResponse::Json {
                    elapsed_us: t0.elapsed().as_micros() as u64,
                    data: serde_json::json!({ "task": task, "outcome": outcome, "async": false }),
                }
            }
            AskAgentPlan::RunNativeWake(mut pending) => {
                // Start the client's CLI now, in the project folder, as a child process; its
                // progress lines go straight into the task the window is polling.
                let (cmd, format) = for_live_progress(pending.wake_cmd.clone());
                pending.wake_cmd = attach_files(cmd, &preview.attachments);
                state.push_concierge_task(task.clone());
                let bg_state = Arc::clone(state);
                let bg_task_id = task_id.clone();
                let client_id = task.target_client.clone();
                thread::spawn(move || {
                    let mut last_push = Instant::now() - Duration::from_secs(1);
                    let run = execute_native_wake_live(&pending, format, |live| {
                        // At most ~4 updates a second; the window polls slower than that.
                        if last_push.elapsed() >= Duration::from_millis(250) {
                            last_push = Instant::now();
                            let live = live.to_string();
                            bg_state.update_concierge_task(&bg_task_id, |t| {
                                t.result_preview = Some(live);
                            });
                        }
                    });
                    let (exec, blocked) = (run.exec, run.blocked);
                    let fallback = exec.fallback_reason.clone();
                    let finalized = bg_state.store.lock().ok().and_then(|guard| {
                        finalize_native_wake_as(&guard, pending, exec, true).ok()
                    });
                    let elapsed_ms = t0.elapsed().as_millis() as u64;
                    let done_at = now_rfc3339();
                    bg_state.update_concierge_task(&bg_task_id, |t| {
                        t.elapsed_ms = elapsed_ms;
                        t.blocked_actions = blocked;
                        t.finished_at = Some(done_at);
                        match finalized {
                            Some(outcome) if outcome.exchange.answer.is_some() => {
                                t.exchange_id = Some(outcome.exchange.id.clone());
                                if let Some(ref new_sid) = outcome.captured_session_id {
                                    t.target_session_id = new_sid.clone();
                                }
                                t.status = ConciergeTaskStatus::Completed;
                                t.step_label = run_done_words(&client_id);
                                t.result_preview = outcome.exchange.answer.clone();
                            }
                            Some(outcome) => {
                                t.exchange_id = Some(outcome.exchange.id.clone());
                                t.status = ConciergeTaskStatus::Failed;
                                t.step_label = run_failed_words(&client_id, fallback.as_deref());
                            }
                            None => {
                                t.status = ConciergeTaskStatus::Failed;
                                t.step_label = "结果没存上，再试一次".to_string();
                            }
                        }
                    });
                });
                IpcResponse::Json {
                    elapsed_us: t0.elapsed().as_micros() as u64,
                    data: serde_json::json!({ "task": task, "async": true }),
                }
            }
        },
    }
}
