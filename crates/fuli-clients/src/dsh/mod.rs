//! DSH (`dsh`), a developer-preview, Node-based coding agent.
//!
//! Every capability is false because none is verified:
//! - ACP: the only documented start is `pnpm dsh --profile acp` from a source checkout; an
//!   installed `dsh` binary with an ACP mode is not documented, so FULI cannot launch it.
//! - Headless runs: `--profile headless` exists but needs its own API key, not a login the
//!   person already has; its output shape (JSON, schema support) is not documented.
//! - Config paths for MCP servers or hooks are not documented.
//!
//! Turn a flag on only together with an implementation and a test that pins the behavior.

use crate::capabilities::{Capabilities, ClientInfo};
use crate::registry::Client;

pub const ID: &str = "dsh";

pub struct Dsh;

pub static INFO: ClientInfo = ClientInfo {
    id: ID,
    name: "DSH",
    program: "dsh",
    login_command: None,
    session_env_keys: &[],
    needs_opt_in_for_one_shot: false,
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
        one_shot_json: false,
        acp: false,
    },
};

impl Client for Dsh {
    fn info(&self) -> &'static ClientInfo {
        &INFO
    }
}
