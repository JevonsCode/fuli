//! Mail between bots, and the reusable ways of working a bot has settled into.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    pub enum MessageKind {
        /// A question that expects a reply.
        Ask => "ask",
        /// "I changed X" — tells other bots on the project; no reply expected.
        Notice => "notice",
    }
}

text_enum! {
    pub enum MessageStatus {
        /// Stored; the receiver has not seen it.
        Queued => "queued" | "queued_inbox",
        /// The receiver's session was shown it.
        Delivered => "delivered",
        Answered => "answered" | "woken_replied",
        /// A wake-up was tried and produced nothing; `fail_reason` says why.
        Failed => "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_bot: Option<String>,
    pub from_client: String,
    pub from_session: String,
    pub to_bot: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    pub status: MessageStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fail_reason: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

text_enum! {
    pub enum WorkflowStatus {
        Proposed => "proposed",
        Active => "active",
        /// Not used for a long time, or the person dropped it.
        Retired => "retired" | "disabled",
    }
}

/// A way of working worth repeating. Few, each with where it came from, retired by disuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub steps: Vec<String>,
    pub status: WorkflowStatus,
    pub run_count: i64,
    pub pass_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}
