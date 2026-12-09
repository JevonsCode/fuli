//! Outside knowledge the person connected: folders, repositories, Feishu, Notion. FULI
//! only reads them. Connecting one that needs a secret, giving it a new secret and
//! removing one are the person's (or a bot's the person allowed to manage).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use fuli_connectors::http::UreqTransport;
use fuli_connectors::{
    ConnectorError, NewSource, SourceScope, add_source, list_sources, oauth, reauthorize,
    remote_endpoint, remove_source, test_connection,
};
use fuli_domain::{Source, SourceKind, SourceMode};
use fuli_store::{ProjectFilter, Store};

use super::super::{Env, Outcome, ToolError, ToolResult, args};
use super::{Action, Tier};
use crate::source_sync;

/// How long a browser login may take before it counts as given up.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Where a finished login's secret waits until the source it is for is saved.
const PENDING_PREFIX: &str = "source_pending:";
const KINDS: &str = "local_markdown (a folder of notes), git_repo, feishu, notion";

pub const ACTIONS: &[Action] = &[
    Action {
        name: "source.list",
        tier: Tier::Read,
        about: "Outside knowledge sources this project may search.",
        args: "project (the person only; a bot sees its own project's and the global ones)",
        run: list,
    },
    Action {
        name: "source.test",
        tier: Tier::Write,
        about: "Try a source before connecting it: what it is, and a few sample hits.",
        args: "kind, path (folder or repo), config, scope {path_globs, roots}, query, token or login_id",
        run: test,
    },
    Action {
        name: "source.add",
        tier: Tier::Write,
        about: "Connect a read-only source. Search it with fuli_recall kinds [source_doc].",
        args: "name, kind, path (folder or repo), config, scope {path_globs, roots}, project, global (bool), token or login_id",
        run: add,
    },
    Action {
        name: "source.sync",
        tier: Tier::Write,
        about: "Read a folder or repo source again now.",
        args: "source (id or name)",
        run: sync,
    },
    Action {
        name: "source.login",
        tier: Tier::Admin,
        about: "Open the browser to sign in to Feishu or Notion.",
        args: "kind, source (to sign an existing one in again)",
        run: login,
    },
    Action {
        name: "source.login_status",
        tier: Tier::Read,
        about: "Whether a browser sign-in finished.",
        args: "login_id",
        run: login_status,
    },
    Action {
        name: "source.set_token",
        tier: Tier::Admin,
        about: "Give a source a new secret.",
        args: "source (id or name), token",
        run: set_token,
    },
    Action {
        name: "source.remove",
        tier: Tier::Admin,
        about: "Disconnect a source and erase its local copy and secret.",
        args: "source (id or name)",
        run: remove,
    },
];

fn refused(err: impl std::fmt::Display) -> ToolError {
    ToolError::invalid(err.to_string())
}

fn kind_of(a: &Value) -> Result<SourceKind, ToolError> {
    SourceKind::parse(args::required(a, "kind")?)
        .ok_or_else(|| ToolError::invalid(format!("`kind` is one of: {KINDS}")))
}

/// The source's settings: `config` as given, with `path` and `scope` laid over it.
fn config_of(a: &Value) -> Result<Value, ToolError> {
    let mut config = match a.get("config") {
        Some(given) if given.is_object() => given.clone(),
        Some(_) => return Err(ToolError::invalid("`config` is an object")),
        None => json!({}),
    };
    if let Some(path) = args::given(a, "path") {
        config["path"] = json!(path);
    }
    if let Some(scope) = a.get("scope") {
        let scope: SourceScope = serde_json::from_value(scope.clone())
            .map_err(|_| ToolError::invalid("`scope` is {path_globs: [...], roots: [...]}"))?;
        config[SourceScope::CONFIG_KEY] = json!(scope);
    }
    Ok(config)
}

/// The secret a call brings: a pasted token, or the result of a finished browser login.
fn secret_of(env: &Env<'_>, a: &Value) -> Result<Option<String>, ToolError> {
    if let Some(token) = args::given(a, "token") {
        return Ok(Some(token.to_string()));
    }
    match args::given(a, "login_id") {
        Some(login) => env
            .app
            .secrets()
            .get(&format!("{PENDING_PREFIX}{login}"))
            .map_err(|e| refused(e.plain_note())),
        None => Ok(None),
    }
}

/// A source that needs a secret is connected by the person, or by a bot allowed to manage.
fn may_handle_secrets(env: &Env<'_>) -> bool {
    env.source.is_person()
        || env
            .ctx
            .bot
            .as_ref()
            .is_some_and(|b| b.permissions.can_manage)
}

/// The sources the caller may look at: its project's and the global ones. The person
/// sees every project's unless they name one.
fn in_reach(env: &Env<'_>, a: &Value) -> Result<ProjectFilter, ToolError> {
    if env.source.is_person() {
        return Ok(match args::given(a, "project") {
            Some(_) => ProjectFilter::ProjectOrGlobal(args::need_project(env, a, "project")?.id),
            None => ProjectFilter::Any,
        });
    }
    Ok(match env.ctx.project_id() {
        Some(id) => ProjectFilter::ProjectOrGlobal(id.to_string()),
        None => ProjectFilter::Global,
    })
}

/// The source named by id or by name, among those the caller may look at.
fn need_source(env: &Env<'_>, a: &Value) -> Result<Source, ToolError> {
    let named = args::required(a, "source")?;
    let reach = in_reach(env, a)?;
    let mut candidates = env.store.list_sources(&reach)?;
    if let Some(at) = candidates.iter().position(|s| s.id == named) {
        return Ok(candidates.swap_remove(at));
    }
    candidates.retain(|s| s.name == named);
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(ToolError::not_found(format!(
            "there is no source named {named} here"
        ))),
        _ => Err(ToolError::invalid(format!(
            "more than one source is named {named}; use its id"
        ))),
    }
}

fn list(env: &Env<'_>, a: &Value) -> ToolResult {
    let sources = list_sources(env.store, &in_reach(env, a)?).map_err(refused)?;
    Ok(Outcome::of(json!({ "sources": sources })))
}

fn test(env: &Env<'_>, a: &Value) -> ToolResult {
    let kind = kind_of(a)?;
    let secret = secret_of(env, a)?;
    let report = test_connection(
        kind,
        &config_of(a)?,
        secret.as_deref(),
        args::text(a, "query"),
    )
    .map_err(|e| refused(e.plain_note()))?;
    let found = report.identity.display_name.clone();
    Ok(Outcome::noted(json!(report), format!("found {found}")))
}

fn add(env: &Env<'_>, a: &Value) -> ToolResult {
    let kind = kind_of(a)?;
    if kind.needs_secret() && !may_handle_secrets(env) {
        return Err(ToolError::not_allowed(
            "this source needs a sign-in, so the person connects it in the FULI window (or allows this bot to manage FULI)",
        ));
    }
    let project = match args::flag(a, "global") {
        true => None,
        false => Some(args::need_project(env, a, "project")?),
    };
    let secret = secret_of(env, a)?;
    let secrets = env.app.secrets();
    let source = add_source(
        env.store,
        secrets.as_ref(),
        &NewSource {
            project_id: project.as_ref().map(|p| p.id.as_str()),
            name: args::required(a, "name")?,
            kind,
            config: &config_of(a)?,
            secret: secret.as_deref(),
        },
    )
    .map_err(refused)?;
    if let Some(login) = args::given(a, "login_id") {
        let _ = secrets.delete(&format!("{PENDING_PREFIX}{login}"));
    }
    let reading = source.mode == SourceMode::Cached;
    if reading {
        source_sync::start(env.app, env.store, &source.id);
    }
    let note = format!("connected {}", source.name);
    Ok(Outcome::noted(
        json!({ "source": source, "reading": reading }),
        note,
    ))
}

fn sync(env: &Env<'_>, a: &Value) -> ToolResult {
    let source = need_source(env, a)?;
    if source.mode != SourceMode::Cached {
        return Err(ToolError::invalid(
            "this source is asked live on every search; there is nothing to read again",
        ));
    }
    source_sync::start(env.app, env.store, &source.id);
    Ok(Outcome::noted(
        json!({ "reading": true, "source": source.id }),
        format!("reading {} again", source.name),
    ))
}

fn set_token(env: &Env<'_>, a: &Value) -> ToolResult {
    let source = need_source(env, a)?;
    reauthorize(
        env.store,
        env.app.secrets().as_ref(),
        &source.id,
        args::required(a, "token")?,
    )
    .map_err(refused)?;
    Ok(Outcome::noted(
        json!({ "saved": true }),
        format!("new secret for {}", source.name),
    ))
}

fn remove(env: &Env<'_>, a: &Value) -> ToolResult {
    let source = need_source(env, a)?;
    remove_source(env.store, env.app.secrets().as_ref(), &source.id).map_err(refused)?;
    Ok(Outcome::noted(
        json!({ "removed": true }),
        format!("disconnected {}", source.name),
    ))
}

fn login(env: &Env<'_>, a: &Value) -> ToolResult {
    let kind = kind_of(a)?;
    let endpoint =
        remote_endpoint(kind).ok_or_else(|| ToolError::invalid("this kind needs no sign-in"))?;
    let existing = match args::given(a, "source") {
        Some(_) => Some(need_source(env, a)?.id),
        None => None,
    };
    let Some(app) = env.app.shared() else {
        return Err(ToolError::new(
            "unavailable",
            "signing in needs the running FULI service",
        ));
    };
    let login_id = oauth::random_state();
    app.set_source_login(&login_id, json!({ "state": "waiting" }));
    let id = login_id.clone();
    let started = std::thread::Builder::new()
        .name("fuli-source-login".into())
        .spawn(move || {
            let state = match sign_in(&app, endpoint, &id, existing.as_deref()) {
                Ok(()) => json!({ "state": "ok" }),
                Err(e) => json!({ "state": "failed", "message": e.plain_note() }),
            };
            app.set_source_login(&id, state);
        });
    if started.is_err() {
        return Err(ToolError::new("internal", "could not start the sign-in"));
    }
    Ok(Outcome::noted(
        json!({ "login_id": login_id, "state": "waiting" }),
        "sign-in opened in the browser",
    ))
}

/// The browser sign-in. The secret goes to the keychain only: under the source's own
/// entry when it is an existing source, else under a pending entry that `source.add`
/// claims with `login_id`.
fn sign_in(
    app: &crate::app::App,
    endpoint: &str,
    login_id: &str,
    existing: Option<&str>,
) -> Result<(), ConnectorError> {
    let token = oauth::authorize_interactive(
        Arc::new(UreqTransport),
        endpoint,
        &open_browser,
        LOGIN_TIMEOUT,
    )?;
    let secret = token.to_secret();
    let secrets = app.secrets();
    match existing {
        Some(source_id) => {
            let store: &Store = &app.store();
            reauthorize(store, secrets.as_ref(), source_id, &secret)
                .map_err(|e| ConnectorError::Other(e.to_string()))
        }
        None => secrets.set(&format!("{PENDING_PREFIX}{login_id}"), &secret),
    }
}

fn login_status(env: &Env<'_>, a: &Value) -> ToolResult {
    let state = env
        .app
        .source_login(args::required(a, "login_id")?)
        .unwrap_or_else(|| json!({ "state": "unknown" }));
    Ok(Outcome::of(state))
}

fn open_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    command.arg(url).status().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_RECALL};
    use serde_json::json;

    fn notes_folder(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "fuli-daemon-source-{tag}-{}",
            fuli_domain::new_id()
        ));
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/发版.md"), "# 发版流程\n先跑单测再推 tag").unwrap();
        std::fs::write(root.join("私人.md"), "# 私人\n不该被读到的发版备忘").unwrap();
        root
    }

    #[test]
    fn a_bot_connects_a_folder_and_finds_it_only_when_it_names_outside_sources() {
        let app = app("source-folder");
        shop_with_mira(&app);
        let root = notes_folder("folder");
        let added = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "source.add", "args": {
                "name": "店里的笔记", "kind": "local_markdown",
                "path": root.to_string_lossy(), "scope": {"path_globs": ["docs/**"]},
            }}),
        )
        .unwrap();
        assert_eq!(added["reading"], true);

        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "source.list"})).unwrap();
        let row = &listed["sources"][0];
        assert_eq!(row["name"], "店里的笔记");
        assert_eq!(row["status_label"], "正常");
        assert_eq!(row["doc_count"], 1, "only what the scope lets in");

        let plain = bot_call(&app, TOOL_RECALL, json!({"query": "发版 单测"})).unwrap();
        assert!(plain["hits"].as_array().unwrap().is_empty());
        let named = bot_call(
            &app,
            TOOL_RECALL,
            json!({"query": "发版 单测", "kinds": ["source_doc"]}),
        )
        .unwrap();
        assert_eq!(named["hits"][0]["title"], "发版流程");
        assert!(
            named["hits"][0]["cite"]
                .as_str()
                .unwrap()
                .starts_with("file:///")
        );

        // A new file shows up after reading the folder again.
        std::fs::write(root.join("docs/端口.md"), "# 端口\n预发布 8443").unwrap();
        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "source.sync", "args": {"source": "店里的笔记"}}),
        )
        .unwrap();
        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "source.list"})).unwrap();
        assert_eq!(listed["sources"][0]["doc_count"], 2);

        // Disconnecting erases, so it is the person's.
        let remove = json!({"action": "source.remove", "args": {"source": "店里的笔记"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, remove.clone()).unwrap_err().0,
            "not_allowed"
        );
        window_call(&app, TOOL_MANAGE, remove).unwrap();
        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "source.list"})).unwrap();
        assert!(listed["sources"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_source_that_needs_a_secret_is_the_persons_and_the_secret_is_never_logged() {
        let app = app("source-secret");
        let (project_id, _) = shop_with_mira(&app);
        let add = json!({"action": "source.add", "args": {
            "name": "团队 Wiki", "kind": "feishu", "token": "made-up-token-9",
            "project": project_id,
        }});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, add.clone()).unwrap_err().0,
            "not_allowed"
        );
        let added = window_call(&app, TOOL_MANAGE, add).unwrap();
        assert_eq!(added["reading"], false, "asked live, nothing to copy");
        let account = added["source"]["secret_ref"].as_str().unwrap();
        assert_eq!(
            app.secrets().get(account).unwrap().as_deref(),
            Some("made-up-token-9")
        );

        let store = app.store();
        let everything: String = store
            .connection()
            .query_row(
                "SELECT (SELECT group_concat(config_json || status_note) FROM sources)
                     || (SELECT group_concat(title || detail) FROM calls)
                     || (SELECT coalesce(group_concat(body), '') FROM call_bodies)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!everything.contains("made-up-token-9"), "{everything}");
    }

    #[test]
    fn testing_a_folder_shows_what_is_there_without_connecting_it() {
        let app = app("source-test");
        shop_with_mira(&app);
        let root = notes_folder("test");
        let report = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "source.test", "args": {
                "kind": "local_markdown", "path": root.to_string_lossy(), "query": "发版",
            }}),
        )
        .unwrap();
        assert_eq!(report["identity"]["doc_count"], 2);
        assert!(!report["samples"].as_array().unwrap().is_empty());
        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "source.list"})).unwrap();
        assert!(listed["sources"].as_array().unwrap().is_empty());

        let (code, why) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "source.test", "args": {"kind": "wiki"}}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid");
        assert!(why.contains("local_markdown"), "{why}");
        std::fs::remove_dir_all(&root).ok();
    }
}
