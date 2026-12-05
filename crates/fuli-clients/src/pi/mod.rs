//! pi (`pi`, the pi coding agent).
//!
//! - Wake only: `pi -p --mode json` (`wake.rs`). pi has no permission prompts; read-only is
//!   enforced with its tool allowlist.
//! - No hooks, no MCP setup and no one-shot JSON: no legacy code installed or verified them.
//! - Sessions live in `~/.pi/agent/sessions` (read by the session finder).

pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::Client;

pub const ID: &str = "pi";

pub struct Pi;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "pi",
    program: "pi",
    login_command: Some("pi"),
    session_env_keys: &[],
    needs_opt_in_for_one_shot: false,
    capabilities: Capabilities {
        hook_prompt: false,
        hook_stop: false,
        hook_session_start: false,
        mcp: false,
        streaming: true,
        resume: true,
        read_only: true,
        approvals: false,
        images: false,
        questions: false,
        one_shot_json: false,
        acp: false,
    },
};

impl Client for Pi {
    fn info(&self) -> &'static ClientInfo {
        &INFO
    }
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        Some(&wake::PiAdapter)
    }
}
