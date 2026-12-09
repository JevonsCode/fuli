//! Who is asking and where: the session, project and bot behind a hook event or a tool
//! call. One rule for both, so a bot's tool call lands in the same place as its turns.

use fuli_domain::{Bot, Project, Session, normalize_client_id, paths, rfc3339_hours_ago};
use fuli_store::{Store, StoreResult};

use crate::app::App;

/// A tool call that cannot name its session is taken to belong to the session its client
/// touched last in the same folder, when that was this recent.
const SESSION_GUESS_HOURS: i64 = 6;

#[derive(Debug, Clone, Default)]
pub struct Ctx {
    pub client: String,
    pub session_id: Option<String>,
    pub cwd: String,
    pub session: Option<Session>,
    pub project: Option<Project>,
    pub bot: Option<Bot>,
    /// Bots that could be meant when none could be picked.
    pub bot_candidates: Vec<Bot>,
}

impl Ctx {
    pub fn project_id(&self) -> Option<&str> {
        self.project.as_ref().map(|p| p.id.as_str())
    }

    pub fn bot_id(&self) -> Option<&str> {
        self.bot.as_ref().map(|b| b.id.as_str())
    }

    pub fn session_id(&self) -> &str {
        self.session_id.as_deref().unwrap_or("")
    }
}

/// [`resolve_hinted`] for a caller with no hint.
pub fn resolve(
    app: &App,
    store: &Store,
    client: &str,
    session_id: Option<&str>,
    cwd: &str,
) -> StoreResult<Ctx> {
    resolve_hinted(app, store, client, session_id, None, cwd)
}

/// Works out the session, project and bot. Creates nothing: a folder that is in no
/// project stays in none, since only the person makes projects.
///
/// `hint` is the conversation id found in a tool server's environment. A tool call always
/// happens inside a turn of its own conversation, so the hint is believed when that
/// conversation is in a turn now and no other conversation of the client has begun a turn
/// in its folder since. An old id left over from a cleared conversation is not believed,
/// even when its last turn was broken off and so never ended.
pub fn resolve_hinted(
    app: &App,
    store: &Store,
    client: &str,
    session_id: Option<&str>,
    hint: Option<&str>,
    cwd: &str,
) -> StoreResult<Ctx> {
    let client = normalize_client_id(client);
    let named = session_id.map(str::trim).filter(|s| !s.is_empty());
    let recent = rfc3339_hours_ago(SESSION_GUESS_HOURS);
    let hinted = match hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) if named.is_none() => store.session_if_in_a_turn(&client, id, &recent)?,
        _ => None,
    };
    let session = match named {
        Some(id) => store.get_session(&client, id)?,
        None if hinted.is_some() => hinted,
        None => {
            let in_this_folder = store
                .latest_session_of_client(&client, Some(cwd).filter(|c| !c.trim().is_empty()))?
                .filter(|s| s.updated_at >= recent);
            match in_this_folder {
                Some(session) => Some(session),
                // Some clients start their tool server somewhere that is no project's
                // folder (Cursor does). The call then belongs to the conversation that
                // client is in the middle of, when there is exactly one.
                None if !folder_is_known(app, store, cwd)? => {
                    store.session_in_a_turn(&client, &recent)?
                }
                None => None,
            }
        }
    };
    let session_id = named
        .map(str::to_string)
        .or_else(|| session.as_ref().map(|s| s.session_id.clone()));

    // A client running in a bot's own folder is that bot at work: FULI woke it there.
    // The folder belongs to no project, so the project is the one its message is about.
    let folder_bot = paths::bot_of_folder(app.data_dir(), cwd)
        .map(|id| store.get_bot(&id))
        .transpose()?
        .flatten()
        .filter(|bot| !bot.archived);
    let woken_for = folder_bot.as_ref().and_then(|bot| {
        app.wakes()
            .iter()
            .find(|wake| wake.bot_id == bot.id)
            .and_then(|wake| wake.project_id.clone())
    });

    let pinned = session
        .as_ref()
        .and_then(|s| s.project_id.clone())
        .or(woken_for)
        .map(|id| store.get_project(&id))
        .transpose()?
        .flatten()
        .filter(|p| !p.archived);
    let project = match pinned {
        Some(project) => Some(project),
        None if cwd.trim().is_empty() => None,
        None => store
            .resolve_project(cwd, app.git_remote(cwd).as_deref())?
            .project()
            .cloned(),
    };

    let (bot, bot_candidates) = match folder_bot {
        Some(bot) => (Some(bot), Vec::new()),
        None => match store.resolve_bot(
            &client,
            session_id.as_deref().unwrap_or(""),
            project.as_ref().map(|p| p.id.as_str()),
        )? {
            fuli_domain::BotResolution::Matched { bot, .. } => (Some(bot), Vec::new()),
            fuli_domain::BotResolution::Ambiguous { candidates } => (None, candidates),
            fuli_domain::BotResolution::Unmatched => (None, Vec::new()),
        },
    };
    Ok(Ctx {
        client,
        session_id,
        cwd: cwd.to_string(),
        session,
        project,
        bot,
        bot_candidates,
    })
}

/// Whether a folder says by itself where a call belongs: a project's folder or a bot's.
fn folder_is_known(app: &App, store: &Store, cwd: &str) -> StoreResult<bool> {
    if cwd.trim().is_empty() {
        return Ok(false);
    }
    if paths::bot_of_folder(app.data_dir(), cwd).is_some() {
        return Ok(true);
    }
    Ok(store
        .resolve_project(cwd, app.git_remote(cwd).as_deref())?
        .project()
        .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{BotRole, DirKind};
    use fuli_store::EpisodeStart;

    #[test]
    fn a_call_from_an_unknown_folder_joins_the_conversation_its_client_is_in() {
        let app = app();
        let store = app.store();
        let project = store.create_project("Shop", "").unwrap();
        store
            .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
            .unwrap();
        let turn = |client: &str, session: &str, cwd: &str, project_id: Option<&str>| {
            store
                .touch_session(client, session, cwd, "", project_id, None)
                .unwrap();
            store
                .begin_episode(&EpisodeStart {
                    client_id: client.into(),
                    session_id: session.into(),
                    project_id: project_id.map(str::to_string),
                    cwd: cwd.into(),
                    prompt: "hi".into(),
                    ..Default::default()
                })
                .unwrap()
        };
        // The hook told where the conversation is; the tool server runs in the home folder.
        turn("cursor", "c-1", "/work/shop", Some(&project.id));
        let ctx = resolve(&app, &store, "cursor", None, "/home/mira").unwrap();
        assert_eq!(ctx.session_id(), "c-1");
        assert_eq!(ctx.project_id(), Some(project.id.as_str()));
        // Another client's conversation is not borrowed.
        let other = resolve(&app, &store, "codex", None, "/home/mira").unwrap();
        assert!(other.session.is_none() && other.project.is_none());

        // A second conversation in a turn: nothing says which one the call is from.
        turn("cursor", "c-2", "/elsewhere", None);
        let unsure = resolve(&app, &store, "cursor", None, "/home/mira").unwrap();
        assert!(unsure.session.is_none() && unsure.project.is_none());
        // Its turn ends: the first conversation is the only one again.
        store
            .finish_episode("cursor", "c-2", "done", &[], None)
            .unwrap();
        let ctx = resolve(&app, &store, "cursor", None, "/home/mira").unwrap();
        assert_eq!(ctx.session_id(), "c-1");

        // A folder that is a project's own is never overridden by this.
        let other_project = store.create_project("Blog", "").unwrap();
        store
            .add_project_dir(&other_project.id, DirKind::DirPath, "/work/blog", "")
            .unwrap();
        let ctx = resolve(&app, &store, "cursor", None, "/work/blog").unwrap();
        assert_eq!(ctx.project_id(), Some(other_project.id.as_str()));
        assert!(ctx.session.is_none());
    }

    fn app() -> App {
        App::in_memory(&std::env::temp_dir().join("fuli-daemon-test-ctx")).unwrap()
    }

    #[test]
    fn a_hint_is_believed_only_while_its_conversation_is_in_a_turn() {
        let app = app();
        let store = app.store();
        let minutes = std::cell::Cell::new(0);
        let turn = |session: &str, cwd: &str| {
            store
                .touch_session("claude-code", session, cwd, "", None, None)
                .unwrap();
            // Each turn begins a minute after the last, a little while ago.
            minutes.set(minutes.get() + 1);
            let at = chrono::Utc::now() - chrono::Duration::minutes(60 - minutes.get());
            store
                .begin_episode(&EpisodeStart {
                    client_id: "claude-code".into(),
                    session_id: session.into(),
                    cwd: cwd.into(),
                    prompt: "hi".into(),
                    started_at: Some(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
                    ..Default::default()
                })
                .unwrap()
        };
        let ask = |hint: &str| {
            resolve_hinted(&app, &store, "claude-code", None, Some(hint), "/work/a").unwrap()
        };
        // Two windows in two folders, both in a turn: each call lands in its own conversation.
        turn("w-1", "/work/a");
        turn("w-2", "/work/b");
        assert_eq!(ask("w-1").session_id(), "w-1");
        assert_eq!(ask("w-2").session_id(), "w-2");
        // The first window was cleared: its turn ended, a new conversation began, and the tool
        // server still carries the old id. The old id is not believed.
        store
            .finish_episode("claude-code", "w-1", "done", &[], None)
            .unwrap();
        turn("w-3", "/work/a");
        assert_eq!(ask("w-1").session_id(), "w-3");
        // The person broke a turn off with Esc (no end is ever recorded), then cleared the
        // conversation. Once the new one starts in that folder, the old id is not believed.
        turn("w-4", "/work/a");
        assert_eq!(ask("w-4").session_id(), "w-4");
        turn("w-5", "/work/a");
        assert_eq!(ask("w-4").session_id(), "w-5");
        // A named session always wins over a hint.
        let named = resolve_hinted(
            &app,
            &store,
            "claude-code",
            Some("w-2"),
            Some("w-3"),
            "/work/a",
        )
        .unwrap();
        assert_eq!(named.session_id(), "w-2");
    }

    #[test]
    fn a_folder_of_a_project_brings_its_lead_bot() {
        let app = app();
        let store = app.store();
        let project = store.create_project("Shop", "").unwrap();
        store
            .add_project_dir(&project.id, DirKind::DirPath, "/work/shop", "")
            .unwrap();
        let bot = store.create_bot("Mira", "builds", "en", None).unwrap();
        store
            .join_project(&bot.id, &project.id, BotRole::Lead)
            .unwrap();

        let ctx = resolve(&app, &store, "Claude-Code", Some("s1"), "/work/shop").unwrap();
        assert_eq!(ctx.client, "claude-code");
        assert_eq!(ctx.project_id(), Some(project.id.as_str()));
        assert_eq!(ctx.bot_id(), Some(bot.id.as_str()));
        assert!(ctx.session.is_none(), "resolving creates nothing");
    }

    #[test]
    fn a_folder_in_no_project_stays_in_none() {
        let app = app();
        let store = app.store();
        let ctx = resolve(&app, &store, "codex", Some("s1"), "/elsewhere").unwrap();
        assert!(ctx.project.is_none() && ctx.bot.is_none());
        assert_eq!(store.list_projects(true).unwrap().len(), 0);
    }

    #[test]
    fn a_call_without_a_session_joins_the_latest_one_in_that_folder() {
        let app = app();
        let store = app.store();
        store
            .touch_session("codex", "s-old", "/work/a", "", None, None)
            .unwrap();
        store
            .touch_session("codex", "s-new", "/work/b", "", None, None)
            .unwrap();
        let ctx = resolve(&app, &store, "codex", None, "/work/a").unwrap();
        assert_eq!(ctx.session_id(), "s-old");
        let other = resolve(&app, &store, "cursor", None, "/work/a").unwrap();
        assert_eq!(
            other.session_id(),
            "",
            "another client's session is not borrowed"
        );
    }
}
