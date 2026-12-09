//! One headless JSON answer from Claude Code, on the person's own login:
//! `claude -p --output-format json --json-schema <schema> --tools "" --strict-mcp-config
//!  --no-session-persistence --permission-mode dontAsk [--model <m>]`, prompt on stdin.
//!
//! Never `--bare`: bare mode does not read the subscription login (OAuth or keychain), so it
//! would need an API key. Without it the person's user-level hooks, skills and memory still
//! load; the [`crate::FULI_INTERNAL_ENV`] marker lets FULI's own hooks skip recording.
//! `--setting-sources` (user, project, local) exists, but its help does not say whether
//! leaving out `user` keeps the login working, so it is not used.
//!
//! The answer is the `structured_output` field of the JSON result (absent when the run ended
//! without valid output, e.g. a refusal).

use serde_json::Value;

use super::{ClaudeCode, ID, INFO};
use crate::ClientError;
use crate::one_shot::{
    OneShot, OneShotOutput, OneShotRequest, internal_env, run_and_parse, value_text,
};
use crate::process::{CommandSpec, clean_model_name};

/// Settings for this one run that switch every hook off.
const NO_HOOKS: &str = r#"{"disableAllHooks":true}"#;

/// The exact command line, without starting anything.
pub fn one_shot_command(req: &OneShotRequest) -> CommandSpec {
    let mut args: Vec<String> = ["-p", "--output-format", "json", "--json-schema"]
        .map(String::from)
        .to_vec();
    args.push(req.json_schema.to_string());
    // `--tools` takes a list: "" disables every tool. The next argument is a flag, and the
    // prompt goes on stdin, so nothing is swallowed into the list.
    args.extend(
        [
            "--tools",
            "",
            "--strict-mcp-config",
            "--no-session-persistence",
            "--permission-mode",
            "dontAsk",
            // No hook runs in this run: it is FULI's own question, not a turn of the person's.
            "--settings",
            NO_HOOKS,
        ]
        .map(String::from),
    );
    if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
        args.extend(["--model".to_string(), m]);
    }
    CommandSpec {
        program: INFO.program.into(),
        args,
        env: internal_env(),
        cwd: req.cwd.clone(),
        stdin: Some(req.prompt.clone()),
        files: Vec::new(),
    }
}

/// The structured answer from `--output-format json` output.
pub fn parse_output(stdout: &str) -> Result<String, ClientError> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| ClientError::BadOutput(format!("not JSON: {e}")))?;
    let result = v["result"].as_str().unwrap_or("");
    if v["is_error"].as_bool().unwrap_or(false) {
        return Err(ClientError::Reported(result.to_string()));
    }
    if let Some(s) = v.get("structured_output").filter(|s| !s.is_null()) {
        return Ok(value_text(s));
    }
    // Some versions put the JSON answer only in `result`.
    if serde_json::from_str::<Value>(result.trim()).is_ok_and(|r| r.is_object() || r.is_array()) {
        return Ok(result.trim().to_string());
    }
    Err(ClientError::BadOutput("no structured_output".into()))
}

impl OneShot for ClaudeCode {
    fn one_shot_json(&self, req: &OneShotRequest) -> Result<OneShotOutput, ClientError> {
        run_and_parse(ID, &one_shot_command(req), req.timeout, parse_output)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::FULI_INTERNAL_ENV;
    use serde_json::json;

    fn req() -> OneShotRequest {
        OneShotRequest {
            prompt: "Group these notes.".into(),
            json_schema: json!({"type":"object","properties":{"groups":{"type":"array"}}}),
            timeout: Duration::from_secs(60),
            model: Some("sonnet".into()),
            cwd: PathBuf::from("/sandbox/fuli-internal"),
            opted_in: false,
        }
    }

    #[test]
    fn command_line_is_exact_marked_and_never_bare() {
        let spec = one_shot_command(&req());
        assert_eq!(spec.program, "claude");
        assert_eq!(
            spec.args,
            [
                "-p",
                "--output-format",
                "json",
                "--json-schema",
                req().json_schema.to_string().as_str(),
                "--tools",
                "",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--permission-mode",
                "dontAsk",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--model",
                "sonnet",
            ]
        );
        assert!(!spec.args.iter().any(|a| a == "--bare"));
        assert_eq!(spec.env_value(FULI_INTERNAL_ENV), Some("1"));
        assert_eq!(spec.cwd, PathBuf::from("/sandbox/fuli-internal"));
        assert_eq!(spec.stdin.as_deref(), Some("Group these notes."));
        assert!(spec.files.is_empty());
        let mut no_model = req();
        no_model.model = Some("bad model".into());
        assert!(
            !one_shot_command(&no_model)
                .args
                .iter()
                .any(|a| a == "--model")
        );
    }

    #[test]
    fn the_structured_output_is_the_answer() {
        let raw = r#"{"type":"result","is_error":false,"result":"done","session_id":"s","structured_output":{"groups":[1]}}"#;
        assert_eq!(parse_output(raw).unwrap(), r#"{"groups":[1]}"#);
        let only_result = r#"{"type":"result","is_error":false,"result":"{\"groups\":[]}"}"#;
        assert_eq!(parse_output(only_result).unwrap(), r#"{"groups":[]}"#);
        assert!(matches!(
            parse_output(r#"{"type":"result","is_error":false,"result":"I can't"}"#),
            Err(ClientError::BadOutput(_))
        ));
        assert!(matches!(
            parse_output(r#"{"is_error":true,"result":"Credit balance is too low"}"#),
            Err(ClientError::Reported(m)) if m == "Credit balance is too low"
        ));
        assert!(parse_output("plain text").is_err());
    }
}
