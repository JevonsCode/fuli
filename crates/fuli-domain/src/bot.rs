//! A bot: a named worker with its own memory and its own folder.
//! It sleeps until called and lives inside a client the person installed.
//! One bot may work on several projects; one project may have several bots.

use serde::{Deserialize, Serialize};

use crate::text_enum;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    pub name: String,
    pub name_key: String,
    /// What this bot is responsible for, in the person's words.
    pub duty: String,
    pub persona_note: String,
    pub reply_lang: String,
    /// The client this bot is woken in when nobody says otherwise (`claude-code`, `codex`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_client: Option<String>,
    #[serde(default)]
    pub permissions: BotPermissions,
    pub archived: bool,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// What a bot may do. Kept small: FULI enforces its own actions, passes `wake_tools`
/// to the client when it wakes the bot, and uses `owns` to route work to the right bot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotPermissions {
    /// Things only this bot handles (for example `feishu`). Other bots are told to ask it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
    /// Client tool names this bot may use when FULI wakes it. Empty = the client's default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake_tools: Vec<String>,
    /// Woken without write access to files.
    #[serde(default)]
    pub read_only: bool,
    /// May change projects, bots and settings through FULI.
    #[serde(default)]
    pub can_manage: bool,
}

text_enum! {
    /// A bot's part in one project.
    pub enum BotRole {
        Lead => "lead",
        Member => "member",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotProject {
    pub bot_id: String,
    pub project_id: String,
    pub role: BotRole,
    pub created_at: String,
}

/// A note in the bot's own memory. It follows the bot across projects and clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotMemory {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub body: String,
    /// Pinned notes are named at session start; the rest are found by recall.
    pub pinned: bool,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Who is speaking in a session, once FULI has worked it out.
/// Made once per turn and passed by value, so the large `Matched` variant is not boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BotResolution {
    Matched {
        /// `session`, `project_lead`, `only_bot` or `home_client`.
        basis: String,
        bot: Bot,
    },
    Ambiguous {
        candidates: Vec<Bot>,
    },
    Unmatched,
}

impl BotResolution {
    pub fn bot(&self) -> Option<&Bot> {
        match self {
            Self::Matched { bot, .. } => Some(bot),
            _ => None,
        }
    }
}
