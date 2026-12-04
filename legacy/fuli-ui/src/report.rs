//! "Report a problem": build a pre-filled GitHub issue page for the public `JevonsCode/fuli`
//! repository. Nothing is sent by FULI itself. The user ticks what to attach, sees the
//! exact text, and publishes it in their own browser.

/// Public repository that receives user reports.
pub const ISSUE_REPO: &str = "JevonsCode/fuli";

/// GitHub rejects very long query strings; stay well under the ~8 KB limit.
const MAX_URL_LEN: usize = 7000;

#[derive(Debug, Clone, Default)]
pub struct IssueDraft {
    pub title: String,
    /// What happened, in the user's or the AI's words.
    pub summary: String,
    /// Each attachment is opt-in; `None` means the user left it unticked.
    pub version: Option<String>,
    pub os: Option<String>,
    pub log: Option<String>,
}

/// Version and OS strings for the opt-in checkboxes.
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn os_label() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

impl IssueDraft {
    /// Markdown body exactly as it will appear on GitHub (shown to the user first).
    pub fn body(&self) -> String {
        let mut out = String::new();
        out.push_str(self.summary.trim());
        out.push('\n');
        let mut env = Vec::new();
        if let Some(v) = &self.version {
            env.push(format!("- FULI: {v}"));
        }
        if let Some(os) = &self.os {
            env.push(format!("- OS: {os}"));
        }
        if !env.is_empty() {
            out.push_str("\n### Environment\n");
            out.push_str(&env.join("\n"));
            out.push('\n');
        }
        if let Some(log) = &self.log {
            out.push_str("\n### Log\n```\n");
            out.push_str(redact(log).trim());
            out.push_str("\n```\n");
        }
        out
    }

    /// `https://github.com/<repo>/issues/new?title=…&body=…`. When the body would make
    /// the URL too long, the log is cut from the front (oldest lines go first).
    pub fn issue_url(&self) -> String {
        let base = format!("https://github.com/{ISSUE_REPO}/issues/new");
        let build = |body: &str| {
            format!(
                "{base}?title={}&body={}",
                encode(self.title.trim()),
                encode(body)
            )
        };
        let mut draft = self.clone();
        let mut url = build(&draft.body());
        while url.len() > MAX_URL_LEN {
            let Some(log) = draft.log.as_mut() else { break };
            let lines: Vec<&str> = log.lines().collect();
            if lines.len() <= 1 {
                draft.log = None;
            } else {
                *log = format!("…\n{}", lines[lines.len() / 2..].join("\n"));
            }
            url = build(&draft.body());
        }
        if url.len() > MAX_URL_LEN {
            // Summary alone is too long: hard cut on a char boundary.
            let mut body = draft.body();
            while build(&body).len() > MAX_URL_LEN {
                let cut = body.char_indices().rev().nth(50).map_or(0, |(i, _)| i);
                body.truncate(cut);
            }
            url = build(&body);
        }
        url
    }
}

/// Strip what should never leave the machine: the home directory, e-mail addresses
/// and anything that looks like a token or key.
pub fn redact(text: &str) -> String {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let text = if home.len() > 1 {
        text.replace(&home, "~")
    } else {
        text.to_string()
    };
    text.split_inclusive(|c: char| c.is_whitespace())
        .map(|chunk| {
            let word = chunk.trim_end();
            let tail = &chunk[word.len()..];
            let is_email =
                word.contains('@') && word.split('@').nth(1).is_some_and(|d| d.contains('.'));
            let lower = word.to_ascii_lowercase();
            let is_secret = [
                "sk-",
                "ghp_",
                "gho_",
                "github_pat_",
                "glpat-",
                "xox",
                "bearer",
            ]
            .iter()
            .any(|p| lower.starts_with(p))
                || (lower.contains("token=")
                    || lower.contains("key=")
                    || lower.contains("secret="))
                || (word.len() >= 32
                    && word
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
            if is_email {
                format!("<email>{tail}")
            } else if is_secret {
                format!("<redacted>{tail}")
            } else {
                chunk.to_string()
            }
        })
        .collect()
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_attached_by_default() {
        let d = IssueDraft {
            title: "托盘图标不见了".into(),
            summary: "点了没反应".into(),
            ..Default::default()
        };
        let body = d.body();
        assert!(!body.contains("Environment"));
        assert!(!body.contains("Log"));
        let url = d.issue_url();
        assert!(url.starts_with("https://github.com/JevonsCode/fuli/issues/new?title=%E6%89%98"));
        assert!(
            !url.contains("rec"),
            "user reports must not go to the internal repo"
        );
    }

    #[test]
    fn opt_in_fields_show_up() {
        let d = IssueDraft {
            title: "t".into(),
            summary: "s".into(),
            version: Some(app_version()),
            os: Some(os_label()),
            log: Some("boom".into()),
        };
        let body = d.body();
        assert!(body.contains("- FULI: "));
        assert!(body.contains("- OS: "));
        assert!(body.contains("```\nboom\n```"));
    }

    #[test]
    fn redacts_home_email_tokens() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/x".into());
        let raw = format!(
            "open {home}/a.db failed for me@corp.com with ghp_abcdef and \
             token=123 id 0123456789abcdef0123456789abcdef ok"
        );
        let out = redact(&raw);
        assert!(!out.contains(&home) || home.len() <= 1);
        assert!(out.contains("~/a.db"));
        assert!(out.contains("<email>"));
        assert!(!out.contains("ghp_abcdef"));
        assert!(!out.contains("token=123"));
        assert!(!out.contains("0123456789abcdef0123456789abcdef"));
        assert!(out.ends_with("ok"));
    }

    #[test]
    fn long_logs_are_trimmed_to_fit() {
        let log: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        let d = IssueDraft {
            title: "t".into(),
            summary: "s".into(),
            log: Some(log),
            ..Default::default()
        };
        let url = d.issue_url();
        assert!(url.len() <= MAX_URL_LEN);
        assert!(url.contains("line%202999"), "newest lines are kept");
    }

    #[test]
    fn very_long_summary_still_fits() {
        let d = IssueDraft {
            title: "t".into(),
            summary: "长".repeat(5000),
            ..Default::default()
        };
        assert!(d.issue_url().len() <= MAX_URL_LEN);
    }
}
