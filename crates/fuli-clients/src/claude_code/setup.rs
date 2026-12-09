//! Installing FULI into Claude Code: hooks in `~/.claude/settings.json`, the MCP server
//! through Claude Code's own `claude mcp` command (user scope).
//!
//! The older FULI v1 entries (`mcpServers.fuli`, `lifecycle-hook.js` hooks) are never touched.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{ClaudeCode, ID};
use crate::ClientError;
use crate::config_json::{
    array_entry, object_entry, parse_object, remove_own_entries, render, upsert_own_entry,
};
use crate::hook_event::EVENT_PRE_COMPACT;
use crate::registry::ClientSetup;
use crate::setup_plan::{
    CommandStep, MCP_SERVER_KEY, SetupAction, SetupPlan, hook_command, is_fuli_hook_for, mcp_args,
    normalize_bin, read_optional,
};

/// Claude Code hook events FULI installs, with FULI's `--event` flag for each.
const EVENTS: &[(&str, &str)] = &[
    ("UserPromptSubmit", "prompt"),
    ("PreCompact", EVENT_PRE_COMPACT),
    ("Stop", "stop"),
];

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

/// Where Claude Code keeps user-scope MCP servers (read only; Claude Code writes it).
pub fn user_config_path(home: &Path) -> PathBuf {
    home.join(".claude.json")
}

impl ClientSetup for ClaudeCode {
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
        install_plan(home, fuli_bin)
    }
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError> {
        uninstall_plan(home)
    }
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    plan_settings(&mut plan, home, Some(fuli_bin))?;
    let desired = mcp_spec(fuli_bin);
    match registered_mcp(home)? {
        Some(current) if same_server(&current, &desired) => {}
        Some(current) => {
            plan.commands.push(remove_step(Some(&current)));
            plan.commands.push(add_step(&desired));
        }
        None => plan.commands.push(add_step(&desired)),
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    plan_settings(&mut plan, home, None)?;
    if let Some(current) = registered_mcp(home)? {
        plan.commands.push(remove_step(Some(&current)));
    }
    Ok(plan)
}

fn plan_settings(
    plan: &mut SetupPlan,
    home: &Path,
    fuli_bin: Option<&str>,
) -> Result<(), ClientError> {
    let path = settings_path(home);
    let raw = read_optional(&path)?;
    let root = parse_object(&path, raw.as_deref())?;
    let mut updated = root.clone();
    let command = fuli_bin.map(|bin| move |flag: &str| hook_command(bin, ID, flag));
    set_hooks(
        &path,
        &mut updated,
        ID,
        EVENTS,
        command.as_ref().map(|c| c as &dyn Fn(&str) -> String),
    )?;
    let after = render(raw.as_deref(), &root, updated);
    plan.change_file(path, raw, after);
    Ok(())
}

/// Adds (with `command`, which gives the hook command for an event flag) or removes (without)
/// FULI's hooks in a Claude Code style `hooks` object:
/// `{ "<Event>": [{ "hooks": [{ "type": "command", "command": … }] }] }`. Codex uses the same
/// layout. Only entries whose command is FULI's hook for `client_id` are changed.
pub(crate) fn set_hooks(
    path: &Path,
    root: &mut Map<String, Value>,
    client_id: &str,
    events: &[(&str, &str)],
    command: Option<&dyn Fn(&str) -> String>,
) -> Result<(), ClientError> {
    let is_ours = |e: &Value| {
        e.pointer("/hooks/0/command")
            .and_then(Value::as_str)
            .is_some_and(|c| is_fuli_hook_for(c, client_id))
    };
    match command {
        Some(command) => {
            let hooks = object_entry(path, root, "hooks")?;
            for (event, flag) in events {
                let entries = array_entry(path, hooks, event)?;
                let desired = json!({
                    "hooks": [{ "type": "command", "command": command(flag) }]
                });
                upsert_own_entry(entries, is_ours, desired);
            }
        }
        None => {
            let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
                return Ok(());
            };
            let mut removed_any = false;
            for (event, _) in events {
                let Some(entries) = hooks.get_mut(*event).and_then(Value::as_array_mut) else {
                    continue;
                };
                if remove_own_entries(entries, is_ours) {
                    removed_any = true;
                    if entries.is_empty() {
                        hooks.remove(*event);
                    }
                }
            }
            if removed_any && hooks.is_empty() {
                root.remove("hooks");
            }
        }
    }
    Ok(())
}

fn mcp_spec(fuli_bin: &str) -> Value {
    json!({ "type": "stdio", "command": normalize_bin(fuli_bin), "args": mcp_args(ID) })
}

/// Claude Code may store extra keys (such as `env`); command and args decide.
fn same_server(current: &Value, desired: &Value) -> bool {
    current.get("command") == desired.get("command") && current.get("args") == desired.get("args")
}

/// FULI's own tool server as it is installed for this person, ready to hand to a run
/// that loads no other server. `None` when FULI is not installed in Claude Code.
pub(crate) fn fuli_server_config(home: &Path) -> Option<Value> {
    let server = registered_mcp(home).ok().flatten()?;
    Some(json!({ "mcpServers": { MCP_SERVER_KEY: server } }))
}

fn registered_mcp(home: &Path) -> Result<Option<Value>, ClientError> {
    let path = user_config_path(home);
    let raw = read_optional(&path)?;
    let root = parse_object(&path, raw.as_deref())?;
    Ok(root
        .get("mcpServers")
        .and_then(|s| s.get(MCP_SERVER_KEY))
        .cloned())
}

fn add_args(spec: &Value) -> Vec<String> {
    vec![
        "mcp".into(),
        "add-json".into(),
        "--scope".into(),
        "user".into(),
        MCP_SERVER_KEY.into(),
        spec.to_string(),
    ]
}

fn remove_args() -> Vec<String> {
    ["mcp", "remove", "--scope", "user", MCP_SERVER_KEY]
        .map(String::from)
        .to_vec()
}

fn add_step(spec: &Value) -> CommandStep {
    CommandStep {
        program: super::INFO.program.into(),
        args: add_args(spec),
        undo_args: Some(remove_args()),
    }
}

/// Removing; undo puts back the entry that was there (only `type`, `command`, `args`, `env`).
fn remove_step(current: Option<&Value>) -> CommandStep {
    let restore = current.map(|c| {
        let mut spec = Map::new();
        for key in ["type", "command", "args", "env"] {
            if let Some(v) = c.get(key) {
                spec.insert(key.into(), v.clone());
            }
        }
        add_args(&Value::Object(spec))
    });
    CommandStep {
        program: super::INFO.program.into(),
        args: remove_args(),
        undo_args: restore,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::setup_plan::testkit::{FakeRunner, backups_of};
    use crate::setup_plan::{apply, undo};
    use crate::testutil::TempDir;

    /// Stands in for `claude mcp add-json/remove`: edits the temp home's `.claude.json`.
    fn claude_cli_in(home: &Path, call: &[String]) {
        let path = user_config_path(home);
        let mut root = parse_object(&path, read_optional(&path).unwrap().as_deref()).unwrap();
        let servers = object_entry(&path, &mut root, "mcpServers").unwrap();
        match call.get(2).map(String::as_str) {
            Some("add-json") => {
                servers.insert(
                    MCP_SERVER_KEY.into(),
                    serde_json::from_str(&call[6]).unwrap(),
                );
            }
            Some("remove") => {
                servers.remove(MCP_SERVER_KEY);
            }
            other => panic!("unexpected claude call {other:?}"),
        }
        fs::write(
            &path,
            serde_json::to_string_pretty(&Value::Object(root)).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn hooks_go_into_settings_and_mcp_through_the_claude_cli() {
        let home = TempDir::new("claude-setup");
        let h = home.path();
        fs::create_dir_all(h.join(".claude")).unwrap();
        fs::write(settings_path(h), r#"{ "theme": "light" }"#).unwrap();
        fs::write(
            user_config_path(h),
            r#"{ "mcpServers": { "github": { "command": "gh-mcp" } } }"#,
        )
        .unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.commands.len(), 1);
        assert_eq!(plan.commands[0].program, "claude");
        assert_eq!(plan.commands[0].args[..2], ["mcp", "add-json"]);
        let spec: Value = serde_json::from_str(&plan.commands[0].args[5]).unwrap();
        assert_eq!(spec["args"], json!(["mcp", "--client", "claude-code"]));
        let after: Value = serde_json::from_str(plan.files[0].after.as_deref().unwrap()).unwrap();
        assert!(
            after.get("mcpServers").is_none(),
            "MCP never goes into settings.json"
        );
        assert_eq!(
            after["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
            r#""/opt/fuli" hook --client claude-code --event prompt"#
        );

        let runner = FakeRunner::default();
        let applied = apply(&plan, &runner).unwrap();
        assert_eq!(backups_of(&settings_path(h)).len(), 1);
        for call in runner.calls.borrow().iter() {
            claude_cli_in(h, call);
        }
        // Applying again changes nothing.
        assert!(install_plan(h, "/opt/fuli").unwrap().is_noop());

        // Undo restores settings.json and removes the MCP entry again.
        let undo_runner = FakeRunner::default();
        undo(&applied, &undo_runner).unwrap();
        assert_eq!(
            fs::read_to_string(settings_path(h)).unwrap(),
            r#"{ "theme": "light" }"#
        );
        assert_eq!(undo_runner.calls.borrow()[0][1..3], ["mcp", "remove"]);
    }

    #[test]
    fn remove_keeps_foreign_hooks_and_the_v1_entries() {
        let home = TempDir::new("claude-foreign");
        let h = home.path();
        fs::create_dir_all(h.join(".claude")).unwrap();
        let v1 = "node /opt/old/lifecycle-hook.js --event UserPromptSubmit";
        fs::write(
            settings_path(h),
            json!({ "hooks": {
                "UserPromptSubmit": [ { "hooks": [ { "type": "command", "command": v1 } ] } ],
                "Stop": [ { "hooks": [ { "type": "command", "command": "say done" } ] } ]
            } })
            .to_string(),
        )
        .unwrap();
        fs::write(
            user_config_path(h),
            r#"{ "mcpServers": { "fuli": { "command": "node", "args": ["mcp-server.js"] } } }"#,
        )
        .unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        apply(&plan, &FakeRunner::default()).unwrap();
        let v: Value =
            serde_json::from_str(&fs::read_to_string(settings_path(h)).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 2);

        // A moved binary replaces FULI's entries instead of adding more.
        let moved = install_plan(h, "/new/fuli").unwrap();
        apply(&moved, &FakeRunner::default()).unwrap();
        let v: Value =
            serde_json::from_str(&fs::read_to_string(settings_path(h)).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert!(v.to_string().contains("/new/fuli"));

        let removal = uninstall_plan(h).unwrap();
        assert!(
            removal.commands.is_empty(),
            "v1 `fuli` MCP entry is not FULI NEXT's"
        );
        apply(&removal, &FakeRunner::default()).unwrap();
        let v: Value =
            serde_json::from_str(&fs::read_to_string(settings_path(h)).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"], v1);
        assert!(v["hooks"].get("PreCompact").is_none());
        assert!(uninstall_plan(h).unwrap().is_noop());
    }

    #[test]
    fn a_moved_binary_re_registers_the_mcp_server_and_remove_can_be_undone() {
        let home = TempDir::new("claude-mcp");
        let h = home.path();
        fs::write(
            user_config_path(h),
            json!({ "mcpServers": { MCP_SERVER_KEY: {
                "type": "stdio", "command": "/old/fuli", "args": ["mcp", "--client", "claude-code"], "env": {}
            } } })
            .to_string(),
        )
        .unwrap();
        let same = install_plan(h, "/old/fuli").unwrap();
        assert!(
            same.commands.is_empty(),
            "extra keys like env do not count as a change"
        );
        let moved = install_plan(h, "/new/fuli").unwrap();
        assert_eq!(moved.commands.len(), 2);
        assert_eq!(moved.commands[0].args[1], "remove");
        let restore = moved.commands[0].undo_args.as_ref().unwrap();
        assert!(restore[5].contains("/old/fuli"));
        let removal = uninstall_plan(h).unwrap();
        assert_eq!(removal.commands.len(), 1);
        assert!(removal.commands[0].undo_args.is_some());
    }

    #[test]
    fn a_broken_settings_file_is_reported_not_overwritten() {
        let home = TempDir::new("claude-broken");
        let h = home.path();
        fs::create_dir_all(h.join(".claude")).unwrap();
        fs::write(settings_path(h), "{ not json").unwrap();
        assert!(matches!(
            install_plan(h, "fuli"),
            Err(ClientError::InvalidConfig { .. })
        ));
    }
}
