//! "Where did I work on X": finding a past session in the person's own AI clients.
//!
//! The clients' own files are only read, and what is kept about a session is a title, a
//! clipped first prompt and search terms, never its conversation. The summary file lives
//! next to the database and is loaded per question, so an idle service holds none of it.
//!
//! Reading the clients' folders can take a moment the first time, so it happens before
//! the tool call takes the database. A bot is shown only sessions that ran inside its
//! own project's folders; the person is shown all of them.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use fuli_ipc::tools::TOOL_MANAGE;
use fuli_session_finder::{
    Client, SessionIndex, SessionMatch, default_terminal, execute_open, open_plan, search,
};

use crate::app::App;
use crate::context;
use crate::tools::{Source as Caller, ToolCall, args};

pub const ACTION_FIND: &str = "session.find";
const INDEX_FILE: &str = "session-finder.json";
const DEFAULT_LIMIT: usize = 5;
const MAX_LIMIT: usize = 20;
/// How many of the best matches are looked through for ones inside a bot's project.
const LOOKED_THROUGH: usize = 80;

/// The answer to a `session.find` call, worked out before the database is taken.
/// `None` when the call is something else.
pub fn find(app: &App, call: &ToolCall, caller: Caller) -> Option<Result<Value, String>> {
    if call.tool != TOOL_MANAGE || args::text(&call.arguments, "action") != ACTION_FIND {
        return None;
    }
    let empty = json!({});
    let a = call.arguments.get("args").unwrap_or(&empty);
    let Some(query) = args::given(a, "query") else {
        return Some(Err("`query` says what the session was about".into()));
    };
    let limit = args::number(a, "limit")
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let wanted = if caller.is_person() {
        limit
    } else {
        LOOKED_THROUGH
    };
    let mut matches = with_index(app, |index| {
        search(index.sessions(), query, now_secs(), wanted)
    });
    if !caller.is_person() {
        matches = inside_callers_project(app, call, matches);
        matches.truncate(limit);
    }
    Some(Ok(json!({ "matches": matches })))
}

/// Opens a found session again in its client. The command comes only from the indexed
/// record, never from the request.
pub fn reopen(app: &App, client: &str, session_id: &str) -> Result<String, String> {
    let client = Client::parse(client).ok_or("there is no client with that name")?;
    let plan = with_index(app, |index| index.find(client, session_id).map(open_plan))
        .ok_or("that session is no longer there")?;
    execute_open(&plan, default_terminal())
}

/// Runs `work` on the summaries, read again where a client's files changed.
fn with_index<R>(app: &App, work: impl FnOnce(&SessionIndex) -> R) -> R {
    // A database in memory (tests) keeps no file.
    let file: Option<PathBuf> = app.db_path().map(|_| app.data_dir().join(INDEX_FILE));
    let mut index = file.as_deref().map(SessionIndex::load).unwrap_or_default();
    let stats = index.refresh(app.home());
    if let Some(file) = &file
        && (stats.reread > 0 || stats.removed > 0)
    {
        let _ = index.save(file);
    }
    work(&index)
}

/// Keeps the sessions that ran in a folder of the project the caller works in.
fn inside_callers_project(
    app: &App,
    call: &ToolCall,
    matches: Vec<SessionMatch>,
) -> Vec<SessionMatch> {
    let store = app.store();
    let Some(project_id) = context::resolve(
        app,
        &store,
        &call.caller.client,
        call.caller.session_id.as_deref(),
        &call.caller.cwd,
    )
    .ok()
    .and_then(|ctx| ctx.project_id().map(str::to_string)) else {
        return Vec::new();
    };
    matches
        .into_iter()
        .filter(|found| {
            !found.cwd.is_empty()
                && store
                    .resolve_project(&found.cwd, app.git_remote(&found.cwd).as_deref())
                    .ok()
                    .and_then(|r| r.project().map(|p| p.id == project_id))
                    .unwrap_or(false)
        })
        .collect()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use crate::tools::testing::{app, bot_call, shop_with_mira, window_call};
    use fuli_ipc::tools::TOOL_MANAGE;
    use serde_json::json;
    use std::path::Path;

    /// One made-up Claude Code session file, the way the client writes it.
    fn claude_session(home: &Path, folder: &str, id: &str, cwd: &str, prompt: &str) {
        let dir = home.join(".claude").join("projects").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let line = json!({
            "type": "user",
            "sessionId": id,
            "cwd": cwd,
            "timestamp": "2026-11-30T09:00:00Z",
            "message": { "role": "user", "content": prompt },
        });
        std::fs::write(dir.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
    }

    #[test]
    fn a_bot_finds_sessions_of_its_own_project_and_the_person_finds_all() {
        let app = app(&format!("past-{}", fuli_domain::new_id()));
        shop_with_mira(&app);
        let home = app.home().to_path_buf();
        claude_session(
            &home,
            "shop",
            "s-shop",
            "/work/shop",
            "给茶叶店加一个结账页面",
        );
        claude_session(
            &home,
            "blog",
            "s-blog",
            "/work/blog",
            "给博客加一个结账页面的文章",
        );

        let find = json!({"action": "session.find", "args": {"query": "结账页面"}});
        let mine = bot_call(&app, TOOL_MANAGE, find.clone()).unwrap();
        let mine: Vec<&str> = mine["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["session_id"].as_str().unwrap())
            .collect();
        assert_eq!(mine, vec!["s-shop"], "another project's session stays out");

        let all = window_call(&app, TOOL_MANAGE, find).unwrap();
        assert_eq!(all["matches"].as_array().unwrap().len(), 2);
        assert_eq!(all["matches"][0]["client"], "claude-code");

        let (code, why) =
            bot_call(&app, TOOL_MANAGE, json!({"action": "session.find"})).unwrap_err();
        assert_eq!(code, "invalid");
        assert!(why.contains("query"), "{why}");

        // Opening a window on the person's screen is the person's to ask for.
        let reopen = json!({"action": "session.reopen", "args": {
            "client": "claude-code", "session_id": "s-shop",
        }});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, reopen).unwrap_err().0,
            "not_allowed"
        );
        std::fs::remove_dir_all(&home).ok();
    }
}
