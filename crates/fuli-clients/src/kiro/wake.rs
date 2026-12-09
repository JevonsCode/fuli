//! Kiro through ACP (`kiro-cli acp`). There is no plain fallback.

use super::INFO;
use crate::acp::{AcpAdapter, no_env, no_fallback};

pub static ADAPTER: AcpAdapter = AcpAdapter {
    program: INFO.program,
    acp_args: &["acp"],
    env: no_env,
    fallback: no_fallback,
    login_command: "kiro-cli login",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{LaunchRequest, ProviderAdapter};

    #[test]
    fn kiro_starts_over_acp_without_a_fallback() {
        let l = ADAPTER.launch(&LaunchRequest {
            prompt: "q".into(),
            ..Default::default()
        });
        assert_eq!(l.program, "kiro-cli");
        assert_eq!(l.args, ["acp"]);
        assert!(l.fallback.is_none());
        assert_eq!(l.login_command.as_deref(), Some("kiro-cli login"));
    }
}
