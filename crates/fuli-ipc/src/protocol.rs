//! What travels over the pipe. Small on purpose: a hook event, a tool call, and a few
//! lifecycle messages. The window uses the same tool calls a bot uses.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Environment variables that carry a call chain into a child process, so a session FULI
/// starts (a wake-up, a tidying run) shows up under the call that started it.
pub const TRACE_ID_ENV: &str = "FULI_TRACE_ID";
pub const PARENT_CALL_ENV: &str = "FULI_PARENT_CALL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiLifecycleState {
    Stopped,
    Running,
    GraceClosing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

/// The daemon's idle budget, judged on private memory (macOS phys_footprint / Windows
/// private bytes); working set also counts shared system pages.
pub const RESIDENT_BUDGET_MIB: f64 = 25.0;

impl MemorySnapshot {
    pub fn working_set_mib(&self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn private_mib(&self) -> f64 {
        self.private_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn within_resident_budget(&self) -> bool {
        self.private_mib() < RESIDENT_BUDGET_MIB
    }
}

/// Where a call sits in a chain of calls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceCtx {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
}

impl TraceCtx {
    /// Reads the chain a parent process handed down, if any.
    pub fn from_env() -> Self {
        let read = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            trace_id: read(TRACE_ID_ENV),
            parent_call_id: read(PARENT_CALL_ENV),
        }
    }

    /// The variables to set on a child process so its calls join this chain.
    pub fn child_env(trace_id: &str, call_id: &str) -> [(&'static str, String); 2] {
        [
            (TRACE_ID_ENV, trace_id.to_string()),
            (PARENT_CALL_ENV, call_id.to_string()),
        ]
    }
}

/// Who is asking.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caller {
    /// Client id (`claude-code`, `codex`…), or `ui` / `cli`.
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The conversation id the client left in the tool server's environment. It can be an
    /// old one (the server outlives a cleared or resumed conversation), so it is believed
    /// only while that conversation is in the middle of a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_hint: Option<String>,
    #[serde(default)]
    pub cwd: String,
    /// True inside a session FULI started itself.
    #[serde(default)]
    pub fuli_internal: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    OpenUi {
        /// Page to show first (`board`, `calls`…). `None` = the default page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
    },
    NotifyUiClosing {
        grace_secs: u64,
    },
    /// One event from a client's hook. `event` is the normalised hook event as JSON.
    /// `event_id` is made by the sender and makes a replay from the spool harmless.
    Hook {
        event_id: String,
        event: Value,
        #[serde(default)]
        trace: TraceCtx,
        /// When the `fuli` command saw it (differs from arrival time after a spool replay).
        received_at: String,
    },
    /// One call of one of FULI's tools, from a bot (MCP), the window, or the command line.
    Tool {
        tool: String,
        #[serde(default)]
        arguments: Value,
        #[serde(default)]
        caller: Caller,
        #[serde(default)]
        trace: TraceCtx,
        /// `mcp`, `ui` or `cli`.
        source: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong {
        version: String,
        pid: u32,
        memory: MemorySnapshot,
        ui_pid: Option<u32>,
        ui_state: UiLifecycleState,
        uptime_secs: u64,
        #[serde(default)]
        db_path: String,
    },
    UiOpened {
        pid: u32,
        already_running: bool,
    },
    HookReply {
        elapsed_us: u64,
        /// Text to add to the prompt, already short. `None` = add nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inject: Option<String>,
        /// One line for logs.
        #[serde(default)]
        note: String,
    },
    Json {
        elapsed_us: u64,
        data: Value,
    },
    Ack,
    Error {
        code: String,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_keep_their_shape_on_the_wire() {
        let hook = IpcRequest::Hook {
            event_id: "ev-1".into(),
            event: json!({"client_id": "claude-code", "event": "prompt_submit"}),
            trace: TraceCtx::default(),
            received_at: "2026-12-05T00:00:00Z".into(),
        };
        let wire = serde_json::to_value(&hook).unwrap();
        assert_eq!(wire["type"], "hook");
        assert_eq!(wire["event_id"], "ev-1");
        assert_eq!(serde_json::from_value::<IpcRequest>(wire).unwrap(), hook);

        // A tool call written by an older sender without optional fields still reads.
        let minimal = json!({"type": "tool", "tool": "fuli_recall", "source": "mcp"});
        match serde_json::from_value::<IpcRequest>(minimal).unwrap() {
            IpcRequest::Tool {
                tool,
                arguments,
                caller,
                trace,
                source,
            } => {
                assert_eq!(tool, "fuli_recall");
                assert!(arguments.is_null());
                assert_eq!(caller, Caller::default());
                assert_eq!(trace, TraceCtx::default());
                assert_eq!(source, "mcp");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_child_process_is_handed_the_chain_it_belongs_to() {
        let env = TraceCtx::child_env("trace-1", "call-9");
        assert_eq!(env[0], (TRACE_ID_ENV, "trace-1".to_string()));
        assert_eq!(env[1], (PARENT_CALL_ENV, "call-9".to_string()));
    }

    #[test]
    fn the_resident_budget_is_judged_on_private_memory() {
        let snapshot = MemorySnapshot {
            working_set_bytes: 40 * 1024 * 1024,
            private_bytes: 12 * 1024 * 1024,
        };
        assert!(snapshot.within_resident_budget());
        assert!((snapshot.working_set_mib() - 40.0).abs() < 0.01);
    }
}
