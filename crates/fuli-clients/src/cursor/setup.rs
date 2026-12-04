//! Installing FULI into Cursor: `mcpServers.fuli-next` in `~/.cursor/mcp.json`, hooks in
//! `~/.cursor/hooks.json` (`{ "version": 1, "hooks": { "<event>": [{ "command": … }] } }`).
//! Cursor's `stop` carries no reply, so the end of a turn comes from `afterAgentResponse`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{Cursor, ID};
use crate::ClientError;
use crate::config_json::{
    array_entry, object_entry, plan_edit as edit, remove_own_entries, remove_server,
    upsert_own_entry, upsert_server,
};
use crate::hook_event::EVENT_PRE_COMPACT;
use crate::registry::ClientSetup;
use crate::setup_plan::{
    MCP_SERVER_KEY, SetupAction, SetupPlan, hook_command, is_fuli_hook_for, mcp_args, normalize_bin,
};

const EVENTS: &[(&str, &str)] = &[
    ("beforeSubmitPrompt", "prompt"),
    ("afterAgentResponse", "stop"),
    ("preCompact", EVENT_PRE_COMPACT),
];

pub fn mcp_path(home: &Path) -> PathBuf {
    home.join(".cursor").join("mcp.json")
}

pub fn hooks_path(home: &Path) -> PathBuf {
    home.join(".cursor").join("hooks.json")
}

/// Whether Cursor has FULI's own hooks; then the Claude Code hooks Cursor also runs should
/// stay quiet so a turn is not recorded twice.
pub fn has_fuli_hooks(home: &Path) -> bool {
    std::fs::read_to_string(hooks_path(home))
        .is_ok_and(|raw| raw.contains(&format!(" hook --client {ID} ")))
}

impl ClientSetup for Cursor {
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
    edit(&mut plan, &hooks_path(home), false, |path, root| {
        set_hooks(path, root, Some(fuli_bin))
    })?;
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    edit(&mut plan, &mcp_path(home), true, |_, root| {
        remove_server(root, "mcpServers", MCP_SERVER_KEY);
        Ok(())
    })?;
    edit(&mut plan, &hooks_path(home), true, |path, root| {
        set_hooks(path, root, None)
    })?;
    Ok(plan)
}

fn set_hooks(
    path: &Path,
    root: &mut Map<String, Value>,
    fuli_bin: Option<&str>,
) -> Result<(), ClientError> {
    let is_ours = |e: &Value| {
        e["command"]
            .as_str()
            .is_some_and(|c| is_fuli_hook_for(c, ID))
    };
    match fuli_bin {
        Some(bin) => {
            root.entry("version").or_insert(json!(1));
            let hooks = object_entry(path, root, "hooks")?;
            for (event, flag) in EVENTS {
                let entries = array_entry(path, hooks, event)?;
                let desired = json!({ "command": hook_command(bin, ID, flag), "timeout": 10 });
                upsert_own_entry(entries, is_ours, desired);
            }
        }
        None => {
            let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
                return Ok(());
            };
            for (event, _) in EVENTS {
                if let Some(entries) = hooks.get_mut(*event).and_then(Value::as_array_mut)
                    && remove_own_entries(entries, is_ours)
                    && entries.is_empty()
                {
                    hooks.remove(*event);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::setup_plan::testkit::{FakeRunner, backups_of};
    use crate::setup_plan::{apply, undo};
    use crate::testutil::TempDir;

    fn read_json(p: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn mcp_and_hooks_are_added_once_kept_apart_from_v1_and_undone() {
        let home = TempDir::new("cursor-setup");
        let h = home.path();
        fs::create_dir_all(h.join(".cursor")).unwrap();
        let v1 =
            r#"{ "mcpServers": { "fuli": { "command": "node", "args": ["mcp-server.js"] } } }"#;
        fs::write(mcp_path(h), v1).unwrap();
        fs::write(
            hooks_path(h),
            r#"{"version":1,"hooks":{"stop":[{"command":"notify-send done"}]}}"#,
        )
        .unwrap();
        assert!(!has_fuli_hooks(h));

        let plan = install_plan(h, "/opt/fuli").unwrap();
        apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&mcp_path(h)).len(), 1);
        assert!(has_fuli_hooks(h));
        let m = read_json(&mcp_path(h));
        assert_eq!(m["mcpServers"]["fuli"]["args"][0], "mcp-server.js");
        assert_eq!(
            m["mcpServers"][MCP_SERVER_KEY]["args"],
            json!(["mcp", "--client", "cursor"])
        );
        let k = read_json(&hooks_path(h));
        assert_eq!(k["version"], 1);
        assert!(
            k["hooks"]["afterAgentResponse"][0]["command"]
                .as_str()
                .unwrap()
                .contains("--client cursor --event stop")
        );
        assert!(install_plan(h, "/opt/fuli").unwrap().is_noop());

        // Removal keeps v1 and the person's own hook.
        let removal = uninstall_plan(h).unwrap();
        apply(&removal, &FakeRunner::default()).unwrap();
        let m = read_json(&mcp_path(h));
        assert!(m["mcpServers"].get(MCP_SERVER_KEY).is_none());
        assert!(m["mcpServers"].get("fuli").is_some());
        let k = read_json(&hooks_path(h));
        assert_eq!(k["hooks"]["stop"][0]["command"], "notify-send done");
        assert!(k["hooks"].get("beforeSubmitPrompt").is_none());
        assert!(uninstall_plan(h).unwrap().is_noop());

        // Undo of an install restores the files as they were.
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
    fn nothing_is_created_when_removing_from_a_machine_without_cursor_config() {
        let home = TempDir::new("cursor-empty");
        assert!(uninstall_plan(home.path()).unwrap().is_noop());
        let plan = install_plan(home.path(), "fuli").unwrap();
        assert_eq!(plan.files.len(), 2);
        assert!(plan.files.iter().all(|f| f.before.is_none()));
    }
}
