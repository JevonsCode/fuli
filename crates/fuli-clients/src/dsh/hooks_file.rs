//! FULI's hooks file for DSH, and whether a DSH profile can run it.
//!
//! DSH runs Claude Code style hooks only through DeepSeek's bridge package
//! (`@deepseek-ai/dsh-hooks-claude-code`), which the person installs into a profile's own
//! `node_modules`. The bridge reads one hooks file named by its `configPath`; FULI's is
//! `~/.dsh/fuli-next-hooks.json`, a file of FULI's own that setup writes whole and removal
//! deletes. It holds `UserPromptSubmit` (records the message, may add FULI's lines) and `Stop`
//! (closes the turn). `SessionStart` is left out: no other client has FULI's hook there.
//!
//! The bridge runs each command through DSH's shell, which is PowerShell on Windows.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::ID;
use crate::setup_plan::{HookShell, hook_command_in};

/// The npm package that runs Claude Code style hooks inside DSH.
pub const BRIDGE_PACKAGE: &str = "@deepseek-ai/dsh-hooks-claude-code";
/// The `id` of the profile entry that turns the bridge on.
pub const BRIDGE_ENTRY_ID: &str = "fuli-next-hooks";
const FILE_NAME: &str = "fuli-next-hooks.json";
/// Each hook gets this many seconds; without it the bridge would wait ten minutes. FULI's
/// hook itself gives up on the service after a second and a half.
const HOOK_TIMEOUT_SECS: u64 = 30;
/// DSH's (Claude Code's) event names, with FULI's `--event` flag for each.
const EVENTS: [(&str, &str); 2] = [("UserPromptSubmit", "prompt"), ("Stop", "stop")];

pub fn path(home: &Path) -> PathBuf {
    home.join(".dsh").join(FILE_NAME)
}

/// The bridge package is installed in this profile folder, so the profile can load it.
pub fn profile_has_bridge(profile_dir: &Path) -> bool {
    BRIDGE_PACKAGE
        .split('/')
        .fold(profile_dir.join("node_modules"), |dir, part| dir.join(part))
        .join("package.json")
        .is_file()
}

/// The whole file, for this system's shell.
pub fn content(fuli_bin: &str) -> String {
    content_in(HookShell::powershell_on_windows(), fuli_bin)
}

fn content_in(shell: HookShell, fuli_bin: &str) -> String {
    let hooks: serde_json::Map<String, Value> = EVENTS
        .iter()
        .map(|(event, flag)| {
            let command = hook_command_in(shell, fuli_bin, ID, flag);
            let entry = json!([{ "hooks": [{
                "type": "command",
                "command": command,
                "timeout": HOOK_TIMEOUT_SECS,
            }] }]);
            (event.to_string(), entry)
        })
        .collect();
    let file = json!({ "hooks": hooks });
    serde_json::to_string_pretty(&file).unwrap_or_default() + "\n"
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn the_file_holds_the_prompt_and_stop_hooks_for_dsh() {
        let text = content_in(HookShell::Plain, "/opt/fuli");
        assert!(text.ends_with("}\n"));
        let v: Value = serde_json::from_str(&text).unwrap();
        let mut events: Vec<&String> = v["hooks"].as_object().unwrap().keys().collect();
        events.sort();
        assert_eq!(events, ["Stop", "UserPromptSubmit"]);
        let prompt = &v["hooks"]["UserPromptSubmit"][0]["hooks"][0];
        assert_eq!(prompt["type"], "command");
        assert_eq!(
            prompt["command"],
            r#""/opt/fuli" hook --client dsh --event prompt"#
        );
        assert_eq!(prompt["timeout"], 30);
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0]["command"],
            r#""/opt/fuli" hook --client dsh --event stop"#
        );
        let pwsh: Value = serde_json::from_str(&content_in(
            HookShell::PowerShell,
            r"C:\Program Files\FULI NEXT\fuli.exe",
        ))
        .unwrap();
        assert_eq!(
            pwsh["hooks"]["Stop"][0]["hooks"][0]["command"],
            "& 'C:/Program Files/FULI NEXT/fuli.exe' hook --client dsh --event stop"
        );
    }

    #[test]
    fn a_profile_has_the_bridge_only_when_its_package_is_installed_there() {
        let dir = TempDir::new("dsh-bridge");
        let profile = dir.path().join("web");
        let package = profile
            .join("node_modules")
            .join("@deepseek-ai")
            .join("dsh-hooks-claude-code");
        fs::create_dir_all(&package).unwrap();
        assert!(
            !profile_has_bridge(&profile),
            "an empty folder is not a package"
        );
        fs::write(package.join("package.json"), "{}").unwrap();
        assert!(profile_has_bridge(&profile));
        assert!(!profile_has_bridge(&dir.path().join("headless")));
    }
}
