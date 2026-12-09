//! One wake: frame the message, start the bot's client through `fuli_clients`, answer its asks
//! by the bot's permissions, and read the outcome off the settled run. Process handling (spawn,
//! stdin/stdout, deadline, killing the whole tree) is `fuli_clients::live_run`'s; this file only
//! wires it up.

use std::sync::atomic::Ordering;
use std::sync::mpsc;

use fuli_clients::live::{Ask, AskSubject, LaunchRequest, LiveEvent, ProviderAdapter};
use fuli_clients::live_run::run_live_until;
use fuli_clients::process::resolve_cli_binary;
use fuli_domain::FULI_INTERNAL_ENV;

use crate::child_env;
use crate::error::WakeError;
use crate::outcome::{RunFacts, WakeOutcome, outcome};
use crate::permissions::WakePolicy;
use crate::prompt::wake_prompt;
use crate::request::WakeRequest;

/// Wakes the bot in the client named by `request.client_id`.
pub fn wake_in_client(
    request: &WakeRequest,
    on_event: &mut dyn FnMut(&LiveEvent),
) -> Result<WakeOutcome, WakeError> {
    let client = fuli_clients::get(&request.client_id).ok_or_else(|| WakeError::UnknownClient {
        client: request.client_id.clone(),
    })?;
    let adapter = client.wake().ok_or_else(|| WakeError::CannotWake {
        client: client.info().name.to_string(),
    })?;
    wake(request, adapter, on_event)
}

/// Wakes the bot through `adapter`. `on_event` sees every event the client streams. Returns an
/// error only when the client could not be started at all; every run that started ends in a
/// [`WakeOutcome`], whose state says whether it finished.
pub fn wake(
    request: &WakeRequest,
    adapter: &dyn ProviderAdapter,
    on_event: &mut dyn FnMut(&LiveEvent),
) -> Result<WakeOutcome, WakeError> {
    // Without its folder the client would silently run wherever the service runs.
    if !request.workdir.is_dir() {
        return Err(WakeError::WorkdirMissing {
            path: request.workdir.clone(),
        });
    }
    let cwd = request.workdir.display().to_string();
    let policy = WakePolicy::from_permissions(&request.permissions);
    let launch_request = LaunchRequest {
        prompt: wake_prompt(request),
        session_id: request.client_session_id.clone(),
        allow_write: policy.allow_write(),
        model: None,
        attachments: Vec::new(),
        cwd: Some(cwd.clone()),
        config_home: request.config_home.clone(),
    };
    let mut launch = adapter.launch(&launch_request);
    if resolve_cli_binary(&launch.program).is_none() {
        return Err(WakeError::NotInstalled {
            client: request.client_id.clone(),
            program: launch.program,
        });
    }
    child_env::prepare(
        &mut launch,
        &request.extra_env,
        std::env::var_os(FULI_INTERNAL_ENV).is_some(),
    );
    let how_it_ran = launch.display.clone();
    let login_command = launch.login_command.clone();

    let (answers, inbox) = mpsc::channel();
    let mut refused = Vec::new();
    let stopped = || {
        request
            .stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::SeqCst))
    };
    let tracker = run_live_until(
        launch,
        Some(&cwd),
        request.timeout,
        &inbox,
        &stopped,
        |event, _| {
            if let LiveEvent::Ask(ask) = event {
                if !policy.allows(ask) {
                    refused.push(describe(ask));
                }
                // The receiver lives until the run returns, so this cannot fail while it runs.
                let _ = answers.send((ask.id.clone(), policy.answer(ask)));
            }
            on_event(event);
        },
    );
    Ok(outcome(
        &tracker,
        RunFacts {
            timeout_secs: request.timeout.as_secs(),
            refused,
            login_command,
            how_it_ran,
            requested_session: request.client_session_id.clone(),
        },
    ))
}

/// A refused ask, as a person would say it ("it was not allowed to …").
fn describe(ask: &Ask) -> String {
    match &ask.subject {
        AskSubject::RunCommand { command } => format!("run `{command}`"),
        AskSubject::UseTool { name } => format!("use {name}"),
        AskSubject::Action {
            title: Some(title), ..
        } => format!("do \"{title}\""),
        AskSubject::Action { tool, .. } => format!("use a {} tool", tool_word(*tool)),
        AskSubject::EditOutsideProject => "edit files outside its folder".into(),
        AskSubject::Question => "ask the person a question".into(),
    }
}

fn tool_word(tool: fuli_clients::policy::ToolKind) -> &'static str {
    use fuli_clients::policy::ToolKind::*;
    match tool {
        Read => "read",
        Search => "search",
        Edit => "edit",
        Delete => "delete",
        Move => "move",
        Execute => "run",
        Fetch => "fetch",
        Think => "think",
        Other => "other",
    }
}
