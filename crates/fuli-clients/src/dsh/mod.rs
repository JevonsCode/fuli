//! DSH (`dsh`), a developer-preview, Node-based coding agent.
//!
//! What is known, from `@deepseek-ai/dsh` 0.2.2-rc.5 installed with npm on Windows:
//! - MCP: servers are entries of the `mcp-manager` row. A profile's own layer is
//!   `$DSH_HOME/profiles/<profile>/cordis.patch.yml` (default home `~/.dsh`), a YAML list:
//!   `- id: mcp-manager` / `config.servers.<name>` with `transport: stdio`, `command`,
//!   `args`. Written by hand that way, `dsh web` starts `fuli mcp --client dsh`. A tool call
//!   from a DSH session is not seen yet: a session needs a DeepSeek login or key.
//! - DSH rewrites that file itself (Settings, dismissed notices) and a patch replaces the
//!   whole `servers` map, so `fuli setup` must edit it as YAML, not as text. Not built yet.
//! - Hooks: no plugin offers a prompt or stop hook that runs a command.
//! - ACP: the only documented start is `pnpm dsh --profile acp` from a source checkout.
//! - Headless runs: `dsh headless "<task>"` needs its own key, not a login the person
//!   already has; its output shape (JSON, schema support) is not documented.
//!
//! Every capability stays false until a DSH session is seen calling a FULI tool. Turn a
//! flag on only together with an implementation and a test that pins the behavior.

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
