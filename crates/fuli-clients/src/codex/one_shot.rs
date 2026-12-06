//! One headless JSON answer from Codex, on the person's own login:
//! `codex exec --json --ephemeral --sandbox read-only --skip-git-repo-check
//!  --ignore-user-config --ignore-rules --output-schema <file> [--model <m>] <prompt>`.
//!
//! `--ephemeral` keeps no rollout file; `--ignore-user-config` skips `config.toml` (so the
//! person's MCP servers and hooks, which run outside the sandbox, stay off) while the saved
//! login is still used; `--skip-git-repo-check` because FULI's sandbox folder is no git
//! repository. The schema is written into the working directory first.
//!
//! `--json` prints one event per line: each finished `agent_message` item carries reply text
//! (the last one is the answer).

use serde_json::Value;

use super::{Codex, ID, INFO};
use crate::ClientError;
use crate::one_shot::{OneShot, OneShotOutput, OneShotRequest, internal_env, run_and_parse};
use crate::process::{CommandSpec, clean_model_name};

/// File name of the schema written into the working directory.
pub const SCHEMA_FILE: &str = "fuli-output-schema.json";

/// The exact command line, without starting anything.
pub fn one_shot_command(req: &OneShotRequest) -> CommandSpec {
    let schema_path = req.cwd.join(SCHEMA_FILE);
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--ephemeral",
        "--sandbox",
        "read-only",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ignore-rules",
        "--output-schema",
    ]
    .map(String::from)
    .to_vec();
    args.push(schema_path.display().to_string());
    if let Some(m) = req.model.as_deref().and_then(clean_model_name) {
        args.extend(["--model".to_string(), m]);
    }
    // `-` makes Codex read the prompt from stdin: a long prompt as an argument is refused by
    // Windows (32,767 characters for the whole command line).
    args.push("-".to_string());
    CommandSpec {
        program: INFO.program.into(),
        args,
        env: internal_env(),
        cwd: req.cwd.clone(),
        stdin: Some(req.prompt.clone()),
        files: vec![(schema_path, req.json_schema.to_string())],
    }
}

/// The last finished `agent_message` in `codex exec --json` output.
pub fn parse_output(stdout: &str) -> Result<String, ClientError> {
    let mut last = None;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v["type"] == "item.completed"
            && v["item"]["type"] == "agent_message"
            && let Some(text) = v["item"]["text"].as_str()
        {
            last = Some(text.trim().to_string());
        }
    }
    last.ok_or_else(|| ClientError::BadOutput("no agent_message".into()))
}

impl OneShot for Codex {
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

    #[test]
    fn command_line_is_exact_and_marked() {
        let cwd = PathBuf::from("/sandbox/fuli-internal");
        let req = OneShotRequest {
            prompt: "Group these notes.".into(),
            json_schema: json!({"type":"object"}),
            timeout: Duration::from_secs(60),
            model: Some("gpt-5.1".into()),
            cwd: cwd.clone(),
            opted_in: false,
        };
        let spec = one_shot_command(&req);
        let schema = cwd.join(SCHEMA_FILE);
        assert_eq!(spec.program, "codex");
        assert_eq!(
            spec.args,
            [
                "exec",
                "--json",
                "--ephemeral",
                "--sandbox",
                "read-only",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--ignore-rules",
                "--output-schema",
                schema.display().to_string().as_str(),
                "--model",
                "gpt-5.1",
                "-",
            ]
        );
        assert_eq!(spec.env_value(FULI_INTERNAL_ENV), Some("1"));
        assert_eq!(spec.cwd, cwd);
        assert_eq!(spec.stdin.as_deref(), Some("Group these notes."));
        assert_eq!(
            spec.files,
            vec![(schema, r#"{"type":"object"}"#.to_string())]
        );
    }

    #[test]
    fn the_last_agent_message_is_the_answer() {
        let raw = r#"{"type":"thread.started","thread_id":"t-1"}
{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"thinking"}}
{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"draft"}}
{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"{\"groups\":[]}"}}
{"type":"turn.completed"}"#;
        assert_eq!(parse_output(raw).unwrap(), r#"{"groups":[]}"#);
        assert!(matches!(
            parse_output(r#"{"type":"thread.started","thread_id":"t"}"#),
            Err(ClientError::BadOutput(_))
        ));
    }
}
