//! FULI Concierge ("FULI 大管家") — Single-Entry Multi-Bot & Multi-Session Commander.
//!
//! Responsibilities:
//! - Remembers every FULI Bot's recent `session_id`s across all connected clients (`claude-code`,
//!   `codex`, `opencode`, `cursor`) and imports existing on-disk local sessions safely read-only.
//! - Deterministically previews which FULI Bot + Client + latest `session_id` + repo `cwd` should
//!   handle a user request (<3ms, 0 LLM tokens) BEFORE executing, so the user can verify or correct
//!   in 1 click.
//! - Learns from user route corrections (`concierge_route_hints` in local `settings`).
//! - Supports seamless cross-client switching on any FULI Bot by packing a compact Handoff Brief
//!   (active hard rules + preferences + latest workstream checkpoint — zero raw chat dump!) and
//!   launching a fresh CLI session in the Bot's bound `cwd` when needed.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use fuli_adapters::{discover_local_sessions, is_client_cli_available};
use fuli_domain::{
    AgentResolution, BindingKind, FuliAgent, SessionRecord, WakeStatus, now_rfc3339,
};
use fuli_search::{IdleUnloadVectorCache, SearchOptions, search_knowledge_with_cache};
use fuli_store::{FuliStore, StoreResult};
use serde::{Deserialize, Serialize};

use crate::providers::{
    Ask, BlockReason, ClientOption, LaunchRequest, LiveState, LiveTracker, adapter_for, adapters,
    client_options, normalize_client,
};
use crate::{
    AskAgentInput, AskAgentPlan, NativeWakeCommand, PendingNativeWake,
    build_native_wake_command_opts, prepare_ask_agent, resolve_wake_target, try_memory_fast_path,
};

const ROUTE_HINTS_SETTING_KEY: &str = "concierge_route_hints";
/// Turns of a thread carried into a handoff, and files listed.
const HANDOFF_TURNS: usize = 4;
const HANDOFF_FILES: usize = 8;

/// One earlier turn of a conversation thread, as carried into a handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ThreadTurn {
    pub client: String,
    pub prompt: String,
    #[serde(default)]
    pub answer: String,
}

/// A conversation thread in the concierge: one line of work that can move between clients.
/// The window names the thread; the background service fills in what happened in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ThreadContext {
    pub thread_id: String,
    /// The client the thread runs in now (its latest turn that was not a one-off).
    #[serde(default)]
    pub client: Option<String>,
    /// Who ran the latest turn (a one-off included): the handoff is from there.
    #[serde(default)]
    pub last_client: Option<String>,
    /// The latest conversation id this thread has in each client.
    #[serde(default)]
    pub sessions: HashMap<String, String>,
    /// Oldest first, at most a few.
    #[serde(default)]
    pub turns: Vec<ThreadTurn>,
    #[serde(default)]
    pub files: Vec<String>,
}

/// Rebuild a thread's context from the concierge's tasks (newest first, as kept in memory).
pub fn thread_context(tasks: &[ConciergeTask], thread_id: &str) -> Option<ThreadContext> {
    let mine: Vec<&ConciergeTask> = tasks
        .iter()
        .filter(|t| t.thread_id == thread_id || (t.thread_id.is_empty() && t.id == thread_id))
        .collect();
    let newest = mine.first()?;
    let mut ctx = ThreadContext {
        thread_id: thread_id.to_string(),
        last_client: Some(newest.target_client.clone()),
        client: mine
            .iter()
            .find(|t| !t.one_off)
            .map(|t| t.target_client.clone())
            .or_else(|| Some(newest.target_client.clone())),
        ..Default::default()
    };
    for t in &mine {
        let real = !t.target_session_id.is_empty() && t.target_session_id != "*";
        if real {
            ctx.sessions
                .entry(t.target_client.clone())
                .or_insert_with(|| t.target_session_id.clone());
        }
        for f in &t.files_touched {
            if !ctx.files.contains(f) {
                ctx.files.push(f.clone());
            }
        }
    }
    ctx.files.truncate(HANDOFF_FILES);
    ctx.turns = mine
        .iter()
        .take(HANDOFF_TURNS)
        .rev()
        .map(|t| ThreadTurn {
            client: t.target_client.clone(),
            prompt: user_words(&t.prompt),
            answer: t.result_preview.clone().unwrap_or_default(),
        })
        .collect();
    Some(ctx)
}

/// The person's own words of a sent prompt (no quote block, no handoff brief).
fn user_words(prompt: &str) -> String {
    let tail = prompt
        .split_once("[用户新指令]\n")
        .map(|(_, t)| t)
        .unwrap_or(prompt);
    tail.lines()
        .filter(|l| !l.starts_with("> "))
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

fn clip_words(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConciergeDispatchMode {
    /// Instant 0-token answer from FULI memory / checkpoints or global multi-bot overview.
    MemoryAnswer,
    /// Resume target FULI Bot's latest native CLI session (`--resume` / `exec resume` / `--session`).
    ResumeLatestSession,
    /// Switch target FULI Bot to another execution client with a compact cross-client Handoff Brief.
    SwitchClientHandoff,
    /// Queue honestly in target client's local inbox (piggybacked on next Hook/MCP turn).
    QueueClientInbox,
}

impl ConciergeDispatchMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "memory_answer" | "memory" => Some(Self::MemoryAnswer),
            "resume_latest_session" | "resume" => Some(Self::ResumeLatestSession),
            "switch_client_handoff" | "handoff" | "switch" => Some(Self::SwitchClientHandoff),
            "queue_client_inbox" | "inbox" => Some(Self::QueueClientInbox),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConciergeTaskStatus {
    Queued,
    Running,
    Completed,
    NeedsAttention,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSessionDigest {
    pub client_id: String,
    pub session_id: String,
    pub cwd: String,
    pub summary: String,
    pub last_seen_at: String,
    pub supports_native_resume: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSessionLedger {
    pub agent_id: String,
    pub agent_name: String,
    pub description: String,
    pub latest_session: Option<BotSessionDigest>,
    #[serde(default)]
    pub recent_sessions: Vec<BotSessionDigest>,
    #[serde(default)]
    pub active_workstream_title: Option<String>,
    #[serde(default)]
    pub active_workstream_state: Option<String>,
    pub open_workstream_count: usize,
    pub active_rule_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRouteCandidate {
    pub agent_id: String,
    pub agent_name: String,
    pub score: u32,
    pub latest_client: Option<String>,
    pub latest_session_id: Option<String>,
    pub reason: String,
    /// Points from clues in the message and FULI's index (recency excluded).
    #[serde(default)]
    pub signal: u32,
    /// Named outright with `#项目` / `@项目`.
    #[serde(default)]
    pub explicit: bool,
}

/// The person's own call on the conversation: keep going in the last one, or start fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionChoice {
    Resume,
    New,
}

impl SessionChoice {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "resume" | "continue" => Some(Self::Resume),
            "new" | "fresh" => Some(Self::New),
            _ => None,
        }
    }
}

/// Whether the work continues the project's previous conversation, and why (plain words).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionDecision {
    pub resume: bool,
    pub reason: String,
    /// The person picked this themselves (no guessing involved).
    #[serde(default)]
    pub chosen_by_user: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConciergePreviewRequest {
    pub prompt: String,
    #[serde(default)]
    pub override_agent_id: Option<String>,
    #[serde(default)]
    pub override_client: Option<String>,
    #[serde(default)]
    pub override_session_id: Option<String>,
    #[serde(default)]
    pub override_mode: Option<ConciergeDispatchMode>,
    /// Explicit write opt-in (default false = safe read-only sandbox).
    #[serde(default)]
    pub allow_write: bool,
    /// Model the launched client should use; `None` = the client's own default.
    #[serde(default)]
    pub model: Option<String>,
    /// Client to use when the project has never run anywhere and the message names none.
    #[serde(default)]
    pub default_client: Option<String>,
    /// Person's override of the resume-or-new decision.
    #[serde(default)]
    pub session_choice: Option<SessionChoice>,
    /// Files and images attached to the message (absolute paths).
    #[serde(default)]
    pub attachments: Vec<String>,
    /// The conversation thread this message continues, if any.
    #[serde(default)]
    pub thread: Option<ThreadContext>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConciergeRoutePreview {
    pub prompt: String,
    pub is_global_overview: bool,
    pub selected_agent_id: Option<String>,
    pub selected_agent_name: String,
    pub auto_detected: bool,
    pub confidence: u8,
    pub reason: String,
    #[serde(default)]
    pub candidate_bots: Vec<BotRouteCandidate>,
    pub target_client: String,
    pub target_session_id: String,
    pub target_session_summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub client_cli_available: bool,
    #[serde(default)]
    pub allow_write: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switched_from_client: Option<String>,
    #[serde(default)]
    pub available_clients: Vec<String>,
    pub mode: ConciergeDispatchMode,
    pub can_answer_from_memory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_brief_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The top projects are too close to call: ask the person to pick from `candidate_bots`.
    #[serde(default)]
    pub needs_choice: bool,
    /// Why this client (plain words), e.g. "这个项目上次在 Codex 里做的".
    #[serde(default)]
    pub client_reason: String,
    #[serde(default)]
    pub session_decision: SessionDecision,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// The thread this turn belongs to (empty = starts a new one).
    #[serde(default)]
    pub thread_id: String,
    /// Only this message goes to `target_client` ("这条用 Codex"); the thread stays where it was.
    #[serde(default)]
    pub one_off: bool,
    /// Every client with whether it is installed and what it can do.
    #[serde(default)]
    pub client_options: Vec<ClientOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConciergeTask {
    pub id: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub agent_name: String,
    pub target_client: String,
    pub target_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switched_from_client: Option<String>,
    pub mode: ConciergeDispatchMode,
    pub status: ConciergeTaskStatus,
    pub step_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange_id: Option<String>,
    #[serde(default)]
    pub was_corrected: bool,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub elapsed_ms: u64,
    /// Files and images sent with the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// What a read-only run wanted to do but wasn't allowed to (plain words, e.g. "改文件").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_actions: Vec<String>,
    /// The conversation thread: the first turn's id, shared by every later turn.
    #[serde(default)]
    pub thread_id: String,
    /// Only this turn went to `target_client`; the thread stays with its own client.
    #[serde(default)]
    pub one_off: bool,
    /// Idle / working / done / blocked / error, from the client's own stream.
    #[serde(default)]
    pub live: LiveState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_on: Option<BlockReason>,
    /// A permission or question waiting for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ask: Option<Ask>,
    /// Recent progress lines ("正在运行 cargo test").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_touched: Vec<String>,
}

impl ConciergeTask {
    /// Copy what the client streamed into the task the window polls.
    pub fn apply_live(&mut self, t: &LiveTracker) {
        self.live = t.state;
        self.blocked_on = t.blocked_on;
        self.pending_ask = t.pending_ask.clone();
        self.steps = t.steps.clone();
        self.files_touched = t.files.clone();
        self.blocked_actions = t.denied.clone();
        if let Some(sid) = &t.session_id {
            self.target_session_id = sid.clone();
        }
        let text = t.answer.as_deref().unwrap_or(t.live_text.as_str());
        if !text.trim().is_empty() {
            self.result_preview = Some(text.to_string());
        }
        self.status = match t.state {
            LiveState::Idle | LiveState::Working => ConciergeTaskStatus::Running,
            LiveState::Blocked if t.blocked_on == Some(BlockReason::Auth) => {
                ConciergeTaskStatus::NeedsAttention
            }
            LiveState::Blocked => ConciergeTaskStatus::Running,
            LiveState::Done => ConciergeTaskStatus::Completed,
            LiveState::Error => ConciergeTaskStatus::Failed,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSessionsSummary {
    pub scanned: usize,
    pub imported: usize,
    pub matched_bots: usize,
}

/// Scan local Claude Code / Codex / OpenCode session metadata files (read-only) and sync them
/// into `fuli.db` `sessions`, auto-attaching each session to its matching FULI Bot by `cwd`.
pub fn sync_local_sessions_into_store(
    store: &FuliStore,
    limit: usize,
) -> StoreResult<SyncSessionsSummary> {
    let discovered = discover_local_sessions(limit);
    let mut imported = 0usize;
    let mut matched_bots = 0usize;

    for s in &discovered {
        let matched_agent_id = match store.resolve_agent_by_cwd(&s.cwd).ok().map(|r| r.0) {
            Some(AgentResolution::Matched { agent, .. }) => {
                matched_bots += 1;
                Some(agent.id)
            }
            _ => None,
        };
        let existed = store.get_session(&s.client_id, &s.session_id)?.is_some();
        store.upsert_session(
            &s.client_id,
            &s.session_id,
            matched_agent_id.as_deref(),
            None,
            &s.cwd,
            Some(&s.summary),
        )?;
        if !existed {
            imported += 1;
        }
    }

    Ok(SyncSessionsSummary {
        scanned: discovered.len(),
        imported,
        matched_bots,
    })
}

/// Merge live in-memory `ConciergeTask` entries with persisted `fuli-concierge` exchanges in SQLite
/// so Concierge dispatch history survives daemon restarts cleanly without schema changes.
pub fn hydrate_persisted_concierge_tasks(
    store: &FuliStore,
    live_tasks: &[ConciergeTask],
    limit: usize,
) -> StoreResult<Vec<ConciergeTask>> {
    let mut merged: Vec<ConciergeTask> = live_tasks.to_vec();
    let seen_exchanges: HashSet<String> = live_tasks
        .iter()
        .filter_map(|t| t.exchange_id.clone())
        .collect();

    let agents = store.list_agents(false)?;
    let agent_names: HashMap<String, String> = agents.into_iter().map(|a| (a.id, a.name)).collect();

    let persisted = store.list_roundtable_exchanges(None, None, false, limit.max(20))?;
    for ex in persisted {
        if ex.from_client != "fuli-concierge" || seen_exchanges.contains(&ex.id) {
            continue;
        }
        let agent_name = ex
            .agent_id
            .as_ref()
            .and_then(|aid| agent_names.get(aid))
            .cloned()
            .unwrap_or_else(|| {
                if ex.to_client == "fuli-concierge" {
                    "全局所有项目".to_string()
                } else {
                    "未绑定项目".to_string()
                }
            });
        let (mode, status, step_label) = if ex.to_client == "fuli-concierge" {
            (
                ConciergeDispatchMode::MemoryAnswer,
                ConciergeTaskStatus::Completed,
                "汇总了所有项目".to_string(),
            )
        } else if ex.wake_status == WakeStatus::WokenReplied {
            let is_mem = ex
                .answer
                .as_deref()
                .is_some_and(|a| a.contains("FULI 记忆直答"));
            if is_mem {
                (
                    ConciergeDispatchMode::MemoryAnswer,
                    ConciergeTaskStatus::Completed,
                    memory_done_words().to_string(),
                )
            } else {
                (
                    ConciergeDispatchMode::ResumeLatestSession,
                    ConciergeTaskStatus::Completed,
                    run_done_words(&ex.to_client),
                )
            }
        } else if ex.wake_status == WakeStatus::Failed {
            (
                ConciergeDispatchMode::ResumeLatestSession,
                ConciergeTaskStatus::Failed,
                run_failed_words(&ex.to_client, None),
            )
        } else {
            (
                ConciergeDispatchMode::QueueClientInbox,
                ConciergeTaskStatus::NeedsAttention,
                format!(
                    "话留给了 {}，下次打开时会先看到",
                    client_display_name(&ex.to_client)
                ),
            )
        };

        let clean_prompt = if let Some((_, tail)) = ex.question.split_once("[用户新指令]\n") {
            tail.trim().to_string()
        } else {
            ex.question.clone()
        };

        let id_hist = format!("hist-{}", ex.id);
        merged.push(ConciergeTask {
            id: id_hist.clone(),
            prompt: clean_prompt,
            agent_id: ex.agent_id,
            agent_name,
            target_client: ex.to_client,
            target_session_id: ex.to_session_id,
            switched_from_client: None,
            mode,
            status,
            step_label,
            result_preview: ex.answer,
            exchange_id: Some(ex.id),
            was_corrected: false,
            started_at: ex.created_at,
            finished_at: ex.answered_at,
            elapsed_ms: 0,
            attachments: Vec::new(),
            blocked_actions: Vec::new(),
            thread_id: id_hist.clone(),
            one_off: false,
            live: match status {
                ConciergeTaskStatus::Completed => LiveState::Done,
                ConciergeTaskStatus::Failed => LiveState::Error,
                ConciergeTaskStatus::NeedsAttention => LiveState::Blocked,
                _ => LiveState::Idle,
            },
            blocked_on: None,
            pending_ask: None,
            steps: Vec::new(),
            files_touched: Vec::new(),
        });
        if merged.len() >= limit {
            break;
        }
    }

    Ok(merged)
}

/// Inspect every active FULI Bot along with its recent sessions across clients and latest checkpoint.
pub fn build_bot_session_ledgers(store: &FuliStore) -> StoreResult<Vec<BotSessionLedger>> {
    let agents = store.list_agents(false)?;
    let sessions = store.list_sessions(80)?;
    let all_rules = store.list_all_rules()?;

    let mut sessions_by_agent: HashMap<String, Vec<SessionRecord>> = HashMap::new();
    for s in sessions {
        if let Some(ref aid) = s.agent_id {
            sessions_by_agent.entry(aid.clone()).or_default().push(s);
        }
    }

    let mut ledgers = Vec::with_capacity(agents.len());
    for agent in agents {
        let open_ws = store.list_workstreams(Some(&agent.id), true)?;
        let (ws_title, ws_state) = if let Some(first) = open_ws.first() {
            let cp = store.latest_checkpoint_for_workstream(&first.id)?;
            (
                Some(first.title.clone()),
                cp.map(|c| {
                    if !c.current_state.trim().is_empty() {
                        c.current_state
                    } else {
                        c.goal
                    }
                }),
            )
        } else {
            (None, None)
        };

        let active_rule_count = all_rules
            .iter()
            .filter(|r| {
                r.status == fuli_domain::RuleStatus::Active
                    && (r.scope_id == agent.id || r.scope_id.is_empty())
            })
            .count();

        let agent_sessions = sessions_by_agent.remove(&agent.id).unwrap_or_default();
        let digests: Vec<BotSessionDigest> = agent_sessions
            .into_iter()
            .take(5)
            .map(|s| {
                let summary = if !s.last_summary.trim().is_empty() {
                    s.last_summary.clone()
                } else if let Some(ref t) = ws_title {
                    format!("工作线：{t}")
                } else if !s.cwd.trim().is_empty() {
                    format!("目录：{}", short_dir_name(&s.cwd))
                } else {
                    "最近活跃会话".to_string()
                };
                let supports_native_resume = build_native_wake_command_opts(
                    &s.client_id,
                    &s.session_id,
                    "ping",
                    false,
                    false,
                )
                .is_some();
                BotSessionDigest {
                    client_id: s.client_id,
                    session_id: s.session_id,
                    cwd: s.cwd,
                    summary,
                    last_seen_at: s.updated_at,
                    supports_native_resume,
                }
            })
            .collect();

        let latest_session = digests.first().cloned();
        ledgers.push(BotSessionLedger {
            agent_id: agent.id,
            agent_name: agent.name,
            description: agent.description,
            latest_session,
            recent_sessions: digests,
            active_workstream_title: ws_title,
            active_workstream_state: ws_state,
            open_workstream_count: open_ws.len(),
            active_rule_count,
        });
    }

    // Sort Bots with freshest active sessions first so the radar feels alive
    ledgers.sort_by(|a, b| {
        let ta = a
            .latest_session
            .as_ref()
            .map(|s| s.last_seen_at.as_str())
            .unwrap_or("");
        let tb = b
            .latest_session
            .as_ref()
            .map(|s| s.last_seen_at.as_str())
            .unwrap_or("");
        tb.cmp(ta).then_with(|| a.agent_name.cmp(&b.agent_name))
    });

    Ok(ledgers)
}

/// Preview how the FULI Concierge will route a user utterance BEFORE executing it.
/// Runs in a few ms with 0 LLM tokens: project from what the message names or what FULI knows
/// about each project, client from the project's own history, resume-or-new from the topic and
/// how fresh the last conversation is. Every part can be overridden by the person.
pub fn preview_concierge_route(
    store: &FuliStore,
    vector_cache: Option<&IdleUnloadVectorCache>,
    req: &ConciergePreviewRequest,
) -> StoreResult<ConciergeRoutePreview> {
    let prompt = req.prompt.trim().to_string();
    let ledgers = build_bot_session_ledgers(store)?;
    let agents = store.list_agents(false)?;
    let hints = load_route_hints(store);
    let is_global_overview = req.override_agent_id.is_none() && looks_like_global_overview(&prompt);

    // 1. Score every FULI Bot against the prompt (explicit mention, knowledge, workstreams, hints).
    let mut candidates =
        score_bot_candidates(store, vector_cache, &agents, &ledgers, &hints, &prompt)?;

    // 2. Select Bot (explicit user override takes priority over auto-detection)
    let mut needs_choice = false;
    let (selected_ledger, auto_detected, confidence, reason) =
        if let Some(ref oid) = req.override_agent_id {
            let found = ledgers
                .iter()
                .find(|l| l.agent_id == *oid || l.agent_name.eq_ignore_ascii_case(oid))
                .cloned();
            match found {
                Some(l) => (Some(l), false, 100u8, "你选的项目".to_string()),
                None => (None, false, 0u8, "选的项目已经不在了".to_string()),
            }
        } else if is_global_overview {
            (None, true, 95u8, "问的是所有项目，直接汇总".to_string())
        } else if let Some(top) = candidates.first() {
            let pick = pick_project(store, &candidates, ledgers.len())?;
            needs_choice = pick.needs_choice;
            let chosen_id = pick.agent_id.unwrap_or_else(|| top.agent_id.clone());
            if let Some(pos) = candidates.iter().position(|c| c.agent_id == chosen_id) {
                // The chosen one leads the list the person sees.
                let c = candidates.remove(pos);
                candidates.insert(0, c);
            }
            let found = ledgers.iter().find(|l| l.agent_id == chosen_id).cloned();
            (found, true, pick.confidence, pick.reason)
        } else {
            (
                None,
                true,
                40u8,
                "还没有项目，可以先在「项目」页添加一个".to_string(),
            )
        };

    // Keep the top few for the picker; the 2–3 closest when asking the person to choose.
    candidates.truncate(if needs_choice { 3 } else { 6 });

    // 3. Client: picked > named in the message > project's latest session > default > installed.
    let latest_bot_sess = selected_ledger
        .as_ref()
        .and_then(|l| l.latest_session.clone());
    let thread = req.thread.as_ref();
    let (target_client, client_reason) = choose_client(
        req,
        &prompt,
        thread.and_then(|t| t.client.as_deref()),
        latest_bot_sess.as_ref(),
        is_client_cli_available,
    );
    let one_off = req.override_client.is_none() && detect_one_off(&prompt).is_some();

    let matched_client_sess = selected_ledger.as_ref().and_then(|l| {
        l.recent_sessions
            .iter()
            .find(|s| normalize_client_name(&s.client_id) == target_client)
            .cloned()
    });

    // 4. Session: a named session > the thread's own conversation in that client > the
    //    person's resume/new call > the router's own decision.
    let thread_session = thread
        .filter(|_| req.session_choice != Some(SessionChoice::New))
        .map(|t| t.sessions.get(&target_client).cloned());
    let (target_session_id, target_session_summary, session_decision) = if let Some(ts) =
        thread_session.clone()
        && req.override_session_id.is_none()
    {
        match ts {
            Some(sid) => (
                sid,
                "这条对话".to_string(),
                SessionDecision {
                    resume: true,
                    reason: format!(
                        "接着这条对话在 {} 里的上下文",
                        client_display_name(&target_client)
                    ),
                    chosen_by_user: false,
                },
            ),
            None => (
                "*".to_string(),
                "新对话".to_string(),
                SessionDecision {
                    resume: false,
                    reason: format!(
                        "这条对话还没在 {} 里做过，开个新对话，前情带过去",
                        client_display_name(&target_client)
                    ),
                    chosen_by_user: false,
                },
            ),
        }
    } else if let Some(ref osid) = req.override_session_id
        && !osid.trim().is_empty()
        && osid != "*"
        && req.session_choice != Some(SessionChoice::New)
    {
        let desc = selected_ledger
            .as_ref()
            .and_then(|l| l.recent_sessions.iter().find(|s| s.session_id == *osid))
            .map(|s| s.summary.clone())
            .unwrap_or_else(|| "你选的那段对话".to_string());
        (
            osid.clone(),
            desc,
            SessionDecision {
                resume: true,
                reason: "接着你选的那段对话".to_string(),
                chosen_by_user: true,
            },
        )
    } else {
        let decision = decide_session(
            &prompt,
            &target_client,
            matched_client_sess.as_ref(),
            selected_ledger
                .as_ref()
                .and_then(|l| l.active_workstream_title.as_deref()),
            req.session_choice,
            chrono::Utc::now(),
        );
        match (&matched_client_sess, decision.resume) {
            (Some(s), true) => (s.session_id.clone(), s.summary.clone(), decision),
            _ => ("*".to_string(), "新对话".to_string(), decision),
        }
    };

    let working_dir = resolve_bot_working_dir(
        store,
        selected_ledger.as_ref(),
        matched_client_sess.as_ref(),
    );
    let client_cli_available = is_client_cli_available(&target_client);

    // A thread hands over from whoever ran its last turn; a new message from the project's
    // latest conversation.
    let switched_from_client = match thread {
        Some(t) => t
            .last_client
            .as_deref()
            .map(normalize_client_name)
            .filter(|prev| *prev != target_client),
        None => latest_bot_sess.as_ref().and_then(|latest| {
            let prev = normalize_client_name(&latest.client_id);
            (prev != target_client).then_some(prev)
        }),
    };

    // 5. Pre-check Tier 0 memory fast-path (<3ms) so the preview tells the user honestly
    let can_answer_from_memory = if is_global_overview {
        true
    } else if !prompt.is_empty() {
        try_memory_fast_path(
            store,
            vector_cache,
            selected_ledger.as_ref().map(|l| l.agent_id.as_str()),
            &prompt,
        )?
        .is_some()
    } else {
        false
    };

    // 6. Pick dispatch mode (or respect user override)
    let supports_native_cmd = adapter_for(&target_client).is_some();

    let mode = if let Some(om) = req.override_mode {
        om
    } else if is_global_overview {
        ConciergeDispatchMode::MemoryAnswer
    } else if switched_from_client.is_some() {
        ConciergeDispatchMode::SwitchClientHandoff
    } else if can_answer_from_memory && thread.is_none() && !looks_like_explicit_execution(&prompt)
    {
        ConciergeDispatchMode::MemoryAnswer
    } else if supports_native_cmd {
        ConciergeDispatchMode::ResumeLatestSession
    } else {
        ConciergeDispatchMode::QueueClientInbox
    };

    // 7. If switching clients on a FULI Bot, build a compact cross-client Handoff Brief!
    let handoff_brief_preview = if mode == ConciergeDispatchMode::SwitchClientHandoff
        && let Some(ref ledger) = selected_ledger
    {
        Some(build_thread_handoff_brief(
            store,
            &ledger.agent_id,
            &ledger.agent_name,
            switched_from_client.as_deref(),
            &target_client,
            thread,
        )?)
    } else {
        None
    };

    let selected_agent_name = selected_ledger
        .as_ref()
        .map(|l| l.agent_name.clone())
        .unwrap_or_else(|| {
            if is_global_overview {
                "全局所有项目".to_string()
            } else {
                "未匹配具体项目".to_string()
            }
        });

    Ok(ConciergeRoutePreview {
        prompt,
        is_global_overview,
        selected_agent_id: selected_ledger.map(|l| l.agent_id),
        selected_agent_name,
        auto_detected,
        confidence,
        reason,
        candidate_bots: candidates,
        target_client,
        target_session_id,
        target_session_summary,
        working_dir,
        client_cli_available,
        allow_write: req.allow_write,
        switched_from_client,
        available_clients: adapters().iter().map(|a| a.id().to_string()).collect(),
        mode,
        can_answer_from_memory,
        handoff_brief_preview,
        model: req.model.clone(),
        needs_choice,
        client_reason,
        session_decision,
        attachments: req
            .attachments
            .iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .take(12)
            .collect(),
        thread_id: thread.map(|t| t.thread_id.clone()).unwrap_or_default(),
        one_off,
        client_options: client_options(|a| is_client_cli_available(a.id())),
    })
}

/// Record a human route correction ("this utterance belongs to Bot X") into local `settings`
/// so future auto-routing for those terms immediately learns from the user!
pub fn record_concierge_route_correction(
    store: &FuliStore,
    prompt: &str,
    correct_agent_id: &str,
) -> StoreResult<usize> {
    let mut hints = load_route_hints(store);
    let mut added = 0usize;
    for term in crate::substantive_terms(prompt).into_iter().take(4) {
        hints.insert(term, correct_agent_id.to_string());
        added += 1;
    }
    while hints.len() > 120 {
        if let Some(first_key) = hints.keys().next().cloned() {
            hints.remove(&first_key);
        } else {
            break;
        }
    }
    let serialized = serde_json::to_string(&hints)?;
    store.set_setting(ROUTE_HINTS_SETTING_KEY, &serialized)?;
    Ok(added)
}

/// Build an instant 0-token global portfolio & session status digest across all FULI Bots.
pub fn build_global_overview_answer(store: &FuliStore) -> StoreResult<String> {
    let ledgers = build_bot_session_ledgers(store)?;
    if ledgers.is_empty() {
        return Ok("当前还没有注册 FULI Bot，可以先在「项目」页添加一个项目。".to_string());
    }
    let mut lines = vec![format!("现在一共 {} 个项目：", ledgers.len())];
    for l in ledgers.iter().take(8) {
        let sess_part = match &l.latest_session {
            Some(s) => format!(
                "最近在 {} 里做：{}",
                client_display_name(&s.client_id),
                s.summary
            ),
            None => "最近没动过".to_string(),
        };
        let ws_part = match (&l.active_workstream_title, &l.active_workstream_state) {
            (Some(title), Some(state)) => format!("｜在做「{title}」：{state}"),
            (Some(title), None) => format!("｜在做「{title}」"),
            _ => String::new(),
        };
        lines.push(format!("- **{}**：{}{}", l.agent_name, sess_part, ws_part));
    }
    Ok(lines.join("\n"))
}

/// Build a compact cross-client Handoff Brief when switching a FULI Bot from Client A to Client B.
/// Never dumps raw chat history — carries only active hard rules, preferences, and latest checkpoint!
pub fn build_handoff_brief(
    store: &FuliStore,
    agent_id: &str,
    agent_name: &str,
    from_client: Option<&str>,
    to_client: &str,
) -> StoreResult<String> {
    build_thread_handoff_brief(store, agent_id, agent_name, from_client, to_client, None)
}

/// [`build_handoff_brief`] plus, when switching inside one conversation thread, a short summary
/// of its last few turns and the files it touched (one line per turn, never the raw transcript).
pub fn build_thread_handoff_brief(
    store: &FuliStore,
    agent_id: &str,
    agent_name: &str,
    from_client: Option<&str>,
    to_client: &str,
    thread: Option<&ThreadContext>,
) -> StoreResult<String> {
    let mut lines = vec![format!(
        "[FULI 跨客户端接力简报] 项目：{}｜从 {} 切换至 {}",
        agent_name,
        from_client.map(client_display_name).unwrap_or("历史记忆"),
        client_display_name(to_client)
    )];

    let open_ws = store.list_workstreams(Some(agent_id), true)?;
    if let Some(ws) = open_ws.first() {
        if let Some(cp) = store.latest_checkpoint_for_workstream(&ws.id)? {
            lines.push(format!("• 当前工作线：{}（目标：{}）", ws.title, cp.goal));
            if !cp.current_state.trim().is_empty() {
                lines.push(format!("• 最新进展：{}", cp.current_state));
            }
            if !cp.next_steps.is_empty() {
                lines.push(format!("• 下一步：{}", cp.next_steps.join("；")));
            }
        } else {
            lines.push(format!("• 当前工作线：{}", ws.title));
        }
    }

    let rules = store.resolve_effective_rules(Some(agent_id), None)?;
    if !rules.hard_rules.is_empty() {
        let top_rules: Vec<String> = rules
            .hard_rules
            .iter()
            .take(3)
            .map(|r| r.content.clone())
            .collect();
        lines.push(format!("• 生效红线：{}", top_rules.join("；")));
    }

    if let Some(t) = thread {
        let turns: Vec<String> = t
            .turns
            .iter()
            .filter(|turn| !turn.prompt.trim().is_empty())
            .enumerate()
            .map(|(i, turn)| {
                let answer = turn
                    .answer
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| clip_words(l, 90))
                    .unwrap_or_else(|| "（还没回）".into());
                format!(
                    "  {}. 用户：{} → {}：{}",
                    i + 1,
                    clip_words(&turn.prompt, 60),
                    client_display_name(&turn.client),
                    answer
                )
            })
            .collect();
        if !turns.is_empty() {
            lines.push("• 这条对话最近几轮：".to_string());
            lines.extend(turns);
        }
        if !t.files.is_empty() {
            let shown: Vec<&str> = t
                .files
                .iter()
                .take(HANDOFF_FILES)
                .map(String::as_str)
                .collect();
            lines.push(format!("• 动过的文件：{}", shown.join("、")));
        }
    }

    Ok(lines.join("\n"))
}

/// Prepare a Concierge dispatch against the 3-tier Roundtable engine (fast, <5ms under SQLite lock).
/// Returns either an immediate outcome (Tier 0 / global overview / Tier 2 inbox) or a lock-free
/// `AskAgentPlan::RunNativeWake` for background execution in the Bot's real `working_dir`!
pub fn prepare_concierge_dispatch(
    store: &FuliStore,
    vector_cache: Option<&IdleUnloadVectorCache>,
    preview: &ConciergeRoutePreview,
) -> StoreResult<ConciergeDispatchPrep> {
    if preview.is_global_overview && preview.mode == ConciergeDispatchMode::MemoryAnswer {
        let answer = build_global_overview_answer(store)?;
        let ex = store.insert_roundtable_exchange(
            None,
            "fuli-concierge",
            "concierge",
            "fuli-concierge",
            "overview",
            &preview.prompt,
            Some(&answer),
            WakeStatus::WokenReplied,
        )?;
        return Ok(ConciergeDispatchPrep::ImmediateOverview {
            exchange_id: ex.id,
            answer,
        });
    }

    let question = match &preview.handoff_brief_preview {
        Some(brief) if preview.mode == ConciergeDispatchMode::SwitchClientHandoff => {
            format!("{brief}\n\n[用户新指令]\n{}", preview.prompt)
        }
        _ => preview.prompt.clone(),
    };
    let question = if preview.attachments.is_empty() {
        question
    } else {
        let list: Vec<String> = preview
            .attachments
            .iter()
            .map(|a| format!("- {a}"))
            .collect();
        format!("{question}\n\n附件（请直接打开看）：\n{}", list.join("\n"))
    };

    // Run it now in the client's CLI; leave it in the inbox only when that CLI isn't installed.
    let runnable = preview.client_cli_available;
    let live_mode = matches!(
        preview.mode,
        ConciergeDispatchMode::ResumeLatestSession | ConciergeDispatchMode::SwitchClientHandoff
    );
    if runnable
        && live_mode
        && let Some(adapter) = adapter_for(&preview.target_client)
    {
        let input = AskAgentInput {
            agent_id: preview.selected_agent_id.clone(),
            from_client: "fuli-concierge".into(),
            from_session_id: "concierge".into(),
            to_client: preview.target_client.clone(),
            to_session_id: preview.target_session_id.clone(),
            question: question.clone(),
            allow_memory_fast_path: false,
            attempt_native_wake: true,
            wake_timeout_ms: Some(crate::MAX_WAKE_TIMEOUT_MS),
            cwd: preview.working_dir.clone(),
            allow_fresh_session: true,
            allow_write: preview.allow_write,
            model: preview.model.clone(),
        };
        let (resolved_agent_id, resolved_cwd) = resolve_wake_target(store, &input)?;
        let launch_req = LaunchRequest {
            prompt: question,
            session_id: Some(preview.target_session_id.clone()),
            allow_write: preview.allow_write,
            model: preview.model.clone(),
            attachments: preview.attachments.clone(),
            cwd: resolved_cwd.clone(),
        };
        let display = adapter.launch(&launch_req).display;
        let pending = PendingNativeWake {
            resolved_agent_id,
            resolved_cwd,
            input,
            wake_cmd: NativeWakeCommand {
                program: adapter.program().to_string(),
                args: Vec::new(),
                display_cli: display,
                json_output: false,
            },
            timeout: std::time::Duration::from_millis(crate::MAX_WAKE_TIMEOUT_MS),
        };
        return Ok(ConciergeDispatchPrep::Live(Box::new(LiveDispatch {
            pending,
            launch_req,
        })));
    }
    let (allow_memory_fast_path, attempt_native_wake, allow_fresh_session) = match preview.mode {
        ConciergeDispatchMode::MemoryAnswer => (true, false, false),
        ConciergeDispatchMode::ResumeLatestSession | ConciergeDispatchMode::SwitchClientHandoff
            if runnable =>
        {
            (false, true, true)
        }
        _ => (false, false, false),
    };

    let plan = prepare_ask_agent(
        store,
        vector_cache,
        &AskAgentInput {
            agent_id: preview.selected_agent_id.clone(),
            from_client: "fuli-concierge".into(),
            from_session_id: "concierge".into(),
            to_client: preview.target_client.clone(),
            to_session_id: preview.target_session_id.clone(),
            question,
            allow_memory_fast_path,
            attempt_native_wake,
            wake_timeout_ms: Some(crate::MAX_WAKE_TIMEOUT_MS),
            cwd: preview.working_dir.clone(),
            allow_fresh_session,
            allow_write: preview.allow_write,
            model: preview.model.clone(),
        },
    )?;

    Ok(ConciergeDispatchPrep::Roundtable(Box::new(plan)))
}

#[derive(Debug, Clone)]
pub enum ConciergeDispatchPrep {
    ImmediateOverview {
        exchange_id: String,
        answer: String,
    },
    Roundtable(Box<AskAgentPlan>),
    /// Run now through the client's adapter; answers to its questions come back while it runs.
    Live(Box<LiveDispatch>),
}

#[derive(Debug, Clone)]
pub struct LiveDispatch {
    /// What gets recorded when it ends (same record as any other run).
    pub pending: PendingNativeWake,
    pub launch_req: LaunchRequest,
}

/// What a finished live run hands to the shared result record.
pub fn live_execution(t: &LiveTracker) -> crate::NativeWakeExecution {
    crate::NativeWakeExecution {
        answer: t.answer.clone(),
        captured_session_id: t.session_id.clone(),
        fallback_reason: if t.answer.is_some() {
            None
        } else {
            Some(
                t.error
                    .clone()
                    .unwrap_or_else(|| "native_cli_empty_output".into()),
            )
        },
    }
}

/// Copy attachments into FULI's own data folder (`<data_dir>/attachments/<task_id>/`) so the
/// client reads a stable copy even if the original moves; files over 20 MB stay where they are.
pub fn stage_attachments(data_dir: &Path, task_id: &str, files: &[String]) -> Vec<String> {
    let dir = data_dir.join("attachments").join(task_id);
    files
        .iter()
        .map(|f| {
            let src = Path::new(f);
            let small =
                std::fs::metadata(src).is_ok_and(|m| m.is_file() && m.len() <= 20 * 1024 * 1024);
            let already = src.starts_with(data_dir.join("attachments"));
            let Some(name) = src.file_name() else {
                return f.clone();
            };
            if !small || already || std::fs::create_dir_all(&dir).is_err() {
                return f.clone();
            }
            let dst = dir.join(name);
            match std::fs::copy(src, &dst) {
                Ok(_) => dst.display().to_string(),
                Err(_) => f.clone(),
            }
        })
        .collect()
}

/// Build an initial `ConciergeTask` record right when a dispatch starts.
pub fn new_concierge_task(
    id: String,
    preview: &ConciergeRoutePreview,
    was_corrected: bool,
) -> ConciergeTask {
    let step_label = dispatch_start_words(preview);
    let id_for_thread = id.clone();
    ConciergeTask {
        id,
        prompt: preview.prompt.clone(),
        agent_id: preview.selected_agent_id.clone(),
        agent_name: preview.selected_agent_name.clone(),
        target_client: preview.target_client.clone(),
        target_session_id: preview.target_session_id.clone(),
        switched_from_client: preview.switched_from_client.clone(),
        mode: preview.mode,
        status: ConciergeTaskStatus::Running,
        step_label,
        result_preview: None,
        exchange_id: None,
        was_corrected,
        started_at: now_rfc3339(),
        finished_at: None,
        elapsed_ms: 0,
        attachments: preview.attachments.clone(),
        blocked_actions: Vec::new(),
        thread_id: if preview.thread_id.is_empty() {
            id_for_thread
        } else {
            preview.thread_id.clone()
        },
        one_off: preview.one_off,
        live: LiveState::Working,
        blocked_on: None,
        pending_ask: None,
        steps: Vec::new(),
        files_touched: Vec::new(),
    }
}

// ============================================================================
// What the reply card says (plain words, no internal names)
// ============================================================================

/// Said the moment work is handed over, e.g. "已交给 复利 (Fuli)，在 Claude Code 里接着上次的对话做".
pub fn dispatch_start_words(p: &ConciergeRoutePreview) -> String {
    let client = client_display_name(&p.target_client);
    let agent = &p.selected_agent_name;
    match p.mode {
        ConciergeDispatchMode::MemoryAnswer if p.is_global_overview => "正在汇总所有项目…".into(),
        ConciergeDispatchMode::MemoryAnswer => "在 FULI 记得的内容里找答案…".into(),
        _ if !p.client_cli_available || p.mode == ConciergeDispatchMode::QueueClientInbox => {
            queued_words(
                agent,
                &p.target_client,
                p.client_cli_available,
                p.allow_write,
            )
        }
        ConciergeDispatchMode::SwitchClientHandoff => match p.switched_from_client.as_deref() {
            Some(from) => format!(
                "从 {} 换到 {client} 接着做（进度和规矩一起带过去了）",
                client_display_name(from)
            ),
            None => format!("已交给 {agent}，换到 {client} 来做（进度和规矩一起带过去了）"),
        },
        _ if p.target_session_id == "*" => {
            format!("已交给 {agent}，在 {client} 里开了个新对话来做")
        }
        _ => format!("已交给 {agent}，在 {client} 里接着上次的对话做"),
    }
}

/// Why it could not start right away and where the message waits instead.
pub fn queued_words(
    agent: &str,
    client_id: &str,
    cli_available: bool,
    allow_write: bool,
) -> String {
    let client = client_display_name(client_id);
    let later = format!("话已经留给 {agent}，下次你在 {client} 里说话时它会先看到。");
    if !cli_available {
        format!("电脑上没找到 {client}，没法马上开工。{later}")
    } else if !allow_write && adapter_for(client_id).is_some_and(|a| !a.capabilities().read_only) {
        format!(
            "{client} 没有只看不改的模式，所以没马上开工。{later}想让它现在就做，打开「允许改」再发一次。"
        )
    } else {
        format!("{client} 现在没法直接叫起来。{later}")
    }
}

/// Final status line once the client finishes.
pub fn run_done_words(client_id: &str) -> String {
    format!("{} 做完了", client_display_name(client_id))
}

/// Final status line when the run stopped without an answer; `reason` is the runner's code.
pub fn run_failed_words(client_id: &str, reason: Option<&str>) -> String {
    let client = client_display_name(client_id);
    let why = match reason.unwrap_or("") {
        "wake_timeout" => "做了 30 分钟还没完，先停下了".to_string(),
        "native_cli_empty_output" => "跑完了，但什么也没说".to_string(),
        r if r.starts_with("spawn_failed") => "没能启动".to_string(),
        r if r.starts_with("exit_") => {
            let detail = r.split_once(':').map(|(_, d)| d.trim()).unwrap_or("");
            if detail.is_empty() {
                "中途出错停下了".to_string()
            } else {
                format!(
                    "中途出错停下了：{}",
                    detail.chars().take(80).collect::<String>()
                )
            }
        }
        _ => "没做完".to_string(),
    };
    format!("{client} {why}")
}

/// A read-only run stopped because it wanted to change something, e.g.
/// "Codex 想改文件，现在是只看不改，没有放行".
pub fn refused_words(client_id: &str, denied: &[String]) -> String {
    let what = if denied.is_empty() {
        "做改动".to_string()
    } else {
        denied.join("、")
    };
    format!(
        "{} 想{what}，现在是只看不改，没有放行",
        client_display_name(client_id)
    )
}

/// Status line when FULI answered from what it already knows.
pub fn memory_done_words() -> &'static str {
    "从 FULI 记得的内容里直接找到了答案，没打扰任何对话"
}

// ============================================================================
// Internal Helpers (Deterministic, Local, <3ms)
// ============================================================================

fn resolve_bot_working_dir(
    store: &FuliStore,
    ledger: Option<&BotSessionLedger>,
    matched_sess: Option<&BotSessionDigest>,
) -> Option<String> {
    if let Some(s) = matched_sess
        && !s.cwd.trim().is_empty()
    {
        return Some(s.cwd.clone());
    }
    if let Some(l) = ledger {
        if let Some(s) = &l.latest_session
            && !s.cwd.trim().is_empty()
        {
            return Some(s.cwd.clone());
        }
        // Its own folder, else the nearest parent's (a new child FULI Bot has none yet).
        let mut chain = vec![l.agent_id.clone()];
        chain.extend(
            store
                .agent_ancestors(&l.agent_id)
                .unwrap_or_default()
                .into_iter()
                .map(|a| a.id),
        );
        for id in chain {
            if let Ok(bindings) = store.list_agent_bindings(&id)
                && let Some(dir_b) = bindings
                    .into_iter()
                    .find(|b| b.kind == BindingKind::DirPath)
            {
                return Some(dir_b.canonical_key);
            }
            if id != l.agent_id
                && let Some(s) = store.list_sessions(200).unwrap_or_default().into_iter().find(
                    |s| s.agent_id.as_deref() == Some(id.as_str()) && !s.cwd.trim().is_empty(),
                )
            {
                return Some(s.cwd);
            }
        }
    }
    None
}

/// How far ahead the best project must be before the concierge picks it on its own.
const CLOSE_CALL_GAP: u32 = 15;
/// A message with no project clue still continues what the person was just doing, for this long.
const RECENT_THREAD_MINUTES: i64 = 30;
/// Words too generic to stand for one project on their own.
const GENERIC_ALIASES: &[&str] = &[
    "app", "web", "api", "the", "server", "client", "desktop", "mobile", "docs", "core", "项目",
    "前端", "后端", "官网", "文档",
];

/// What the scoring settled on for the project.
struct ProjectPick {
    agent_id: Option<String>,
    needs_choice: bool,
    confidence: u8,
    reason: String,
}

fn score_bot_candidates(
    store: &FuliStore,
    vector_cache: Option<&IdleUnloadVectorCache>,
    agents: &[FuliAgent],
    ledgers: &[BotSessionLedger],
    hints: &HashMap<String, String>,
    prompt: &str,
) -> StoreResult<Vec<BotRouteCandidate>> {
    let prompt_lower = prompt.to_lowercase();
    let prompt_terms = crate::substantive_terms(prompt);
    let tags = explicit_project_tags(prompt);
    let knowledge = knowledge_votes(store, vector_cache, ledgers, prompt)?;

    let mut out = Vec::with_capacity(agents.len());
    for (recency_rank, ledger) in ledgers.iter().enumerate() {
        let agent = agents.iter().find(|a| a.id == ledger.agent_id);
        let mut signal = 0u32;
        let mut explicit = false;
        let mut reasons: Vec<String> = Vec::new();

        // (a) Explicit mention: `#项目` / `@项目`, the name or a part of it, or the repo folder.
        let names = project_names(&ledger.agent_name);
        let dirs = project_dir_names(store, ledger, &names)?;
        let tag_points = tags
            .iter()
            .flat_map(|t| {
                names
                    .iter()
                    .map(|(n, _)| n)
                    .chain(dirs.iter())
                    .map(move |n| tag_match_points(t, n))
            })
            .max()
            .unwrap_or(0);
        if tag_points > 0 {
            signal += tag_points;
            explicit = true;
            reasons.push(format!("你点名了「{}」", ledger.agent_name));
        } else if let Some((_, shown)) = names.iter().find(|(n, _)| contains_term(&prompt_lower, n))
        {
            // The full name scores above one of its parts, so "FULI 官网" beats "FULI".
            signal += if *shown == ledger.agent_name { 70 } else { 60 };
            reasons.push(format!("你提到了「{shown}」"));
        } else if let Some(dir) = dirs.iter().find(|d| contains_term(&prompt_lower, d)) {
            signal += 50;
            reasons.push(format!("你提到了仓库「{dir}」"));
        }

        // (b) What FULI knows: learned corrections, knowledge items, workstreams, description.
        if prompt_terms
            .iter()
            .any(|t| hints.get(t).is_some_and(|aid| aid == &ledger.agent_id))
        {
            signal += 45;
            reasons.push("上次你把类似的话交给了它".to_string());
        }
        if let Some((points, title)) = knowledge.get(&ledger.agent_id) {
            signal += points;
            reasons.push(format!("它记得「{title}」"));
        }
        let desc = agent.map(|a| a.description.as_str()).unwrap_or("");
        let ws_title = ledger.active_workstream_title.as_deref().unwrap_or("");
        let meta_hay = format!("{desc} {ws_title}");
        if !prompt_terms.is_empty() && !meta_hay.trim().is_empty() {
            let overlap = crate::count_term_overlap(&prompt_terms, &meta_hay) as u32;
            if overlap > 0 {
                signal += (overlap * 12).min(30);
                if !ws_title.is_empty() && crate::count_term_overlap(&prompt_terms, ws_title) > 0 {
                    reasons.push(format!("和它在做的「{ws_title}」有关"));
                } else {
                    reasons.push("和它的介绍对得上".to_string());
                }
            }
        }

        // Recency only breaks ties; it never counts as a clue.
        let recency = if ledger.latest_session.is_some() {
            6u32.saturating_sub(recency_rank as u32)
        } else {
            0
        };
        if reasons.is_empty() {
            reasons.push(if ledger.latest_session.is_some() {
                "最近在忙的项目".to_string()
            } else {
                "备选项目".to_string()
            });
        }

        let latest = ledger.latest_session.as_ref();
        out.push(BotRouteCandidate {
            agent_id: ledger.agent_id.clone(),
            agent_name: ledger.agent_name.clone(),
            score: signal + recency,
            latest_client: latest.map(|s| s.client_id.clone()),
            latest_session_id: latest.map(|s| s.session_id.clone()),
            reason: reasons.join(" · "),
            signal,
            explicit,
        });
    }

    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.agent_name.cmp(&b.agent_name))
    });
    Ok(out)
}

/// Decide from the scored list: pick one, or ask the person when it's a close call.
fn pick_project(
    store: &FuliStore,
    candidates: &[BotRouteCandidate],
    project_count: usize,
) -> StoreResult<ProjectPick> {
    let top = &candidates[0];
    let second = candidates.get(1);
    let pick = |confidence: u8, reason: String| ProjectPick {
        agent_id: Some(top.agent_id.clone()),
        needs_choice: false,
        confidence,
        reason,
    };

    if top.explicit && !second.is_some_and(|c| c.explicit && c.signal == top.signal) {
        return Ok(pick(98, top.reason.clone()));
    }
    if top.signal == 0 {
        if project_count == 1 {
            return Ok(pick(80, "只有这一个项目".to_string()));
        }
        if let Some(aid) = recent_concierge_project(store)?
            && candidates.iter().any(|c| c.agent_id == aid)
        {
            return Ok(ProjectPick {
                agent_id: Some(aid),
                needs_choice: false,
                confidence: 70,
                reason: "接着你刚才那件事".to_string(),
            });
        }
        return Ok(ProjectPick {
            agent_id: Some(top.agent_id.clone()),
            needs_choice: true,
            confidence: 35,
            reason: "看不出是哪个项目，你选一个".to_string(),
        });
    }
    if let Some(s) = second
        && s.signal > 0
        && top.signal - s.signal < CLOSE_CALL_GAP
    {
        return Ok(ProjectPick {
            agent_id: Some(top.agent_id.clone()),
            needs_choice: true,
            confidence: 50,
            reason: format!(
                "「{}」和「{}」都对得上，你选一个",
                top.agent_name, s.agent_name
            ),
        });
    }
    let confidence = if top.signal >= 50 {
        92
    } else if top.signal >= 25 {
        80
    } else {
        65
    };
    Ok(pick(confidence, top.reason.clone()))
}

/// The project of the person's last concierge message, if it was sent a moment ago.
fn recent_concierge_project(store: &FuliStore) -> StoreResult<Option<String>> {
    let cutoff = chrono::Utc::now() - chrono::Duration::minutes(RECENT_THREAD_MINUTES);
    Ok(store
        .list_roundtable_exchanges(None, None, false, 8)?
        .into_iter()
        .find(|ex| ex.from_client == "fuli-concierge" && ex.to_client != "fuli-concierge")
        .filter(|ex| parse_time(&ex.created_at).is_some_and(|t| t >= cutoff))
        .and_then(|ex| ex.agent_id))
}

/// One knowledge search across every project; each confirmed hit votes for the project that
/// owns it (best hits weigh most). Returns points (capped) and the best hit's title.
fn knowledge_votes(
    store: &FuliStore,
    vector_cache: Option<&IdleUnloadVectorCache>,
    ledgers: &[BotSessionLedger],
    prompt: &str,
) -> StoreResult<HashMap<String, (u32, String)>> {
    let mut votes: HashMap<String, (u32, String)> = HashMap::new();
    let terms = crate::substantive_terms(prompt);
    if ledgers.len() < 2 || terms.is_empty() {
        return Ok(votes);
    }
    let mut kb_owner: HashMap<String, String> = HashMap::new();
    for l in ledgers {
        if let Some(kb) = store.primary_kb_for_agent(&l.agent_id)? {
            kb_owner.insert(kb.id, l.agent_id.clone());
        }
    }
    let resp = search_knowledge_with_cache(
        store,
        &SearchOptions {
            query: prompt.to_string(),
            limit: Some(12),
            byte_budget: Some(24_000),
            include_proposals: false,
            ..Default::default()
        },
        None,
        vector_cache,
    )?;
    // A single shared bigram ("在做") is noise; ask for two when the message has them.
    let need = terms.len().min(2);
    const RANK_POINTS: [u32; 6] = [20, 14, 10, 7, 5, 4];
    let mut rank = 0usize;
    for hit in resp.hits {
        if hit.needs_review {
            continue;
        }
        let hay = format!("{} {} {}", hit.title, hit.context_summary, hit.body);
        if crate::count_term_overlap(&terms, &hay) < need {
            continue;
        }
        let Some(owner) = kb_owner.get(&hit.kb_id) else {
            continue;
        };
        let points = RANK_POINTS.get(rank).copied().unwrap_or(3);
        rank += 1;
        let entry = votes
            .entry(owner.clone())
            .or_insert_with(|| (0, hit.title.clone()));
        entry.0 = (entry.0 + points).min(40);
    }
    Ok(votes)
}

/// The project name plus the parts people actually type: "复利 (Fuli)" → 复利, fuli.
/// Each entry is (lowercase form to match, form to show).
fn project_names(name: &str) -> Vec<(String, String)> {
    let full = name.trim();
    let mut out = vec![(full.to_lowercase(), full.to_string())];
    let is_sep = |c: char| {
        matches!(
            c,
            '(' | ')' | '（' | '）' | '[' | ']' | '【' | '】' | '/' | '|' | '·' | ',' | '，' | '、'
        ) || c.is_whitespace()
    };
    for part in full.split(is_sep) {
        let p = part.trim();
        let lower = p.to_lowercase();
        let long_enough = if p.is_ascii() {
            p.chars().count() >= 3
        } else {
            p.chars().count() >= 2
        };
        if long_enough
            && !GENERIC_ALIASES.contains(&lower.as_str())
            && !out.iter().any(|(n, _)| *n == lower)
        {
            out.push((lower, p.to_string()));
        }
    }
    out
}

/// Repo folder names the project is bound to or was last worked in (lowercase).
fn project_dir_names(
    store: &FuliStore,
    ledger: &BotSessionLedger,
    names: &[(String, String)],
) -> StoreResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let bindings = store.list_agent_bindings(&ledger.agent_id)?;
    let keys = bindings
        .iter()
        .map(|b| b.canonical_key.as_str())
        .chain(ledger.recent_sessions.iter().map(|s| s.cwd.as_str()));
    for key in keys {
        if key.trim().is_empty() {
            continue;
        }
        let base = short_dir_name(key).to_lowercase();
        if base.chars().count() >= 3
            && !GENERIC_ALIASES.contains(&base.as_str())
            && !names.iter().any(|(n, _)| *n == base)
            && !out.contains(&base)
        {
            out.push(base);
        }
    }
    Ok(out)
}

/// Words written right after `#` or `@` (lowercase), e.g. "#复利 看下" → "复利".
fn explicit_project_tags(prompt: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = prompt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], '#' | '@' | '＃' | '＠') {
            let start = i + 1;
            let mut end = start;
            while end < chars.len()
                && !chars[end].is_whitespace()
                && !matches!(
                    chars[end],
                    '#' | '@'
                        | '＃'
                        | '＠'
                        | ','
                        | '，'
                        | '.'
                        | '。'
                        | '!'
                        | '！'
                        | '?'
                        | '？'
                        | ':'
                        | '：'
                        | ';'
                        | '；'
                )
            {
                end += 1;
            }
            if end > start {
                out.push(chars[start..end].iter().collect::<String>().to_lowercase());
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Points for a `#tag` against one project name (both lowercase): exact 100, the tag running
/// on into Chinese text ("#复利在做什么") 100, the tag as the start of a longer name 90.
fn tag_match_points(tag: &str, name: &str) -> u32 {
    if name.is_empty() {
        return 0;
    }
    if tag == name {
        return 100;
    }
    if let Some(rest) = tag.strip_prefix(name)
        && name.chars().count() >= 2
        && !rest.starts_with(|c: char| c.is_ascii_alphanumeric())
    {
        return 100;
    }
    if name.starts_with(tag) && tag.chars().count() >= 2 {
        return 90;
    }
    0
}

/// `needle` appears in `hay` as a whole word (ASCII) or as a run of characters (CJK).
fn contains_term(hay: &str, needle: &str) -> bool {
    let n = needle.trim();
    if n.chars().count() < 2 {
        return false;
    }
    if !n.is_ascii() {
        return hay.contains(n);
    }
    let mut from = 0;
    while let Some(pos) = hay[from..].find(n) {
        let start = from + pos;
        let end = start + n.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        while !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// Which client runs the work, and why in plain words. Order: picked by the person > named in
/// the message ("用 Codex") > where this project last ran > the default > whatever is installed.
fn choose_client(
    req: &ConciergePreviewRequest,
    prompt: &str,
    thread_client: Option<&str>,
    latest: Option<&BotSessionDigest>,
    installed: impl Fn(&str) -> bool,
) -> (String, String) {
    if let Some(c) = req
        .override_client
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let c = normalize_client_name(c);
        let why = format!("你选了 {}", client_display_name(&c));
        return (c, why);
    }
    if let Some(c) = detect_one_off(prompt) {
        let why = format!("你说了这条用 {}", client_display_name(&c));
        return (c, why);
    }
    if let Some(c) = detect_client_mention(prompt) {
        let why = format!("你说了用 {}", client_display_name(&c));
        return (c, why);
    }
    if let Some(c) = thread_client.filter(|c| !c.trim().is_empty()) {
        let c = normalize_client_name(c);
        let why = format!("这条对话在 {} 里做", client_display_name(&c));
        return (c, why);
    }
    // Automatic guesses below skip clients this computer does not have.
    if let Some(s) = latest {
        let c = normalize_client_name(&s.client_id);
        if installed(&c) {
            let why = format!("这个项目上次在 {} 里做的", client_display_name(&c));
            return (c, why);
        }
    }
    if let Some(c) = req
        .default_client
        .as_deref()
        .filter(|s| !s.trim().is_empty() && *s != "auto")
    {
        // Set by the person in settings: honoured even when not detected here.
        let c = normalize_client_name(c);
        let why = format!("默认用 {}", client_display_name(&c));
        return (c, why);
    }
    if let Some(a) = adapters().iter().find(|a| installed(a.id())) {
        return (a.id().to_string(), format!("电脑上装了 {}", a.name()));
    }
    ("claude-code".to_string(), "默认用 Claude Code".to_string())
}

/// Resume when the person says so, the last talk was a moment ago, or it is the same topic and
/// not too old; start fresh when they say so, it is a new topic, or the last talk is stale.
pub fn decide_session(
    prompt: &str,
    client: &str,
    session: Option<&BotSessionDigest>,
    workstream_title: Option<&str>,
    choice: Option<SessionChoice>,
    now: chrono::DateTime<chrono::Utc>,
) -> SessionDecision {
    let decided = |resume: bool, reason: String, chosen_by_user: bool| SessionDecision {
        resume,
        reason,
        chosen_by_user,
    };
    let client_name = client_display_name(client);
    let Some(sess) = session else {
        return decided(
            false,
            format!("它在 {client_name} 里还没聊过，开个新对话"),
            choice.is_some(),
        );
    };
    match choice {
        Some(SessionChoice::New) => return decided(false, "按你说的，开个新对话".into(), true),
        Some(SessionChoice::Resume) => {
            return decided(true, "按你说的，接着上次的对话".into(), true);
        }
        None => {}
    }

    let lower = prompt.to_lowercase();
    const NEW_WORDS: &[&str] = &[
        "新开",
        "新对话",
        "新会话",
        "重新开始",
        "从头",
        "另起",
        "新任务",
        "new session",
        "start over",
        "from scratch",
    ];
    const CONTINUE_WORDS: &[&str] = &[
        "继续",
        "接着",
        "刚才",
        "上次",
        "还是那个",
        "follow up",
        "follow-up",
        "continue",
    ];
    if NEW_WORDS.iter().any(|w| lower.contains(w)) {
        return decided(false, "你说要重新开始，开个新对话".into(), false);
    }
    if CONTINUE_WORDS.iter().any(|w| lower.contains(w)) {
        return decided(true, "你说接着做，接着上次的对话".into(), false);
    }

    let age_minutes = parse_time(&sess.last_seen_at)
        .map(|t| (now - t).num_minutes().max(0))
        .unwrap_or(i64::MAX);
    if age_minutes <= 6 * 60 {
        let when = if age_minutes < 2 {
            "刚刚聊过".to_string()
        } else {
            format!("{}前刚聊过", age_words(age_minutes))
        };
        return decided(true, format!("{when}，接着上次的对话"), false);
    }
    let terms = crate::substantive_terms(prompt);
    let topic = [Some(sess.summary.as_str()), workstream_title]
        .into_iter()
        .flatten()
        .find(|t| !t.trim().is_empty() && crate::count_term_overlap(&terms, t) > 0);
    if let Some(t) = topic
        && age_minutes <= 14 * 24 * 60
    {
        let short: String = t.chars().take(16).collect();
        return decided(true, format!("还是「{short}」这件事，接着聊"), false);
    }
    if age_minutes > 14 * 24 * 60 {
        return decided(
            false,
            format!("上次对话是{}前了，开个新对话", age_words(age_minutes)),
            false,
        );
    }
    decided(false, "像是件新事，开个新对话".into(), false)
}

/// "5 分钟" / "3 小时" / "20 天" (caller adds 前).
fn age_words(minutes: i64) -> String {
    match minutes {
        m if m < 60 => format!(" {} 分钟", m.max(1)),
        m if m < 24 * 60 => format!(" {} 小时", m / 60),
        i64::MAX => "很久".to_string(),
        m => format!(" {} 天", m / (24 * 60)),
    }
}

fn parse_time(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
        .or_else(|| {
            // SQLite `datetime('now')` style: "2026-11-29 10:00:00"
            chrono::NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S")
                .ok()
                .map(|n| n.and_utc())
        })
}

fn load_route_hints(store: &FuliStore) -> HashMap<String, String> {
    store
        .get_setting(ROUTE_HINTS_SETTING_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<HashMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

/// A client the message asks for, such as "用 Codex" or "切到 claude code". A bare mention
/// ("Cursor 的光标样式") is not a request to run there, so a lead-in word is required.
fn detect_client_mention(prompt: &str) -> Option<String> {
    const ALIASES: &[(&str, &str)] = &[
        ("claude code", "claude-code"),
        ("claude-code", "claude-code"),
        ("claude", "claude-code"),
        ("codex", "codex"),
        ("opencode", "opencode"),
        ("open code", "opencode"),
        ("cursor", "cursor"),
        ("kiro", "kiro"),
        ("pi", "pi"),
    ];
    const LEAD_INS: &[&str] = &[
        "切换到",
        "切到",
        "换成",
        "换到",
        "改用",
        "交给",
        "让",
        "用",
        "在",
        "去",
        "到",
        "use",
        "with",
        "via",
        "in",
        "to",
    ];
    let lower = prompt.to_lowercase();
    let mut best: Option<(usize, &str)> = None;
    for (alias, client) in ALIASES {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(alias) {
            let start = from + pos;
            let end = start + alias.len();
            let word_ok = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
                && lower[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric() || *client == "claude-code");
            let before = lower[..start].trim_end();
            let led_in = LEAD_INS.iter().any(|w| {
                before.ends_with(w)
                    && (!w.is_ascii()
                        || before[..before.len() - w.len()]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !c.is_ascii_alphanumeric()))
            });
            if word_ok && led_in && best.is_none_or(|(p, _)| start < p) {
                best = Some((start, client));
            }
            from = end;
        }
    }
    best.map(|(_, c)| c.to_string())
}

fn normalize_client_name(raw: &str) -> String {
    normalize_client(raw)
}

/// Rebuild the concierge conversation after a restart from what it already stored: every
/// dispatch writes one roundtable exchange from `fuli-concierge`. Newest first, like the
/// live list.
pub fn restore_concierge_tasks(store: &FuliStore, limit: usize) -> StoreResult<Vec<ConciergeTask>> {
    let exchanges = store.list_roundtable_exchanges(None, None, false, limit * 8)?;
    let mut out = Vec::new();
    for ex in exchanges
        .into_iter()
        .filter(|e| e.from_client == "fuli-concierge")
        .take(limit)
    {
        let is_overview = ex.to_client == "fuli-concierge";
        let agent_name = match ex.agent_id.as_deref() {
            Some(id) => store
                .get_agent(id)?
                .map(|a| a.name)
                .unwrap_or_else(|| "FULI Bot".to_string()),
            None if is_overview => "全局所有项目".to_string(),
            None => "FULI Bot".to_string(),
        };
        // A hand-off question carries the brief first; show only what the person typed.
        let prompt = ex
            .question
            .rsplit_once("[用户新指令]\n")
            .map(|(_, own)| own.to_string())
            .unwrap_or_else(|| ex.question.clone());
        let client = client_display_name(&ex.to_client);
        let (status, step_label, mode) = match ex.wake_status {
            WakeStatus::WokenReplied if is_overview => (
                ConciergeTaskStatus::Completed,
                "大管家已汇总全部项目与会话实况（0 Token）".to_string(),
                ConciergeDispatchMode::MemoryAnswer,
            ),
            WakeStatus::WokenReplied => (
                ConciergeTaskStatus::Completed,
                format!("{client} 已回复"),
                ConciergeDispatchMode::ResumeLatestSession,
            ),
            WakeStatus::QueuedInbox => (
                ConciergeTaskStatus::NeedsAttention,
                format!("已送到 {client} 收件箱，下轮对话时带上"),
                ConciergeDispatchMode::QueueClientInbox,
            ),
            WakeStatus::Failed => (
                ConciergeTaskStatus::Failed,
                if ex.fail_reason.is_empty() {
                    format!("{client} 没能完成")
                } else {
                    format!("{client} 没能完成：{}", ex.fail_reason)
                },
                ConciergeDispatchMode::ResumeLatestSession,
            ),
        };
        out.push(ConciergeTask {
            id: ex.id.clone(),
            prompt,
            agent_id: ex.agent_id.clone(),
            agent_name,
            target_client: ex.to_client.clone(),
            target_session_id: ex.to_session_id.clone(),
            switched_from_client: None,
            mode,
            status,
            step_label,
            result_preview: ex.answer.clone(),
            // Each restored exchange is its own thread: the turn grouping lived in memory.
            thread_id: ex.id.clone(),
            exchange_id: Some(ex.id),
            was_corrected: false,
            started_at: ex.created_at,
            finished_at: ex.answered_at,
            elapsed_ms: 0,
            attachments: Vec::new(),
            blocked_actions: Vec::new(),
            one_off: false,
            live: LiveState::default(),
            blocked_on: None,
            pending_ask: None,
            steps: Vec::new(),
            files_touched: Vec::new(),
        });
    }
    Ok(out)
}

pub fn client_display_name(client: &str) -> &'static str {
    match adapter_for(client) {
        Some(a) => a.name(),
        None if client.eq_ignore_ascii_case("fuli-concierge") => "FULI 大管家",
        None => "AI 客户端",
    }
}

/// "这条用 Codex" / "这次用 Kiro": only this message goes there; the thread keeps its client.
pub fn detect_one_off(prompt: &str) -> Option<String> {
    const ONE_OFF: &[&str] = &[
        "这条用",
        "这条让",
        "这条交给",
        "这次用",
        "这次让",
        "这次交给",
        "这一条用",
        "只这条用",
        "就这条用",
        "this one with",
        "just this once with",
    ];
    let lower = prompt.to_lowercase();
    ONE_OFF.iter().find_map(|lead| {
        let at = lower.find(lead)?;
        let rest = &lower[at + lead.len()..];
        // The client named right after the lead-in, as `detect_client_mention` reads it.
        detect_client_mention(&format!("用 {}", rest.trim_start())).filter(|_| {
            rest.trim_start()
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
        })
    })
}

pub fn short_session_id(session_id: &str) -> String {
    let trimmed = session_id.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed == "default" {
        return "新会话".to_string();
    }
    if trimmed.chars().count() <= 12 {
        trimmed.to_string()
    } else {
        format!("{}…", trimmed.chars().take(10).collect::<String>())
    }
}

fn short_dir_name(raw: &str) -> String {
    let clean = raw.trim().trim_end_matches(['/', '\\']);
    let without_git = clean.strip_suffix(".git").unwrap_or(clean);
    Path::new(without_git)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(without_git)
        .to_string()
}

fn looks_like_global_overview(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    let triggers = [
        "所有项目",
        "全部项目",
        "全局进度",
        "最近都在干",
        "最近在干嘛",
        "各个项目",
        "所有 bot",
        "所有bot",
        "所有会话",
        "all projects",
        "all bots",
        "overview",
        "status of all",
    ];
    triggers.iter().any(|t| lower.contains(t))
}

fn looks_like_explicit_execution(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    let verbs = [
        "改一下",
        "修改",
        "实现",
        "加上",
        "补个",
        "修一下",
        "修复",
        "重构",
        "运行",
        "测试",
        "提交",
        "继续",
        "切到",
        "切换",
        "implement",
        "fix ",
        "add ",
        "run ",
        "switch to",
        "continue",
    ];
    verbs.iter().any(|v| lower.contains(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{
        BindingRole, ConstraintClass, DecisionRecord, PreferenceAspect, RuleApplicability,
        RuleAuthority, RuleScope, RuleStatus,
    };
    use fuli_store::{CheckpointInput, UpsertRuleInput};

    #[test]
    fn concierge_auto_routes_by_project_switches_client_with_handoff_and_learns_corrections() {
        let store = FuliStore::open_in_memory().unwrap();
        let bot_fuli = store
            .create_agent("FULI", "Rust 桌面内核", "zh-CN", "")
            .unwrap();
        let bot_shop = store
            .create_agent("shop-web", "电商前端", "zh-CN", "")
            .unwrap();

        store
            .bind_agent(
                &bot_fuli.id,
                BindingKind::DirPath,
                "t:/workspace/fuli",
                BindingRole::Own,
                "next",
            )
            .unwrap();
        store
            .upsert_rule_or_pref(UpsertRuleInput {
                id: None,
                scope_kind: RuleScope::Agent,
                scope_id: bot_fuli.id.clone(),
                constraint_class: ConstraintClass::HardRule,
                aspect: PreferenceAspect::HardRule,
                pref_key: "mem.limit".into(),
                authority: RuleAuthority::HumanExplicit,
                status: RuleStatus::Active,
                content: "fuli-context 常驻内存必须 < 25 MiB".into(),
                rationale: "硬红线".into(),
                applicability: RuleApplicability::default(),
            })
            .unwrap();
        store
            .checkpoint_workstream(CheckpointInput {
                workstream_id: None,
                agent_id: bot_fuli.id.clone(),
                title: Some("圆桌三级路由".into()),
                status: None,
                worktree_path: Some("t:/workspace/fuli".into()),
                branch_name: Some("next".into()),
                goal: "完成大管家与三级路由".into(),
                current_state: "Tier 0 与 Hook 捎带已完成".into(),
                decisions: vec![DecisionRecord {
                    decision: "锁外唤醒外部 CLI".into(),
                    reason: "避免 IPC 死锁".into(),
                }],
                next_steps: vec!["联调大管家面板".into()],
                reused_refs: vec![],
                source_client: "claude-code".into(),
                source_session_id: "sess-cc-99".into(),
            })
            .unwrap();
        store
            .upsert_session(
                "claude-code",
                "sess-cc-99",
                Some(&bot_fuli.id),
                None,
                "t:/workspace/fuli",
                Some("圆桌三级路由调试"),
            )
            .unwrap();

        // 1. Auto-route by project name -> picks FULI + latest claude-code session `sess-cc-99` + cwd!
        let p1 = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "帮我继续把 FULI 的圆桌测试补完".into(),
                override_agent_id: None,
                override_client: None,
                override_session_id: None,
                override_mode: None,
                allow_write: false,
                model: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p1.selected_agent_id.as_deref(), Some(bot_fuli.id.as_str()));
        assert_eq!(p1.target_client, "claude-code");
        assert_eq!(p1.target_session_id, "sess-cc-99");
        assert_eq!(p1.working_dir.as_deref(), Some("t:/workspace/fuli"));
        assert_eq!(p1.mode, ConciergeDispatchMode::ResumeLatestSession);
        assert!(p1.switched_from_client.is_none());

        // 2. Switch client to Codex on the SAME Bot -> builds Handoff Brief + prepares fresh Codex launch!
        let p2 = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "切到 Codex 继续做 FULI 的圆桌联调".into(),
                override_agent_id: None,
                override_client: None,
                override_session_id: None,
                override_mode: None,
                allow_write: true,
                model: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p2.selected_agent_id.as_deref(), Some(bot_fuli.id.as_str()));
        assert_eq!(p2.target_client, "codex");
        assert_eq!(p2.switched_from_client.as_deref(), Some("claude-code"));
        assert_eq!(p2.mode, ConciergeDispatchMode::SwitchClientHandoff);
        assert!(p2.allow_write);
        let brief = p2.handoff_brief_preview.as_deref().unwrap();
        assert!(brief.contains("Tier 0 与 Hook 捎带已完成"));
        assert!(brief.contains("< 25 MiB"));

        // 3. Global overview query -> 0-token multi-bot overview + persists across restarts!
        let p3 = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "看看所有项目最近都在干嘛".into(),
                override_agent_id: None,
                override_client: None,
                override_session_id: None,
                override_mode: None,
                allow_write: false,
                model: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(p3.is_global_overview);
        assert_eq!(p3.mode, ConciergeDispatchMode::MemoryAnswer);
        let _ = prepare_concierge_dispatch(&store, None, &p3).unwrap();
        let hydrated = hydrate_persisted_concierge_tasks(&store, &[], 10).unwrap();
        assert_eq!(hydrated.len(), 1);
        assert!(
            hydrated[0]
                .result_preview
                .as_deref()
                .unwrap()
                .contains("FULI")
        );

        // 4. User corrects a route -> future query for those terms routes to corrected Bot!
        let added =
            record_concierge_route_correction(&store, "把结账页面的优惠券弹窗修一下", &bot_shop.id)
                .unwrap();
        assert!(added > 0);
        let p4 = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "结账页面的优惠券样式再调一下".into(),
                override_agent_id: None,
                override_client: None,
                override_session_id: None,
                override_mode: None,
                allow_write: false,
                model: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p4.selected_agent_id.as_deref(), Some(bot_shop.id.as_str()));
    }

    fn ask(store: &FuliStore, prompt: &str) -> ConciergeRoutePreview {
        preview_concierge_route(
            store,
            None,
            &ConciergePreviewRequest {
                prompt: prompt.into(),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn add_fact(store: &FuliStore, agent_id: &str, title: &str, body: &str) {
        let kb = store.primary_kb_for_agent(agent_id).unwrap().unwrap();
        store
            .upsert_kb_item(fuli_store::UpsertKbItemInput {
                id: None,
                kb_id: kb.id,
                stable_key: None,
                item_type: fuli_domain::KbItemType::Fact,
                status: fuli_domain::KbItemStatus::Confirmed,
                lang: "zh-CN".into(),
                translation_of_id: None,
                title: title.into(),
                body: body.into(),
                context_summary: String::new(),
                aliases: vec![],
                evidence: serde_json::json!({}),
                change_reason: "test".into(),
                changed_by: "test".into(),
            })
            .unwrap();
    }

    /// Jevons 11-29: "FULI 在做什么现在" went to the most recently active other project
    /// because the project is called "复利 (Fuli)", not literally "FULI".
    #[test]
    fn part_of_the_project_name_routes_to_it_over_the_most_recent_project() {
        let store = FuliStore::open_in_memory().unwrap();
        let fuli = store
            .create_agent("复利 (Fuli)", "个人知识库", "zh-CN", "")
            .unwrap();
        let shop = store
            .create_agent("shop-web", "电商前端", "zh-CN", "")
            .unwrap();
        store
            .upsert_session(
                "codex",
                "s-fuli",
                Some(&fuli.id),
                None,
                "t:/a/fuli",
                Some("x"),
            )
            .unwrap();
        store
            .upsert_session(
                "claude-code",
                "s-shop",
                Some(&shop.id),
                None,
                "t:/a/shop",
                Some("y"),
            )
            .unwrap();
        // shop-web is the freshest project, so recency alone would pick it.
        assert_eq!(
            build_bot_session_ledgers(&store).unwrap()[0].agent_id,
            shop.id
        );

        let p = ask(&store, "FULI 在做什么现在");
        assert_eq!(p.selected_agent_id.as_deref(), Some(fuli.id.as_str()));
        assert!(!p.needs_choice);
        assert!(p.reason.contains("Fuli"), "{}", p.reason);
        // The project's own latest client, not a hard-coded default.
        assert_eq!(p.target_client, "codex");
        assert_eq!(p.client_reason, "这个项目上次在 Codex 里做的");
        // The Chinese name and the repo folder work too.
        assert_eq!(
            ask(&store, "复利最近的进展").selected_agent_id,
            Some(fuli.id.clone())
        );
        assert_eq!(
            ask(&store, "看下 shop 目录").selected_agent_id,
            Some(shop.id.clone())
        );
    }

    #[test]
    fn hash_or_at_names_a_project_outright() {
        let store = FuliStore::open_in_memory().unwrap();
        let fuli = store.create_agent("复利 (Fuli)", "", "zh-CN", "").unwrap();
        let shop = store.create_agent("shop-web", "", "zh-CN", "").unwrap();
        let p = ask(&store, "#shop 首页白屏了");
        assert_eq!(p.selected_agent_id.as_deref(), Some(shop.id.as_str()));
        assert!(p.reason.contains("点名"), "{}", p.reason);
        // Runs straight on into Chinese text.
        let p = ask(&store, "@复利看看构建");
        assert_eq!(p.selected_agent_id.as_deref(), Some(fuli.id.as_str()));
        assert_eq!(p.confidence, 98);
    }

    #[test]
    fn what_a_project_knows_routes_messages_that_name_no_project() {
        let store = FuliStore::open_in_memory().unwrap();
        let shop = store.create_agent("shop-web", "", "zh-CN", "").unwrap();
        let _fuli = store.create_agent("复利 (Fuli)", "", "zh-CN", "").unwrap();
        add_fact(
            &store,
            &shop.id,
            "结账页优惠券弹窗",
            "优惠券弹窗在结账页底部弹出",
        );
        let p = ask(&store, "优惠券弹窗又挡住结账按钮了");
        assert_eq!(p.selected_agent_id.as_deref(), Some(shop.id.as_str()));
        assert!(p.reason.contains("优惠券弹窗"), "{}", p.reason);
        assert!(!p.needs_choice);
    }

    #[test]
    fn close_call_or_no_clue_asks_instead_of_guessing() {
        let store = FuliStore::open_in_memory().unwrap();
        let a = store.create_agent("alpha-site", "", "zh-CN", "").unwrap();
        let b = store.create_agent("beta-site", "", "zh-CN", "").unwrap();
        let _c = store.create_agent("gamma-site", "", "zh-CN", "").unwrap();
        add_fact(&store, &a.id, "登录页报错", "登录页提交后报错 500");
        add_fact(&store, &b.id, "登录页报错", "登录页提交后报错 502");
        let p = ask(&store, "登录页又报错了");
        assert!(p.needs_choice, "two projects know about it equally");
        assert!(p.candidate_bots.len() <= 3);
        let ids: Vec<_> = p
            .candidate_bots
            .iter()
            .map(|c| c.agent_id.as_str())
            .collect();
        assert!(ids.contains(&a.id.as_str()) && ids.contains(&b.id.as_str()));

        let p = ask(&store, "帮我看看天气");
        assert!(p.needs_choice, "nothing points at any project");

        // Picking one teaches it: the same kind of message goes there next time.
        record_concierge_route_correction(&store, "登录页又报错了", &b.id).unwrap();
        let p = ask(&store, "登录页又报错了");
        assert_eq!(p.selected_agent_id.as_deref(), Some(b.id.as_str()));
        assert!(!p.needs_choice);
    }

    #[test]
    fn client_comes_from_the_message_then_the_project_then_the_default() {
        let req = |c: Option<&str>, d: Option<&str>| ConciergePreviewRequest {
            override_client: c.map(Into::into),
            default_client: d.map(Into::into),
            ..Default::default()
        };
        let latest = BotSessionDigest {
            client_id: "claude-code".into(),
            session_id: "s".into(),
            cwd: String::new(),
            summary: String::new(),
            last_seen_at: now_rfc3339(),
            supports_native_resume: true,
        };
        let none = |_: &str| false;
        let only_codex = |c: &str| c == "codex";

        let (c, why) = choose_client(
            &req(None, None),
            "用 Codex 把测试补上",
            None,
            Some(&latest),
            none,
        );
        assert_eq!((c.as_str(), why.as_str()), ("codex", "你说了用 Codex"));
        // A bare mention is not a request to run there.
        let (c, _) = choose_client(
            &req(None, None),
            "Cursor 的光标样式不对",
            None,
            Some(&latest),
            none,
        );
        assert_eq!(c, "claude-code");
        let (c, _) = choose_client(
            &req(Some("opencode"), None),
            "用 codex",
            None,
            Some(&latest),
            none,
        );
        assert_eq!(c, "opencode", "a pick in the dropdown wins");
        let (c, why) = choose_client(&req(None, Some("codex")), "修一下", None, None, none);
        assert_eq!((c.as_str(), why.as_str()), ("codex", "默认用 Codex"));
        let (c, why) = choose_client(&req(None, None), "修一下", None, None, only_codex);
        assert_eq!((c.as_str(), why.as_str()), ("codex", "电脑上装了 Codex"));
        assert_eq!(
            detect_client_mention("切到 claude code 继续"),
            Some("claude-code".into())
        );
        assert_eq!(
            detect_client_mention("use cursor for this"),
            Some("cursor".into())
        );
        assert_eq!(detect_client_mention("codex 的输出格式"), None);
    }

    #[test]
    fn router_decides_resume_or_new_and_the_person_can_override() {
        let now = chrono::Utc::now();
        let sess = |hours_ago: i64, summary: &str| BotSessionDigest {
            client_id: "claude-code".into(),
            session_id: "s1".into(),
            cwd: String::new(),
            summary: summary.into(),
            last_seen_at: (now - chrono::Duration::hours(hours_ago)).to_rfc3339(),
            supports_native_resume: true,
        };
        let decide = |prompt: &str, s: Option<&BotSessionDigest>, ws: Option<&str>, c| {
            decide_session(prompt, "claude-code", s, ws, c, now)
        };

        let recent = sess(1, "修登录页");
        let d = decide("顺便把按钮颜色也改了", Some(&recent), None, None);
        assert!(
            d.resume && d.reason.contains("1 小时前刚聊过"),
            "{}",
            d.reason
        );

        let old_same = sess(72, "圆桌三级路由调试");
        let d = decide("圆桌路由还有个问题", Some(&old_same), None, None);
        assert!(d.resume && d.reason.contains("这件事"), "{}", d.reason);
        let d = decide("写一份发布说明", Some(&old_same), Some("发布流程"), None);
        assert!(d.resume, "same topic as the workstream: {}", d.reason);
        let d = decide("帮我设计个新图标", Some(&old_same), None, None);
        assert!(!d.resume && d.reason.contains("新事"), "{}", d.reason);

        let stale = sess(24 * 20, "圆桌三级路由调试");
        let d = decide("圆桌路由还有个问题", Some(&stale), None, None);
        assert!(!d.resume && d.reason.contains("20 天前"), "{}", d.reason);
        let d = decide("继续上次的", Some(&stale), None, None);
        assert!(d.resume, "the person said continue");
        let d = decide("新开一个对话做这个", Some(&recent), None, None);
        assert!(!d.resume);

        let d = decide(
            "顺便改个颜色",
            Some(&recent),
            None,
            Some(SessionChoice::New),
        );
        assert!(!d.resume && d.chosen_by_user);
        let d = decide(
            "帮我设计个新图标",
            Some(&stale),
            None,
            Some(SessionChoice::Resume),
        );
        assert!(d.resume && d.chosen_by_user);
        let d = decide("随便", None, None, None);
        assert!(!d.resume && d.reason.contains("还没聊过"));
    }

    #[test]
    fn preview_uses_the_session_decision_and_reply_copy_is_plain() {
        let store = FuliStore::open_in_memory().unwrap();
        let fuli = store.create_agent("复利 (Fuli)", "", "zh-CN", "").unwrap();
        store
            .upsert_session(
                "claude-code",
                "s-9",
                Some(&fuli.id),
                None,
                "t:/a/fuli",
                Some("x"),
            )
            .unwrap();
        let mut p = ask(&store, "复利 再跑一遍测试");
        assert_eq!(p.target_session_id, "s-9", "talked a moment ago: resume");
        assert!(p.session_decision.resume);
        p.client_cli_available = true;
        p.mode = ConciergeDispatchMode::ResumeLatestSession;
        assert_eq!(
            dispatch_start_words(&p),
            "已交给 复利 (Fuli)，在 Claude Code 里接着上次的对话做"
        );

        let p2 = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "复利 再跑一遍测试".into(),
                session_choice: Some(SessionChoice::New),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p2.target_session_id, "*");
        assert!(p2.session_decision.chosen_by_user);

        p.client_cli_available = false;
        let words = dispatch_start_words(&p);
        assert!(
            words.contains("电脑上没找到 Claude Code") && words.contains("下次"),
            "{words}"
        );
        for w in [
            dispatch_start_words(&p),
            run_failed_words("codex", Some("exit_1:boom")),
            run_failed_words("codex", Some("wake_timeout")),
            queued_words("复利", "opencode", true, false),
        ] {
            for jargon in ["收件箱", "Prompt", "会话 *", "入队", "Token", "捎带"] {
                assert!(!w.contains(jargon), "{w}");
            }
        }
    }

    /// The message starts running at once: a fake `claude` on PATH is launched headless in the
    /// project folder, its progress streams back, and its answer and new session are kept.
    #[cfg(unix)]
    #[test]
    fn dispatch_runs_the_client_cli_right_away_and_streams_progress() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fuli-fake-cli-{}", std::process::id()));
        let bin = dir.join("bin");
        let project = dir.join("project");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let write_script = |name: &str, body: &str| {
            let p = bin.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write_script(
            "claude",
            r#"case "$*" in *include-partial-messages*) ;; *) echo "no stream" >&2; exit 3;; esac
pwd > "$(dirname "$0")/cwd.txt"
read prompt
echo "$prompt" > "$(dirname "$0")/prompt.txt"
echo '{"type":"system","subtype":"init","session_id":"fake-s1"}'
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/p/main.rs"}}]},"session_id":"fake-s1"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"看完了"}},"parent_tool_use_id":null,"session_id":"fake-s1"}'
echo '{"type":"result","result":"看完了，一切正常","session_id":"fake-s1"}'
read eof"#,
        );
        write_script("codex", "echo 'boom' >&2\nexit 1");
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bin.clone()];
        paths.extend(std::env::split_paths(&old_path));
        // SAFETY: only prepends a directory; other tests still find their binaries.
        unsafe { std::env::set_var("PATH", std::env::join_paths(paths).unwrap()) };

        let store = FuliStore::open_in_memory().unwrap();
        let fuli = store.create_agent("复利 (Fuli)", "", "zh-CN", "").unwrap();
        store
            .bind_agent(
                &fuli.id,
                BindingKind::DirPath,
                project.to_str().unwrap(),
                BindingRole::Own,
                "main",
            )
            .unwrap();

        let run = |client: &str| {
            let preview = preview_concierge_route(
                &store,
                None,
                &ConciergePreviewRequest {
                    prompt: "复利 检查一下构建".into(),
                    override_client: Some(client.into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(preview.client_cli_available, "fake {client} is on PATH");
            let ConciergeDispatchPrep::Live(live) =
                prepare_concierge_dispatch(&store, None, &preview).unwrap()
            else {
                panic!("expected the CLI to start now, not wait in the inbox");
            };
            assert!(!live.launch_req.allow_write, "read-only by default");
            let launch = adapter_for(client).unwrap().launch(&live.launch_req);
            let (_tx, rx) = std::sync::mpsc::channel();
            let mut steps = Vec::new();
            let tracker = crate::providers::run::run_live(
                launch,
                live.launch_req.cwd.as_deref(),
                std::time::Duration::from_secs(20),
                &rx,
                |ev, _| {
                    if let crate::providers::LiveEvent::Step(s) = ev {
                        steps.push(s.clone());
                    }
                },
            );
            let exec = live_execution(&tracker);
            let outcome = crate::finalize_native_wake_as(&store, live.pending, exec, true).unwrap();
            (steps, outcome)
        };

        let (live, outcome) = run("claude-code");
        assert_eq!(live, vec!["正在看 main.rs".to_string()]);
        let sent = std::fs::read_to_string(bin.join("prompt.txt")).unwrap();
        assert!(
            sent.contains(r#""type":"user""#) && sent.contains("检查一下构建"),
            "{sent}"
        );
        assert_eq!(outcome.exchange.answer.as_deref(), Some("看完了，一切正常"));
        assert_eq!(outcome.exchange.wake_status, WakeStatus::WokenReplied);
        assert_eq!(outcome.captured_session_id.as_deref(), Some("fake-s1"));
        let ran_in = std::fs::read_to_string(bin.join("cwd.txt")).unwrap();
        assert!(ran_in.trim().ends_with("project"), "ran in {ran_in}");
        assert!(
            store
                .get_session("claude-code", "fake-s1")
                .unwrap()
                .is_some()
        );

        let (_, failed) = run("codex");
        assert_eq!(
            failed.exchange.wake_status,
            WakeStatus::Failed,
            "not left in the inbox"
        );
        let words = run_failed_words("codex", failed.fallback_reason.as_deref());
        assert!(words.contains("出错") && words.contains("boom"), "{words}");

        unsafe { std::env::set_var("PATH", old_path) };
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn thread_store() -> (FuliStore, String) {
        let store = FuliStore::open_in_memory().unwrap();
        let bot = store
            .create_agent("FULI", "Rust 桌面内核", "zh-CN", "")
            .unwrap();
        store
            .bind_agent(
                &bot.id,
                BindingKind::DirPath,
                "t:/workspace/fuli",
                BindingRole::Own,
                "next",
            )
            .unwrap();
        store
            .upsert_session(
                "claude-code",
                "sess-cc-1",
                Some(&bot.id),
                None,
                "t:/workspace/fuli",
                Some("登录"),
            )
            .unwrap();
        (store, bot.id)
    }

    fn turn_in(
        store: &FuliStore,
        id: &str,
        req: ConciergePreviewRequest,
        session: &str,
        answer: &str,
        files: &[&str],
    ) -> (ConciergeRoutePreview, ConciergeTask) {
        let p = preview_concierge_route(store, None, &req).unwrap();
        let mut t = new_concierge_task(id.into(), &p, false);
        t.target_session_id = session.into();
        t.result_preview = Some(answer.into());
        t.files_touched = files.iter().map(|f| f.to_string()).collect();
        t.status = ConciergeTaskStatus::Completed;
        (p, t)
    }

    #[test]
    fn switching_client_mid_thread_continues_the_same_conversation_with_a_compact_handoff() {
        let (store, bot) = thread_store();
        let base = |prompt: &str| ConciergePreviewRequest {
            prompt: prompt.into(),
            override_agent_id: Some(bot.clone()),
            allow_write: true,
            ..Default::default()
        };

        // Turn 1 in Claude Code starts the thread.
        let (p1, t1) = turn_in(
            &store,
            "t1",
            base("修一下登录 bug"),
            "sess-cc-1",
            "改了 auth.rs，测试都过了\nRAW-LOG: 1024 lines of output",
            &["src/auth.rs"],
        );
        assert_eq!(p1.target_client, "claude-code");
        assert_eq!(t1.thread_id, "t1", "the first turn names the thread");
        let mut tasks = vec![t1];

        // Switch the thread to Codex: same conversation, new client, compact handoff.
        let ctx = thread_context(&tasks, "t1").unwrap();
        assert_eq!(ctx.client.as_deref(), Some("claude-code"));
        assert_eq!(
            ctx.sessions.get("claude-code").map(String::as_str),
            Some("sess-cc-1")
        );
        let mut req = base("再补个单测");
        req.override_client = Some("codex".into());
        req.thread = Some(ctx);
        let (p2, mut t2) = turn_in(
            &store,
            "t2",
            req,
            "th-codex-1",
            "补好了",
            &["tests/auth.rs"],
        );
        assert_eq!(p2.target_client, "codex");
        assert_eq!(p2.switched_from_client.as_deref(), Some("claude-code"));
        assert_eq!(p2.mode, ConciergeDispatchMode::SwitchClientHandoff);
        assert_eq!(
            p2.target_session_id, "*",
            "Codex has not seen this thread yet"
        );
        assert_eq!(t2.thread_id, "t1", "still the same thread");
        let brief = p2.handoff_brief_preview.as_deref().unwrap();
        assert!(brief.contains("从 Claude Code 切换至 Codex"), "{brief}");
        assert!(
            brief.contains("修一下登录 bug") && brief.contains("改了 auth.rs"),
            "{brief}"
        );
        assert!(
            brief.contains("src/auth.rs"),
            "files touched are listed: {brief}"
        );
        assert!(
            !brief.contains("RAW-LOG"),
            "no raw transcript dump: {brief}"
        );
        assert_eq!(
            dispatch_start_words(&p2),
            "从 Claude Code 换到 Codex 接着做（进度和规矩一起带过去了）"
        );

        // The next turn in the thread goes to Codex and resumes its conversation.
        t2.target_session_id = "th-codex-1".into();
        tasks.insert(0, t2);
        let ctx = thread_context(&tasks, "t1").unwrap();
        assert_eq!(ctx.client.as_deref(), Some("codex"));
        let mut req = base("再看看边界情况");
        req.thread = Some(ctx);
        let p3 = preview_concierge_route(&store, None, &req).unwrap();
        assert_eq!(p3.target_client, "codex");
        assert_eq!(p3.target_session_id, "th-codex-1");
        assert!(p3.switched_from_client.is_none());
        assert_eq!(p3.mode, ConciergeDispatchMode::ResumeLatestSession);

        // "这条用 Claude Code": only this turn; it resumes the thread's Claude conversation.
        let mut req = base("这条用 Claude Code 看下日志");
        req.thread = thread_context(&tasks, "t1");
        let (p4, t4) = turn_in(&store, "t4", req, "sess-cc-1", "日志没问题", &[]);
        assert_eq!(p4.target_client, "claude-code");
        assert!(p4.one_off && t4.one_off);
        assert_eq!(p4.target_session_id, "sess-cc-1");
        assert_eq!(p4.switched_from_client.as_deref(), Some("codex"));
        tasks.insert(0, t4);
        let ctx = thread_context(&tasks, "t1").unwrap();
        assert_eq!(
            ctx.client.as_deref(),
            Some("codex"),
            "the thread stays with Codex"
        );
        assert_eq!(ctx.last_client.as_deref(), Some("claude-code"));
        assert_eq!(ctx.turns.len(), 3);
        assert_eq!(ctx.files, ["tests/auth.rs", "src/auth.rs"]);
    }

    #[test]
    fn a_switched_turn_runs_live_with_the_brief_in_front_of_the_request() {
        let (store, bot) = thread_store();
        let mut req = ConciergePreviewRequest {
            prompt: "接着做".into(),
            override_agent_id: Some(bot),
            override_client: Some("kiro".into()),
            ..Default::default()
        };
        req.thread = Some(ThreadContext {
            thread_id: "t1".into(),
            client: Some("claude-code".into()),
            last_client: Some("claude-code".into()),
            ..Default::default()
        });
        let mut p = preview_concierge_route(&store, None, &req).unwrap();
        p.client_cli_available = true;
        let ConciergeDispatchPrep::Live(live) =
            prepare_concierge_dispatch(&store, None, &p).unwrap()
        else {
            panic!("an installed client runs live");
        };
        assert!(
            live.launch_req
                .prompt
                .starts_with("[FULI 跨客户端接力简报]")
        );
        assert!(live.launch_req.prompt.ends_with("[用户新指令]\n接着做"));
        assert_eq!(live.launch_req.cwd.as_deref(), Some("t:/workspace/fuli"));
        assert!(!live.launch_req.allow_write);
        assert_eq!(live.pending.wake_cmd.display_cli, "kiro-cli acp");
        // Not installed: left for later in the inbox, never run.
        p.client_cli_available = false;
        assert!(matches!(
            prepare_concierge_dispatch(&store, None, &p).unwrap(),
            ConciergeDispatchPrep::Roundtable(_)
        ));
    }

    #[test]
    fn one_off_needs_a_client_name_right_after_the_lead_in() {
        assert_eq!(
            detect_one_off("这条用 Codex 跑一下").as_deref(),
            Some("codex")
        );
        assert_eq!(detect_one_off("这次让kiro看看").as_deref(), Some("kiro"));
        assert_eq!(detect_one_off("这条用的是什么库"), None);
        assert_eq!(
            detect_one_off("用 Codex 跑一下"),
            None,
            "a plain mention switches the thread"
        );
    }

    #[test]
    fn preview_lists_every_client_and_routes_new_ones_by_registry() {
        let (store, bot) = thread_store();
        let p = preview_concierge_route(
            &store,
            None,
            &ConciergePreviewRequest {
                prompt: "用 pi 看看".into(),
                override_agent_id: Some(bot),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p.target_client, "pi");
        let ids: Vec<_> = p.client_options.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["claude-code", "codex", "opencode", "cursor", "kiro", "pi"]
        );
        assert_eq!(client_display_name("kiro-cli"), "Kiro");
        assert_eq!(client_display_name("fuli-concierge"), "FULI 大管家");
    }

    #[test]
    fn attachments_are_staged_under_fulis_data_folder() {
        let root = std::env::temp_dir().join(format!("fuli-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let outside = root.join("desktop");
        std::fs::create_dir_all(&outside).unwrap();
        let src = outside.join("shot.png");
        std::fs::write(&src, b"png").unwrap();
        let data = root.join("data");
        let staged = stage_attachments(
            &data,
            "task-1",
            &[src.display().to_string(), "/nope/x.md".into()],
        );
        assert_eq!(
            staged[0],
            data.join("attachments/task-1/shot.png")
                .display()
                .to_string()
        );
        assert_eq!(std::fs::read(&staged[0]).unwrap(), b"png");
        assert_eq!(
            staged[1], "/nope/x.md",
            "missing files are passed through untouched"
        );
        // Already staged files are not copied again.
        let again = stage_attachments(&data, "task-2", &staged[..1]);
        assert_eq!(again[0], staged[0]);
    }

    #[test]
    fn concierge_chat_is_rebuilt_from_stored_exchanges_after_restart() {
        let store = FuliStore::open_in_memory().unwrap();
        let bot = store.create_agent("活动承接", "", "zh-CN", "").unwrap();
        store
            .insert_roundtable_exchange(
                None,
                "fuli-concierge",
                "concierge",
                "fuli-concierge",
                "overview",
                "看看所有项目",
                Some("三个项目都在推进"),
                WakeStatus::WokenReplied,
            )
            .unwrap();
        store
            .insert_roundtable_exchange(
                Some(&bot.id),
                "fuli-concierge",
                "concierge",
                "codex",
                "*",
                "接力简报……\n\n[用户新指令]\n检查 locale 规则",
                None,
                WakeStatus::QueuedInbox,
            )
            .unwrap();
        // Someone else's question is not part of the concierge chat.
        store
            .insert_roundtable_exchange(
                None,
                "codex",
                "s1",
                "claude-code",
                "s2",
                "别的",
                None,
                WakeStatus::QueuedInbox,
            )
            .unwrap();

        let tasks = restore_concierge_tasks(&store, 30).unwrap();
        assert_eq!(tasks.len(), 2);
        let inbox = tasks.iter().find(|t| t.target_client == "codex").unwrap();
        assert_eq!(
            inbox.prompt, "检查 locale 规则",
            "hand-off brief is not shown"
        );
        assert_eq!(inbox.agent_name, "活动承接");
        assert_eq!(inbox.status, ConciergeTaskStatus::NeedsAttention);
        let overview = tasks
            .iter()
            .find(|t| t.target_client == "fuli-concierge")
            .unwrap();
        assert_eq!(overview.status, ConciergeTaskStatus::Completed);
        assert_eq!(overview.result_preview.as_deref(), Some("三个项目都在推进"));
    }
}
