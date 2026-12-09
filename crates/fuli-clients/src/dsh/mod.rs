//! DSH (`dsh`), a developer-preview, Node-based coding agent.
//!
//! What is known, from `@deepseek-ai/dsh` 0.2.2-rc.5 installed with npm on Windows:
//! - Setup (`setup.rs`): FULI's tools are one inserted `@deepseek-ai/dsh-mcp-client` entry
//!   in each profile's own layer, `$DSH_HOME/profiles/<profile>/cordis.patch.yml` (default
//!   home `~/.dsh`), the way DSH's guide adds a tool server. A headless run called FULI's
//!   tools through it.
//! - Hooks (`hook.rs`, `hooks_file.rs`): DSH ships none of its own. DeepSeek's separate
//!   bridge package `@deepseek-ai/dsh-hooks-claude-code` runs Claude Code style command hooks
//!   from one hooks file. Where a profile has that package installed, setup turns it on with
//!   FULI's hooks file, which holds `UserPromptSubmit` and `Stop`. Its `Stop` carries no
//!   reply, so turns are recorded without one.
//! - ACP: the only documented start is `pnpm dsh --profile acp` from a source checkout.
//! - Wake: `dsh --profile headless --json`, a new session or an earlier one by
//!   `--session-id` (`wake.rs`). It uses whatever model the headless profile is set to.
//!
//! Turn a flag on only together with an implementation and a test that pins the behavior.

pub mod hook;
pub mod hooks_file;
pub mod setup;
pub mod wake;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::live::ProviderAdapter;
use crate::registry::{Client, ClientHooks, ClientSetup};

pub const ID: &str = "dsh";

pub struct Dsh;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "DSH",
    program: "dsh",
    login_command: None,
    session_env_keys: &[],
    needs_opt_in_for_one_shot: false,
    prompt_may_repeat_in_turn: true,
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

impl Client for Dsh {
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
        Some(&wake::DshAdapter)
    }
}
