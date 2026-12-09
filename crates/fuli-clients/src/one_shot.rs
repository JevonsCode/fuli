//! One headless prompt answered as JSON matching a schema, run in the client the person
//! already logged into (no API key of FULI's own). Used for background tidying.
//!
//! Every one-shot child gets [`FULI_INTERNAL_ENV`]`=1` and runs in the working directory the
//! caller gives (FULI's own sandbox folder), so the person's hooks can tell it apart and
//! project files are not in reach.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::ClientError;
use crate::hook_event::FULI_INTERNAL_ENV;
use crate::process::{CommandSpec, ProcessOutput, run_command, tail};

/// One prompt to answer as JSON.
#[derive(Debug, Clone)]
pub struct OneShotRequest {
    pub prompt: String,
    /// The JSON Schema the answer must match.
    pub json_schema: Value,
    pub timeout: Duration,
    pub model: Option<String>,
    /// Working directory for the child: FULI's own sandbox folder, never a project.
    pub cwd: PathBuf,
    /// The person said yes to one-shot runs in this client (needed where
    /// [`crate::ClientInfo::needs_opt_in_for_one_shot`] is set).
    pub opted_in: bool,
}

/// The client's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneShotOutput {
    /// The JSON answer as text (the client's structured output when it reports one).
    pub text: String,
    /// Everything the client printed on stdout.
    pub raw: String,
}

impl OneShotOutput {
    /// The answer parsed as JSON.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(self.text.trim()).ok()
    }
}

/// A client that can answer one prompt headlessly.
pub trait OneShot: Sync {
    fn one_shot_json(&self, req: &OneShotRequest) -> Result<OneShotOutput, ClientError>;
}

/// The marker every one-shot child carries.
pub(crate) fn internal_env() -> Vec<(String, String)> {
    vec![(FULI_INTERNAL_ENV.to_string(), "1".to_string())]
}

/// Runs the command and hands a successful run's stdout to `parse`; a failed run becomes
/// [`ClientError::Exit`] (or [`ClientError::NeedsLogin`] when it says so).
pub(crate) fn run_and_parse(
    client_id: &str,
    spec: &CommandSpec,
    timeout: Duration,
    parse: impl Fn(&str) -> Result<String, ClientError>,
) -> Result<OneShotOutput, ClientError> {
    let out: ProcessOutput = run_command(spec, timeout)?;
    let parsed = parse(&out.stdout);
    if !out.success && parsed.is_err() {
        let said = format!("{}\n{}", out.stderr, out.stdout);
        if crate::policy::looks_like_login_problem(&said) {
            return Err(ClientError::NeedsLogin {
                client: client_id.into(),
            });
        }
        return Err(ClientError::Exit {
            code: out.code,
            stderr_tail: tail(&out.stderr, 400),
        });
    }
    if let Err(ClientError::BadOutput(msg) | ClientError::Reported(msg)) = &parsed
        && crate::policy::looks_like_login_problem(msg)
    {
        return Err(ClientError::NeedsLogin {
            client: client_id.into(),
        });
    }
    Ok(OneShotOutput {
        text: parsed?,
        raw: out.stdout,
    })
}

/// A structured value as text: strings as they are, anything else as compact JSON.
pub(crate) fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}
