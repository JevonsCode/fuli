//! What each client can do through this crate, and the facts that identify it.
//!
//! A flag is `true` only when this crate implements it for that client and the client
//! behaviour behind it was verified (against a real CLI, the legacy code that drove it, or the
//! client's `--help`). Unverified means `false`, never a guess.

use serde::{Deserialize, Serialize};

/// What FULI can do with a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Capabilities {
    /// FULI installs a hook that sees each prompt and can add context to it.
    pub hook_prompt: bool,
    /// FULI installs a hook that sees the end of each turn (with the reply when the client
    /// gives one).
    pub hook_stop: bool,
    /// FULI installs a hook at the start of a session.
    pub hook_session_start: bool,
    /// FULI's setup installs its MCP server into this client.
    pub mcp: bool,
    /// When FULI drives it: shows progress and text while it works.
    pub streaming: bool,
    /// When FULI drives it: can continue an earlier conversation by its id.
    pub resume: bool,
    /// When FULI drives it: "look, don't change" is enforced by the client or by FULI
    /// answering its permission requests.
    pub read_only: bool,
    /// When FULI drives it: asks before risky steps, and FULI can answer.
    pub approvals: bool,
    /// When FULI drives it: takes images as real attachments (not only as paths in the text).
    pub images: bool,
    /// When FULI drives it: can ask the person a question mid-run.
    pub questions: bool,
    /// Can run one headless prompt and return JSON matching a schema
    /// ([`crate::OneShot`]), using the person's own login.
    pub one_shot_json: bool,
    /// FULI drives it over the Agent Client Protocol.
    pub acp: bool,
}

/// The fixed facts about one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientInfo {
    /// The one FULI spelling, as in `fuli_domain::KNOWN_CLIENTS`.
    pub id: &'static str,
    /// The product's own name (a proper noun, not translated).
    pub name: &'static str,
    /// Executable looked up on PATH to tell whether it is installed.
    pub program: &'static str,
    /// Command the person runs to log in, when FULI knows it.
    pub login_command: Option<&'static str>,
    /// Environment variables the client sets for its MCP child process holding the
    /// conversation id, in the order to try them.
    pub session_env_keys: &'static [&'static str],
    /// One-shot runs use the person's own quota on a service they did not pick for FULI,
    /// so they may only run after the person said yes.
    pub needs_opt_in_for_one_shot: bool,
    /// The client's prompt hook also fires for text that joins a turn already running
    /// (DSH's bridge fires it for steering, files read in, and scheduled or goal messages),
    /// so a prompt before the turn's end is added to that turn, not a new thing the person
    /// asked.
    pub prompt_may_repeat_in_turn: bool,
    pub capabilities: Capabilities,
}
