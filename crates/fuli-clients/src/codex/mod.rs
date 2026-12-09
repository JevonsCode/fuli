//! Codex (`codex`, CLI and desktop app share its config).
//!
//! - Hooks: `~/.codex/hooks.json` in Claude Code's layout (`UserPromptSubmit`, `Stop`,
//!   `PreCompact`); Codex runs hooks only with `[features] hooks = true` in `config.toml`, and a
//!   new or changed hook only after the person trusts it: Settings → Hooks in the desktop app,
//!   `/hooks` in the CLI. On Windows the command runs in PowerShell.
//! - MCP: `[mcp_servers.fuli-next]` in `~/.codex/config.toml`.
//! - Wake: `codex app-server` (JSON-RPC over stdio) (`wake.rs`).
//! - One-shot JSON: `codex exec --output-schema <file> --json --ephemeral …` (`one_shot.rs`).
//! - Sessions live in `~/.codex/sessions/**/rollout-*.jsonl` (read by the session finder).

pub mod hook;
pub mod one_shot;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::one_shot::OneShot;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "codex";

pub struct Codex;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Codex",
    program: "codex",
    login_command: Some("codex login"),
    session_env_keys: &["CODEX_SESSION_ID", "CODEX_THREAD_ID"],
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
        questions: true,
        one_shot_json: true,
        acp: false,
    },
};

impl Client for Codex {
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
        Some(self)
    }
    fn one_shot(&self) -> Option<&dyn OneShot> {
        Some(self)
    }
}
