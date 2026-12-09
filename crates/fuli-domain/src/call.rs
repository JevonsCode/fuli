//! The call log: one row every time anything uses FULI, linked to the call that caused it,
//! so the person can see the whole chain. Also one row per tidying run.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    /// What reached FULI.
    pub enum CallSource {
        Hook => "hook",
        Mcp => "mcp",
        Tidy => "tidy",
        Wake => "wake",
        Ui => "ui",
        Cli => "cli",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    /// The call that caused this one. `None` for the start of a chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Shared by every call in one chain.
    pub trace_id: String,
    pub source: CallSource,
    /// Tool name or hook event (`fuli_recall`, `prompt_submit`…).
    pub tool: String,
    /// One plain line: what happened.
    pub title: String,
    pub detail: String,
    pub client_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub ok: bool,
    pub duration_us: i64,
    pub tokens_est: i64,
    pub created_at: String,
}

/// Filter for reading the call log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CallSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Only calls created before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Only calls older than the call with this id (for paging backwards). Unlike a time,
    /// it skips nothing when several calls share a second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

text_enum! {
    /// Where the model for a tidying run came from.
    pub enum ModelSourceKind {
        /// An endpoint the person entered (OpenAI- or Anthropic-compatible, local ones included).
        ApiKey => "api_key",
        /// One headless run of a client the person installed.
        Client => "client",
        /// Nothing available; candidates only pile up.
        None => "none",
    }
}

text_enum! {
    pub enum TidyStatus {
        Running => "running",
        Done => "done",
        /// Nothing new to look at, or no model to ask.
        Skipped => "skipped",
        Failed => "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TidyRun {
    pub id: String,
    pub source_kind: ModelSourceKind,
    /// Client id or endpoint host; never a key.
    pub source_name: String,
    pub model: String,
    pub episodes_seen: i64,
    pub proposals_made: i64,
    pub auto_applied: i64,
    pub rejected_by_checks: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub status: TidyStatus,
    pub note: String,
    pub started_at: String,
    pub ended_at: String,
}
