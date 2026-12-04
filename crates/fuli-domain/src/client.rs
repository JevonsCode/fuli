//! Client names. One spelling per client everywhere, so a message sent to `claude`
//! reaches the `claude-code` hook.

/// Every client FULI knows how to live in, by its one spelling.
pub const KNOWN_CLIENTS: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "antigravity",
    "dsh",
    "pi",
    "cursor",
    "kiro",
];

/// Set to `1` on every session FULI itself starts (a tidying run, a wake-up). A hook that
/// sees it records nothing, so FULI never tidies its own tidying.
pub const FULI_INTERNAL_ENV: &str = "FULI_INTERNAL";

/// Folds the spellings people and hosts use into the one FULI stores.
/// Unknown names are kept, lowercased and trimmed.
pub fn normalize_client_id(raw: &str) -> String {
    let lower = raw.trim().to_lowercase().replace('_', "-");
    match lower.as_str() {
        "claude" | "claude-code" | "claudecode" | "claude-desktop" => "claude-code",
        "codex" | "codex-cli" | "codex-desktop" | "openai-codex" => "codex",
        "opencode" | "open-code" => "opencode",
        "antigravity" | "agy" | "antigravity-cli" | "gemini-antigravity" => "antigravity",
        "dsh" | "deepseek-harness" | "deepseek" => "dsh",
        "pi" | "pi-agent" | "pi-coding-agent" => "pi",
        "cursor" | "cursor-agent" => "cursor",
        "kiro" | "kiro-cli" => "kiro",
        _ => return lower,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_client_folds_into_one() {
        assert_eq!(normalize_client_id("Claude"), "claude-code");
        assert_eq!(normalize_client_id("claude_code"), "claude-code");
        assert_eq!(normalize_client_id("open_code"), "opencode");
        assert_eq!(normalize_client_id(" agy "), "antigravity");
        assert_eq!(normalize_client_id("DSH"), "dsh");
        assert_eq!(normalize_client_id("Some-New-Client"), "some-new-client");
        for known in KNOWN_CLIENTS {
            assert_eq!(normalize_client_id(known), *known);
        }
    }
}
