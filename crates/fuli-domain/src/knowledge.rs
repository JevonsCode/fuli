//! Knowledge: facts, runbooks, experience and decisions that belong to a project or to
//! everything (global). Small pieces, each pointing back to the raw words it came from.

use serde::{Deserialize, Serialize};

use crate::text_enum;

/// A piece of knowledge should fit in one recall result without crowding out others.
pub const KNOWLEDGE_BODY_SOFT_LIMIT_CHARS: usize = 2400;

text_enum! {
    pub enum KnowledgeKind {
        Fact => "fact",
        Runbook => "runbook",
        Experience => "experience",
        Decision => "decision",
    }
}

text_enum! {
    pub enum KnowledgeStatus {
        /// Proposed, not yet in effect.
        Pending => "pending" | "proposal",
        Active => "active" | "confirmed",
        /// No longer true or no longer wanted. Kept for history.
        Retired => "retired" | "deprecated",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Knowledge {
    pub id: String,
    /// `None` = applies everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub kind: KnowledgeKind,
    pub status: KnowledgeStatus,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub lang: String,
    pub revision: i64,
    /// World time: when this became true, and when it stopped (if it did).
    pub valid_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    /// Record time: when FULI learned it, and when FULI retired it (if it did).
    pub recorded_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    pub needs_review: bool,
    /// How often recall returned it. A hint for tidying, never a measure of truth.
    pub recall_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_recalled_at: Option<String>,
    /// `human`, `tidy` or `bot:<id>`.
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Knowledge {
    pub fn is_global(&self) -> bool {
        self.project_id.is_none()
    }
}

/// One past state of a piece of knowledge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeVersion {
    pub id: String,
    pub knowledge_id: String,
    pub revision: i64,
    pub status: KnowledgeStatus,
    pub title: String,
    pub body: String,
    pub change_reason: String,
    pub changed_by: String,
    pub created_at: String,
}
