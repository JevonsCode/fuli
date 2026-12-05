//! Installing FULI into OpenCode: `mcp.fuli-next` in `~/.config/opencode/opencode.json` and a
//! generated plugin at `~/.config/opencode/plugins/fuli.ts` (OpenCode loads every `.ts` file in
//! that folder). The plugin file is FULI's own: it is written whole, and a file of that name
//! that FULI did not write is never overwritten or removed.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::{ID, OpenCode};
use crate::ClientError;
use crate::config_json::{plan_edit, remove_server, upsert_server};
use crate::registry::ClientSetup;
use crate::setup_plan::{
    MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, mcp_args, normalize_bin, read_optional,
};

const PLUGIN_TEMPLATE: &str = include_str!("plugin.ts");
/// The first line of every plugin file FULI writes.
const PLUGIN_MARK: &str = "// FULI for OpenCode.";

fn config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("opencode")
}

pub fn config_path(home: &Path) -> PathBuf {
    config_dir(home).join("opencode.json")
}

pub fn plugin_path(home: &Path) -> PathBuf {
    config_dir(home).join("plugins").join("fuli.ts")
}

/// The plugin with the FULI binary filled in.
pub fn plugin_source(fuli_bin: &str) -> String {
    let bin = serde_json::to_string(&normalize_bin(fuli_bin)).unwrap_or_else(|_| "\"fuli\"".into());
    PLUGIN_TEMPLATE
        .replace("\"__FULI_BIN__\"", &bin)
        // The same name as the MCP server, so this plugin never takes the place of the
        // plugin another FULI install put beside it.
        .replace("__FULI_PLUGIN_ID__", MCP_SERVER_KEY)
}

impl ClientSetup for OpenCode {
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
        install_plan(home, fuli_bin)
    }
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError> {
        uninstall_plan(home)
    }
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    let mut command = vec![json!(normalize_bin(fuli_bin))];
    command.extend(mcp_args(ID).into_iter().map(|a| json!(a)));
    let spec = json!({ "type": "local", "command": command, "enabled": true });
    plan_edit(&mut plan, &config_path(home), false, |path, root| {
        upsert_server(path, root, "mcp", MCP_SERVER_KEY, spec)
    })?;

    let path = plugin_path(home);
    let existing = read_optional(&path)?;
    if let Some(current) = &existing
        && !current.starts_with(PLUGIN_MARK)
    {
        return Err(ClientError::ForeignFile { path });
    }
    let files_before = plan.files.len();
    plan.change_file(path, existing, Some(plugin_source(fuli_bin)));
    if plan.files.len() > files_before {
        plan.notes.push(SetupNote::RestartOpenCode);
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    plan_edit(&mut plan, &config_path(home), true, |_, root| {
        remove_server(root, "mcp", MCP_SERVER_KEY);
        Ok(())
    })?;
    let path = plugin_path(home);
    // Only the file FULI wrote is removed; anything else under that name stays.
    if let Some(current) = read_optional(&path)?
        && current.starts_with(PLUGIN_MARK)
    {
        plan.change_file(path, Some(current), None);
    }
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
    fn plugin_is_generated_with_the_binary_filled_in() {
        let src = plugin_source("/opt/my fuli/fuli");
        assert!(src.starts_with(PLUGIN_MARK));
        assert!(src.contains(r#""/opt/my fuli/fuli""#));
        assert!(!src.contains("__FULI_BIN__"));
        // Its own id, and nothing OpenCode would have to resolve from a package.
        assert!(src.contains(&format!("id: \"{MCP_SERVER_KEY}\"")));
        assert!(!src.contains("__FULI_PLUGIN_ID__"));
        assert!(!src.contains("@opencode/plugin"));
        // Windows paths are written with forward slashes, like the hook commands.
        assert!(plugin_source(r"C:\Tools\fuli.exe").contains(r#""C:/Tools/fuli.exe""#));
    }

    #[test]
    fn mcp_and_plugin_are_added_once_kept_apart_from_other_servers_and_undone() {
        let home = TempDir::new("opencode-setup");
        let h = home.path();
        fs::create_dir_all(config_dir(h)).unwrap();
        let theirs = r#"{"$schema":"https://opencode.ai/config.json","mcp":{"other":{"type":"local","command":["x"]}}}"#;
        fs::write(config_path(h), theirs).unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(plan.notes, [SetupNote::RestartOpenCode]);
        let applied = apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&config_path(h)).len(), 1);
        let v = read_json(&config_path(h));
        assert_eq!(v["mcp"]["other"]["command"][0], "x");
        assert_eq!(
            v["mcp"][MCP_SERVER_KEY],
            json!({"type":"local","command":["/opt/fuli","mcp","--client","opencode"],"enabled":true})
        );
        assert!(
            fs::read_to_string(plugin_path(h))
                .unwrap()
                .starts_with(PLUGIN_MARK)
        );

        // Idempotent: nothing to do, no note.
        let again = install_plan(h, "/opt/fuli").unwrap();
        assert!(again.is_noop() && again.notes.is_empty());

        // Undo restores the person's file and removes the created plugin.
        undo(&applied, &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(config_path(h)).unwrap(), theirs);
        assert!(!plugin_path(h).exists());

        // Install then uninstall keeps the other server and deletes FULI's plugin.
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        let v = read_json(&config_path(h));
        assert!(v["mcp"].get(MCP_SERVER_KEY).is_none());
        assert_eq!(v["mcp"]["other"]["command"][0], "x");
        assert!(!plugin_path(h).exists());
        assert!(uninstall_plan(h).unwrap().is_noop());
    }

    #[test]
    fn a_plugin_file_fuli_did_not_write_is_never_overwritten_or_removed() {
        let home = TempDir::new("opencode-foreign");
        let h = home.path();
        fs::create_dir_all(plugin_path(h).parent().unwrap()).unwrap();
        fs::write(plugin_path(h), "export default {}\n").unwrap();
        assert!(matches!(
            install_plan(h, "/opt/fuli"),
            Err(ClientError::ForeignFile { .. })
        ));
        assert!(uninstall_plan(h).unwrap().is_noop());
        assert_eq!(
            fs::read_to_string(plugin_path(h)).unwrap(),
            "export default {}\n"
        );
    }

    #[test]
    fn a_moved_binary_rewrites_the_plugin() {
        let home = TempDir::new("opencode-moved");
        let h = home.path();
        apply(
            &install_plan(h, "/old/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        let plan = install_plan(h, "/new/fuli").unwrap();
        assert_eq!(plan.files.len(), 2);
        apply(&plan, &FakeRunner::default()).unwrap();
        assert!(
            fs::read_to_string(plugin_path(h))
                .unwrap()
                .contains("\"/new/fuli\"")
        );
        assert_eq!(backups_of(&plugin_path(h)).len(), 1);
    }
}
