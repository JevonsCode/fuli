//! The `fuli` command. This file only reads the command line, gathers what the process
//! knows about itself (stdin, working folder, environment) and hands off to one command.

mod args;
mod call;
mod context;
mod daemon_ctl;
mod daemon_link;
mod hook;
mod lifecycle;
mod mcp;
mod setup_cmd;
mod setup_store;
mod status;
mod strings;

use std::io::{self, Read, Write};

use fuli_clients::is_fuli_internal;
use fuli_domain::normalize_client_id;
use fuli_domain::paths::is_inside_sandbox;
use fuli_ipc::Caller;

use crate::args::Command;
use crate::context::{Context, DEBUG_ENV};
use crate::daemon_link::PipeDaemon;
use crate::strings::Strings;

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let invocation = match args::parse(&argv) {
        Ok(invocation) => invocation,
        Err(e) => {
            let strings = Strings::new(fuli_domain::lang::detect());
            // A broken hook line must still never block the client's prompt.
            if args::is_hook_invocation(&argv) {
                if std::env::var_os(DEBUG_ENV).is_some() {
                    eprintln!("fuli hook: {}", strings.arg_error(&e));
                }
                return 0;
            }
            eprintln!("{}", strings.arg_error(&e));
            return 2;
        }
    };
    let ctx = Context::from_flags(invocation.ipc_name.as_deref(), invocation.data_dir);
    let strings = Strings::new(ctx.lang);
    let (stdout, stderr) = (io::stdout(), io::stderr());
    let (mut out, mut err) = (stdout.lock(), stderr.lock());

    match invocation.command {
        Command::Help => print(&mut out, &strings.help()),
        Command::Version => print(&mut out, &format!("{}\n", strings.version())),
        Command::Hook { client, event } => {
            let mut raw = Vec::new();
            let _ = io::stdin().lock().read_to_end(&mut raw);
            let payload = String::from_utf8_lossy(&raw);
            let input = hook::HookInput {
                client: &client,
                event: &event,
                payload: &payload,
                process_cwd: current_dir(),
                internal_marker: is_fuli_internal(),
            };
            hook::run(&ctx, &input, &mut out, &mut err);
            0
        }
        Command::Mcp { client, session } => {
            drop(out);
            let cwd = current_dir();
            let session_hint = client.as_deref().and_then(mcp::session_from_env);
            let mut mcp_session = mcp::McpSession {
                client_flag: client,
                session_flag: session,
                session_hint,
                client_info_name: None,
                fuli_internal: is_fuli_internal() || is_inside_sandbox(&ctx.data_dir, &cwd),
                cwd,
                lang: ctx.lang,
                client_lists_roots: false,
                ask_roots: false,
            };
            let daemon = PipeDaemon::new(&ctx);
            match mcp::serve(
                &mut mcp_session,
                &daemon,
                io::stdin().lock(),
                io::stdout().lock(),
            ) {
                Ok(()) => 0,
                Err(_) => 1,
            }
        }
        Command::Setup(setup_args) => match setup_cmd::SetupTarget::resolve(&setup_args) {
            Some(target) => {
                let runner = fuli_clients::process::SystemCommandRunner;
                setup_cmd::run(&ctx, &setup_args, &target, &runner, &mut out, &mut err)
            }
            None => {
                print(&mut err, &format!("{}\n", strings.own_path_unknown()));
                1
            }
        },
        Command::Status { json } => status::run(&ctx, json, &mut out),
        Command::Start => lifecycle::start(&ctx, &mut out, &mut err),
        Command::Stop => lifecycle::stop(&ctx, &mut out, &mut err),
        Command::Open { page } => lifecycle::open(&ctx, page, &mut out, &mut err),
        Command::Call {
            tool,
            arguments,
            client,
            session,
        } => {
            let caller = Caller {
                client: normalize_client_id(client.as_deref().unwrap_or("cli")),
                session_id: session,
                session_hint: None,
                cwd: current_dir(),
                fuli_internal: is_fuli_internal(),
            };
            let daemon = PipeDaemon::new(&ctx);
            call::run(
                &strings, &tool, arguments, caller, &daemon, &mut out, &mut err,
            )
        }
    }
}

fn current_dir() -> String {
    std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default()
}

/// Writes text and returns exit code 0.
fn print(stream: &mut dyn Write, text: &str) -> i32 {
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
    0
}
