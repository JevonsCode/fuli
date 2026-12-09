//! npm's Windows shims. `npm i -g` puts a `<name>.cmd` next to node that runs
//! `node "<folder>\node_modules\<package>\<entry>.js" %*` through `cmd.exe`. `cmd.exe` cannot
//! carry an argument with a line break in it, and a prompt has them, so Windows refuses to
//! start such a client with a prompt. Reading the shim lets FULI start node on the script
//! itself, with the arguments untouched.

use std::path::{Path, PathBuf};

/// A shim is a few hundred bytes; anything much larger is some other batch file.
const MAX_SHIM_BYTES: u64 = 8 * 1024;

/// What the npm shim at `shim` runs: the node program and the script to give it. `None` when
/// the file is not an npm shim, and then it is started as it is.
pub(crate) fn direct_command(shim: &Path) -> Option<(PathBuf, PathBuf)> {
    let is_cmd = shim
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"));
    if !is_cmd || std::fs::metadata(shim).ok()?.len() > MAX_SHIM_BYTES {
        return None;
    }
    let folder = shim.parent()?;
    // The shim writes the path the Windows way; taken piece by piece it names the same file
    // wherever this runs.
    let mut script = folder.to_path_buf();
    script.extend(script_in(&std::fs::read_to_string(shim).ok()?)?.split('\\'));
    if !script.is_file() {
        return None;
    }
    let beside = folder.join("node.exe");
    let node = if beside.is_file() {
        beside
    } else {
        PathBuf::from("node")
    };
    Some((node, script))
}

/// The script an npm shim hands to node, relative to the shim's folder: the last
/// `"%dp0%\….js" %*` in its text.
fn script_in(shim_text: &str) -> Option<&str> {
    const START: &str = "\"%dp0%\\";
    let line = shim_text.lines().rev().find(|line| line.contains("%*"))?;
    let from = line.rfind(START)? + START.len();
    let rest = &line[from..];
    let script = &rest[..rest.find('"')?];
    let is_script = [".js", ".cjs", ".mjs"]
        .iter()
        .any(|ext| script.to_ascii_lowercase().ends_with(ext));
    (is_script && rest[script.len() + 1..].trim_start().starts_with("%*")).then_some(script)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What npm 11 writes for a package's `bin`.
    const SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@acme\\tool\\dist\\cli.js\" %*\r\n";

    #[test]
    fn the_script_of_an_npm_shim_is_read_from_its_last_line() {
        assert_eq!(
            script_in(SHIM),
            Some("node_modules\\@acme\\tool\\dist\\cli.js")
        );
        // Not shims: no script, a program that is not a script, arguments rewritten.
        assert_eq!(script_in("@echo off\r\necho hello %*\r\n"), None);
        assert_eq!(script_in("\"%dp0%\\tool.exe\" %*\r\n"), None);
        assert_eq!(script_in("node \"%dp0%\\cli.js\" --flag %*\r\n"), None);
    }

    #[test]
    fn a_shim_is_started_as_node_on_its_script_and_other_files_as_they_are() {
        let tmp = crate::testutil::TempDir::new("npm-shim");
        let script = tmp.path().join("node_modules/@acme/tool/dist");
        std::fs::create_dir_all(&script).unwrap();
        std::fs::write(script.join("cli.js"), "").unwrap();
        let shim = tmp.path().join("tool.cmd");
        std::fs::write(&shim, SHIM).unwrap();

        let (node, found) = direct_command(&shim).expect("an npm shim");
        assert_eq!(node, PathBuf::from("node"));
        assert_eq!(found, script.join("cli.js"));
        // node installed beside the shim is the one it would have used.
        std::fs::write(tmp.path().join("node.exe"), "").unwrap();
        assert_eq!(
            direct_command(&shim).unwrap().0,
            tmp.path().join("node.exe")
        );

        // Another batch file, a shim whose script is gone, and a real program stay as they are.
        let other = tmp.path().join("other.cmd");
        std::fs::write(&other, "@echo off\r\necho %*\r\n").unwrap();
        assert_eq!(direct_command(&other), None);
        std::fs::remove_file(script.join("cli.js")).unwrap();
        assert_eq!(direct_command(&shim), None);
        assert_eq!(direct_command(&tmp.path().join("tool.exe")), None);
    }
}
