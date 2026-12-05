//! Where a memory came from and how memories relate. One edge table, no graph database.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    /// What an evidence row or an edge end points at.
    pub enum TargetKind {
        Knowledge => "knowledge",
        Habit => "habit",
        Workflow => "workflow",
        BotMemory => "bot_memory",
        WorkItem => "work_item",
        Episode => "episode",
        Proposal => "proposal",
    }
}

/// A pointer from a memory to the exact sentence it rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub id: String,
    pub target_kind: TargetKind,
    pub target_id: String,
    pub episode_id: String,
    /// Copied word for word from the episode; checked before it is stored.
    pub quote: String,
    pub created_at: String,
}

/// A quote offered as evidence before it has been checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteRef {
    pub episode_id: String,
    pub text: String,
}

text_enum! {
    pub enum EdgeKind {
        /// `src` was worked out from `dst`. Forgetting `dst` puts `src` up for review.
        DerivedFrom => "derived_from",
        /// `src` replaces `dst`.
        Supersedes => "supersedes",
        /// `src` and `dst` disagree. Both are kept and both are shown.
        ConflictsWith => "conflicts_with",
        /// A loose, human-readable link.
        LinkedTo => "linked_to",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEdge {
    pub id: String,
    pub src_kind: TargetKind,
    pub src_id: String,
    pub dst_kind: TargetKind,
    pub dst_id: String,
    pub kind: EdgeKind,
    pub note: String,
    pub created_at: String,
}
