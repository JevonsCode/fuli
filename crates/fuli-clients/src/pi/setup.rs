//! Installing FULI into pi: `mcpServers.fuli-next` in `~/.pi/agent/mcp.json` (the file
//! `pi mcp add` writes) and a generated extension at `~/.pi/agent/extensions/fuli-next.ts`
//! (pi loads every `.ts` file in that folder). The extension file is FULI's own: it is
//! written whole, and a file of that name that FULI did not write is never overwritten or
//! removed. Verified with pi 1.8.0.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::{ID, Pi};
use crate::ClientError;
use crate::config_json::{plan_edit, remove_server, upsert_server};
use crate::registry::ClientSetup;
use crate::setup_plan::{
    MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, mcp_args, normalize_bin, read_optional,
};

const EXTENSION_TEMPLATE: &str = include_str!("extension.ts");
/// The first line of every extension file FULI writes.
const EXTENSION_MARK: &str = "// FULI for pi.";

fn agent_dir(home: &Path) -> PathBuf {
    home.join(".pi").join("agent")
}

pub fn mcp_path(home: &Path) -> PathBuf {
    agent_dir(home).join("mcp.json")
}

pub fn extension_path(home: &Path) -> PathBuf {
    agent_dir(home)
        .join("extensions")
        .join(format!("{MCP_SERVER_KEY}.ts"))
}

/// The extension with the FULI binary filled in.
pub fn extension_source(fuli_bin: &str) -> String {
    let bin = serde_json::to_string(&normalize_bin(fuli_bin)).unwrap_or_else(|_| "\"fuli\"".into());
    EXTENSION_TEMPLATE.replace("\"__FULI_BIN__\"", &bin)
}

impl ClientSetup for Pi {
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
    plan_edit(&mut plan, &mcp_path(home), false, |path, root| {
        upsert_server(path, root, "mcpServers", MCP_SERVER_KEY, spec)
    })?;

    let path = extension_path(home);
    let existing = read_optional(&path)?;
    if let Some(current) = &existing
        && !current.starts_with(EXTENSION_MARK)
    {
        return Err(ClientError::ForeignFile { path });
    }
    let files_before = plan.files.len();
    plan.change_file(path, existing, Some(extension_source(fuli_bin)));
    if plan.files.len() > files_before {
        plan.notes.push(SetupNote::RestartPi);
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    plan_edit(&mut plan, &mcp_path(home), true, |_, root| {
        remove_server(root, "mcpServers", MCP_SERVER_KEY);
        Ok(())
    })?;
    let path = extension_path(home);
    // Only the file FULI wrote is removed; anything else under that name stays.
    if let Some(current) = read_optional(&path)?
        && current.starts_with(EXTENSION_MARK)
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
    fn the_extension_is_generated_with_the_binary_filled_in() {
        let src = extension_source("/opt/my fuli/fuli");
        assert!(src.starts_with(EXTENSION_MARK));
        assert!(src.contains(r#""/opt/my fuli/fuli""#));
        assert!(!src.contains("__FULI_BIN__"));
        // Nothing pi would have to resolve from a package.
        assert!(!src.contains("@earendil-works"));
        // Windows paths are written with forward slashes, like the hook commands.
        assert!(extension_source(r"C:\Tools\fuli.exe").contains(r#""C:/Tools/fuli.exe""#));
        // A console program started from a window must not flash a console of its own.
        assert_eq!(src.matches("windowsHide: true").count(), 2);
    }

    #[test]
    fn tools_and_extension_are_added_once_kept_apart_from_other_servers_and_undone() {
        let home = TempDir::new("pi-setup");
        let h = home.path();
        fs::create_dir_all(agent_dir(h)).unwrap();
        let theirs = r#"{"mcpServers":{"other":{"command":"x"}}}"#;
        fs::write(mcp_path(h), theirs).unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(plan.notes, [SetupNote::RestartPi]);
        let applied = apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&mcp_path(h)).len(), 1);
        let v = read_json(&mcp_path(h));
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            v["mcpServers"][MCP_SERVER_KEY],
            json!({"command":"/opt/fuli","args":["mcp","--client","pi"]})
        );
        assert!(
            fs::read_to_string(extension_path(h))
                .unwrap()
                .starts_with(EXTENSION_MARK)
        );

        // Idempotent: nothing to do, no note.
        let again = install_plan(h, "/opt/fuli").unwrap();
        assert!(again.is_noop() && again.notes.is_empty());

        // Undo restores the person's file and removes the created extension.
        undo(&applied, &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(mcp_path(h)).unwrap(), theirs);
        assert!(!extension_path(h).exists());

        // Install then uninstall keeps the other server and deletes FULI's extension.
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        let v = read_json(&mcp_path(h));
        assert!(v["mcpServers"].get(MCP_SERVER_KEY).is_none());
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert!(!extension_path(h).exists());
        assert!(uninstall_plan(h).unwrap().is_noop());
    }

    #[test]
    fn an_extension_file_fuli_did_not_write_is_never_overwritten_or_removed() {
        let home = TempDir::new("pi-foreign");
        let h = home.path();
        fs::create_dir_all(extension_path(h).parent().unwrap()).unwrap();
        fs::write(extension_path(h), "export default function () {}\n").unwrap();
        assert!(matches!(
            install_plan(h, "/opt/fuli"),
            Err(ClientError::ForeignFile { .. })
        ));
        assert!(uninstall_plan(h).unwrap().is_noop());
        assert_eq!(
            fs::read_to_string(extension_path(h)).unwrap(),
            "export default function () {}\n"
        );
    }
}
