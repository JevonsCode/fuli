//! Reads the command line into a [`Command`]. Hand-written: the `fuli` command must start
//! fast and stay small, and its grammar is tiny. Every option takes `--name value` or
//! `--name=value`; `--ipc-name` and `--data-dir` may appear anywhere.

use std::path::PathBuf;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub ipc_name: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Help,
    Version,
    Hook {
        client: String,
        event: String,
    },
    Mcp {
        client: Option<String>,
        session: Option<String>,
    },
    Setup(SetupArgs),
    Status {
        json: bool,
    },
    Start,
    Stop,
    Open {
        page: Option<String>,
    },
    Call {
        tool: String,
        arguments: Value,
        client: Option<String>,
        session: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetupArgs {
    /// `None` = every client installed on this machine.
    pub client: Option<String>,
    pub mode: SetupMode,
    pub home: Option<PathBuf>,
    /// The `fuli` path written into client configs; defaults to this executable.
    pub fuli_bin: Option<String>,
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupMode {
    Preview,
    Apply,
    Undo,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    UnknownCommand(String),
    UnknownOption(String),
    MissingValue(String),
    Unexpected(String),
    /// Names what is missing in command-line terms (`<tool>`, `--client <id>`).
    MissingArgument(&'static str),
    Conflicting(String, String),
    BadJson(String),
}

const GLOBAL_IPC: &str = "--ipc-name";
const GLOBAL_DATA: &str = "--data-dir";

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Result<Invocation, ArgError> {
    let (ipc_name, data_dir, rest) = split_globals(args)?;
    let mut rest = rest.into_iter();
    let command = match rest.next() {
        None => Command::Help,
        Some(name) => {
            let tail: Vec<String> = rest.collect();
            parse_command(&name, &tail)?
        }
    };
    Ok(Invocation {
        ipc_name,
        data_dir: data_dir.map(PathBuf::from),
        command,
    })
}

/// Whether this command line asks for `fuli hook`, even a broken one: a hook must exit 0
/// whatever happens, so a wrong hook line never blocks the client's prompt.
pub fn is_hook_invocation(args: &[String]) -> bool {
    split_globals(args)
        .map(|(_, _, rest)| rest.first().map(String::as_str) == Some("hook"))
        .unwrap_or_else(|_| args.iter().any(|a| a == "hook"))
}

type Globals = (Option<String>, Option<String>, Vec<String>);

fn split_globals(args: &[String]) -> Result<Globals, ArgError> {
    let (mut ipc, mut data, mut rest) = (None, None, Vec::new());
    let mut it = args.iter();
    while let Some(token) = it.next() {
        match split_option(token) {
            Some((GLOBAL_IPC, inline)) => ipc = Some(value(GLOBAL_IPC, inline, &mut it)?),
            Some((GLOBAL_DATA, inline)) => data = Some(value(GLOBAL_DATA, inline, &mut it)?),
            _ => rest.push(token.clone()),
        }
    }
    Ok((ipc, data, rest))
}

/// `--name` or `--name=value` → `(name, inline value)`; anything else is not an option.
fn split_option(token: &str) -> Option<(&str, Option<&str>)> {
    if !token.starts_with("--") || token.len() == 2 {
        return None;
    }
    Some(match token.split_once('=') {
        Some((name, v)) => (name, Some(v)),
        None => (token, None),
    })
}

fn value<'a>(
    name: &str,
    inline: Option<&str>,
    it: &mut impl Iterator<Item = &'a String>,
) -> Result<String, ArgError> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    match it.next() {
        Some(v) if !v.starts_with("--") => Ok(v.clone()),
        _ => Err(ArgError::MissingValue(name.to_string())),
    }
}

fn no_inline(name: &str, inline: Option<&str>) -> Result<(), ArgError> {
    match inline {
        None => Ok(()),
        Some(v) => Err(ArgError::Unexpected(format!("{name}={v}"))),
    }
}

fn parse_command(name: &str, tail: &[String]) -> Result<Command, ArgError> {
    match name {
        "help" | "-h" | "--help" => only_flags(tail, Command::Help),
        "version" | "-V" | "--version" => only_flags(tail, Command::Version),
        "hook" => parse_hook(tail),
        "mcp" => parse_mcp(tail),
        "setup" => parse_setup(tail),
        "status" => parse_status(tail),
        "start" => only_flags(tail, Command::Start),
        "stop" => only_flags(tail, Command::Stop),
        "open" => parse_open(tail),
        "call" => parse_call(tail),
        other => Err(ArgError::UnknownCommand(other.to_string())),
    }
}

/// A command that takes nothing more.
fn only_flags(tail: &[String], command: Command) -> Result<Command, ArgError> {
    match tail.first() {
        None => Ok(command),
        Some(extra) if split_option(extra).is_some() => Err(ArgError::UnknownOption(extra.clone())),
        Some(extra) => Err(ArgError::Unexpected(extra.clone())),
    }
}

fn unknown(token: &str) -> ArgError {
    match split_option(token) {
        Some((name, _)) => ArgError::UnknownOption(name.to_string()),
        None => ArgError::Unexpected(token.to_string()),
    }
}

fn parse_hook(tail: &[String]) -> Result<Command, ArgError> {
    let (mut client, mut event) = (None, String::new());
    let mut it = tail.iter();
    while let Some(token) = it.next() {
        match split_option(token) {
            Some(("--client", inline)) => client = Some(value("--client", inline, &mut it)?),
            Some(("--event", inline)) => event = value("--event", inline, &mut it)?,
            _ => return Err(unknown(token)),
        }
    }
    let client = client.ok_or(ArgError::MissingArgument("--client <id>"))?;
    Ok(Command::Hook { client, event })
}

fn parse_mcp(tail: &[String]) -> Result<Command, ArgError> {
    let (mut client, mut session) = (None, None);
    let mut it = tail.iter();
    while let Some(token) = it.next() {
        match split_option(token) {
            Some(("--client", inline)) => client = Some(value("--client", inline, &mut it)?),
            Some(("--session", inline)) => session = Some(value("--session", inline, &mut it)?),
            _ => return Err(unknown(token)),
        }
    }
    Ok(Command::Mcp { client, session })
}

fn parse_setup(tail: &[String]) -> Result<Command, ArgError> {
    let mut args = SetupArgs {
        client: None,
        mode: SetupMode::Preview,
        home: None,
        fuli_bin: None,
        json: false,
    };
    let mut all = false;
    let mut mode_flag: Option<String> = None;
    let mut it = tail.iter();
    while let Some(token) = it.next() {
        let Some((name, inline)) = split_option(token) else {
            return Err(ArgError::Unexpected(token.clone()));
        };
        let mode = match name {
            "--client" => {
                args.client = Some(value(name, inline, &mut it)?);
                None
            }
            "--home" => {
                args.home = Some(PathBuf::from(value(name, inline, &mut it)?));
                None
            }
            "--fuli-bin" => {
                args.fuli_bin = Some(value(name, inline, &mut it)?);
                None
            }
            "--all" | "--json" => {
                no_inline(name, inline)?;
                if name == "--all" {
                    all = true;
                } else {
                    args.json = true;
                }
                None
            }
            "--preview" => Some(SetupMode::Preview),
            "--apply" => Some(SetupMode::Apply),
            "--undo" => Some(SetupMode::Undo),
            "--uninstall" => Some(SetupMode::Uninstall),
            _ => return Err(ArgError::UnknownOption(name.to_string())),
        };
        if let Some(mode) = mode {
            no_inline(name, inline)?;
            if let Some(previous) = mode_flag.as_deref()
                && previous != name
            {
                return Err(ArgError::Conflicting(
                    previous.to_string(),
                    name.to_string(),
                ));
            }
            mode_flag = Some(name.to_string());
            args.mode = mode;
        }
    }
    if all && args.client.is_some() {
        return Err(ArgError::Conflicting("--client".into(), "--all".into()));
    }
    Ok(Command::Setup(args))
}

fn parse_status(tail: &[String]) -> Result<Command, ArgError> {
    let mut json = false;
    for token in tail {
        match split_option(token) {
            Some(("--json", inline)) => {
                no_inline("--json", inline)?;
                json = true;
            }
            _ => return Err(unknown(token)),
        }
    }
    Ok(Command::Status { json })
}

fn parse_open(tail: &[String]) -> Result<Command, ArgError> {
    let mut page = None;
    for token in tail {
        if split_option(token).is_some() || page.is_some() {
            return Err(unknown(token));
        }
        page = Some(token.clone());
    }
    Ok(Command::Open { page })
}

fn parse_call(tail: &[String]) -> Result<Command, ArgError> {
    let (mut client, mut session) = (None, None);
    let mut positional: Vec<&String> = Vec::new();
    let mut it = tail.iter();
    while let Some(token) = it.next() {
        match split_option(token) {
            Some(("--client", inline)) => client = Some(value("--client", inline, &mut it)?),
            Some(("--session", inline)) => session = Some(value("--session", inline, &mut it)?),
            Some(_) => return Err(unknown(token)),
            None => positional.push(token),
        }
    }
    let mut positional = positional.into_iter();
    let tool = positional
        .next()
        .ok_or(ArgError::MissingArgument("<tool>"))?
        .clone();
    let arguments = match positional.next() {
        None => Value::Object(Default::default()),
        Some(raw) => serde_json::from_str(raw).map_err(|e| ArgError::BadJson(e.to_string()))?,
    };
    if let Some(extra) = positional.next() {
        return Err(ArgError::Unexpected(extra.clone()));
    }
    Ok(Command::Call {
        tool,
        arguments,
        client,
        session,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(line: &str) -> Result<Invocation, ArgError> {
        let args: Vec<String> = line.split_whitespace().map(String::from).collect();
        parse(&args)
    }

    fn command(line: &str) -> Command {
        run(line).expect(line).command
    }

    #[test]
    fn no_arguments_and_help_spellings_show_help() {
        assert_eq!(command(""), Command::Help);
        for line in ["help", "-h", "--help"] {
            assert_eq!(command(line), Command::Help);
        }
        for line in ["version", "-V", "--version"] {
            assert_eq!(command(line), Command::Version);
        }
        assert_eq!(
            run("help me"),
            Err(ArgError::Unexpected("me".into())),
            "help takes nothing"
        );
    }

    #[test]
    fn global_options_are_read_anywhere() {
        let inv = run("--ipc-name pipe-a status --data-dir=/tmp/d --json").unwrap();
        assert_eq!(inv.ipc_name.as_deref(), Some("pipe-a"));
        assert_eq!(inv.data_dir, Some(PathBuf::from("/tmp/d")));
        assert_eq!(inv.command, Command::Status { json: true });
        assert_eq!(
            run("status --ipc-name"),
            Err(ArgError::MissingValue("--ipc-name".into()))
        );
    }

    #[test]
    fn hook_needs_a_client_and_takes_an_event() {
        assert_eq!(
            command("hook --client codex --event prompt"),
            Command::Hook {
                client: "codex".into(),
                event: "prompt".into()
            }
        );
        assert_eq!(
            command("hook --client=cursor"),
            Command::Hook {
                client: "cursor".into(),
                event: String::new()
            }
        );
        assert_eq!(
            run("hook --event stop"),
            Err(ArgError::MissingArgument("--client <id>"))
        );
        assert_eq!(
            run("hook --client x --bogus"),
            Err(ArgError::UnknownOption("--bogus".into()))
        );
        let broken: Vec<String> = ["--ipc-name", "p", "hook", "--nope"]
            .map(String::from)
            .to_vec();
        assert!(is_hook_invocation(&broken));
        assert!(!is_hook_invocation(&["status".to_string()]));
    }

    #[test]
    fn mcp_takes_an_optional_client_and_session() {
        assert_eq!(
            command("mcp"),
            Command::Mcp {
                client: None,
                session: None
            }
        );
        assert_eq!(
            command("mcp --client opencode --session s-1"),
            Command::Mcp {
                client: Some("opencode".into()),
                session: Some("s-1".into())
            }
        );
        assert_eq!(run("mcp extra"), Err(ArgError::Unexpected("extra".into())));
    }

    #[test]
    fn setup_defaults_to_a_preview_of_every_installed_client() {
        let Command::Setup(args) = command("setup") else {
            panic!()
        };
        assert_eq!(args.mode, SetupMode::Preview);
        assert_eq!(args.client, None);
        assert!(!args.json);

        let Command::Setup(args) =
            command("setup --client cursor --apply --home /h --fuli-bin /b/fuli --json")
        else {
            panic!()
        };
        assert_eq!(args.client.as_deref(), Some("cursor"));
        assert_eq!(args.mode, SetupMode::Apply);
        assert_eq!(args.home, Some(PathBuf::from("/h")));
        assert_eq!(args.fuli_bin.as_deref(), Some("/b/fuli"));
        assert!(args.json);

        for (flag, mode) in [
            ("--undo", SetupMode::Undo),
            ("--uninstall", SetupMode::Uninstall),
            ("--preview", SetupMode::Preview),
        ] {
            let Command::Setup(args) = command(&format!("setup --all {flag}")) else {
                panic!()
            };
            assert_eq!(args.mode, mode);
        }
        assert_eq!(
            run("setup --apply --undo"),
            Err(ArgError::Conflicting("--apply".into(), "--undo".into()))
        );
        assert_eq!(
            run("setup --all --client codex"),
            Err(ArgError::Conflicting("--client".into(), "--all".into()))
        );
        assert_eq!(
            run("setup --force"),
            Err(ArgError::UnknownOption("--force".into()))
        );
        assert_eq!(
            run("setup cursor"),
            Err(ArgError::Unexpected("cursor".into()))
        );
    }

    #[test]
    fn status_start_stop_and_open() {
        assert_eq!(command("status"), Command::Status { json: false });
        assert_eq!(command("start"), Command::Start);
        assert_eq!(command("stop"), Command::Stop);
        assert_eq!(command("open"), Command::Open { page: None });
        assert_eq!(
            command("open board"),
            Command::Open {
                page: Some("board".into())
            }
        );
        assert_eq!(run("open a b"), Err(ArgError::Unexpected("b".into())));
        assert_eq!(
            run("start --now"),
            Err(ArgError::UnknownOption("--now".into()))
        );
        assert_eq!(run("stop it"), Err(ArgError::Unexpected("it".into())));
        assert_eq!(
            run("status --json=yes"),
            Err(ArgError::Unexpected("--json=yes".into()))
        );
    }

    #[test]
    fn call_takes_a_tool_and_json_arguments() {
        assert_eq!(
            command(r#"call fuli_recall {"query":"pipes"} --client codex --session s"#),
            Command::Call {
                tool: "fuli_recall".into(),
                arguments: json!({"query": "pipes"}),
                client: Some("codex".into()),
                session: Some("s".into()),
            }
        );
        assert_eq!(
            command("call fuli_board"),
            Command::Call {
                tool: "fuli_board".into(),
                arguments: json!({}),
                client: None,
                session: None,
            }
        );
        assert_eq!(run("call"), Err(ArgError::MissingArgument("<tool>")));
        assert!(matches!(
            run("call fuli_save {oops"),
            Err(ArgError::BadJson(_))
        ));
        assert_eq!(
            run("call fuli_save {} more"),
            Err(ArgError::Unexpected("more".into()))
        );
    }

    #[test]
    fn unknown_commands_are_named() {
        assert_eq!(
            run("frobnicate"),
            Err(ArgError::UnknownCommand("frobnicate".into()))
        );
        assert_eq!(
            run("--data-dir /d frobnicate"),
            Err(ArgError::UnknownCommand("frobnicate".into()))
        );
    }
}
