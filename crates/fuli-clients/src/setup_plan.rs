//! Installing FULI into a client, as a plan first.
//!
//! Each client's `setup.rs` reads the client's config under an injected home directory and
//! returns a [`SetupPlan`]: every file it would change (with the content before and after) and
//! every client command it would run. Nothing is written until [`apply`]. Apply writes a
//! timestamped backup next to each changed file, and returns an [`AppliedSetup`] that
//! [`undo`] reverses. Planning again after applying gives an empty plan (idempotent).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ClientError;

/// Name FULI registers its MCP server under in every client. The older `fuli` entry (FULI v1)
/// is never written, changed or removed.
pub const MCP_SERVER_KEY: &str = "fuli-next";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupAction {
    Install,
    Uninstall,
}

/// One file the plan changes. `None` means the file does not exist (before) or is deleted
/// (after).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    Modify,
    Delete,
}

impl FileChange {
    pub fn kind(&self) -> ChangeKind {
        match (&self.before, &self.after) {
            (None, _) => ChangeKind::Create,
            (Some(_), None) => ChangeKind::Delete,
            (Some(_), Some(_)) => ChangeKind::Modify,
        }
    }
}

/// A client CLI command the plan runs (for config the client must write itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandStep {
    pub program: String,
    pub args: Vec<String>,
    /// Arguments for the same program that reverse this step, when it can be reversed.
    pub undo_args: Option<Vec<String>>,
}

impl CommandStep {
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Something the person should know after the plan is applied; the caller words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupNote {
    /// Codex runs a new or changed hook only after the person trusts it (Settings → Hooks in
    /// the desktop app, `/hooks` in the CLI).
    CodexTrustNewHooks,
    /// OpenCode loads the plugin on its next start; an open OpenCode needs a restart.
    RestartOpenCode,
    /// pi loads the extension on its next start; an open pi needs `/reload`.
    RestartPi,
    /// Antigravity reads its hook file when a conversation starts; open ones keep the old one.
    AntigravityNewConversation,
    /// DSH reads a profile when it starts; an open DSH needs a restart.
    RestartDsh,
    /// DSH makes a profile's own settings file the first time that profile starts; before
    /// that there is nothing to add FULI to.
    DshStartOnceFirst,
    /// A DSH profile does not have DeepSeek's hook bridge (`@deepseek-ai/dsh-hooks-claude-code`)
    /// installed, so FULI's tools work there but its conversations are not recorded.
    DshHookBridgeMissing,
    /// A DSH profile already loads DeepSeek's hook bridge from the person's own entry, with
    /// a hooks file of their own. FULI does not add a second entry for the same package
    /// there, so its tools work but its hooks do not run in that profile.
    DshHookBridgeTheirOwn,
}

/// Whether the hooks FULI set up in a client run right now, read from the client's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HooksState {
    pub running: bool,
    /// Why they do not run, when the person can do something about it.
    pub note: Option<SetupNote>,
}

impl HooksState {
    /// For a client whose hooks run whenever FULI's files are in place: the connection
    /// alone tells whether they are.
    pub const WITH_THE_CONNECTION: Self = Self {
        running: true,
        note: None,
    };
}

impl SetupNote {
    /// Whether FULI cannot be connected at all until the person does what the note says. A
    /// plan with such a note writes nothing, and that does not mean FULI is already there.
    pub fn blocks_setup(self) -> bool {
        matches!(self, Self::DshStartOnceFirst)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupPlan {
    pub client_id: String,
    pub action: SetupAction,
    pub files: Vec<FileChange>,
    pub commands: Vec<CommandStep>,
    pub notes: Vec<SetupNote>,
}

impl SetupPlan {
    pub fn new(client_id: &str, action: SetupAction) -> Self {
        Self {
            client_id: client_id.to_string(),
            action,
            files: Vec::new(),
            commands: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Adds a file change unless the content stays the same.
    pub fn change_file(&mut self, path: PathBuf, before: Option<String>, after: Option<String>) {
        if before != after {
            self.files.push(FileChange {
                path,
                before,
                after,
            });
        }
    }

    /// Nothing to do: FULI is already installed (or already removed). A plan that cannot
    /// connect FULI yet ([`Self::waiting_for`]) is not one.
    pub fn is_noop(&self) -> bool {
        self.files.is_empty() && self.commands.is_empty() && self.waiting_for().is_none()
    }

    /// What the person has to do before FULI can be connected, when the plan cannot do it yet.
    pub fn waiting_for(&self) -> Option<SetupNote> {
        self.notes.iter().copied().find(|note| note.blocks_setup())
    }
}

/// One file as apply left it, enough to undo it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFile {
    pub path: PathBuf,
    /// The copy of the file as it was, next to it (`None` when the file did not exist).
    pub backup: Option<PathBuf>,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// What [`apply`] did; keep it to [`undo`] later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedSetup {
    pub client_id: String,
    pub action: SetupAction,
    pub files: Vec<AppliedFile>,
    pub commands: Vec<CommandStep>,
}

/// Runs a client command for setup. Production uses [`crate::process::SystemCommandRunner`];
/// tests pass a fake so no real client is started.
pub trait CommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<(), ClientError>;
}

/// Reads a file, `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<String>, ClientError> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ClientError::io("read", path, e)),
    }
}

/// Writes the plan. Every file must still look as it did when planned; otherwise nothing is
/// written ([`ClientError::Conflict`]). If a command fails, the files written so far are put
/// back.
pub fn apply(plan: &SetupPlan, runner: &dyn CommandRunner) -> Result<AppliedSetup, ClientError> {
    for change in &plan.files {
        if read_optional(&change.path)? != change.before {
            return Err(ClientError::Conflict {
                path: change.path.clone(),
            });
        }
    }
    let mut done: Vec<AppliedFile> = Vec::new();
    for change in &plan.files {
        let backup = match &change.before {
            Some(_) => Some(write_backup(&change.path)?),
            None => None,
        };
        let applied = AppliedFile {
            path: change.path.clone(),
            backup,
            before: change.before.clone(),
            after: change.after.clone(),
        };
        if let Err(e) = put(&change.path, change.after.as_deref()) {
            restore_files(&done);
            return Err(e);
        }
        done.push(applied);
    }
    let mut ran: Vec<CommandStep> = Vec::new();
    for step in &plan.commands {
        if let Err(e) = runner.run(&step.program, &step.args) {
            // Don't leave hooks in place without the MCP server they rely on.
            for prev in ran.iter().rev() {
                if let Some(undo) = &prev.undo_args {
                    let _ = runner.run(&prev.program, undo);
                }
            }
            restore_files(&done);
            return Err(e);
        }
        ran.push(step.clone());
    }
    Ok(AppliedSetup {
        client_id: plan.client_id.clone(),
        action: plan.action,
        files: done,
        commands: ran,
    })
}

/// Reverses an applied plan. A file the person changed since apply is not overwritten
/// ([`ClientError::Conflict`], nothing written).
pub fn undo(applied: &AppliedSetup, runner: &dyn CommandRunner) -> Result<(), ClientError> {
    for f in &applied.files {
        if read_optional(&f.path)? != f.after {
            return Err(ClientError::Conflict {
                path: f.path.clone(),
            });
        }
    }
    for step in applied.commands.iter().rev() {
        if let Some(undo) = &step.undo_args {
            runner.run(&step.program, undo)?;
        }
    }
    for f in applied.files.iter().rev() {
        put(&f.path, f.before.as_deref())?;
    }
    Ok(())
}

fn restore_files(done: &[AppliedFile]) {
    for f in done.iter().rev() {
        let _ = put(&f.path, f.before.as_deref());
    }
}

/// Writes (atomically, through a temp file in the same folder) or deletes a file.
fn put(path: &Path, content: Option<&str>) -> Result<(), ClientError> {
    match content {
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ClientError::io("delete", path, e)),
        },
        Some(text) => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| ClientError::io("create dir", dir, e))?;
            }
            let tmp = sibling(path, &format!("fuli-tmp-{}", std::process::id()));
            fs::write(&tmp, text).map_err(|e| ClientError::io("write", &tmp, e))?;
            fs::rename(&tmp, path).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                ClientError::io("replace", path, e)
            })
        }
    }
}

/// `<file>.fuli-backup-<UTC time>` next to the file (a counter is added on a clash).
fn write_backup(path: &Path) -> Result<PathBuf, ClientError> {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let mut candidate = sibling(path, &format!("fuli-backup-{stamp}"));
    let mut n = 1;
    while candidate.exists() {
        candidate = sibling(path, &format!("fuli-backup-{stamp}-{n}"));
        n += 1;
    }
    fs::copy(path, &candidate).map_err(|e| ClientError::io("back up", path, e))?;
    Ok(candidate)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}.{suffix}"))
}

/// The FULI binary path as written into client configs: forward slashes on every platform.
pub(crate) fn normalize_bin(fuli_bin: &str) -> String {
    fuli_bin.trim().replace('\\', "/")
}

/// The hook command FULI installs: `"<bin>" hook --client <id> --event <event>`.
pub fn hook_command(fuli_bin: &str, client_id: &str, event: &str) -> String {
    format!(
        "\"{}\" hook --client {client_id} --event {event}",
        normalize_bin(fuli_bin)
    )
}

/// The shell a client hands a hook command to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookShell {
    /// `sh`, `cmd` and the like: a quoted program followed by its arguments.
    Plain,
    /// PowerShell, where a quoted program is only a string unless the call operator
    /// stands before it.
    PowerShell,
}

impl HookShell {
    /// The shell of a client that runs hook commands in PowerShell on Windows and in `sh`
    /// elsewhere (Codex, and DSH's hook bridge through DSH's own shell).
    pub(crate) fn powershell_on_windows() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Plain
        }
    }
}

/// The hook command in the form `shell` can run.
pub(crate) fn hook_command_in(
    shell: HookShell,
    fuli_bin: &str,
    client_id: &str,
    event: &str,
) -> String {
    match shell {
        HookShell::Plain => hook_command(fuli_bin, client_id, event),
        HookShell::PowerShell => format!(
            "& '{}' hook --client {client_id} --event {event}",
            normalize_bin(fuli_bin).replace('\'', "''")
        ),
    }
}

/// Whether a hook command is one FULI installed for this client.
pub(crate) fn is_fuli_hook_for(command: &str, client_id: &str) -> bool {
    command.contains(&format!(" hook --client {client_id} "))
        || command.ends_with(&format!(" hook --client {client_id}"))
}

/// The MCP server arguments FULI installs: `mcp --client <id>`.
pub fn mcp_args(client_id: &str) -> [String; 3] {
    ["mcp".into(), "--client".into(), client_id.into()]
}

#[cfg(test)]
pub(crate) mod testkit {
    use std::cell::RefCell;

    use super::*;

    /// Records commands instead of running them; `fail_on` makes one program fail.
    #[derive(Default)]
    pub(crate) struct FakeRunner {
        pub(crate) calls: RefCell<Vec<Vec<String>>>,
        pub(crate) fail_on: Option<String>,
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, program: &str, args: &[String]) -> Result<(), ClientError> {
            let mut call = vec![program.to_string()];
            call.extend(args.iter().cloned());
            self.calls.borrow_mut().push(call);
            if self.fail_on.as_deref() == Some(program) {
                return Err(ClientError::Command {
                    command: program.into(),
                    reason: "fake failure".into(),
                });
            }
            Ok(())
        }
    }

    /// Backups written next to `path`.
    pub(crate) fn backups_of(path: &Path) -> Vec<PathBuf> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut out: Vec<PathBuf> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("{name}.fuli-backup-"))
            })
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn apply_backs_up_writes_and_undo_restores() {
        let tmp = TempDir::new("plan");
        let existing = tmp.path().join("a.json");
        let fresh = tmp.path().join("sub").join("b.json");
        fs::write(&existing, "old").unwrap();
        let mut plan = SetupPlan::new("codex", SetupAction::Install);
        plan.change_file(existing.clone(), Some("old".into()), Some("new".into()));
        plan.change_file(fresh.clone(), None, Some("made".into()));
        plan.change_file(tmp.path().join("same"), Some("x".into()), Some("x".into()));
        assert_eq!(
            plan.files.len(),
            2,
            "unchanged files are not part of the plan"
        );
        assert_eq!(plan.files[0].kind(), ChangeKind::Modify);
        assert_eq!(plan.files[1].kind(), ChangeKind::Create);

        let runner = FakeRunner::default();
        let applied = apply(&plan, &runner).unwrap();
        assert_eq!(fs::read_to_string(&existing).unwrap(), "new");
        assert_eq!(fs::read_to_string(&fresh).unwrap(), "made");
        let backups = backups_of(&existing);
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "old");
        assert_eq!(applied.files[0].backup.as_ref(), Some(&backups[0]));
        assert!(applied.files[1].backup.is_none());

        undo(&applied, &runner).unwrap();
        assert_eq!(fs::read_to_string(&existing).unwrap(), "old");
        assert!(!fresh.exists());
    }

    #[test]
    fn a_file_changed_after_planning_is_never_overwritten() {
        let tmp = TempDir::new("conflict");
        let f = tmp.path().join("c.json");
        fs::write(&f, "old").unwrap();
        let mut plan = SetupPlan::new("codex", SetupAction::Install);
        plan.change_file(f.clone(), Some("old".into()), Some("new".into()));
        fs::write(&f, "edited by the person").unwrap();
        assert!(matches!(
            apply(&plan, &FakeRunner::default()),
            Err(ClientError::Conflict { .. })
        ));
        assert_eq!(fs::read_to_string(&f).unwrap(), "edited by the person");

        fs::write(&f, "old").unwrap();
        let applied = apply(&plan, &FakeRunner::default()).unwrap();
        fs::write(&f, "edited after apply").unwrap();
        assert!(matches!(
            undo(&applied, &FakeRunner::default()),
            Err(ClientError::Conflict { .. })
        ));
        assert_eq!(fs::read_to_string(&f).unwrap(), "edited after apply");
    }

    #[test]
    fn a_failing_command_puts_written_files_back() {
        let tmp = TempDir::new("rollback");
        let f = tmp.path().join("settings.json");
        fs::write(&f, "old").unwrap();
        let mut plan = SetupPlan::new("claude-code", SetupAction::Install);
        plan.change_file(f.clone(), Some("old".into()), Some("new".into()));
        plan.commands.push(CommandStep {
            program: "first".into(),
            args: vec!["a".into()],
            undo_args: Some(vec!["undo-a".into()]),
        });
        plan.commands.push(CommandStep {
            program: "second".into(),
            args: vec![],
            undo_args: None,
        });
        let runner = FakeRunner {
            fail_on: Some("second".into()),
            ..Default::default()
        };
        assert!(apply(&plan, &runner).is_err());
        assert_eq!(fs::read_to_string(&f).unwrap(), "old");
        let calls = runner.calls.borrow();
        assert_eq!(
            calls.last().unwrap(),
            &vec!["first".to_string(), "undo-a".into()]
        );
    }

    #[test]
    fn hook_commands_are_recognised_per_client() {
        let c = hook_command(r"C:\bin\fuli.exe", "codex", "prompt");
        assert_eq!(c, r#""C:/bin/fuli.exe" hook --client codex --event prompt"#);
        assert!(is_fuli_hook_for(&c, "codex"));
        assert!(!is_fuli_hook_for(&c, "cursor"));
        assert!(!is_fuli_hook_for("node lifecycle-hook.js", "codex"));
        assert_eq!(
            hook_command_in(HookShell::Plain, r"C:\bin\fuli.exe", "codex", "prompt"),
            c
        );
        // PowerShell runs a quoted program only behind `&`; a quote in the path is doubled.
        let p = hook_command_in(
            HookShell::PowerShell,
            r"C:\Users\O'Neil\FULI NEXT\fuli.exe",
            "codex",
            "stop",
        );
        assert_eq!(
            p,
            "& 'C:/Users/O''Neil/FULI NEXT/fuli.exe' hook --client codex --event stop"
        );
        assert!(is_fuli_hook_for(&p, "codex"));
        assert_eq!(mcp_args("pi"), ["mcp", "--client", "pi"]);
    }
}
