//! Installing FULI's tools into DSH (DeepSeek Harness).
//!
//! DSH starts from a profile (`~/.dsh/profiles/<name>/`), and each profile has the person's
//! own patch file, `cordis.patch.yml`: a YAML list applied over the shipped layers. DSH's
//! guide for bringing another tool server is an `insert` of one `@deepseek-ai/dsh-mcp-client`
//! entry, which is what FULI adds, to every profile that exists. It is added as one marked
//! block at the end of the file, so the rest of the file keeps its bytes (comments and
//! `!!js` values included) and removal takes exactly that block out again.
//!
//! An entry that patches DSH's own server manager is not used: a patch replaces the
//! manager's whole server list, so it would drop the servers the person set up there.
//! Verified with dsh 0.2.2-rc.5: `--dump-config` shows the inserted entry, and a headless run
//! called FULI's tools through it.

use std::fs;
use std::path::{Path, PathBuf};

use super::{Dsh, ID};
use crate::ClientError;
use crate::registry::ClientSetup;
use crate::setup_plan::{
    MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, mcp_args, normalize_bin, read_optional,
};

const PATCH_FILE: &str = "cordis.patch.yml";
/// The first and last line of FULI's block. Only lines between them are FULI's.
const BLOCK_BEGIN: &str = "# >>> fuli-next";
const BLOCK_END: &str = "# <<< fuli-next";

pub fn profiles_dir(home: &Path) -> PathBuf {
    home.join(".dsh").join("profiles")
}

/// Every profile's patch file, in name order. A profile DSH has not created yet has none.
fn patch_files(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(profiles_dir(home)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join(PATCH_FILE))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

/// FULI's block: one inserted tool-server entry, as DSH's own guide writes it.
fn block(fuli_bin: &str) -> String {
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let args: Vec<String> = mcp_args(ID).iter().map(|a| quoted(a)).collect();
    format!(
        "{BLOCK_BEGIN}: FULI's tools. Written by `fuli setup`; `fuli setup --client dsh --uninstall` removes it.\n\
         - insert:\n\
         \x20   - id: {MCP_SERVER_KEY}\n\
         \x20     name: '@deepseek-ai/dsh-mcp-client'\n\
         \x20     config:\n\
         \x20       serverName: {MCP_SERVER_KEY}\n\
         \x20       transport: stdio\n\
         \x20       command: {command}\n\
         \x20       args: [{args}]\n\
         \x20       env: {{}}\n\
         \x20       cwd: !!js process.cwd()\n\
         {BLOCK_END}\n",
        command = quoted(&normalize_bin(fuli_bin)),
        args = args.join(", "),
    )
}

/// The lines of FULI's block in `text`: `(first, one past last)`.
fn block_lines(lines: &[&str]) -> Option<(usize, usize)> {
    let first = lines.iter().position(|l| l.starts_with(BLOCK_BEGIN))?;
    let last = lines[first..]
        .iter()
        .position(|l| l.starts_with(BLOCK_END))?;
    Some((first, first + last + 1))
}

/// `text` without FULI's block (and without the blank line FULI put before it).
fn without_block(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let Some((first, end)) = block_lines(&lines) else {
        return text.to_string();
    };
    let mut kept: Vec<&str> = lines[..first].to_vec();
    if kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    kept.extend_from_slice(&lines[end..]);
    if kept.is_empty() {
        return String::new();
    }
    format!("{}\n", kept.join("\n"))
}

/// `text` with FULI's block as its last entry.
fn with_block(text: &str, fuli_bin: &str) -> String {
    let rest = without_block(text);
    let gap = if rest.trim().is_empty() { "" } else { "\n" };
    format!("{rest}{gap}{}", block(fuli_bin))
}

/// A patch file is a YAML list written one entry under another. A list written inside
/// square brackets cannot take another entry at its end, so it is left alone.
fn is_a_plain_list(path: &Path, text: &str) -> Result<(), ClientError> {
    let theirs = without_block(text);
    let odd = theirs.lines().find(|line| {
        let first = line.chars().next();
        !line.trim().is_empty() && !matches!(first, Some('-' | ' ' | '#' | '\t'))
    });
    match odd {
        None => Ok(()),
        Some(line) => Err(ClientError::InvalidConfig {
            path: path.to_path_buf(),
            reason: format!("not a list of entries FULI can add to (line: {line})"),
        }),
    }
}

impl ClientSetup for Dsh {
    fn install_plan(&self, home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
        install_plan(home, fuli_bin)
    }
    fn uninstall_plan(&self, home: &Path) -> Result<SetupPlan, ClientError> {
        uninstall_plan(home)
    }
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    let files = patch_files(home);
    if files.is_empty() {
        plan.notes.push(SetupNote::DshStartOnceFirst);
        return Ok(plan);
    }
    for path in files {
        let before = read_optional(&path)?.unwrap_or_default();
        is_a_plain_list(&path, &before)?;
        let after = with_block(&before, fuli_bin);
        plan.change_file(path, Some(before), Some(after));
    }
    if !plan.files.is_empty() {
        plan.notes.push(SetupNote::RestartDsh);
    }
    Ok(plan)
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    for path in patch_files(home) {
        let before = read_optional(&path)?.unwrap_or_default();
        let after = without_block(&before);
        plan.change_file(path, Some(before), Some(after));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_plan::testkit::{FakeRunner, backups_of};
    use crate::setup_plan::{apply, undo};
    use crate::testutil::TempDir;

    const THEIRS: &str = "# Your patch layer for this dsh profile.\n\
        - id: llm-pi-ai\n\
        \x20 config:\n\
        \x20   providers:\n\
        \x20     mine:\n\
        \x20       baseURL: !!js process.env.MY_URL\n";

    fn profile(home: &Path, name: &str, content: &str) -> PathBuf {
        let dir = profiles_dir(home).join(name);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(PATCH_FILE);
        fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn the_tools_are_one_marked_entry_at_the_end_of_every_profile_and_come_out_again() {
        let home = TempDir::new("dsh-setup");
        let h = home.path();
        let web = profile(h, "web", THEIRS);
        let headless = profile(h, "headless", "");
        // A folder DSH has not made a patch file for is not a profile yet.
        fs::create_dir_all(profiles_dir(h).join("half-made")).unwrap();

        let plan = install_plan(h, r"C:\Program Files\FULI NEXT\fuli.exe").unwrap();
        assert_eq!(plan.files.len(), 2);
        assert_eq!(plan.notes, [SetupNote::RestartDsh]);
        let applied = apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(backups_of(&web).len(), 1);

        let now = fs::read_to_string(&web).unwrap();
        assert!(now.starts_with(THEIRS), "their entries keep their bytes");
        let ours = &now[THEIRS.len()..];
        assert!(ours.starts_with("\n# >>> fuli-next"));
        assert!(ours.contains(
            "- insert:\n    - id: fuli-next\n      name: '@deepseek-ai/dsh-mcp-client'\n"
        ));
        assert!(ours.contains("        serverName: fuli-next\n        transport: stdio\n"));
        assert!(ours.contains(r#"        command: "C:/Program Files/FULI NEXT/fuli.exe""#));
        assert!(ours.contains(r#"        args: ["mcp", "--client", "dsh"]"#));
        assert!(ours.ends_with("# <<< fuli-next\n"));
        assert!(
            fs::read_to_string(&headless)
                .unwrap()
                .starts_with("# >>> fuli-next")
        );

        // Idempotent: nothing to do, no note.
        let again = install_plan(h, r"C:\Program Files\FULI NEXT\fuli.exe").unwrap();
        assert!(again.is_noop() && again.notes.is_empty());

        // A moved program rewrites the block in place, once.
        let moved = install_plan(h, "/opt/fuli").unwrap();
        apply(&moved, &FakeRunner::default()).unwrap();
        let now = fs::read_to_string(&web).unwrap();
        assert_eq!(now.matches(BLOCK_BEGIN).count(), 1);
        assert!(now.contains(r#"command: "/opt/fuli""#));

        // Removal takes exactly the block out.
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(&web).unwrap(), THEIRS);
        assert_eq!(fs::read_to_string(&headless).unwrap(), "");
        assert!(uninstall_plan(h).unwrap().is_noop());

        // Undo of the first install is the same as never installing.
        fs::write(&web, THEIRS).unwrap();
        fs::write(&headless, "").unwrap();
        let applied_again = apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        );
        undo(&applied_again.unwrap(), &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(&web).unwrap(), THEIRS);
        drop(applied);
    }

    #[test]
    fn a_dsh_that_never_ran_has_no_profile_to_add_to() {
        let home = TempDir::new("dsh-none");
        let plan = install_plan(home.path(), "/opt/fuli").unwrap();
        assert!(plan.is_noop());
        assert_eq!(plan.notes, [SetupNote::DshStartOnceFirst]);
        assert!(uninstall_plan(home.path()).unwrap().is_noop());
    }

    #[test]
    fn a_list_written_in_brackets_is_left_alone() {
        let home = TempDir::new("dsh-brackets");
        let path = profile(home.path(), "web", "[]\n");
        assert!(matches!(
            install_plan(home.path(), "/opt/fuli"),
            Err(ClientError::InvalidConfig { .. })
        ));
        assert_eq!(fs::read_to_string(path).unwrap(), "[]\n");
    }
}
