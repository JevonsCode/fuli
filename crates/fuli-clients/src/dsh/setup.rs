//! Installing FULI's tools into DSH (DeepSeek Harness).
//!
//! DSH starts from a profile (`~/.dsh/profiles/<name>/`), and each profile has the person's
//! own patch file, `cordis.patch.yml`: a YAML list applied over the shipped layers. DSH's
//! guide for bringing another tool server is an `insert` of one `@deepseek-ai/dsh-mcp-client`
//! entry, which is what FULI adds, to every profile that exists. It is added as one marked
//! block at the end of the file, written with the file's own line ending, so the rest of the
//! file keeps its bytes (comments, `!!js` values, CRLF line ends and a missing last line end
//! included) and removal takes exactly that block out again.
//!
//! An entry that patches DSH's own server manager is not used: a patch replaces the
//! manager's whole server list, so it would drop the servers the person set up there.
//! Verified with dsh 0.2.2-rc.5: `--dump-config` shows the inserted entry, and a headless run
//! called FULI's tools through it.

use std::fs;
use std::ops::Range;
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

/// FULI's block: one inserted tool-server entry, as DSH's own guide writes it, with `eol`
/// ending each line so that it matches the rest of the file.
fn block(fuli_bin: &str, eol: &str) -> String {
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
    .replace('\n', eol)
}

/// The line ending the file already uses: that of its first line, or `\n` when it has none.
fn line_ending_of(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// Where FULI's block sits in `text`, in bytes: from the one line end FULI put before it to
/// past the line end of its last line. That line end before it is taken only when it leaves
/// a blank line or nothing follows the block, so an entry the person added after the block
/// never runs into the line above.
fn block_range(text: &str) -> Option<Range<usize>> {
    let mut first = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let next = at + line.len();
        match first {
            None if line.starts_with(BLOCK_BEGIN) => first = Some(at),
            Some(start) if line.starts_with(BLOCK_END) => {
                let before = &text[..start];
                let eol = if before.ends_with("\r\n") {
                    2
                } else {
                    usize::from(before.ends_with('\n'))
                };
                let blank_before = before[..before.len() - eol].ends_with('\n');
                let last = next == text.len();
                let gap = if blank_before || last { eol } else { 0 };
                return Some(start - gap..next);
            }
            _ => {}
        }
        at = next;
    }
    None
}

/// `text` without FULI's block. Every other byte stays as it was.
fn without_block(text: &str) -> String {
    match block_range(text) {
        Some(range) => format!("{}{}", &text[..range.start], &text[range.end..]),
        None => text.to_string(),
    }
}

/// `text` with FULI's block as its last entry. One line end goes before the block: it ends
/// the person's last line, or leaves a blank line when that line already has its own. Taking
/// the block out again ([`without_block`]) takes that line end with it, so the file comes
/// back byte for byte.
fn with_block(text: &str, fuli_bin: &str) -> String {
    let rest = without_block(text);
    let eol = line_ending_of(&rest);
    let gap = if rest.is_empty() { "" } else { eol };
    format!("{rest}{gap}{}", block(fuli_bin, eol))
}

/// A patch file is a YAML list written one entry under another, starting at the left edge
/// (after an optional `---`). A list inside square brackets, an indented list or a mapping
/// cannot take another `- ` entry at its end, so such a file is left alone.
fn is_a_plain_list(path: &Path, text: &str) -> Result<(), ClientError> {
    let theirs = without_block(text);
    let refuse = |line: &str| {
        Err(ClientError::InvalidConfig {
            path: path.to_path_buf(),
            reason: format!("not a list of entries FULI can add to (line: {line})"),
        })
    };
    let mut content = theirs
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    let first = match content.next() {
        Some(l) if l.trim_end() == "---" => content.next(),
        other => other,
    };
    if let Some(line) = first
        && !(line.trim_end() == "-" || line.starts_with("- "))
    {
        return refuse(line);
    }
    let odd = theirs.lines().find(|line| {
        let first = line.chars().next();
        !line.trim().is_empty() && !matches!(first, Some('-' | ' ' | '#' | '\t'))
    });
    match odd {
        None => Ok(()),
        Some(line) => refuse(line),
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
    fn a_dsh_that_never_ran_cannot_be_connected_yet() {
        let home = TempDir::new("dsh-none");
        let plan = install_plan(home.path(), "/opt/fuli").unwrap();
        assert!(plan.files.is_empty() && plan.commands.is_empty());
        assert!(
            !plan.is_noop(),
            "writing nothing is not the same as connected"
        );
        assert_eq!(plan.waiting_for(), Some(SetupNote::DshStartOnceFirst));
        assert!(uninstall_plan(home.path()).unwrap().is_noop());
    }

    #[test]
    fn install_reinstall_and_removal_keep_every_byte_of_theirs() {
        let crlf = THEIRS.replace('\n', "\r\n");
        let cases = [
            ("lf", THEIRS.to_string()),
            ("lf-open-end", THEIRS.trim_end().to_string()),
            ("crlf", crlf.clone()),
            ("crlf-open-end", crlf.trim_end().to_string()),
            ("one-line", "- id: llm-pi-ai".to_string()),
        ];
        for (name, theirs) in cases {
            let home = TempDir::new(&format!("dsh-bytes-{name}"));
            let h = home.path();
            let path = profile(h, "web", &theirs);

            apply(
                &install_plan(h, "/opt/fuli").unwrap(),
                &FakeRunner::default(),
            )
            .unwrap();
            let now = fs::read_to_string(&path).unwrap();
            assert!(now.starts_with(&theirs), "{name}: {now:?}");
            assert_eq!(now.matches(BLOCK_BEGIN).count(), 1, "{name}");
            if theirs.contains("\r\n") {
                assert_eq!(
                    now.matches('\n').count(),
                    now.matches("\r\n").count(),
                    "{name}: FULI's lines end the way the file's own do: {now:?}"
                );
            } else {
                assert!(!now.contains('\r'), "{name}");
            }

            // Running it again changes nothing, so status says connected.
            assert!(install_plan(h, "/opt/fuli").unwrap().is_noop(), "{name}");
            assert!(!uninstall_plan(h).unwrap().is_noop(), "{name}");

            // A moved program rewrites the block, and removal still gives back theirs.
            apply(
                &install_plan(h, "/new/fuli").unwrap(),
                &FakeRunner::default(),
            )
            .unwrap();
            assert!(install_plan(h, "/new/fuli").unwrap().is_noop(), "{name}");
            apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
            assert_eq!(fs::read(&path).unwrap(), theirs.as_bytes(), "{name}");
            assert!(uninstall_plan(h).unwrap().is_noop(), "{name}");
        }
    }

    #[test]
    fn an_entry_added_after_the_block_stays_on_its_own_line() {
        let home = TempDir::new("dsh-after");
        let h = home.path();
        let path = profile(h, "web", "- id: a");
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        let mut now = fs::read_to_string(&path).unwrap();
        now.push_str("- id: b\n");
        fs::write(&path, &now).unwrap();
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "- id: a\n- id: b\n");
    }

    #[test]
    fn only_a_list_that_starts_at_the_left_edge_is_added_to() {
        for refused in [
            "[]\n",
            "  - id: llm-pi-ai\n    config: {}\n",
            " []\n",
            "  key: value\n",
            "# comment\n  - id: x\n",
            "---\n  - id: x\n",
            "-id: x\n",
        ] {
            let home = TempDir::new("dsh-refused");
            let path = profile(home.path(), "web", refused);
            assert!(
                matches!(
                    install_plan(home.path(), "/opt/fuli"),
                    Err(ClientError::InvalidConfig { .. })
                ),
                "{refused:?}"
            );
            assert_eq!(fs::read_to_string(path).unwrap(), refused);
        }
        for accepted in [
            "",
            "# only a comment\n",
            "# first a comment\n\n- id: x\n",
            "---\n- id: x\n",
            "-\n  id: x\n",
            "- id: x\r\n  config: {}\r\n",
        ] {
            let home = TempDir::new("dsh-accepted");
            profile(home.path(), "web", accepted);
            assert!(
                install_plan(home.path(), "/opt/fuli").is_ok(),
                "{accepted:?}"
            );
        }
    }
}
