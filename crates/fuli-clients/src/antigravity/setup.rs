//! Installing FULI into Antigravity: `mcpServers.fuli-next` in `~/.gemini/config/mcp_config.json`
//! (`{ "mcpServers": { "<name>": { "command": …, "args": […] } } }`), the file `agy mcp add`
//! writes and `agy mcp list` reads. Verified on agy 1.5.24 by comparing that file with what
//! `agy mcp list` printed.
//!
//! Its hooks go into `~/.gemini/config/hooks.json`, a JSON object of named hooks. FULI owns
//! the one named `fuli-next`: `PreInvocation` (before each model call) and `Stop` (the turn
//! ended), both flat lists of command handlers. Verified on agy 1.5.25 from its own hooks
//! guide and a recorded run. Antigravity hands a command to `cmd /c` on Windows and
//! `sh -c` elsewhere; both run a quoted program followed by plain arguments.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::{Antigravity, ID};
use crate::ClientError;
use crate::config_json::{plan_edit as edit, remove_server, upsert_server};
use crate::registry::ClientSetup;
use crate::setup_plan::{
    MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, hook_command, mcp_args, normalize_bin,
};

/// Seconds Antigravity waits for one hook; it waits for every hook before going on.
const HOOK_TIMEOUT_SECS: u64 = 10;

fn config_dir(home: &Path) -> PathBuf {
    home.join(".gemini").join("config")
}

pub fn mcp_path(home: &Path) -> PathBuf {
    config_dir(home).join("mcp_config.json")
}

pub fn hooks_path(home: &Path) -> PathBuf {
    config_dir(home).join("hooks.json")
}

/// FULI's named hook: the person's message and the end of the turn.
fn hook_spec(fuli_bin: &str) -> serde_json::Value {
    let handler = |event: &str| {
        json!([{
            "type": "command",
            "command": hook_command(fuli_bin, ID, event),
            "timeout": HOOK_TIMEOUT_SECS,
        }])
    };
    json!({ "PreInvocation": handler("prompt"), "Stop": handler("stop") })
}

impl ClientSetup for Antigravity {
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
        install_plan(home, fuli_bin)
    }
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError> {
        uninstall_plan(home)
    }
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    let spec = json!({ "command": normalize_bin(fuli_bin), "args": mcp_args(ID) });
    edit(&mut plan, &mcp_path(home), false, |path, root| {
        upsert_server(path, root, "mcpServers", MCP_SERVER_KEY, spec)
    })?;
    let files_before = plan.files.len();
    edit(&mut plan, &hooks_path(home), false, |_, root| {
        root.insert(MCP_SERVER_KEY.into(), hook_spec(fuli_bin));
        Ok(())
    })?;
    if plan.files.len() > files_before {
        plan.notes.push(SetupNote::AntigravityNewConversation);
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    edit(&mut plan, &mcp_path(home), true, |_, root| {
        remove_server(root, "mcpServers", MCP_SERVER_KEY);
        Ok(())
    })?;
    edit(&mut plan, &hooks_path(home), true, |_, root| {
        root.remove(MCP_SERVER_KEY);
        Ok(())
    })?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::Value;

    use super::*;
    use crate::setup_plan::testkit::{FakeRunner, backups_of};
    use crate::setup_plan::{apply, undo};
    use crate::testutil::TempDir;

    fn read_json(p: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn the_tool_server_is_added_once_next_to_the_persons_own_and_taken_back() {
        let home = TempDir::new("agy-setup");
        let h = home.path();
        fs::create_dir_all(mcp_path(h).parent().unwrap()).unwrap();
        let theirs = r#"{ "mcpServers": {
            "fuli": { "command": "node", "args": ["mcp-server.js"] },
            "notes": { "url": "https://example.test/mcp", "serverUrl": "https://example.test/mcp" }
        } }"#;
        fs::write(mcp_path(h), theirs).unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&mcp_path(h)).len(), 1);
        let m = read_json(&mcp_path(h));
        assert_eq!(
            m["mcpServers"][MCP_SERVER_KEY],
            json!({ "command": "/opt/fuli", "args": ["mcp", "--client", "antigravity"] })
        );
        assert_eq!(m["mcpServers"]["fuli"]["args"][0], "mcp-server.js");
        assert_eq!(m["mcpServers"]["notes"]["url"], "https://example.test/mcp");
        assert!(install_plan(h, "/opt/fuli").unwrap().is_noop());

        // Removal keeps the person's own servers.
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        let m = read_json(&mcp_path(h));
        assert!(m["mcpServers"].get(MCP_SERVER_KEY).is_none());
        assert!(m["mcpServers"].get("fuli").is_some());
        assert!(uninstall_plan(h).unwrap().is_noop());

        // Undo of an install restores the file as it was.
        let before = fs::read_to_string(mcp_path(h)).unwrap();
        let applied = apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        undo(&applied, &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(mcp_path(h)).unwrap(), before);
    }

    #[test]
    fn nothing_is_created_when_removing_from_a_machine_without_its_config() {
        let home = TempDir::new("agy-empty");
        assert!(uninstall_plan(home.path()).unwrap().is_noop());
        let plan = install_plan(home.path(), "fuli").unwrap();
        assert_eq!(plan.files.len(), 2);
        assert!(plan.files.iter().all(|f| f.before.is_none()));
    }
}
