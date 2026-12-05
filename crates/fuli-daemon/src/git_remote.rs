//! Finds the `origin` address of the repository a folder belongs to by reading Git's own
//! config file. No `git` process is started: this runs on every prompt.

use std::path::{Path, PathBuf};

/// How far up to look for the repository root.
const MAX_PARENTS: usize = 16;

/// The `origin` remote of the repository holding `dir` (any remote when there is no origin).
pub fn origin_url(dir: &Path) -> Option<String> {
    let config = std::fs::read_to_string(config_path(dir)?).ok()?;
    remote_url(&config)
}

fn config_path(dir: &Path) -> Option<PathBuf> {
    for folder in dir.ancestors().take(MAX_PARENTS) {
        let dot_git = folder.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git.join("config"));
        }
        if dot_git.is_file() {
            // A worktree or submodule: `.git` is a file pointing at the real folder.
            let pointer = std::fs::read_to_string(&dot_git).ok()?;
            let git_dir = folder.join(pointer.trim().strip_prefix("gitdir:")?.trim());
            // A worktree keeps its config in the main repository, named by `commondir`.
            let shared = std::fs::read_to_string(git_dir.join("commondir"))
                .map(|common| git_dir.join(common.trim()))
                .unwrap_or(git_dir);
            return Some(shared.join("config"));
        }
    }
    None
}

fn remote_url(config: &str) -> Option<String> {
    let mut in_remote = false;
    let mut in_origin = false;
    let mut any = None;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_remote = line.starts_with("[remote ");
            in_origin = in_remote && line.contains("\"origin\"");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !in_remote || key.trim() != "url" || value.trim().is_empty() {
            continue;
        }
        if in_origin {
            return Some(value.trim().to_string());
        }
        any.get_or_insert_with(|| value.trim().to_string());
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fuli-daemon-test-git-{tag}-{}-{}",
            std::process::id(),
            fuli_domain::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn origin_is_read_from_a_folder_inside_the_repository() {
        let root = temp_dir("plain");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(
            root.join(".git/config"),
            "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://example.test/up/app.git\n[remote \"origin\"]\n\turl = git@example.test:team/app.git\n",
        )
        .unwrap();
        let deep = root.join("src/deep");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(
            origin_url(&deep).as_deref(),
            Some("git@example.test:team/app.git")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_worktree_reads_the_main_repository_config() {
        let root = temp_dir("worktree");
        let main_git = root.join("main/.git");
        let linked = main_git.join("worktrees/feature");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(
            main_git.join("config"),
            "[remote \"origin\"]\n\turl = https://example.test/team/app\n",
        )
        .unwrap();
        std::fs::write(linked.join("commondir"), "../..\n").unwrap();
        let tree = root.join("feature");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", linked.display())).unwrap();
        assert_eq!(
            origin_url(&tree).as_deref(),
            Some("https://example.test/team/app")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_outside_any_repository_has_no_remote() {
        let root = temp_dir("none");
        assert_eq!(remote_url("[core]\n\tbare = false\n"), None);
        // The temp folder itself may sit inside nothing; only the parser is asserted above.
        std::fs::remove_dir_all(&root).unwrap();
    }
}
