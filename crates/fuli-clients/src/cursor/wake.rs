//! Cursor through ACP (`cursor-agent acp`); an older CLI without ACP falls back to
//! `cursor-agent -p --output-format text`, where `--mode ask` is its read-only mode.

use super::INFO;
use crate::acp::{AcpAdapter, no_env};
use crate::live::LaunchRequest;

fn fallback(req: &LaunchRequest) -> Option<(Vec<String>, String)> {
    let mut args = vec!["-p".to_string(), "--output-format".into(), "text".into()];
    if let Some(sid) = req.resume_id() {
        args.extend(["--resume".to_string(), sid.to_string()]);
    }
    if !req.allow_write {
        args.extend(["--mode".to_string(), "ask".into()]);
    }
    args.push(req.prompt.clone());
    Some((args, "cursor-agent -p".into()))
}

pub static ADAPTER: AcpAdapter = AcpAdapter {
    program: INFO.program,
    acp_args: &["acp"],
    env: no_env,
    fallback,
    login_command: "cursor-agent login",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::ProviderAdapter;

    #[test]
    fn acp_first_and_a_read_only_plain_fallback() {
        let l = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            session_id: Some("c-1".into()),
            ..Default::default()
        });
        assert_eq!(
            (l.program.as_str(), l.args.as_slice()),
            ("cursor-agent", &["acp".to_string()][..])
        );
        assert_eq!(l.login_command.as_deref(), Some("cursor-agent login"));
        let fb = l.fallback.expect("plain fallback");
        assert_eq!(
            fb.args,
            [
                "-p",
                "--output-format",
                "text",
                "--resume",
                "c-1",
                "--mode",
                "ask",
                "q"
            ]
        );
    }
}
