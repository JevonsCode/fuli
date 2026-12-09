//! Claude Code (`claude`).
//!
//! - Hooks: `UserPromptSubmit`, `Stop` and `PreCompact` in `~/.claude/settings.json`.
//! - MCP: user scope, registered through `claude mcp add-json` (Claude Code keeps it in
//!   `~/.claude.json`, which it rewrites constantly, so FULI does not write that file itself).
//! - Wake: the SDK stream protocol over stdio (`wake.rs`).
//! - One-shot JSON: `claude -p --output-format json --json-schema …` (`one_shot.rs`).
//! - Sessions live in `~/.claude/projects/<slug>/<session>.jsonl` (read by the session finder,
//!   not by this crate).

pub mod hook;
pub mod one_shot;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::one_shot::OneShot;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "claude-code";

pub struct ClaudeCode;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Claude Code",
    program: "claude",
    login_command: Some("claude"),
    session_env_keys: &["CLAUDE_CODE_SESSION_ID"],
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

impl Client for ClaudeCode {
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
