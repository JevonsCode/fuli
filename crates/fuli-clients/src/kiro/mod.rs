//! Kiro (`kiro-cli`).
//!
//! - Wake only: `kiro-cli acp` (`wake.rs`), which asks before edits and commands.
//! - No hooks, no MCP setup and no one-shot JSON: no legacy code installed or verified them.

pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::Client;

pub const ID: &str = "kiro";

pub struct Kiro;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Kiro",
    program: "kiro-cli",
    login_command: Some("kiro-cli login"),
    session_env_keys: &[],
    needs_opt_in_for_one_shot: false,
    prompt_may_repeat_in_turn: false,
    capabilities: Capabilities {
        hook_prompt: false,
        hook_stop: false,
        hook_session_start: false,
        mcp: false,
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

impl Client for Kiro {
    fn info(&self) -> &'static ClientInfo {
        &INFO
    }
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        Some(&wake::ADAPTER)
    }
}
