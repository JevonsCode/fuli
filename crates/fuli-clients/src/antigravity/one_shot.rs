//! One headless JSON answer from `agy`, on the person's own login:
//! `agy -p <prompt> --output-format json --json-schema <schema> --mode plan --sandbox
//!  --disable-slash-commands [--model <m>]`.
//!
//! agy has no switch that turns tools off, so plan mode (no edits) plus the sandbox (terminal
//! restrictions) is the guard; `--dangerously-skip-permissions` is never passed. That is why
//! this client needs the person's opt-in first ([`OneShotRequest::opted_in`]).
//!
//! The answer is `structured_output` (or `response`) of the JSON result; a result with
//! `status: "ERROR"` or an `error` field is a failure. This shape is not verified against a
//! recorded run.

use serde_json::Value;

use super::{Antigravity, ID, INFO};
use crate::ClientError;
use crate::one_shot::{
    OneShot, OneShotOutput, OneShotRequest, internal_env, run_and_parse, value_text,
};
use crate::process::{CommandSpec, clean_model_name};

/// The exact command line, without starting anything.
pub fn one_shot_command(req: &OneShotRequest) -> CommandSpec {
    let mut args = vec![
        "-p".to_string(),
        req.prompt.clone(),
        "--output-format".into(),
        "json".into(),
        "--json-schema".into(),
        req.json_schema.to_string(),
        "--mode".into(),
        "plan".into(),
        "--sandbox".into(),
        "--disable-slash-commands".into(),
    ];
    if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
        args.extend(["--model".to_string(), m]);
    }
    CommandSpec {
        program: INFO.program.into(),
        args,
        env: internal_env(),
        cwd: req.cwd.clone(),
        stdin: None,
        files: Vec::new(),
    }
}

/// The structured answer from `--output-format json` output.
pub fn parse_output(stdout: &str) -> Result<String, ClientError> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| ClientError::BadOutput(format!("not JSON: {e}")))?;
    if v["status"] == "ERROR" || v.get("error").is_some_and(|e| !e.is_null()) {
        let msg = v["error"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| v["error"].to_string());
        return Err(ClientError::BadOutput(msg));
    }
    for key in ["structured_output", "response"] {
        if let Some(s) = v.get(key).filter(|s| !s.is_null()) {
            return Ok(value_text(s));
        }
    }
    Err(ClientError::BadOutput("no structured_output".into()))
}

impl OneShot for Antigravity {
    fn one_shot_json(&self, req: &OneShotRequest) -> Result<OneShotOutput, ClientError> {
        if !req.opted_in {
            return Err(ClientError::OptInRequired {
                client: ID.into(),
                what: "one_shot_json",
            });
        }
        run_and_parse(ID, &one_shot_command(req), req.timeout, parse_output)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::FULI_INTERNAL_ENV;

    fn req() -> OneShotRequest {
        OneShotRequest {
            prompt: "sort these".into(),
            json_schema: json!({"type":"object","properties":{"ok":{"type":"boolean"}}}),
            timeout: Duration::from_secs(5),
            model: Some("gemini-x".into()),
            cwd: PathBuf::from("/sandbox"),
            opted_in: true,
        }
    }

    #[test]
    fn command_line_is_exact_and_marked_internal() {
        let spec = one_shot_command(&req());
        assert_eq!(spec.program, "agy");
        let schema = req().json_schema.to_string();
        assert_eq!(
            spec.args,
            [
                "-p",
                "sort these",
                "--output-format",
                "json",
                "--json-schema",
                schema.as_str(),
                "--mode",
                "plan",
                "--sandbox",
                "--disable-slash-commands",
                "--model",
                "gemini-x",
            ]
        );
        assert_eq!(spec.env_value(FULI_INTERNAL_ENV), Some("1"));
        assert_eq!(spec.cwd, PathBuf::from("/sandbox"));
        assert!(
            !spec
                .args
                .iter()
                .any(|a| a.contains("dangerously") || a == "--bare")
        );
    }

    #[test]
    fn without_opt_in_nothing_is_started() {
        // The program does not need to exist: the refusal comes before any spawn.
        let r = Antigravity.one_shot_json(&OneShotRequest {
            opted_in: false,
            ..req()
        });
        assert!(matches!(r, Err(ClientError::OptInRequired { .. })));
    }

    #[test]
    fn output_is_read_from_structured_output_or_response() {
        assert_eq!(
            parse_output(r#"{"structured_output":{"ok":true}}"#).unwrap(),
            r#"{"ok":true}"#
        );
        assert_eq!(
            parse_output(r#"{"response":"{\"ok\":1}"}"#).unwrap(),
            r#"{"ok":1}"#
        );
        assert!(matches!(
            parse_output(r#"{"status":"ERROR","error":"quota"}"#),
            Err(ClientError::BadOutput(m)) if m == "quota"
        ));
        assert!(parse_output("plain text").is_err());
        assert!(parse_output(r#"{"other":1}"#).is_err());
    }
}
