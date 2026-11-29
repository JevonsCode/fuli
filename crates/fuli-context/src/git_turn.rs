//! What one AI turn changed in the project, read-only.
//!
//! On the prompt hook we note the commit and every file's line counts against it; on the
//! Stop hook we read them again and keep the files whose counts moved. Nothing is written
//! into the user's repository: only `git rev-parse`, `git diff --numstat`,
//! `git status --porcelain` and `git rev-list --count`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

/// Line counts per changed path; untracked files count as `(0, 0)` with a `new` mark.
type FileCounts = BTreeMap<String, (u64, u64, bool)>;

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    head: String,
    files: FileCounts,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnDiff {
    /// Paths whose state differs from the start of the turn (at most `MAX_LISTED`).
    pub files: Vec<String>,
    pub changed_files: usize,
    pub added: u64,
    pub removed: u64,
    pub new_files: usize,
    pub commits: u64,
}

const MAX_LISTED: usize = 8;
/// Turns we remember at once; older ones are dropped.
const MAX_OPEN_TURNS: usize = 64;

fn git(cwd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        // Read-only: never take index.lock while the agent may be committing.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn snapshot(cwd: &str) -> Option<Snapshot> {
    if cwd.trim().is_empty() || !Path::new(cwd).is_dir() {
        return None;
    }
    let head = git(cwd, &["rev-parse", "HEAD"])?.trim().to_string();
    let mut files = FileCounts::new();
    for line in git(cwd, &["diff", "HEAD", "--numstat"])?.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        // Binary files show `-`.
        let a = a.parse().unwrap_or(0);
        let d = d.parse().unwrap_or(0);
        files.insert(path.to_string(), (a, d, false));
    }
    for line in git(cwd, &["status", "--porcelain", "--untracked-files=all"])
        .unwrap_or_default()
        .lines()
    {
        if let Some(path) = line.strip_prefix("?? ") {
            files.insert(path.to_string(), (0, 0, true));
        }
    }
    Some(Snapshot { head, files })
}

/// What changed between two snapshots of the same repository.
pub fn compare(cwd: &str, before: &Snapshot, after: &Snapshot) -> TurnDiff {
    let commits = if before.head == after.head {
        0
    } else {
        git(
            cwd,
            &[
                "rev-list",
                "--count",
                &format!("{}..{}", before.head, after.head),
            ],
        )
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
    };
    // Committed during the turn: diff the two commits; still open: compare the counts.
    let mut changed: FileCounts = FileCounts::new();
    if commits > 0
        && let Some(out) = git(cwd, &["diff", "--numstat", &before.head, &after.head])
    {
        for line in out.lines() {
            let mut p = line.splitn(3, '\t');
            if let (Some(a), Some(d), Some(path)) = (p.next(), p.next(), p.next()) {
                changed.insert(
                    path.to_string(),
                    (a.parse().unwrap_or(0), d.parse().unwrap_or(0), false),
                );
            }
        }
    }
    for (path, now) in &after.files {
        if before.files.get(path) != Some(now) {
            let (pa, pd, _) = before.files.get(path).copied().unwrap_or((0, 0, false));
            let e = changed.entry(path.clone()).or_insert((0, 0, now.2));
            e.0 += now.0.saturating_sub(pa);
            e.1 += now.1.saturating_sub(pd);
            e.2 |= now.2;
        }
    }
    // A file that was dirty and is now clean (reverted or committed) also changed.
    for path in before.files.keys() {
        if !after.files.contains_key(path) && commits == 0 {
            changed.entry(path.clone()).or_insert((0, 0, false));
        }
    }
    TurnDiff {
        files: changed.keys().take(MAX_LISTED).cloned().collect(),
        changed_files: changed.len(),
        added: changed.values().map(|v| v.0).sum(),
        removed: changed.values().map(|v| v.1).sum(),
        new_files: changed.values().filter(|v| v.2).count(),
        commits,
    }
}

/// Snapshots taken at the start of each open turn, keyed by (client, session).
#[derive(Default)]
pub struct OpenTurns(Mutex<HashMap<(String, String), (String, Snapshot)>>);

impl OpenTurns {
    pub fn start(&self, client: &str, session: &str, cwd: &str) {
        let Some(snap) = snapshot(cwd) else { return };
        if let Ok(mut map) = self.0.lock() {
            if map.len() >= MAX_OPEN_TURNS {
                map.clear();
            }
            map.insert((client.into(), session.into()), (cwd.into(), snap));
        }
    }

    pub fn finish(&self, client: &str, session: &str) -> Option<TurnDiff> {
        let (cwd, before) = self
            .0
            .lock()
            .ok()?
            .remove(&(client.to_string(), session.to_string()))?;
        let after = snapshot(&cwd)?;
        Some(compare(&cwd, &before, &after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn a_turn_reports_only_what_changed_during_it() {
        let dir = std::env::temp_dir().join(format!("fuli-turn-{}", fuli_domain::new_id()));
        fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "1\n").unwrap();
        fs::write(dir.join("b.txt"), "1\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "init"]);
        // Already dirty before the turn: must not be blamed on it.
        fs::write(dir.join("a.txt"), "1\n2\n").unwrap();

        let cwd = dir.to_str().unwrap();
        let turns = OpenTurns::default();
        turns.start("claude-code", "s1", cwd);

        fs::write(dir.join("b.txt"), "1\n2\n3\n").unwrap();
        fs::write(dir.join("new.txt"), "x\n").unwrap();
        let diff = turns.finish("claude-code", "s1").expect("diff");
        assert_eq!(diff.files, vec!["b.txt".to_string(), "new.txt".to_string()]);
        assert_eq!((diff.changed_files, diff.added, diff.new_files), (2, 2, 1));
        assert_eq!(diff.commits, 0);
        // A second Stop without a new prompt has nothing to compare.
        assert!(turns.finish("claude-code", "s1").is_none());

        // A commit made during the turn is counted.
        turns.start("claude-code", "s2", cwd);
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "work"]);
        let diff = turns.finish("claude-code", "s2").unwrap();
        assert_eq!(diff.commits, 1);
        assert!(diff.files.contains(&"a.txt".to_string()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_a_repository_gives_nothing() {
        assert!(snapshot("/definitely/not/here").is_none());
    }
}
