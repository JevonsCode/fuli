//! FULI's six tools. A bot calls them through its client, the window and the command
//! line call the very same ones; every call is checked, answered and logged here.

use std::time::Instant;

use serde_json::{Value, json};

use fuli_domain::CallSource;
use fuli_ipc::tools::{
    SOURCE_CLI, SOURCE_UI, TOOL_BOARD, TOOL_MANAGE, TOOL_MESSAGE, TOOL_RECALL, TOOL_SAVE,
    TOOL_START,
};
use fuli_ipc::{Caller, IpcResponse, TraceCtx};
use fuli_store::{Store, StoreError};

use crate::app::App;
use crate::calls::{self, CallNote, clip_chars};
use crate::context::{self, Ctx};
use crate::live_sources::{self, LiveAnswer};
use crate::past_sessions;

pub mod args;
pub mod board;
pub mod manage;
pub mod message;
pub mod recall;
pub mod rows;
pub mod said;
pub mod save;
pub mod start;
pub mod start_size;

pub struct ToolCall {
    pub tool: String,
    pub arguments: Value,
    pub caller: Caller,
    pub trace: TraceCtx,
    pub source: String,
}

/// Why a call was refused, with a code a program can branch on and words a person or a
/// bot can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
}

impl ToolError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The caller left something out or gave something unusable.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    pub fn not_allowed(message: impl Into<String>) -> Self {
        Self::new("not_allowed", message)
    }
}

impl From<StoreError> for ToolError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(what) => Self::not_found(format!("{what} was not found")),
            StoreError::InvalidInput(why) => Self::invalid(why),
            other => Self::new("internal", other.to_string()),
        }
    }
}

pub type ToolResult = Result<Outcome, ToolError>;

/// Who is on the other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A bot, through its client.
    Bot,
    /// The person, through the window.
    Window,
    /// The person, through the `fuli` command.
    CommandLine,
}

impl Source {
    fn parse(raw: &str) -> Self {
        match raw {
            SOURCE_UI => Self::Window,
            SOURCE_CLI => Self::CommandLine,
            _ => Self::Bot,
        }
    }

    pub fn is_person(self) -> bool {
        self != Self::Bot
    }

    fn call_source(self) -> CallSource {
        match self {
            Self::Bot => CallSource::Mcp,
            Self::Window => CallSource::Ui,
            Self::CommandLine => CallSource::Cli,
        }
    }
}

/// Everything a tool needs to answer one call.
pub struct Env<'a> {
    pub app: &'a App,
    pub store: &'a Store,
    pub ctx: &'a Ctx,
    pub args: &'a Value,
    pub source: Source,
    /// The chain of calls this one belongs to.
    pub trace: &'a TraceCtx,
    /// What outside sources that are asked live said, when this lookup named them.
    pub live: Option<&'a LiveAnswer>,
    /// The past sessions found, when this call asked for them.
    pub past: Option<&'a Result<Value, String>>,
}

/// What a tool did, beyond its answer, for the log.
pub struct Outcome {
    pub data: Value,
    /// One line for the call log; empty = no special note.
    pub note: String,
    /// False for a plain read from the window, which is not worth a log line.
    pub worth_logging: bool,
}

impl Outcome {
    pub fn of(data: Value) -> Self {
        Self {
            data,
            note: String::new(),
            worth_logging: true,
        }
    }

    pub fn noted(data: Value, note: impl Into<String>) -> Self {
        Self {
            data,
            note: note.into(),
            worth_logging: true,
        }
    }
}

/// Answers one tool call.
pub fn call(app: &App, call: ToolCall) -> IpcResponse {
    let started = Instant::now();
    if call.caller.fuli_internal {
        // A session FULI started for its own work must not write memory through tools.
        return refused(&ToolError::not_allowed(
            "FULI's tools are not available inside FULI's own sessions",
        ));
    }
    let source = Source::parse(&call.source);
    // `wait` sleeps between looks, so it takes the database only for each look.
    if call.tool == TOOL_MESSAGE && args::text(&call.arguments, "action") == "wait" {
        return match message::wait(app, &call.arguments) {
            Ok(data) => IpcResponse::Json {
                elapsed_us: started.elapsed().as_micros() as u64,
                data,
            },
            Err(err) => refused(&err),
        };
    }

    // Outside the database and possibly slow, so done before the database is taken: a slow
    // source or a first read of the clients' folders must not hold up other calls.
    let live = live_sources::ask(app, &call, source);
    let past = past_sessions::find(app, &call, source);
    let store = app.store();
    if let Some(live) = &live {
        live.record(&store);
    }
    let ctx = match who_and_where(app, &store, &call) {
        Ok(ctx) => ctx,
        Err(err) => return refused(&err.into()),
    };
    let env = Env {
        app,
        store: &store,
        ctx: &ctx,
        args: &call.arguments,
        source,
        trace: &call.trace,
        live: live.as_ref(),
        past: past.as_ref(),
    };
    let result = match call.tool.as_str() {
        TOOL_START => start::run(&env),
        TOOL_RECALL => recall::run(&env),
        TOOL_SAVE => save::run(&env),
        TOOL_BOARD => board::run(&env),
        TOOL_MESSAGE => message::run(&env),
        TOOL_MANAGE => manage::run(&env),
        other => Err(ToolError::invalid(format!(
            "there is no tool named {other}"
        ))),
    };

    let logged_tool = match call.tool.as_str() {
        TOOL_MANAGE => format!("{TOOL_MANAGE}:{}", args::text(&call.arguments, "action")),
        other => other.to_string(),
    };
    let (ok, note, returned, worth_logging) = match &result {
        Ok(outcome) => (
            true,
            outcome.note.clone(),
            outcome.data.to_string().len(),
            outcome.worth_logging || !source.is_person(),
        ),
        Err(err) => (false, format!("{}: {}", err.code, err.message), 0, true),
    };
    if worth_logging {
        calls::log(
            &store,
            &ctx,
            &call.trace,
            CallNote {
                source: source.call_source(),
                tool: &logged_tool,
                title: &title_of(&call.arguments),
                detail: &note,
                ok,
                started,
                returned_bytes: returned,
                body: Some(json!({
                    "arguments": manage::without_secrets(&call.arguments),
                    "result": result.as_ref().map(|o| o.data.clone()).unwrap_or(Value::Null),
                })),
            },
        );
    }
    match result {
        Ok(outcome) => IpcResponse::Json {
            elapsed_us: started.elapsed().as_micros() as u64,
            data: outcome.data,
        },
        Err(err) => refused(&err),
    }
}

fn refused(err: &ToolError) -> IpcResponse {
    IpcResponse::Error {
        code: err.code.to_string(),
        message: err.message.clone(),
    }
}

/// A few words saying what the call was about, from whichever argument says it best.
fn title_of(arguments: &Value) -> String {
    for field in ["task", "query", "title", "body", "action"] {
        let said = args::text(arguments, field);
        if !said.is_empty() {
            return clip_chars(said, 80);
        }
    }
    String::new()
}

/// The caller's session, project and bot. When neither the folder the call comes from nor
/// a conversation in progress places it, the folder the bot named at `fuli_start` does:
/// some clients run one tool server for every conversation, outside every project, and
/// have no hooks.
fn who_and_where(app: &App, store: &Store, call: &ToolCall) -> Result<Ctx, StoreError> {
    let caller = &call.caller;
    let session = caller.session_id.as_deref();
    let hint = caller.session_hint.as_deref();
    let ctx = context::resolve_hinted(app, store, &caller.client, session, hint, &caller.cwd)?;
    if ctx.project.is_some() || ctx.session.is_some() {
        return Ok(ctx);
    }
    let named_now = Some(args::text(&call.arguments, "folder"))
        .filter(|folder| call.tool == TOOL_START && !folder.is_empty());
    let folder = match named_now {
        Some(folder) => folder.to_string(),
        None => match app.said_folder(&ctx.client, &caller.cwd) {
            Some(folder) => folder,
            None => return Ok(ctx),
        },
    };
    let there = context::resolve_hinted(app, store, &caller.client, session, hint, &folder)?;
    if there.project.is_none() {
        return Ok(ctx);
    }
    if named_now.is_some() {
        app.remember_said_folder(&ctx.client, &caller.cwd, &folder);
    }
    Ok(there)
}

/// Calls a tool the way a client would and returns its answer. For tests in this crate.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub fn app(tag: &str) -> App {
        App::in_memory(&std::env::temp_dir().join(format!("fuli-daemon-test-tools-{tag}"))).unwrap()
    }

    pub fn call_as(
        app: &App,
        source: &str,
        client: &str,
        session: Option<&str>,
        cwd: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, (String, String)> {
        let response = call(
            app,
            ToolCall {
                tool: tool.into(),
                arguments,
                caller: Caller {
                    client: client.into(),
                    session_id: session.map(str::to_string),
                    session_hint: None,
                    cwd: cwd.into(),
                    fuli_internal: false,
                },
                trace: TraceCtx::default(),
                source: source.into(),
            },
        );
        match response {
            IpcResponse::Json { data, .. } => Ok(data),
            IpcResponse::Error { code, message } => Err((code, message)),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A bot's call from session `s1` of Codex in `/work/shop`.
    pub fn bot_call(app: &App, tool: &str, arguments: Value) -> Result<Value, (String, String)> {
        call_as(
            app,
            "mcp",
            "codex",
            Some("s1"),
            "/work/shop",
            tool,
            arguments,
        )
    }

    /// The person's call from the window.
    pub fn window_call(app: &App, tool: &str, arguments: Value) -> Result<Value, (String, String)> {
        call_as(app, "ui", "ui", None, "", tool, arguments)
    }

    /// A project "Shop" in `/work/shop` with the lead bot "Mira". Returns their ids.
    pub fn shop_with_mira(app: &App) -> (String, String) {
        use fuli_domain::{BotRole, DirKind};
        let store = app.store();
        let project = store.create_project("Shop", "sells tea").unwrap();
        store
            .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
            .unwrap();
        let bot = store
            .create_bot("Mira", "builds the shop", "en", None)
            .unwrap();
        store
            .join_project(&bot.id, &project.id, BotRole::Lead)
            .unwrap();
        (project.id, bot.id)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use fuli_domain::CallQuery;

    #[test]
    fn a_bot_whose_tool_server_runs_elsewhere_says_which_folder_it_works_in() {
        let app = app("said-folder");
        let (project_id, _) = shop_with_mira(&app);
        let from_home = |tool: &str, arguments: Value| {
            call_as(
                &app,
                "mcp",
                "antigravity",
                None,
                "/home/mira",
                tool,
                arguments,
            )
            .unwrap()
        };
        // Nothing places the call: the answer says how to.
        let lost = from_home("fuli_start", json!({ "task": "look around" }));
        assert!(lost["project"].is_null());
        assert!(lost["project_hint"].as_str().unwrap().contains("folder"));

        let found = from_home(
            "fuli_start",
            json!({ "task": "look around", "folder": "/work/shop" }),
        );
        assert_eq!(found["project"]["id"], project_id.as_str());
        assert_eq!(found["you"]["name"], "Mira");
        assert!(found.get("project_hint").is_none());
        // The answer says the named folder placed it, so the tool server works from there.
        assert_eq!(found["folder"], "/work/shop");
        // Later calls from the same tool server stay there without saying it again.
        let row = from_home(
            "fuli_board",
            json!({ "action": "open", "title": "Tea page" }),
        );
        assert_eq!(row["row"]["project_id"], project_id.as_str());

        // A folder of no project changes nothing, and another client is not affected.
        let still = from_home("fuli_start", json!({ "task": "x", "folder": "/nowhere" }));
        assert!(still["project"].is_null());
        assert!(still.get("folder").is_none());
        let other = call_as(
            &app,
            "mcp",
            "dsh",
            None,
            "/home/mira",
            "fuli_start",
            json!({ "task": "x" }),
        );
        assert!(other.unwrap()["project"].is_null());
        // A call that is already placed ignores what the bot says.
        let placed = bot_call(
            &app,
            "fuli_start",
            json!({ "task": "x", "folder": "/nowhere" }),
        )
        .unwrap();
        assert_eq!(placed["project"]["id"], project_id.as_str());
        assert!(
            placed.get("folder").is_none(),
            "the named folder was not used, so it is not echoed"
        );
    }

    #[test]
    fn an_unknown_tool_and_fulis_own_sessions_are_refused() {
        let app = app("refuse");
        let (code, _) = bot_call(&app, "fuli_delete_everything", json!({})).unwrap_err();
        assert_eq!(code, "invalid");

        let response = call(
            &app,
            ToolCall {
                tool: TOOL_RECALL.into(),
                arguments: json!({"query": "x"}),
                caller: Caller {
                    client: "codex".into(),
                    fuli_internal: true,
                    ..Default::default()
                },
                trace: TraceCtx::default(),
                source: "mcp".into(),
            },
        );
        assert!(matches!(response, IpcResponse::Error { code, .. } if code == "not_allowed"));
    }

    #[test]
    fn a_bots_calls_are_logged_and_the_windows_plain_reads_are_not() {
        let app = app("log");
        shop_with_mira(&app);
        bot_call(&app, TOOL_BOARD, json!({"action": "list"})).unwrap();
        window_call(
            &app,
            TOOL_BOARD,
            json!({"action": "list", "all_projects": true}),
        )
        .unwrap();
        let logged = app.store().calls(&CallQuery::default()).unwrap();
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].tool, TOOL_BOARD);
        assert_eq!(logged[0].source, CallSource::Mcp);
        assert!(logged[0].bot_id.is_some() && logged[0].project_id.is_some());
    }
}
