//! What a bot gets back when it looks something up: small pieces within a size budget,
//! and an honest statement of whether they are enough.

use serde::{Deserialize, Serialize};

use crate::text_enum;

/// Bodies are returned until this many bytes are used; the rest come as titles only.
pub const RECALL_BUDGET_BYTES: usize = 4096;

text_enum! {
    pub enum HitKind {
        Knowledge => "knowledge",
        Habit => "habit",
        BotMemory => "bot_memory",
        Workflow => "workflow",
        Episode => "episode",
        SourceDoc => "source_doc",
    }
}

text_enum! {
    /// Whether what was found answers the question. Stated, never left to be guessed.
    pub enum EvidenceStatus {
        Sufficient => "sufficient",
        /// Something relevant, but it does not cover every part of the question.
        Partial => "partial",
        /// Nothing good enough. Say so instead of guessing.
        Insufficient => "insufficient",
        /// Found pieces that disagree. Both are returned.
        Conflicting => "conflicting",
    }
}

/// Where to look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// Empty = knowledge, habits, the bot's own memory and workflows.
    /// Raw words and outside sources are searched only when named.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<HitKind>,
}

impl RecallScope {
    pub fn wants(&self, kind: HitKind) -> bool {
        if self.kinds.is_empty() {
            return !matches!(kind, HitKind::Episode | HitKind::SourceDoc);
        }
        self.kinds.contains(&kind)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallHit {
    pub kind: HitKind,
    pub id: String,
    pub title: String,
    /// `None` = over budget; ask for this id to read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub score: f64,
    /// `None` = global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Set when the piece has stopped being true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    /// Ids of other returned pieces this one disagrees with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts_with: Vec<String>,
    /// A link or citation for outside sources.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cite: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallResult {
    pub status: EvidenceStatus,
    pub hits: Vec<RecallHit>,
    /// Matches left out entirely (beyond the result limit).
    pub omitted: usize,
    /// Bytes of body text returned.
    pub bytes: usize,
    /// One plain line when the status needs explaining.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_words_and_outside_sources_are_searched_only_when_named() {
        let default_scope = RecallScope::default();
        assert!(default_scope.wants(HitKind::Knowledge));
        assert!(default_scope.wants(HitKind::Habit));
        assert!(default_scope.wants(HitKind::BotMemory));
        assert!(!default_scope.wants(HitKind::Episode));
        assert!(!default_scope.wants(HitKind::SourceDoc));

        let named = RecallScope {
            kinds: vec![HitKind::Episode],
            ..Default::default()
        };
        assert!(named.wants(HitKind::Episode));
        assert!(!named.wants(HitKind::Knowledge));
    }
}
