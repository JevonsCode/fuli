//! OpenCode through ACP (`opencode acp`). OpenCode lets edits and commands run unasked by
//! default, so it is started with an inline config that makes it ask; FULI then answers by
//! policy. `opencode run` has no read-only switch, so it is a fallback for writes only.

use super::INFO;
use crate::acp::AcpAdapter;
use crate::live::LaunchRequest;

fn env(_: &LaunchRequest) -> Vec<(String, String)> {
    vec![(
        "OPENCODE_CONFIG_CONTENT".into(),
        r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"}}"#.into(),
    )]
}

fn fallback(req: &LaunchRequest) -> Option<(Vec<String>, String)> {
    if !req.allow_write {
        return None;
    }
    let mut args = vec!["run".to_string()];
    if let Some(sid) = req.resume_id() {
        args.extend(["--session".to_string(), sid.to_string()]);
    }
    for f in &req.attachments {
        args.push(format!("--file={f}"));
    }
    args.push(req.prompt.clone());
    Some((args, "opencode run".into()))
}

pub static ADAPTER: AcpAdapter = AcpAdapter {
    program: INFO.program,
    acp_args: &["acp"],
    env,
    fallback,
    login_command: "opencode auth login",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::ProviderAdapter;

    #[test]
    fn opencode_is_started_so_that_it_asks_before_edits_and_commands() {
        let l = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            ..Default::default()
        });
        assert_eq!(l.args, ["acp"]);
        let (k, v) = &l.env[0];
        assert_eq!(k, "OPENCODE_CONFIG_CONTENT");
        assert!(v.contains(r#""edit":"ask""#) && v.contains(r#""bash":"ask""#));
        assert!(
            l.fallback.is_none(),
            "no unsafe plain fallback for a read-only question"
        );
        let w = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            allow_write: true,
            session_id: Some("ses_1".into()),
            ..Default::default()
        });
        assert_eq!(
            w.fallback.expect("write fallback").args,
            ["run", "--session", "ses_1", "q"]
        );
    }
}
