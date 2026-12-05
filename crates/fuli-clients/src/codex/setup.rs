//! Installing FULI into Codex: `[mcp_servers.fuli-next]` and `[features] hooks = true` in
//! `~/.codex/config.toml`, hooks in `~/.codex/hooks.json`. On Windows Codex runs a hook
//! command in PowerShell, so the command is written the way PowerShell runs a program.
//!
//! An explicit `hooks = false` is the person's choice and stays. The older FULI v1
//! `[mcp_servers.fuli]` table is never touched.

use std::path::{Path, PathBuf};

use super::{Codex, ID};
use crate::ClientError;
use crate::claude_code::setup::set_hooks;
use crate::config_json::{parse_object, render};
use crate::hook_event::EVENT_PRE_COMPACT;
use crate::registry::ClientSetup;
use crate::setup_plan::{
    HookShell, MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, hook_command_in, normalize_bin,
    read_optional,
};

/// Codex hook events FULI installs (Claude Code's names), with FULI's `--event` flag.
const EVENTS: &[(&str, &str)] = &[
    ("UserPromptSubmit", "prompt"),
    ("Stop", "stop"),
    ("PreCompact", EVENT_PRE_COMPACT),
];

pub fn config_path(home: &Path) -> PathBuf {
    home.join(".codex").join("config.toml")
}

pub fn hooks_path(home: &Path) -> PathBuf {
    home.join(".codex").join("hooks.json")
}

/// The shell Codex runs hook commands in on this system.
fn hook_shell() -> HookShell {
    if cfg!(windows) {
        HookShell::PowerShell
    } else {
        HookShell::Plain
    }
}

impl ClientSetup for Codex {
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
        install_plan(home, fuli_bin)
    }
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError> {
        uninstall_plan(home)
    }
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    let path = config_path(home);
    let raw = read_optional(&path)?;
    let with_feature = ensure_hooks_feature(raw.as_deref().unwrap_or(""));
    let after = upsert_mcp_block(&with_feature, fuli_bin);
    plan.change_file(path, raw, Some(after));
    let hooks_changed = plan_hooks(&mut plan, home, Some((fuli_bin, hook_shell())))?;
    if hooks_changed {
        plan.notes.push(SetupNote::CodexTrustNewHooks);
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    let path = config_path(home);
    if let Some(raw) = read_optional(&path)? {
        let after = remove_mcp_block(&raw);
        plan.change_file(path, Some(raw), Some(after));
    }
    plan_hooks(&mut plan, home, None)?;
    Ok(plan)
}

/// Adds FULI's hooks (with the binary and the shell that will run them) or removes them
/// (without). Returns whether the hooks file changes.
fn plan_hooks(
    plan: &mut SetupPlan,
    home: &Path,
    install: Option<(&str, HookShell)>,
) -> Result<bool, ClientError> {
    let path = hooks_path(home);
    let raw = read_optional(&path)?;
    if install.is_none() && raw.is_none() {
        return Ok(false);
    }
    let root = parse_object(&path, raw.as_deref())?;
    let mut updated = root.clone();
    let command =
        install.map(|(bin, shell)| move |flag: &str| hook_command_in(shell, bin, ID, flag));
    set_hooks(
        &path,
        &mut updated,
        ID,
        EVENTS,
        command.as_ref().map(|c| c as &dyn Fn(&str) -> String),
    )?;
    let after = render(raw.as_deref(), &root, updated);
    let changed = after != raw;
    plan.change_file(path, raw, after);
    Ok(changed)
}

/// The table header with any trailing comment removed: `[a.b] # note` → `[a.b]`.
fn header_of(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}

fn own_header() -> String {
    format!("[mcp_servers.{MCP_SERVER_KEY}]")
}

/// Lines `[start, end)` of FULI's table and the blank lines before the next table; with
/// `with_sub_tables`, its own sub-tables (such as `.env`) too.
fn own_block(lines: &[&str], with_sub_tables: bool) -> Option<(usize, usize)> {
    let header = own_header();
    let sub = format!("[mcp_servers.{MCP_SERVER_KEY}.");
    let start = lines.iter().position(|l| header_of(l) == header)?;
    let end = lines[start + 1..]
        .iter()
        .position(|l| {
            let h = header_of(l);
            h.starts_with('[') && !(with_sub_tables && h.starts_with(&sub))
        })
        .map_or(lines.len(), |i| start + 1 + i);
    Some((start, end))
}

fn desired_block(fuli_bin: &str) -> Vec<String> {
    let bin = normalize_bin(fuli_bin).replace('"', "\\\"");
    vec![
        own_header(),
        format!("command = \"{bin}\""),
        format!("args = [\"mcp\", \"--client\", \"{ID}\"]"),
    ]
}

fn join_lines(lines: &[String], trailing_newline: bool) -> String {
    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Adds FULI's MCP table, or rewrites it in place when it differs (sub-tables the person
/// added, such as `.env`, stay).
fn upsert_mcp_block(existing: &str, fuli_bin: &str) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let desired = desired_block(fuli_bin);
    match own_block(&lines, false) {
        Some((start, end)) => {
            let mut body_end = end;
            while body_end > start && lines[body_end - 1].trim().is_empty() {
                body_end -= 1;
            }
            let current: Vec<&str> = lines[start..body_end]
                .iter()
                .map(|l| l.trim_end())
                .collect();
            if current == desired {
                return existing.to_string();
            }
            let mut out: Vec<String> = lines[..start].iter().map(|s| s.to_string()).collect();
            out.extend(desired);
            out.extend(lines[body_end..].iter().map(|s| s.to_string()));
            join_lines(&out, existing.ends_with('\n'))
        }
        None => {
            let block = join_lines(&desired, true);
            if existing.trim().is_empty() {
                block
            } else if existing.ends_with('\n') {
                format!("{existing}\n{block}")
            } else {
                format!("{existing}\n\n{block}")
            }
        }
    }
}

/// Removes FULI's MCP table and nothing else.
fn remove_mcp_block(existing: &str) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let Some((start, end)) = own_block(&lines, true) else {
        return existing.to_string();
    };
    let out: Vec<String> = lines[..start]
        .iter()
        .chain(lines[end..].iter())
        .map(|s| s.to_string())
        .collect();
    let joined = out.join("\n").trim_end().to_string();
    if joined.is_empty() {
        joined
    } else {
        format!("{joined}\n")
    }
}

/// Codex runs hooks only with `[features] hooks = true`. Adds it when missing; an explicit
/// `hooks = false` is the person's choice and stays.
fn ensure_hooks_feature(existing: &str) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let Some(h) = lines.iter().position(|l| header_of(l) == "[features]") else {
        let sep = if existing.trim().is_empty() {
            ""
        } else if existing.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        return format!("{existing}{sep}[features]\nhooks = true\n");
    };
    let section_end = lines[h + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| h + 1 + i);
    let has_key = lines[h + 1..section_end]
        .iter()
        .any(|l| l.split('=').next().is_some_and(|k| k.trim() == "hooks"));
    if has_key {
        return existing.to_string();
    }
    let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    out.insert(h + 1, "hooks = true".into());
    join_lines(&out, existing.ends_with('\n'))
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
    fn config_and_hooks_are_added_once_and_undo_restores_both() {
        let home = TempDir::new("codex-setup");
        let h = home.path();
        fs::create_dir_all(h.join(".codex")).unwrap();
        fs::write(config_path(h), "model = \"o3\"\n\n[other]\nkey = 1\n").unwrap();
        fs::write(
            hooks_path(h),
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"rex start"}]}]}}"#,
        )
        .unwrap();

        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(plan.notes, [SetupNote::CodexTrustNewHooks]);
        let applied = apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&config_path(h)).len(), 1);
        assert_eq!(backups_of(&hooks_path(h)).len(), 1);
        let toml = fs::read_to_string(config_path(h)).unwrap();
        assert!(toml.contains("[features]\nhooks = true"));
        assert!(toml.contains(
            "[mcp_servers.fuli-next]\ncommand = \"/opt/fuli\"\nargs = [\"mcp\", \"--client\", \"codex\"]\n"
        ));
        assert!(toml.contains("[other]\nkey = 1"));
        let v = read_json(&hooks_path(h));
        assert_eq!(v["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
        assert!(
            v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("hook --client codex --event prompt")
        );

        let again = install_plan(h, "/opt/fuli").unwrap();
        assert!(again.is_noop(), "{again:?}");
        assert!(again.notes.is_empty());

        undo(&applied, &FakeRunner::default()).unwrap();
        assert_eq!(
            fs::read_to_string(config_path(h)).unwrap(),
            "model = \"o3\"\n\n[other]\nkey = 1\n"
        );
        assert_eq!(
            read_json(&hooks_path(h))["hooks"]
                .as_object()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_moved_binary_rewrites_in_place_and_remove_keeps_foreign_entries() {
        let home = TempDir::new("codex-foreign");
        let h = home.path();
        fs::create_dir_all(h.join(".codex")).unwrap();
        fs::write(
            config_path(h),
            "[mcp_servers.fuli] # v1\ncommand = \"node\"\n",
        )
        .unwrap();
        fs::write(
            hooks_path(h),
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#,
        )
        .unwrap();
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        apply(
            &install_plan(h, "/new/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        let toml = fs::read_to_string(config_path(h)).unwrap();
        assert_eq!(toml.matches("[mcp_servers.fuli-next]").count(), 1);
        assert!(toml.contains("/new/fuli") && !toml.contains("/opt/fuli"));
        let v = read_json(&hooks_path(h));
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);

        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        let toml = fs::read_to_string(config_path(h)).unwrap();
        assert!(toml.contains("[mcp_servers.fuli] # v1\ncommand = \"node\""));
        assert!(!toml.contains(MCP_SERVER_KEY));
        let v = read_json(&hooks_path(h));
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert!(v["hooks"].get("UserPromptSubmit").is_none());
        assert!(uninstall_plan(h).unwrap().is_noop());
    }

    #[test]
    fn a_powershell_hook_command_replaces_the_plain_one_in_place() {
        let home = TempDir::new("codex-shell");
        let h = home.path();
        let mut plan = SetupPlan::new(ID, SetupAction::Install);
        plan_hooks(&mut plan, h, Some(("/opt/my fuli", HookShell::Plain))).unwrap();
        apply(&plan, &FakeRunner::default()).unwrap();
        let mut plan = SetupPlan::new(ID, SetupAction::Install);
        let changed =
            plan_hooks(&mut plan, h, Some(("/opt/my fuli", HookShell::PowerShell))).unwrap();
        assert!(changed);
        apply(&plan, &FakeRunner::default()).unwrap();
        let v = read_json(&hooks_path(h));
        for (event, flag) in EVENTS {
            let entries = v["hooks"][*event].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{event}");
            assert_eq!(
                entries[0]["hooks"][0]["command"],
                format!("& '/opt/my fuli' hook --client codex --event {flag}")
            );
        }
    }

    #[test]
    fn toml_edits_keep_neighbouring_tables() {
        // A v1 table with a trailing comment right after FULI's block survives removal.
        let raw = "[mcp_servers.fuli-next] # v2\ncommand = \"fuli\"\n[mcp_servers.fuli-next.env]\nA = \"1\"\n\n[mcp_servers.fuli] # v1\ncommand = \"node\"\n";
        let out = remove_mcp_block(raw);
        assert_eq!(out, "[mcp_servers.fuli] # v1\ncommand = \"node\"\n");
        assert_eq!(
            ensure_hooks_feature("[features]\nhooks = false\n"),
            "[features]\nhooks = false\n"
        );
        assert_eq!(
            ensure_hooks_feature("[features]\nimage = 1\n[x]\n"),
            "[features]\nhooks = true\nimage = 1\n[x]\n"
        );
        assert_eq!(ensure_hooks_feature(""), "[features]\nhooks = true\n");
        let quoted = upsert_mcp_block("", r#"C:\Program Files\fuli "x".exe"#);
        assert!(quoted.contains(r#"command = "C:/Program Files/fuli \"x\".exe""#));
    }
}
