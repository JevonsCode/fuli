//! Session finder ("查找模式"): answers "之前我在哪开发的 xxx 相关的".
//!
//! ```text
//! sources/*   read-only readers, one per client (files + SQLite opened `mode=ro&immutable=1`)
//!    │  SessionRecord: client, id, cwd, title, short first prompt, times, term lists
//!    ▼
//! index.rs    SessionIndex: per-source mtime+size cursor, only changed sources are re-read,
//!    │        optional JSON cache; merges duplicates (Claude Desktop ↔ its Claude Code
//!    │        transcript, Codex rollout ↔ Codex state DB, Cursor workspace ↔ search DB)
//!    ▼
//! score.rs    query → ranked SessionMatch list with a 可能性 that sums to ≤ 100%
//! open.rs     per-client reopen plan (terminal resume command, URL scheme, or app + folder)
//! intent.rs   "在哪 / 哪个会话 / where did I" detection + query cleanup
//! ```
//!
//! Privacy: nothing here writes to client data, and the index keeps only a title, a
//! clipped first prompt (≤ 120 chars) and lowercase search terms per session — never
//! transcripts.

mod index;
mod intent;
mod open;
mod score;
mod sources;
mod text;

use std::path::Path;

use serde::{Deserialize, Serialize};

pub use index::{RefreshStats, SessionIndex};
pub use intent::detect_find_intent;
pub use open::{
    OpenAction, OpenPlan, TerminalApp, default_terminal, execute_open, open_plan, shell_command,
};
pub use score::{SessionMatch, search};
pub use sources::app_support_dir;

/// A local AI client whose sessions FULI can find and reopen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Client {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    CodexApp,
    OpenCode,
    Cursor,
    Kiro,
}

impl Client {
    pub const ALL: [Client; 7] = [
        Client::ClaudeCode,
        Client::ClaudeDesktop,
        Client::Codex,
        Client::CodexApp,
        Client::OpenCode,
        Client::Cursor,
        Client::Kiro,
    ];

    /// Stable id used over IPC (`"claude-code"`, `"codex-app"`, ...).
    pub fn id(self) -> &'static str {
        match self {
            Client::ClaudeCode => "claude-code",
            Client::ClaudeDesktop => "claude-desktop",
            Client::Codex => "codex",
            Client::CodexApp => "codex-app",
            Client::OpenCode => "opencode",
            Client::Cursor => "cursor",
            Client::Kiro => "kiro",
        }
    }

    pub fn parse(raw: &str) -> Option<Client> {
        Client::ALL.into_iter().find(|c| c.id() == raw.trim())
    }

    /// Plain Chinese name for text replies (the UI localizes on its own).
    pub fn display_name(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::ClaudeDesktop => "Claude 桌面版",
            Client::Codex => "Codex",
            Client::CodexApp => "Codex 桌面版",
            Client::OpenCode => "OpenCode",
            Client::Cursor => "Cursor",
            Client::Kiro => "Kiro",
        }
    }

    /// Records of the same family and id describe the same conversation.
    fn family(self) -> u8 {
        match self {
            Client::ClaudeCode | Client::ClaudeDesktop => 0,
            Client::Codex | Client::CodexApp => 1,
            Client::OpenCode => 2,
            Client::Cursor => 3,
            Client::Kiro => 4,
        }
    }
}

/// One session as indexed. Text fields are short on purpose; matching uses the term lists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub client: Client,
    /// The id the client's own reopen path takes (Claude Desktop: `local_…`).
    pub session_id: String,
    /// Claude Desktop: the Claude Code CLI session id behind it (terminal fallback + merge key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_id: Option<String>,
    pub cwd: String,
    /// Client-provided or AI-generated title (≤ 80 chars), may be empty.
    pub title: String,
    /// First real user prompt, clipped to 120 chars, used when there is no title.
    pub first_prompt: String,
    /// Unix seconds; 0 when unknown.
    pub started_at: u64,
    pub last_active_at: u64,
    #[serde(default)]
    pub archived: bool,
    pub title_terms: Vec<String>,
    /// Terms from first/last user prompts and other short samples.
    pub text_terms: Vec<String>,
    /// Terms from files the session touched.
    pub path_terms: Vec<String>,
}

impl SessionRecord {
    pub(crate) fn new(client: Client, session_id: impl Into<String>) -> Self {
        Self {
            client,
            session_id: session_id.into(),
            link_id: None,
            cwd: String::new(),
            title: String::new(),
            first_prompt: String::new(),
            started_at: 0,
            last_active_at: 0,
            archived: false,
            title_terms: Vec::new(),
            text_terms: Vec::new(),
            path_terms: Vec::new(),
        }
    }

    /// Folder name shown as the project ("fuli" for `/Users/me/code/fuli`); worktrees under
    /// `<repo>/.claude/worktrees/<name>` show as `<repo>/<name>`.
    pub fn project_label(&self) -> String {
        text::project_label(&self.cwd)
    }

    /// What the card shows as the headline.
    pub fn headline(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.first_prompt
        } else {
            &self.title
        }
    }
}

/// Convenience for callers that keep no state: load the cache (if any), refresh, save, search.
pub fn find_sessions(
    home: &Path,
    cache_path: Option<&Path>,
    query: &str,
    now_secs: u64,
    limit: usize,
) -> Vec<SessionMatch> {
    let mut index = cache_path.map(SessionIndex::load).unwrap_or_default();
    index.refresh(home);
    if let Some(path) = cache_path {
        let _ = index.save(path);
    }
    search(index.sessions(), query, now_secs, limit)
}
