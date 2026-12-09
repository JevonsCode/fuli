//! Antigravity's CLI (`agy`).
//!
//! Verified from `agy --help` (version 1.5.24): print mode (`-p`/`--print`/`--prompt`),
//! `--output-format text|json|stream-json`, `--json-schema <string or file>`,
//! `--mode accept-edits|auto|plan`, `--sandbox` (terminal restrictions),
//! `--disable-slash-commands`, `--model`, `--print-timeout`, `--settings`, and the subcommands
//! `acp`, `mcp` (add/remove/list/enable/disable), `plugin` and `usage`.
//!
//! FULI's tools are installed through its MCP file and its hooks through `hooks.json`
//! (`setup.rs`); the hooks record each turn and add FULI's lines (`hook.rs`). One-shot JSON is offered
//! (`one_shot.rs`) only after the person opted in: agy has no flag that turns tools off, so a
//! one-shot run relies on plan mode plus the sandbox.
//!
//! Wake is its print mode with the event stream (`wake.rs`): a new conversation, or an
//! earlier one by `--conversation <id>`; a read-only bot runs in plan mode.
//!
//! Not verified:
//! - The JSON shape of `--output-format json` was not recorded from a real run; the parser
//!   accepts the fields described in `one_shot.rs` and fails with `BadOutput` otherwise.

pub mod hook;
pub mod one_shot;
pub mod setup;
mod transcript;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::one_shot::OneShot;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "antigravity";

pub struct Antigravity;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Antigravity",
    program: "agy",
    login_command: Some("agy"),
    session_env_keys: &[],
    needs_opt_in_for_one_shot: true,
    prompt_may_repeat_in_turn: false,
    capabilities: Capabilities {
        hook_prompt: true,
        hook_stop: true,
        hook_session_start: false,
        mcp: true,
        streaming: true,
        resume: true,
        read_only: true,
        approvals: false,
        images: false,
        questions: false,
        one_shot_json: true,
        acp: false,
    },
};

impl Client for Antigravity {
    fn info(&self) -> &'static ClientInfo {
        &INFO
    }
    fn setup(&self) -> Option<&dyn ClientSetup> {
        Some(self)
    }
    fn hooks(&self) -> Option<&dyn ClientHooks> {
        Some(self)
    }
    fn one_shot(&self) -> Option<&dyn OneShot> {
        Some(self)
    }
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        Some(&wake::AgyAdapter)
    }
}
