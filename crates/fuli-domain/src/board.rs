//! The progress board: one row per piece of work, and the handoff notes that let a bot
//! pick the work up in another client.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    pub enum WorkStatus {
        Doing => "doing" | "active",
        /// Stopped until the person decides something. Sorted first on the board.
        WaitingYou => "waiting_you",
        Paused => "paused",
        Done => "done",
    }
}

impl WorkStatus {
    /// Board order: what needs the person first, finished work last.
    pub fn board_rank(self) -> u8 {
        match self {
            Self::WaitingYou => 0,
            Self::Doing => 1,
            Self::Paused => 2,
            Self::Done => 3,
        }
    }
}

/// One row on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: String,
    pub project_id: String,
    /// The bot doing it, when one has taken it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub title: String,
    pub status: WorkStatus,
    /// Where it stands now, one or two sentences.
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_steps: Vec<String>,
    /// The question for the person when `status` is `waiting_you`; empty otherwise.
    pub needs_decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_checkpoint_id: Option<String>,
    pub worktree_path: String,
    pub branch_name: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub decision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// A handoff note. Written fresh each time from what just happened, never patched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: String,
    pub work_item_id: String,
    pub seq: i64,
    pub goal: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<DecisionRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_steps: Vec<String>,
    pub client_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub created_at: String,
}

/// Filter for reading the board.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Finished rows are left out unless asked for.
    #[serde(default)]
    pub include_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}
