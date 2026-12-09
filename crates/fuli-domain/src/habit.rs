//! Habits: how the person wants work done. Hard rules and softer preferences,
//! each with a range (everything, one project, one bot) and the occasions it applies to.

use serde::{Deserialize, Serialize};

use crate::text_enum;

text_enum! {
    /// How far a habit reaches. Narrower wins over wider for preferences.
    pub enum HabitScope {
        Global => "global" | "personal_global",
        Project => "project",
        Bot => "bot",
    }
}

impl HabitScope {
    /// Larger = narrower. A bot's own preference refines the project's, which refines global.
    pub fn narrowness(self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Project => 1,
            Self::Bot => 2,
        }
    }
}

text_enum! {
    pub enum HabitClass {
        /// A line that is never crossed.
        HardRule => "hard_rule",
        Preference => "preference",
    }
}

text_enum! {
    pub enum HabitAspect {
        HardRule => "hard_rule",
        Taste => "taste",
        Personality => "personality",
        Judgment => "judgment" | "judgment_preference",
    }
}

text_enum! {
    /// Who stands behind a habit.
    pub enum HabitAuthority {
        /// The person said it in so many words.
        HumanExplicit => "human_explicit",
        /// Proposed by an AI, accepted by the person.
        HumanConfirmed => "human_confirmed",
        /// Proposed by an AI, nobody has accepted it.
        AiProposal => "ai_proposal",
    }
}

impl HabitAuthority {
    pub fn is_human_authorized(self) -> bool {
        matches!(self, Self::HumanExplicit | Self::HumanConfirmed)
    }
}

text_enum! {
    pub enum HabitStatus {
        Active => "active",
        Pending => "pending",
        Disabled => "disabled",
    }
}

/// When a habit applies. Empty = always.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applicability {
    /// Kinds of work (`coding`, `prd`, `writing`…). Only older habits carry them; when
    /// the turn's kind is known, a habit tied to other kinds stays out. Nothing reports a
    /// turn's kind today, so the bot judges from `occasion` instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work_kinds: Vec<String>,
    /// The occasion in plain words, for the bot to judge ("写对外文案时").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub occasion: String,
}

impl Applicability {
    /// Whether the habit applies to a turn of this kind of work. An unknown kind matches:
    /// leaving a habit out because nobody said what the work is would silently drop the
    /// person's rules.
    pub fn matches(&self, work_kind: Option<&str>) -> bool {
        let Some(wk) = work_kind.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        self.work_kinds.is_empty() || self.work_kinds.iter().any(|k| k.eq_ignore_ascii_case(wk))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Habit {
    pub id: String,
    pub scope: HabitScope,
    /// Project id or bot id; empty for global.
    pub scope_id: String,
    pub class: HabitClass,
    pub aspect: HabitAspect,
    /// Stable topic key (`reply.style`); two habits with one key are about the same thing.
    pub key: String,
    pub content: String,
    pub rationale: String,
    #[serde(default)]
    pub applicability: Applicability,
    pub authority: HabitAuthority,
    pub status: HabitStatus,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl Habit {
    /// Only active habits a person stands behind ever take effect.
    pub fn in_effect(&self) -> bool {
        self.status == HabitStatus::Active && self.authority.is_human_authorized()
    }
}
