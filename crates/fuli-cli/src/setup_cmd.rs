//! `fuli setup`: connects FULI to the person's clients, always as a preview first. The plans
//! come from each client's own setup in `fuli-clients`; this command picks the clients,
//! words the plan for a person, applies it, and keeps a record so it can be taken back.

use std::io::Write;
use std::path::{Path, PathBuf};

use fuli_clients::setup_plan::{ChangeKind, CommandRunner, CommandStep, SetupNote, SetupPlan};
use fuli_clients::{AppliedSetup, Client, ClientError, ClientSetup, registry};
use serde_json::{Value, json};

use crate::args::{SetupArgs, SetupMode};
use crate::context::Context;
use crate::setup_store;
use crate::strings::Strings;

/// Where setup runs: the home folder whose client configs change, and the `fuli` path
/// written into them.
pub struct SetupTarget {
    pub home: PathBuf,
    pub fuli_bin: String,
}

impl SetupTarget {
    /// `--home` / `--fuli-bin`, else the person's home and this executable.
    pub fn resolve(args: &SetupArgs) -> Option<Self> {
        let home = args
            .home
            .clone()
            .unwrap_or_else(fuli_clients::process::home_dir);
        let fuli_bin = match &args.fuli_bin {
            Some(bin) => bin.clone(),
            None => std::env::current_exe().ok()?.display().to_string(),
        };
        Some(Self { home, fuli_bin })
    }
}

/// One client's result, for text and JSON output alike.
enum Outcome {
    Planned(SetupPlan),
    Applied(AppliedSetup, Vec<SetupNote>),
    NothingToDo,
    /// FULI cannot be connected until the person does what the note says.
    Waiting(SetupNote),
    Undone,
    NothingToUndo,
    NoSetup,
    Failed(String),
}

pub fn run(
    ctx: &Context,
    args: &SetupArgs,
    target: &SetupTarget,
    runner: &dyn CommandRunner,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let strings = Strings::new(ctx.lang);
    let clients: Vec<&'static dyn Client> = match &args.client {
        Some(id) => match registry::get(id) {
            Some(client) => vec![client],
            None => {
                let _ = writeln!(err, "{}", strings.unknown_client(id));
                return 2;
            }
        },
        // Taking back works for any client with a record, installed or not.
        None if args.mode == SetupMode::Undo => registry::all()
            .iter()
            .copied()
            .filter(|c| setup_store::exists(&ctx.data_dir, c.info().id))
            .collect(),
        None => registry::installed()
            .into_iter()
            .filter(|c| c.setup().is_some())
            .collect(),
    };
    if clients.is_empty() {
        let message = match args.mode {
            SetupMode::Undo => strings.nothing_to_undo(),
            _ => strings.no_clients_found(),
        };
        let text = if args.json { "[]".to_string() } else { message };
        let _ = writeln!(out, "{text}");
        return 0;
    }

    let results: Vec<(&'static dyn Client, Outcome)> = clients
        .into_iter()
        .map(|client| (client, run_one(ctx, args.mode, client, target, runner)))
        .collect();
    let failed = results
        .iter()
        .any(|(_, o)| matches!(o, Outcome::Failed(_) | Outcome::NoSetup));

    if args.json {
        let items: Vec<Value> = results.iter().map(|(c, o)| to_json(*c, o)).collect();
        let _ = writeln!(out, "{}", pretty(&Value::Array(items)));
    } else {
        for (client, outcome) in &results {
            let text = render(&strings, *client, outcome);
            match outcome {
                Outcome::Failed(_) | Outcome::NoSetup => {
                    let _ = write!(err, "{text}");
                }
                _ => {
                    let _ = write!(out, "{text}");
                }
            }
        }
        let anything_planned = results
            .iter()
            .any(|(_, o)| matches!(o, Outcome::Planned(p) if !p.is_noop()));
        if anything_planned {
            let _ = writeln!(out, "{}", strings.preview_hint());
        }
    }
    i32::from(failed)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn run_one(
    ctx: &Context,
    mode: SetupMode,
    client: &'static dyn Client,
    target: &SetupTarget,
    runner: &dyn CommandRunner,
) -> Outcome {
    let id = client.info().id;
    if mode == SetupMode::Undo {
        return undo_one(ctx, id, runner);
    }
    let Some(setup) = client.setup() else {
        return Outcome::NoSetup;
    };
    let strings = Strings::new(ctx.lang);
    let fail = |e: ClientError| Outcome::Failed(strings.setup_failed(client.info().name, &e));
    let plan = match plan_for(mode, setup, target) {
        Ok(plan) => plan,
        Err(e) => return fail(e),
    };
    if let Some(note) = plan.waiting_for() {
        return Outcome::Waiting(note);
    }
    if mode == SetupMode::Preview {
        return Outcome::Planned(plan);
    }
    if plan.is_noop() {
        return Outcome::NothingToDo;
    }
    let applied = match fuli_clients::apply(&plan, runner) {
        Ok(applied) => applied,
        Err(e) => return fail(e),
    };
    if mode == SetupMode::Uninstall {
        // The install it would take back is gone now.
        setup_store::remove(&ctx.data_dir, id);
    } else if let Err(e) = setup_store::save(&ctx.data_dir, &applied) {
        let path = setup_store::record_path(&ctx.data_dir, id);
        return Outcome::Failed(strings.setup_record_not_saved(&path, &e));
    }
    Outcome::Applied(applied, plan.notes)
}

fn plan_for(
    mode: SetupMode,
    setup: &dyn ClientSetup,
    target: &SetupTarget,
) -> Result<SetupPlan, ClientError> {
    match mode {
        SetupMode::Uninstall => setup.uninstall_plan(&target.home),
        _ => setup.install_plan(&target.home, &target.fuli_bin),
    }
}

fn undo_one(ctx: &Context, id: &str, runner: &dyn CommandRunner) -> Outcome {
    let strings = Strings::new(ctx.lang);
    let name = registry::get(id).map_or(id, |c| c.info().name);
    let applied = match setup_store::load(&ctx.data_dir, id) {
        Ok(Some(applied)) => applied,
        Ok(None) => return Outcome::NothingToUndo,
        Err(_) => {
            let path = setup_store::record_path(&ctx.data_dir, id);
            return Outcome::Failed(strings.setup_record_unreadable(&path));
        }
    };
    match fuli_clients::undo(&applied, runner) {
        Ok(()) => {
            setup_store::remove(&ctx.data_dir, id);
            Outcome::Undone
        }
        Err(e) => Outcome::Failed(strings.setup_failed(name, &e)),
    }
}

fn kind_of(before: &Option<String>, after: &Option<String>) -> ChangeKind {
    match (before, after) {
        (None, _) => ChangeKind::Create,
        (Some(_), None) => ChangeKind::Delete,
        (Some(_), Some(_)) => ChangeKind::Modify,
    }
}

fn file_line(strings: &Strings, kind: ChangeKind, path: &Path) -> String {
    format!("  {:<8}{}\n", strings.change_label(kind), path.display())
}

fn command_lines(strings: &Strings, commands: &[CommandStep]) -> String {
    commands
        .iter()
        .map(|c| format!("  {:<8}{}\n", strings.run_label(), c.display()))
        .collect()
}

fn render(strings: &Strings, client: &dyn Client, outcome: &Outcome) -> String {
    let name = client.info().name;
    match outcome {
        Outcome::Planned(plan) if plan.is_noop() => {
            format!("{name}: {}\n", strings.nothing_to_change())
        }
        Outcome::Planned(plan) => {
            let mut text = format!("{name}:\n");
            for f in &plan.files {
                text += &file_line(strings, f.kind(), &f.path);
            }
            text + &command_lines(strings, &plan.commands)
        }
        Outcome::Applied(applied, notes) => {
            let mut text = format!("{name}: {}\n", strings.applied());
            for f in &applied.files {
                text += &file_line(strings, kind_of(&f.before, &f.after), &f.path);
                if let Some(backup) = &f.backup {
                    text += &format!("          {}\n", strings.backup_kept(backup));
                }
            }
            text += &command_lines(strings, &applied.commands);
            for note in notes {
                text += &format!("  {}\n", strings.setup_note(*note));
            }
            text
        }
        Outcome::NothingToDo => format!("{name}: {}\n", strings.nothing_to_change()),
        Outcome::Waiting(note) => format!("{name}: {}\n", strings.setup_note(*note)),
        Outcome::Undone => format!("{name}: {}\n", strings.undone()),
        Outcome::NothingToUndo => format!("{name}: {}\n", strings.nothing_to_undo()),
        Outcome::NoSetup => format!("{}\n", strings.no_setup(name)),
        Outcome::Failed(message) => format!("{message}\n"),
    }
}

fn to_json(client: &dyn Client, outcome: &Outcome) -> Value {
    let id = client.info().id;
    match outcome {
        Outcome::Planned(plan) => json!({ "client": id, "plan": plan }),
        Outcome::Applied(applied, notes) => {
            json!({ "client": id, "applied": applied, "notes": notes })
        }
        Outcome::NothingToDo => json!({ "client": id, "changed": false }),
        Outcome::Waiting(note) => json!({ "client": id, "changed": false, "waiting_for": note }),
        Outcome::Undone => json!({ "client": id, "undone": true }),
        Outcome::NothingToUndo => json!({ "client": id, "undone": false }),
        Outcome::NoSetup => json!({ "client": id, "error": "no_setup" }),
        Outcome::Failed(message) => json!({ "client": id, "error": message }),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::context::testing::{TempDir, context};

    /// Cursor's setup runs no client command; any attempt is a test failure.
    struct NoCommands;

    impl CommandRunner for NoCommands {
        fn run(&self, program: &str, _args: &[String]) -> Result<(), ClientError> {
            panic!("setup tried to run {program}");
        }
    }

    fn args(mode: SetupMode, json: bool) -> SetupArgs {
        SetupArgs {
            client: Some("cursor".into()),
            mode,
            home: None,
            fuli_bin: None,
            json,
        }
    }

    fn run_setup(
        ctx: &Context,
        target: &SetupTarget,
        mode: SetupMode,
        json: bool,
    ) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            ctx,
            &args(mode, json),
            target,
            &NoCommands,
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn preview_apply_and_undo_round_trip_for_a_file_based_client() {
        let home = TempDir::new("setup-home");
        let data = TempDir::new("setup-data");
        let ctx = context("setup", data.path());
        let target = SetupTarget {
            home: home.path().to_path_buf(),
            fuli_bin: "/opt/fuli/fuli".into(),
        };
        let mcp = home.path().join(".cursor").join("mcp.json");
        let hooks = home.path().join(".cursor").join("hooks.json");
        fs::create_dir_all(mcp.parent().unwrap()).unwrap();
        let original = "{\r\n  \"mcpServers\": { \"mine\": { \"command\": \"x\" } }\r\n}\r\n";
        fs::write(&mcp, original).unwrap();

        // The preview names both files and writes nothing.
        let (code, text, err) = run_setup(&ctx, &target, SetupMode::Preview, false);
        assert_eq!(code, 0, "{err}");
        assert!(text.starts_with("Cursor:\n"), "{text}");
        assert!(
            text.contains(&format!("change  {}", mcp.display())),
            "{text}"
        );
        assert!(
            text.contains(&format!("create  {}", hooks.display())),
            "{text}"
        );
        assert!(text.contains("fuli setup --apply"));
        assert_eq!(fs::read_to_string(&mcp).unwrap(), original);
        assert!(!hooks.exists());

        // Apply writes, keeps a backup and a record.
        let (code, text, err) = run_setup(&ctx, &target, SetupMode::Apply, false);
        assert_eq!(code, 0, "{err}");
        assert!(text.starts_with("Cursor: done\n"), "{text}");
        assert!(text.contains("the old file is kept at"), "{text}");
        assert!(fs::read_to_string(&mcp).unwrap().contains("fuli-next"));
        assert!(hooks.exists());
        assert!(setup_store::exists(data.path(), "cursor"));

        // A second preview has nothing to change.
        let (code, json_out, _) = run_setup(&ctx, &target, SetupMode::Preview, true);
        assert_eq!(code, 0);
        let parsed: Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed[0]["client"], "cursor");
        assert_eq!(parsed[0]["plan"]["files"], json!([]));
        assert_eq!(parsed[0]["plan"]["commands"], json!([]));
        let (_, text, _) = run_setup(&ctx, &target, SetupMode::Preview, false);
        assert_eq!(text, "Cursor: nothing to change\n");

        // Undo puts every byte back and forgets the record.
        let (code, text, err) = run_setup(&ctx, &target, SetupMode::Undo, false);
        assert_eq!(code, 0, "{err}");
        assert_eq!(text, "Cursor: took back the last change\n");
        assert_eq!(fs::read(&mcp).unwrap(), original.as_bytes());
        assert!(!hooks.exists());
        assert!(!setup_store::exists(data.path(), "cursor"));
        let (code, text, _) = run_setup(&ctx, &target, SetupMode::Undo, false);
        assert_eq!(code, 0);
        assert_eq!(text, "Cursor: there is no change to take back\n");
    }

    #[test]
    fn uninstall_removes_fulis_entries_and_reports_as_json() {
        let home = TempDir::new("setup-uninstall");
        let data = TempDir::new("setup-uninstall-data");
        let ctx = context("setup-uninstall", data.path());
        let target = SetupTarget {
            home: home.path().to_path_buf(),
            fuli_bin: "/opt/fuli/fuli".into(),
        };
        let (code, _, _) = run_setup(&ctx, &target, SetupMode::Apply, true);
        assert_eq!(code, 0);
        let (code, json_out, _) = run_setup(&ctx, &target, SetupMode::Uninstall, true);
        assert_eq!(code, 0);
        let parsed: Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed[0]["applied"]["action"], "uninstall");
        assert!(!setup_store::exists(data.path(), "cursor"));
        let mcp = fs::read_to_string(home.path().join(".cursor").join("mcp.json")).unwrap();
        assert!(!mcp.contains("fuli-next"));
        let (_, json_out, _) = run_setup(&ctx, &target, SetupMode::Uninstall, true);
        assert_eq!(
            serde_json::from_str::<Value>(&json_out).unwrap()[0]["changed"],
            false
        );
    }

    #[test]
    fn a_dsh_that_never_started_says_to_open_it_first() {
        let home = TempDir::new("setup-dsh-home");
        let data = TempDir::new("setup-dsh-data");
        let ctx = context("setup-dsh", data.path());
        let target = SetupTarget {
            home: home.path().to_path_buf(),
            fuli_bin: "/opt/fuli/fuli".into(),
        };
        let open_first = "DSH: DSH has not been started yet, so it has no settings file. \
                          Open DSH once, then run fuli setup again.\n";
        for mode in [SetupMode::Preview, SetupMode::Apply] {
            let mut a = args(mode, false);
            a.client = Some("dsh".into());
            let (mut out, mut err) = (Vec::new(), Vec::new());
            assert_eq!(run(&ctx, &a, &target, &NoCommands, &mut out, &mut err), 0);
            let text = String::from_utf8(out).unwrap();
            assert_eq!(
                text, open_first,
                "{mode:?}: no preview hint, no 'nothing to change'"
            );
            assert!(!setup_store::exists(data.path(), "dsh"));

            a.json = true;
            let mut out = Vec::new();
            run(&ctx, &a, &target, &NoCommands, &mut out, &mut Vec::new());
            let parsed: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(parsed[0]["waiting_for"], "dsh_start_once_first");
            assert_eq!(parsed[0]["changed"], false);
        }
    }

    #[test]
    fn a_dsh_profile_without_the_hook_bridge_is_named_after_setup() {
        let home = TempDir::new("setup-dsh-bridge-home");
        let data = TempDir::new("setup-dsh-bridge-data");
        let ctx = context("setup-dsh-bridge", data.path());
        let profile = home.path().join(".dsh").join("profiles").join("web");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("cordis.patch.yml"), "").unwrap();
        let target = SetupTarget {
            home: home.path().to_path_buf(),
            fuli_bin: "/opt/fuli/fuli".into(),
        };
        let mut a = args(SetupMode::Apply, false);
        a.client = Some("dsh".into());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(run(&ctx, &a, &target, &NoCommands, &mut out, &mut err), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains(
                "  Some DSH profiles lack DeepSeek's hook bridge \
                 (@deepseek-ai/dsh-hooks-claude-code): FULI's tools work there, \
                 but turns are not recorded. Install it, then run fuli setup again.\n"
            ),
            "{text}"
        );
        assert!(setup_store::exists(data.path(), "dsh"));
    }

    #[test]
    fn unknown_clients_and_clients_without_setup_are_said_plainly() {
        let data = TempDir::new("setup-unknown");
        let ctx = context("setup-unknown", data.path());
        let target = SetupTarget {
            home: data.path().to_path_buf(),
            fuli_bin: "/opt/fuli/fuli".into(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut a = args(SetupMode::Preview, false);
        a.client = Some("no-such-client".into());
        assert_eq!(run(&ctx, &a, &target, &NoCommands, &mut out, &mut err), 2);
        assert!(String::from_utf8(err).unwrap().contains("no-such-client"));

        let (mut out, mut err) = (Vec::new(), Vec::new());
        a.client = Some("kiro".into());
        assert_eq!(run(&ctx, &a, &target, &NoCommands, &mut out, &mut err), 1);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("cannot connect itself")
        );
    }
}
