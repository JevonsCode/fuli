//! Everything the background service hands over to wake one bot. This crate keeps no state of
//! its own, so the request carries all of it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use fuli_domain::{BotPermissions, MessageKind};

/// One wake: which bot, in which client, with which message.
#[derive(Debug, Clone)]
pub struct WakeRequest {
    pub bot_name: String,
    /// What the bot is responsible for, in the person's words.
    pub bot_duty: String,
    pub permissions: BotPermissions,
    /// The client to wake it in, in any spelling `fuli_clients::get` accepts.
    pub client_id: String,
    /// The client's own conversation id to continue; `None` starts a new conversation.
    pub client_session_id: Option<String>,
    /// The bot's own workspace folder, chosen by the caller. It must exist.
    pub workdir: PathBuf,
    pub message: WakeMessage,
    pub project: Option<WakeProject>,
    /// The language the bot answers in, as the person set it (e.g. `zh-CN`, `English`).
    pub reply_lang: String,
    /// Set on the child on top of what it inherits; the caller passes the call-chain
    /// variables here (trace id, parent call id).
    pub extra_env: Vec<(String, String)>,
    /// How long the client may work before it is stopped.
    pub timeout: Duration,
    /// Home folder the client reads its own config from; `None` means the person's real
    /// home. Tests always set it.
    pub config_home: Option<PathBuf>,
    /// Turns true when the caller is going away; the client is stopped then, so it does not
    /// keep working with nobody left to take its answer.
    pub stop: Option<Arc<AtomicBool>>,
}

/// The message that wakes the bot.
#[derive(Debug, Clone)]
pub struct WakeMessage {
    pub id: String,
    /// Who sent it (a bot name, or the person).
    pub from: String,
    pub kind: MessageKind,
    pub body: String,
}

/// The project the message is about, when there is one.
#[derive(Debug, Clone)]
pub struct WakeProject {
    pub name: String,
    /// One line on what the project is.
    pub description: String,
}
