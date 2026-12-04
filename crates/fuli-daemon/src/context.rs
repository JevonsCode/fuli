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

/// Works out the session, project and bot. Creates nothing: a folder that is in no
/// project stays in none, since only the person makes projects.
pub fn resolve(
    app: &App,
    store: &Store,
    client: &str,
    session_id: Option<&str>,
    cwd: &str,
) -> StoreResult<Ctx> {
    let client = normalize_client_id(client);
    let named = session_id.map(str::trim).filter(|s| !s.is_empty());
    let session = match named {
        Some(id) => store.get_session(&client, id)?,
        None => store
            .latest_session_of_client(&client, Some(cwd).filter(|c| !c.trim().is_empty()))?
            .filter(|s| s.updated_at >= rfc3339_hours_ago(SESSION_GUESS_HOURS)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_domain::{BotRole, DirKind};

    fn app() -> App {
        App::in_memory(&std::env::temp_dir().join("fuli-daemon-test-ctx")).unwrap()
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
