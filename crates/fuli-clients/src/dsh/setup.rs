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
//!
//! In a profile that has DeepSeek's hook bridge installed ([`hooks_file`]), the same block
//! also inserts the bridge with FULI's hooks file, and setup writes that file. A profile
//! without the bridge gets FULI's tools only, and setup says so. So does a profile whose own
//! lines already load the bridge (an entry named after its package, with the person's own
//! hooks file): FULI does not add a second one there. The bridge entry follows the
//! shape of the bridge's own guide; unlike the tool entry it was not checked with
//! `--dump-config`.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::hooks_file::{self, BRIDGE_ENTRY_ID, BRIDGE_PACKAGE};
use super::{Dsh, ID};
use crate::ClientError;
use crate::registry::ClientSetup;
use crate::setup_plan::{
    HooksState, MCP_SERVER_KEY, SetupAction, SetupNote, SetupPlan, mcp_args, normalize_bin,
    read_optional,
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

/// A YAML double-quoted string (JSON's quoting is valid YAML).
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// FULI's block: one inserted tool-server entry, as DSH's own guide writes it, and, when
/// `hooks_file` is given, the hook bridge reading that file. `eol` ends each line so that it
/// matches the rest of the file.
fn block(fuli_bin: &str, hooks_file: Option<&str>, eol: &str) -> String {
    let args: Vec<String> = mcp_args(ID).iter().map(|a| quoted(a)).collect();
    let (what, bridge) = match hooks_file {
        Some(path) => (
            "FULI's tools and hooks",
            format!(
                "\x20   - id: {BRIDGE_ENTRY_ID}\n\
                 \x20     name: '{BRIDGE_PACKAGE}'\n\
                 \x20     config:\n\
                 \x20       configPath: {path}\n",
                path = quoted(path),
            ),
        ),
        None => ("FULI's tools", String::new()),
    };
    format!(
        "{BLOCK_BEGIN}: {what}. Written by `fuli setup`; `fuli setup --client dsh --uninstall` removes it.\n\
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
         {bridge}\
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
fn with_block(text: &str, fuli_bin: &str, hooks_file: Option<&str>) -> String {
    let rest = without_block(text);
    let eol = line_ending_of(&rest);
    let gap = if rest.is_empty() { "" } else { eol };
    format!("{rest}{gap}{}", block(fuli_bin, hooks_file, eol))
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
    fn hooks_state(&self, home: &Path) -> HooksState {
        hooks_state(home)
    }
}

/// How a profile stands with DeepSeek's hook bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bridge {
    /// The bridge package is not installed in the profile.
    Missing,
    /// The person's own lines already load the bridge, with a hooks file of their own. A
    /// second entry for the same package is left out rather than guessed at.
    TheirOwn,
    /// FULI's block loads the bridge with FULI's hooks file.
    Fulis,
}

fn bridge_of(profile_dir: &Path, text: &str) -> Bridge {
    if !hooks_file::profile_has_bridge(profile_dir) {
        Bridge::Missing
    } else if lists_the_bridge_itself(text) {
        Bridge::TheirOwn
    } else {
        Bridge::Fulis
    }
}

/// The person's own lines (outside FULI's block) have an entry named after the bridge.
fn lists_the_bridge_itself(text: &str) -> bool {
    without_block(text).lines().any(|line| {
        let line = line.trim_start().trim_start_matches("- ").trim_start();
        let Some(value) = line.strip_prefix("name:") else {
            return false;
        };
        let value = value.split(" #").next().unwrap_or("").trim();
        value.trim_matches(|c| c == '\'' || c == '"') == BRIDGE_PACKAGE
    })
}

/// FULI's block in `text` loads the bridge.
fn block_loads_the_bridge(text: &str) -> bool {
    block_range(text).is_some_and(|range| {
        text[range]
            .lines()
            .any(|line| line.trim() == format!("- id: {BRIDGE_ENTRY_ID}"))
    })
}

pub fn install_plan(home: &Path, fuli_bin: &str) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Install);
    let files = patch_files(home);
    if files.is_empty() {
        plan.notes.push(SetupNote::DshStartOnceFirst);
        return Ok(plan);
    }
    let mut profiles = Vec::with_capacity(files.len());
    for path in files {
        let before = read_optional(&path)?.unwrap_or_default();
        is_a_plain_list(&path, &before)?;
        let bridge = path
            .parent()
            .map_or(Bridge::Missing, |dir| bridge_of(dir, &before));
        profiles.push((path, before, bridge));
    }
    let has = |kind: Bridge| profiles.iter().any(|(_, _, bridge)| *bridge == kind);
    let hooks_path = hooks_file::path(home);
    let hooks_name = normalize_bin(&hooks_path.display().to_string());
    // The hooks file first, so a profile never names a file that is not there yet. With no
    // profile running it through FULI's entry, an earlier one is taken away.
    let hooks = has(Bridge::Fulis).then(|| hooks_file::content(fuli_bin));
    plan.change_file(hooks_path.clone(), read_optional(&hooks_path)?, hooks);
    let (missing, their_own) = (has(Bridge::Missing), has(Bridge::TheirOwn));
    for (path, before, bridge) in profiles {
        let ours = (bridge == Bridge::Fulis).then_some(hooks_name.as_str());
        let after = with_block(&before, fuli_bin, ours);
        plan.change_file(path, Some(before), Some(after));
    }
    if !plan.files.is_empty() {
        plan.notes.push(SetupNote::RestartDsh);
    }
    if missing {
        plan.notes.push(SetupNote::DshHookBridgeMissing);
    }
    if their_own {
        plan.notes.push(SetupNote::DshHookBridgeTheirOwn);
    }
    Ok(plan)
}

/// Whether DSH records turns through FULI's hooks right now: FULI's hooks file is there and
/// at least one profile loads the bridge from FULI's block. When it does not, the note
/// says why, if the person can do something about it: no profile has the bridge, or every
/// profile that has it loads it with a hooks file of the person's own. A DSH FULI was not
/// set up in yet gets no note here; its connection says so.
pub fn hooks_state(home: &Path) -> HooksState {
    let profiles: Vec<(PathBuf, String)> = patch_files(home)
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).unwrap_or_default();
            (path, text)
        })
        .collect();
    let running = hooks_file::path(home).is_file()
        && profiles
            .iter()
            .any(|(_, text)| block_loads_the_bridge(text));
    if running || profiles.is_empty() {
        return HooksState {
            running,
            note: None,
        };
    }
    let bridges: Vec<Bridge> = profiles
        .iter()
        .map(|(path, text)| {
            path.parent()
                .map_or(Bridge::Missing, |dir| bridge_of(dir, text))
        })
        .collect();
    let note = if bridges.iter().all(|b| *b == Bridge::Missing) {
        Some(SetupNote::DshHookBridgeMissing)
    } else if !bridges.contains(&Bridge::Fulis) {
        Some(SetupNote::DshHookBridgeTheirOwn)
    } else {
        None
    };
    HooksState { running, note }
}

pub fn uninstall_plan(home: &Path) -> Result<SetupPlan, ClientError> {
    let mut plan = SetupPlan::new(ID, SetupAction::Uninstall);
    for path in patch_files(home) {
        let before = read_optional(&path)?.unwrap_or_default();
        let after = without_block(&before);
        plan.change_file(path, Some(before), Some(after));
    }
    // Last, so no profile still names it once it is gone.
    let hooks_path = hooks_file::path(home);
    plan.change_file(hooks_path.clone(), read_optional(&hooks_path)?, None);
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
        assert_eq!(
            plan.notes,
            [SetupNote::RestartDsh, SetupNote::DshHookBridgeMissing]
        );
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
            !ours.contains("dsh-hooks-claude-code"),
            "no bridge, no hooks entry"
        );
        assert!(
            fs::read_to_string(&headless)
                .unwrap()
                .starts_with("# >>> fuli-next")
        );

        // Idempotent: nothing to do; the missing bridge is still said.
        let again = install_plan(h, r"C:\Program Files\FULI NEXT\fuli.exe").unwrap();
        assert!(again.is_noop());
        assert_eq!(again.notes, [SetupNote::DshHookBridgeMissing]);
        assert!(!hooks_file::path(h).exists(), "no profile can run hooks");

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
        for ((name, theirs), bridge) in cases
            .into_iter()
            .flat_map(|case| [(case.clone(), false), (case, true)])
        {
            let home = TempDir::new(&format!("dsh-bytes-{name}-{bridge}"));
            let h = home.path();
            let path = profile(h, "web", &theirs);
            if bridge {
                install_bridge(h, "web");
            }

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
            assert!(!hooks_file::path(h).exists(), "{name}");
            assert!(uninstall_plan(h).unwrap().is_noop(), "{name}");
        }
    }

    fn install_bridge(home: &Path, profile: &str) {
        let package = profiles_dir(home)
            .join(profile)
            .join("node_modules")
            .join("@deepseek-ai")
            .join("dsh-hooks-claude-code");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("package.json"), "{}").unwrap();
    }

    #[test]
    fn a_profile_with_the_hook_bridge_also_runs_fulis_hooks_file() {
        let home = TempDir::new("dsh-hooks");
        let h = home.path();
        let web = profile(h, "web", THEIRS);
        let headless = profile(h, "headless", "- id: x\n");
        install_bridge(h, "web");
        let hooks = hooks_file::path(h);
        let hooks_name = hooks.display().to_string().replace('\\', "/");

        let plan = install_plan(h, "/opt/fuli").unwrap();
        // The hooks file comes first, then each profile.
        assert_eq!(plan.files[0].path, hooks);
        assert_eq!(plan.files.len(), 3);
        assert_eq!(
            plan.notes,
            [SetupNote::RestartDsh, SetupNote::DshHookBridgeMissing]
        );
        apply(&plan, &FakeRunner::default()).unwrap();
        assert_eq!(
            fs::read_to_string(&hooks).unwrap(),
            hooks_file::content("/opt/fuli")
        );
        let now = fs::read_to_string(&web).unwrap();
        let ours = &now[THEIRS.len()..];
        assert!(ours.starts_with("\n# >>> fuli-next: FULI's tools and hooks."));
        let bridge_entry = format!(
            "        cwd: !!js process.cwd()\n    - id: fuli-next-hooks\n      \
             name: '@deepseek-ai/dsh-hooks-claude-code'\n      config:\n        \
             configPath: \"{hooks_name}\"\n# <<< fuli-next\n"
        );
        assert!(ours.ends_with(&bridge_entry), "{ours}");
        // The profile without the bridge gets FULI's tools only.
        let other = fs::read_to_string(&headless).unwrap();
        assert!(other.contains("@deepseek-ai/dsh-mcp-client"));
        assert!(!other.contains("dsh-hooks-claude-code"), "{other}");

        // Again: nothing to do. A moved program rewrites the hooks file too.
        assert!(install_plan(h, "/opt/fuli").unwrap().is_noop());
        let moved = install_plan(h, "/new/fuli").unwrap();
        assert!(moved.files.iter().any(|f| f.path == hooks));
        apply(&moved, &FakeRunner::default()).unwrap();
        assert!(fs::read_to_string(&hooks).unwrap().contains("/new/fuli"));

        // Removal takes the entry and the hooks file away.
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(&web).unwrap(), THEIRS);
        assert_eq!(fs::read_to_string(&headless).unwrap(), "- id: x\n");
        assert!(!hooks.exists());
        assert!(uninstall_plan(h).unwrap().is_noop());
    }

    #[test]
    fn a_bridge_taken_out_of_every_profile_takes_the_hooks_with_it() {
        let home = TempDir::new("dsh-unbridged");
        let h = home.path();
        let web = profile(h, "web", "- id: a\n");
        install_bridge(h, "web");
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        assert!(hooks_file::path(h).is_file());

        fs::remove_dir_all(profiles_dir(h).join("web").join("node_modules")).unwrap();
        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(
            plan.notes,
            [SetupNote::RestartDsh, SetupNote::DshHookBridgeMissing]
        );
        apply(&plan, &FakeRunner::default()).unwrap();
        assert!(!hooks_file::path(h).exists());
        assert!(
            !fs::read_to_string(&web)
                .unwrap()
                .contains("fuli-next-hooks")
        );
        assert!(install_plan(h, "/opt/fuli").unwrap().is_noop());
    }

    const THEIR_BRIDGE: &str = "- insert:\n\
        \x20   - id: my-hooks\n\
        \x20     name: '@deepseek-ai/dsh-hooks-claude-code'\n\
        \x20     config:\n\
        \x20       configPath: /home/me/my-hooks.json\n";

    #[test]
    fn a_profile_that_loads_the_bridge_itself_gets_no_second_entry() {
        let home = TempDir::new("dsh-their-bridge");
        let h = home.path();
        let theirs = profile(h, "web", THEIR_BRIDGE);
        install_bridge(h, "web");

        // Only that profile: FULI's tools go in, the bridge entry and hooks file do not.
        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(
            plan.notes,
            [SetupNote::RestartDsh, SetupNote::DshHookBridgeTheirOwn]
        );
        apply(&plan, &FakeRunner::default()).unwrap();
        let now = fs::read_to_string(&theirs).unwrap();
        assert!(now.starts_with(THEIR_BRIDGE));
        assert!(now.contains("@deepseek-ai/dsh-mcp-client"));
        assert!(!now.contains("fuli-next-hooks"), "{now}");
        assert_eq!(now.matches("dsh-hooks-claude-code").count(), 1);
        assert!(!hooks_file::path(h).exists());
        assert_eq!(
            hooks_state(h),
            HooksState {
                running: false,
                note: Some(SetupNote::DshHookBridgeTheirOwn)
            }
        );

        // A second profile with the bridge and no entry of its own still gets FULI's hooks.
        let other = profile(h, "headless", "- id: x\n");
        install_bridge(h, "headless");
        let plan = install_plan(h, "/opt/fuli").unwrap();
        assert_eq!(
            plan.notes,
            [SetupNote::RestartDsh, SetupNote::DshHookBridgeTheirOwn]
        );
        apply(&plan, &FakeRunner::default()).unwrap();
        assert!(hooks_file::path(h).is_file());
        assert!(
            fs::read_to_string(&other)
                .unwrap()
                .contains("- id: fuli-next-hooks")
        );
        assert!(
            !fs::read_to_string(&theirs)
                .unwrap()
                .contains("fuli-next-hooks")
        );
        assert!(hooks_state(h).running);

        // Removal gives both files back as they were.
        apply(&uninstall_plan(h).unwrap(), &FakeRunner::default()).unwrap();
        assert_eq!(fs::read_to_string(&theirs).unwrap(), THEIR_BRIDGE);
        assert_eq!(fs::read_to_string(&other).unwrap(), "- id: x\n");
    }

    #[test]
    fn only_the_persons_own_entry_for_the_bridge_package_counts_as_theirs() {
        for theirs in [
            THEIR_BRIDGE.to_string(),
            "- name: \"@deepseek-ai/dsh-hooks-claude-code\"\r\n".into(),
            "- id: a\n  name: '@deepseek-ai/dsh-hooks-claude-code' # mine\n".into(),
        ] {
            assert!(lists_the_bridge_itself(&theirs), "{theirs:?}");
        }
        for not_theirs in [
            "# name: '@deepseek-ai/dsh-hooks-claude-code'\n".to_string(),
            "- name: '@deepseek-ai/dsh-hooks-claude-code-extra'\n".into(),
            "- name: '@deepseek-ai/dsh-mcp-client'\n".into(),
            // FULI's own block is not the person's entry.
            with_block("- id: a\n", "/opt/fuli", Some("/h/fuli-next-hooks.json")),
        ] {
            assert!(!lists_the_bridge_itself(&not_theirs), "{not_theirs:?}");
        }
    }

    #[test]
    fn dsh_records_turns_only_with_fulis_hooks_file_and_bridge_entry_in_place() {
        let home = TempDir::new("dsh-hooks-state");
        let h = home.path();
        assert_eq!(
            hooks_state(h),
            HooksState {
                running: false,
                note: None
            }
        );
        profile(h, "web", "- id: a\n");
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        // No profile has the bridge anywhere: that is what the person can fix.
        assert_eq!(
            hooks_state(h),
            HooksState {
                running: false,
                note: Some(SetupNote::DshHookBridgeMissing)
            }
        );
        // The bridge installed but setup not run again: not running, and no note here.
        install_bridge(h, "web");
        assert_eq!(
            hooks_state(h),
            HooksState {
                running: false,
                note: None
            }
        );
        apply(
            &install_plan(h, "/opt/fuli").unwrap(),
            &FakeRunner::default(),
        )
        .unwrap();
        assert_eq!(
            hooks_state(h),
            HooksState {
                running: true,
                note: None
            }
        );
        // The hooks file gone: the entry alone records nothing.
        fs::remove_file(hooks_file::path(h)).unwrap();
        assert!(!hooks_state(h).running);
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
