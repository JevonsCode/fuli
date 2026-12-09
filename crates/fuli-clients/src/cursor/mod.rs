//! Cursor (the IDE's agent, and its `cursor-agent` CLI).
//!
//! - Hooks: `~/.cursor/hooks.json` (`beforeSubmitPrompt`, `afterAgentResponse`, `preCompact`).
//!   Cursor also runs Claude Code's hooks; those payloads are recognised as Cursor turns.
//! - MCP: `mcpServers.fuli-next` in `~/.cursor/mcp.json`.
//! - Wake: `cursor-agent acp`, with `cursor-agent -p` as the plain fallback (`wake.rs`).
//! - Sessions live in Cursor's own SQLite stores (read by the session finder).

pub mod hook;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "cursor";

pub struct Cursor;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Cursor",
    program: "cursor-agent",
    login_command: Some("cursor-agent login"),
    session_env_keys: &[],
    needs_opt_in_for_one_shot: false,
    prompt_may_repeat_in_turn: false,
    capabilities: Capabilities {
        hook_prompt: true,
        hook_stop: true,
        hook_session_start: false,
        mcp: true,
        streaming: true,
        resume: true,
        read_only: true,
        approvals: true,
        images: true,
        questions: false,
        one_shot_json: false,
        acp: true,
    },
};

impl Client for Cursor {
    fn info(&self) -> &'static ClientInfo {
        &INFO
    }
    fn setup(&self) -> Option<&dyn ClientSetup> {
        Some(self)
    }
    fn hooks(&self) -> Option<&dyn ClientHooks> {
        Some(self)
    }
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        Some(&wake::ADAPTER)
    }
}
