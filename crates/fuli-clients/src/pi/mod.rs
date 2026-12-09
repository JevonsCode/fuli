//! pi (`pi`, the pi coding agent).
//!
//! - Setup (`setup.rs`): FULI's tools in `~/.pi/agent/mcp.json` and a generated extension
//!   in `~/.pi/agent/extensions` (`extension.ts`). pi has no hook file; an extension is how
//!   it lets a program see each turn.
//! - Hooks (`hook.rs`): the extension runs `fuli hook` at the start and the end of a turn,
//!   so turns are recorded and FULI's lines are added.
//! - Wake: `pi -p --mode json` (`wake.rs`). pi has no permission prompts; read-only is
//!   enforced with its tool allowlist.
//! - No one-shot JSON: pi has no flag that holds an answer to a schema.

pub mod hook;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "pi";

pub struct Pi;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "pi",
    program: "pi",
    login_command: Some("pi"),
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
    fn setup(&self) -> Option<&dyn ClientSetup> {
        Some(self)
    }
    fn hooks(&self) -> Option<&dyn ClientHooks> {
        Some(self)
    }
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        Some(&wake::PiAdapter)
    }
}
