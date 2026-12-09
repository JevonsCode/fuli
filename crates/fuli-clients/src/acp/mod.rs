//! Agent Client Protocol (ACP): JSON-RPC 2.0 over stdio, one message per line. Used for
//! OpenCode (`opencode acp`), Cursor (`cursor-agent acp`) and Kiro (`kiro-cli acp`); wire types
//! come from the official `agent-client-protocol-schema` crate (Apache-2.0).
//!
//! `initialize` → `session/load` (when the agent can) or `session/new` → `session/prompt`.
//! Streaming arrives as `session/update` notifications; the agent asks before a tool with
//! `session/request_permission`, which FULI answers by policy or shows to the person. The prompt
//! response (`stopReason`) ends the turn.
//!
//! Read-only is enforced here: edit/delete/move and non-trivial commands are rejected (verified
//! against OpenCode 2.4 and Kiro 2.37 on macOS: the file is not created). Each client's own
//! folder holds its [`AcpAdapter`] (program, arguments, environment, plain-mode fallback).

mod driver;
#[cfg(test)]
mod driver_tests;

pub use driver::{AcpDriver, AcpPolicy};

use crate::live::{Launch, LaunchRequest, ProviderAdapter};
use crate::live_run::PlainText;

/// Builds the plain-mode argv and display for an older CLI, if it has a safe one.
pub type FallbackFn = fn(&LaunchRequest) -> Option<(Vec<String>, String)>;

/// One ACP client: how to start it and how to start its older plain mode.
pub struct AcpAdapter {
    pub program: &'static str,
    pub acp_args: &'static [&'static str],
    /// Extra environment for the ACP process.
    pub env: fn(&LaunchRequest) -> Vec<(String, String)>,
    /// Plain-mode fallback for an older CLI (`None` when it has none that is safe).
    pub fallback: FallbackFn,
    /// The command the person runs to log in.
    pub login_command: &'static str,
}

/// No extra environment.
pub fn no_env(_: &LaunchRequest) -> Vec<(String, String)> {
    Vec::new()
}

/// No plain-mode fallback.
pub fn no_fallback(_: &LaunchRequest) -> Option<(Vec<String>, String)> {
    None
}

impl ProviderAdapter for AcpAdapter {
    fn launch(&self, req: &LaunchRequest) -> Launch {
        let policy = AcpPolicy {
            allow_write: req.allow_write,
            resume: req.resume_id().map(String::from),
            cwd: req.cwd.clone().unwrap_or_else(|| ".".into()),
            images: req.images().cloned().collect(),
            login_command: Some(self.login_command.to_string()),
        };
        let fallback = (self.fallback)(req).map(|(args, display)| {
            Box::new(Launch {
                program: self.program.to_string(),
                args,
                env: Vec::new(),
                display,
                driver: Box::new(PlainText::default()),
                login_command: Some(self.login_command.to_string()),
                fallback: None,
            })
        });
        Launch {
            program: self.program.to_string(),
            args: self.acp_args.iter().map(|s| s.to_string()).collect(),
            env: (self.env)(req),
            display: format!("{} {}", self.program, self.acp_args.join(" ")),
            driver: Box::new(AcpDriver::new(policy, req.prompt.clone())),
            login_command: Some(self.login_command.to_string()),
            fallback,
        }
    }
}
