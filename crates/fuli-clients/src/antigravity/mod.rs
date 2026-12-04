//! Antigravity's CLI (`agy`).
//!
//! Verified from `agy --help` (version 1.5.24): print mode (`-p`/`--print`/`--prompt`),
//! `--output-format text|json|stream-json`, `--json-schema <string or file>`,
//! `--mode accept-edits|auto|plan`, `--sandbox` (terminal restrictions),
//! `--disable-slash-commands`, `--model`, `--print-timeout`, `--settings`, and the subcommands
//! `acp`, `mcp` (add/remove/list/enable/disable), `plugin` and `usage`.
//!
//! Only one-shot JSON is offered (`one_shot.rs`), and only after the person opted in: agy has
//! no flag that turns tools off, so a one-shot run relies on plan mode plus the sandbox.
//!
//! Not offered, because it is not verified:
//! - Wake over `agy acp`: whether a read-only run is enforced (permission asks, tool kinds)
//!   has not been checked against a recorded session.
//! - MCP setup: `agy mcp add` exists, but where it stores servers (and so how an install
//!   stays idempotent and undoable) is not known.
//! - Hooks: no hook mechanism shows in the help.
//! - The JSON shape of `--output-format json` was not recorded from a real run; the parser
//!   accepts the fields described in `one_shot.rs` and fails with `BadOutput` otherwise.

pub mod one_shot;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::one_shot::OneShot;
use crate::registry::Client;

pub const ID: &str = "antigravity";

pub struct Antigravity;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "Antigravity",
    program: "agy",
    login_command: Some("agy"),
    session_env_keys: &[],
    needs_opt_in_for_one_shot: true,
    capabilities: Capabilities {
        hook_prompt: false,
        hook_stop: false,
        hook_session_start: false,
        mcp: false,
        streaming: false,
        resume: false,
        read_only: false,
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
    fn one_shot(&self) -> Option<&dyn OneShot> {
        Some(self)
    }
}
