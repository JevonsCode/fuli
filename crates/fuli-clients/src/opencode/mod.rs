//! OpenCode (`opencode`).
//!
//! - Hooks: OpenCode has no hook commands; FULI installs a small plugin
//!   (`~/.config/opencode/plugins/fuli.ts`, from `plugin.ts`) that calls the same
//!   `fuli hook --client opencode --event prompt|stop|pre_compact` with a Claude Code style
//!   payload and adds what FULI prints to the model call.
//! - MCP: `mcp.fuli-next` in `~/.config/opencode/opencode.json`.
//! - Wake: `opencode acp`, with `opencode run` as the plain fallback for writes (`wake.rs`).
//! - One-shot JSON: not offered. `opencode run --format json` prints events, not a
//!   schema-checked answer, and no legacy code pins down that event shape.
//! - Sessions live in `~/.local/share/opencode/opencode.db` (read by the session finder).

pub mod hook;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "opencode";

pub struct OpenCode;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "OpenCode",
    program: "opencode",
    login_command: Some("opencode auth login"),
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

impl Client for OpenCode {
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
        Some(&wake::WAKE)
    }
}
