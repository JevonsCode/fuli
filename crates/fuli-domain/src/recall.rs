//! What a bot gets back when it looks something up: small pieces within a size budget,
//! what each one is and how fresh, and which words of the question nothing mentioned.
//! Whether that answers the question is the bot's call; the result only says what it can
//! know for sure: nothing matched, or pieces disagree.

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
    /// What a lookup can say for sure about what it found. Stated, never left to be guessed.
    pub enum EvidenceStatus {
        /// Pieces came back; `not_mentioned` lists the words of the question none of them
        /// mention. Whether they answer the question is for the bot to judge.
        Found => "found",
        /// Nothing matched, or what matched mentions none of the question's words. Say so
        /// instead of guessing.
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
    /// `None` = over budget or far weaker than the best match; ask for this id to read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// For ordering only. A bot cannot use the number, so it is never sent.
    #[serde(default, skip_serializing)]
    pub score: f64,
    /// `None` = global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The day it last changed (a turn: the day it was said), so a bot can prefer the newer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated: String,
    /// Who wrote it: the person, tidying, a bot by name, or the client a turn came from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// Marked for the person to check: do not rely on it without asking.
    #[serde(default, skip_serializing_if = "is_false")]
    pub review: bool,
    /// Ids of other pieces this one disagrees with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts_with: Vec<String>,
    /// A link or citation for outside sources.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cite: String,
    /// The other names the search index also matched on (a piece's aliases, a document's
    /// path). Used only to judge which words of a question the hit mentions; never sent.
    #[serde(skip)]
    pub aliases: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallResult {
    pub status: EvidenceStatus,
    pub hits: Vec<RecallHit>,
    /// Matches left out entirely (beyond the result limit).
    pub omitted: usize,
    /// Bytes of body text returned.
    pub bytes: usize,
    /// Words of the question that nothing returned mentions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_mentioned: Vec<String>,
    /// Only when a default lookup found nothing: recent turns that use the words, as
    /// titles to read by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_turns: Vec<RecallHit>,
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

    #[test]
    fn a_hit_sends_no_score_and_only_the_marks_it_has() {
        let hit = RecallHit {
            kind: HitKind::Knowledge,
            id: "k1".into(),
            title: "Deploy".into(),
            body: None,
            score: 3.5,
            project_id: None,
            updated: String::new(),
            by: String::new(),
            review: false,
            conflicts_with: Vec::new(),
            cite: String::new(),
            aliases: vec!["deploy".into()],
        };
        let sent = serde_json::to_value(&hit).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"kind": "knowledge", "id": "k1", "title": "Deploy"})
        );
        let marked = RecallHit {
            updated: "2026-12-01".into(),
            by: "person".into(),
            review: true,
            ..hit
        };
        let sent = serde_json::to_value(&marked).unwrap();
        assert_eq!(sent["updated"], "2026-12-01");
        assert_eq!(sent["by"], "person");
        assert_eq!(sent["review"], true);
        assert!(sent.get("score").is_none());
    }
}
