//! Every client in one table. This is the only place that lists them; everything else asks
//! the registry and never branches on a client id.

use std::path::Path;

use fuli_domain::normalize_client_id;

use crate::capabilities::{Capabilities, ClientInfo};
use crate::hook_event::HookEvent;
use crate::live::ProviderAdapter;
use crate::one_shot::OneShot;
use crate::process::resolve_cli_binary;
use crate::setup_plan::{HooksState, SetupPlan};
use crate::{ClientError, antigravity, claude_code, codex, cursor, dsh, kiro, opencode, pi};

/// Installs and removes FULI's hooks and MCP entry in a client's own config.
pub trait ClientSetup: Sync {
    /// What installing would change under `home` (the person's home directory, injected).
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError>;
    /// What removing FULI's entries would change; other entries are never touched.
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError>;
    /// Whether FULI's hooks run in this client now. Most clients run them whenever FULI's
    /// files are in place; a client that needs more than that says so.
    fn hooks_state(&self, _home: &Path) -> HooksState {
        HooksState::WITH_THE_CONNECTION
    }
}

/// Reads a client's hook payloads and writes what FULI adds back.
pub trait ClientHooks: Sync {
    /// `event_name` is FULI's `--event` flag (may be empty); `payload` is the hook's stdin.
    fn parse(&self, event_name: &str, payload: &str) -> Result<HookEvent, ClientError>;
    /// The exact stdout the client reads as added context for a prompt; empty text prints
    /// nothing.
    fn render_injection(&self, text: &str) -> String;
    /// What the hook prints when FULI has nothing to add. Empty for most clients; a client
    /// that reads every hook's stdout as JSON needs an empty object.
    fn render_nothing(&self) -> &'static str {
        ""
    }
}

/// One client FULI can live in.
pub trait Client: Sync {
    fn info(&self) -> &'static ClientInfo;
    fn setup(&self) -> Option<&dyn ClientSetup> {
        None
    }
    fn hooks(&self) -> Option<&dyn ClientHooks> {
        None
    }
    /// Waking, resuming or driving one turn.
    fn wake(&self) -> Option<&dyn ProviderAdapter> {
        None
    }
    fn one_shot(&self) -> Option<&dyn OneShot> {
        None
    }
}

static CLIENTS: [&dyn Client; 8] = [
    &claude_code::ClaudeCode,
    &codex::Codex,
    &opencode::OpenCode,
    &antigravity::Antigravity,
    &dsh::Dsh,
    &pi::Pi,
    &cursor::Cursor,
    &kiro::Kiro,
];

/// Every client, in the order offered when nothing was used yet.
pub fn all() -> &'static [&'static dyn Client] {
    &CLIENTS
}

/// The client for any spelling of its name.
pub fn get(id: &str) -> Option<&'static dyn Client> {
    let id = normalize_client_id(id);
    CLIENTS.iter().copied().find(|c| c.info().id == id)
}

/// Clients whose program is found on this machine.
pub fn installed() -> Vec<&'static dyn Client> {
    CLIENTS
        .iter()
        .copied()
        .filter(|c| resolve_cli_binary(c.info().program).is_some())
        .collect()
}

/// `(id, display name, capabilities)` for every client, for the UI.
pub fn capability_table() -> Vec<(&'static str, &'static str, Capabilities)> {
    CLIENTS
        .iter()
        .map(|c| {
            let i = c.info();
            (i.id, i.name, i.capabilities)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::KNOWN_CLIENTS;

    #[test]
    fn every_known_client_has_exactly_one_entry() {
        let table = capability_table();
        assert_eq!(table.len(), KNOWN_CLIENTS.len());
        for id in KNOWN_CLIENTS {
            assert_eq!(
                table.iter().filter(|(t, _, _)| t == id).count(),
                1,
                "{id} must have one row"
            );
            assert_eq!(get(id).map(|c| c.info().id), Some(*id));
        }
    }

    #[test]
    fn lookups_fold_every_spelling() {
        for (raw, id) in [
            ("Claude", "claude-code"),
            ("claude_code", "claude-code"),
            ("codex-cli", "codex"),
            ("open_code", "opencode"),
            (" agy ", "antigravity"),
            ("DSH", "dsh"),
            ("cursor-agent", "cursor"),
            ("cursor_agent", "cursor"),
            ("kiro-cli", "kiro"),
            ("pi", "pi"),
        ] {
            assert_eq!(get(raw).map(|c| c.info().id), Some(id), "{raw}");
        }
        assert!(get("some-new-client").is_none());
    }

    /// A flag is true exactly when the crate has the code behind it.
    #[test]
    fn capability_flags_match_the_implementations() {
        for c in all() {
            let i = c.info();
            let caps = i.capabilities;
            let id = i.id;
            assert_eq!(
                caps.hook_prompt || caps.hook_stop,
                c.hooks().is_some(),
                "{id} hooks"
            );
            assert_eq!(caps.mcp, c.setup().is_some(), "{id} setup");
            assert_eq!(caps.one_shot_json, c.one_shot().is_some(), "{id} one-shot");
            assert_eq!(caps.streaming, c.wake().is_some(), "{id} wake");
            for flag in [
                caps.resume,
                caps.read_only,
                caps.approvals,
                caps.images,
                caps.questions,
            ] {
                assert!(!flag || caps.streaming, "{id}: driving flags need a wake");
            }
            assert!(!caps.acp || caps.streaming, "{id} acp");
            assert!(
                !caps.hook_session_start,
                "{id}: no client has a ported SessionStart hook"
            );
            assert!(
                !i.needs_opt_in_for_one_shot || caps.one_shot_json,
                "{id} opt-in"
            );
            assert!(!i.program.is_empty(), "{id} program");
        }
        let agy = get("antigravity").unwrap().info();
        assert!(agy.needs_opt_in_for_one_shot);
        assert_eq!(
            all()
                .iter()
                .filter(|c| c.info().needs_opt_in_for_one_shot)
                .count(),
            1
        );
        // Only DSH's bridge fires the prompt hook for text that joins a running turn.
        let repeat: Vec<&str> = all()
            .iter()
            .filter(|c| c.info().prompt_may_repeat_in_turn)
            .map(|c| c.info().id)
            .collect();
        assert_eq!(repeat, ["dsh"]);
        // DSH: FULI installs its tools and, through DeepSeek's bridge, its prompt and stop
        // hooks, and can wake it.
        assert_eq!(
            get("dsh").unwrap().info().capabilities,
            Capabilities {
                hook_prompt: true,
                hook_stop: true,
                mcp: true,
                streaming: true,
                resume: true,
                read_only: true,
                ..Capabilities::default()
            }
        );
    }
}
