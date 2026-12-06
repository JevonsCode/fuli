//! `fuli_start`: what a bot needs to know before it begins a task, in one small answer.

use serde_json::{Value, json};

use fuli_domain::BoardQuery;

use super::{Env, Outcome, ToolResult, args, rows};

const MAX_HABITS: usize = 12;
const MAX_WORK_ROWS: usize = 5;
const MAX_NOTES: usize = 5;

pub fn run(env: &Env<'_>) -> ToolResult {
    let store = env.store;
    let ctx = env.ctx;
    let session = ctx.session_id.as_deref();

    // The person addressed a bot by name: this session is that bot from now on.
    let bot = match args::given(env.args, "bot") {
        Some(_) => {
            let named = args::need_bot(env, env.args, "bot")?;
            if let Some(session_id) = session {
                store.touch_session(
                    &ctx.client,
                    session_id,
                    &ctx.cwd,
                    "",
                    ctx.project_id(),
                    None,
                )?;
                store.set_session_bot(&ctx.client, session_id, Some(&named.id))?;
            }
            Some(named)
        }
        None => ctx.bot.clone(),
    };
    let bot_id = bot.as_ref().map(|b| b.id.as_str());
    let project_id = ctx.project_id();

    let habits = store.resolved_habits_for(project_id, bot_id, None)?;
    let mut data = json!({
        "you": bot.as_ref().map(|b| {
            let mut you = json!({
                "name": b.name,
                "duty": b.duty,
                "reply_lang": b.reply_lang,
            });
            if !b.permissions.owns.is_empty() {
                you["owns"] = json!(b.permissions.owns);
            }
            you
        }),
        "project": ctx.project.as_ref().map(|p| json!({
            "id": p.id,
            "name": p.name,
            "about": p.description,
        })),
        "rules": habits.hard_rules.iter().map(|h| h.content.as_str()).collect::<Vec<_>>(),
        "habits": habits
            .preferences
            .iter()
            .take(MAX_HABITS)
            .map(|h| json!({ "key": h.key, "content": h.content }))
            .collect::<Vec<_>>(),
    });
    let extra = data.as_object_mut().expect("built as an object above");
    if ctx.project.is_none() {
        extra.insert(
            "project_hint".into(),
            json!("No project has the folder this call came from. If you work in a project's folder, call fuli_start again with `folder`."),
        );
    }
    if habits.preferences.len() > MAX_HABITS {
        extra.insert(
            "more_habits".into(),
            json!(habits.preferences.len() - MAX_HABITS),
        );
    }
    if !habits.conflicts.is_empty() {
        // Two habits that disagree are the person's to settle; the bot is told, not asked to pick.
        extra.insert(
            "habits_in_conflict".into(),
            json!(
                habits
                    .conflicts
                    .iter()
                    .map(|c| c.key.as_str())
                    .collect::<Vec<_>>()
            ),
        );
    }
    if ctx.project.is_none() {
        extra.insert(
            "note".into(),
            json!("This folder is in no FULI project, so only global memory applies. The person can add it to a project."),
        );
    }
    if bot.is_none() && !ctx.bot_candidates.is_empty() {
        extra.insert(
            "bots_here".into(),
            json!(
                ctx.bot_candidates
                    .iter()
                    .map(|b| b.name.as_str())
                    .collect::<Vec<_>>()
            ),
        );
    }

    // Things one bot alone handles, whatever the project: the others hand that work over.
    let owned: Vec<Value> = store
        .list_bots(false)?
        .iter()
        .filter(|other| Some(other.id.as_str()) != bot_id && !other.permissions.owns.is_empty())
        .map(|other| json!({ "bot": other.name, "owns": other.permissions.owns }))
        .collect();
    if !owned.is_empty() {
        extra.insert("owned_by_others".into(), json!(owned));
        extra.insert(
            "owned_note".into(),
            json!("Work on these belongs to that bot: hand it over with fuli_message (ask) instead of doing it yourself."),
        );
    }

    if let Some(project_id) = project_id {
        let work = store.board(&BoardQuery {
            project_id: Some(project_id.to_string()),
            bot_id: None,
            include_done: false,
            limit: Some(MAX_WORK_ROWS),
        })?;
        extra.insert("work".into(), work.iter().map(rows::work).collect());
    }
    if let Some(work_item_id) = args::given(env.args, "work_item_id") {
        extra.insert("resume".into(), resume(env, work_item_id, session)?);
    }
    if let Some(bot_id) = bot_id {
        extra.insert("unread".into(), json!(store.unread_count(bot_id)?));
        let pinned = store.list_bot_memory(bot_id, true)?;
        if !pinned.is_empty() {
            extra.insert(
                "your_notes".into(),
                pinned
                    .iter()
                    .take(MAX_NOTES)
                    .map(
                        |n| json!({ "id": n.id, "title": n.title, "body": rows::preview(&n.body) }),
                    )
                    .collect(),
            );
        }
    }
    Ok(Outcome::noted(
        data,
        match (&bot, &ctx.project) {
            (Some(bot), Some(project)) => format!("{} on {}", bot.name, project.name),
            (Some(bot), None) => format!("{} outside any project", bot.name),
            (None, Some(project)) => format!("no bot on {}", project.name),
            (None, None) => "outside any project".to_string(),
        },
    ))
}

/// The board row to pick up again and where it was left.
fn resume(
    env: &Env<'_>,
    work_item_id: &str,
    session: Option<&str>,
) -> Result<Value, super::ToolError> {
    let store = env.store;
    let row = store.get_work_item(work_item_id)?.ok_or_else(|| {
        super::ToolError::not_found(format!("there is no board row {work_item_id}"))
    })?;
    if let Some(session_id) = session {
        store.touch_session(
            &env.ctx.client,
            session_id,
            &env.ctx.cwd,
            "",
            env.ctx.project_id(),
            None,
        )?;
        store.set_session_work_item(&env.ctx.client, session_id, Some(&row.id))?;
    }
    let last = store.latest_checkpoint(&row.id)?;
    Ok(json!({
        "id": row.id,
        "title": row.title,
        "status": row.status,
        "state": row.state,
        "next_steps": row.next_steps,
        "needs_decision": row.needs_decision,
        "last_checkpoint": last.map(|c| json!({
            "state": c.state,
            "next_steps": c.next_steps,
            "decisions": c.decisions,
            "by": c.client_id,
            "at": c.created_at,
        })),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use fuli_domain::{HabitClass, HabitScope};
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_START};
    use fuli_store::{CheckpointInput, HabitInput};
    use serde_json::json;

    #[test]
    fn a_bot_is_told_what_another_bot_alone_handles() {
        let app = app("start-owns");
        shop_with_mira(&app);
        // Before anyone owns anything, the answer does not mention it.
        let plain = bot_call(&app, TOOL_START, json!({"task": "post the release note"})).unwrap();
        assert!(plain.get("owned_by_others").is_none());

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.create", "args": {"name": "Lark", "duty": "sends Feishu messages"}}),
        )
        .unwrap();
        let lark = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": "Lark", "owns": "feishu, 飞书，Feishu"}}),
        )
        .unwrap();
        assert_eq!(lark["owns"], json!(["feishu", "飞书"]), "each thing once");

        // Mira is told to hand Feishu work to Lark, in a project Lark is not even on.
        let mira = bot_call(&app, TOOL_START, json!({"task": "post the release note"})).unwrap();
        assert_eq!(
            mira["owned_by_others"],
            json!([{"bot": "Lark", "owns": ["feishu", "飞书"]}])
        );
        assert!(
            mira["owned_note"]
                .as_str()
                .unwrap()
                .contains("fuli_message")
        );
        assert!(mira["you"].get("owns").is_none());

        // Lark sees its own part, and is not told to ask itself.
        let as_lark = bot_call(
            &app,
            TOOL_START,
            json!({"task": "send the note", "bot": "Lark"}),
        )
        .unwrap();
        assert_eq!(as_lark["you"]["owns"], json!(["feishu", "飞书"]));
        assert!(as_lark.get("owned_by_others").is_none());

        // A bot cannot claim work for itself; the person does that.
        let (code, _) = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": "Lark", "owns": ["everything"]}}),
        )
        .unwrap_err();
        assert_eq!(code, "not_allowed");
        let cleared = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": "Lark", "owns": []}}),
        )
        .unwrap();
        assert_eq!(cleared["owns"], json!([]));
    }

    #[test]
    fn start_tells_a_bot_who_it_is_the_rules_and_the_open_work() {
        let app = app("start");
        let (project_id, bot_id) = shop_with_mira(&app);
        let row_id = {
            let store = app.store();
            store
                .save_habit(&HabitInput {
                    scope: HabitScope::Project,
                    scope_id: project_id.clone(),
                    class: HabitClass::HardRule,
                    key: "git.push".into(),
                    content: "Never push without asking.".into(),
                    ..Default::default()
                })
                .unwrap();
            store
                .save_habit(&HabitInput {
                    key: "reply.style".into(),
                    content: "Short answers.".into(),
                    ..Default::default()
                })
                .unwrap();
            store
                .save_bot_memory(&bot_id, None, "Deploy", "use the blue box", true)
                .unwrap();
            let row = store
                .create_work_item(&project_id, Some(&bot_id), "Checkout page", "half done")
                .unwrap();
            store
                .add_checkpoint(&CheckpointInput {
                    work_item_id: row.id.clone(),
                    goal: "Checkout page".into(),
                    state: "form built, payment left".into(),
                    next_steps: vec!["wire payment".into()],
                    client_id: "claude-code".into(),
                    session_id: "old".into(),
                    ..Default::default()
                })
                .unwrap();
            row.id
        };

        let data = bot_call(
            &app,
            TOOL_START,
            json!({"task": "finish checkout", "work_item_id": row_id}),
        )
        .unwrap();
        assert_eq!(data["you"]["name"], "Mira");
        assert_eq!(data["project"]["name"], "Shop");
        assert_eq!(data["rules"], json!(["Never push without asking."]));
        assert_eq!(data["habits"][0]["key"], "reply.style");
        assert_eq!(data["work"][0]["title"], "Checkout page");
        assert_eq!(
            data["resume"]["last_checkpoint"]["state"],
            "form built, payment left"
        );
        assert_eq!(data["your_notes"][0]["title"], "Deploy");
        assert_eq!(data["unread"], 0);
        let session = app.store().get_session("codex", "s1").unwrap().unwrap();
        assert_eq!(session.work_item_id.as_deref(), Some(row_id.as_str()));
    }

    #[test]
    fn naming_a_bot_makes_the_session_that_bot_and_an_unknown_folder_says_so() {
        let app = app("start-named");
        let other = app
            .store()
            .create_bot("Otto", "reviews", "en", None)
            .unwrap();
        let data = call_as(
            &app,
            "mcp",
            "codex",
            Some("s9"),
            "/elsewhere",
            TOOL_START,
            json!({"task": "review", "bot": "otto"}),
        )
        .unwrap();
        assert_eq!(data["you"]["name"], "Otto");
        assert!(data["project"].is_null());
        assert!(data["note"].as_str().unwrap().contains("no FULI project"));
        let session = app.store().get_session("codex", "s9").unwrap().unwrap();
        assert_eq!(session.bot_id.as_deref(), Some(other.id.as_str()));

        let (code, _) =
            bot_call(&app, TOOL_START, json!({"task": "x", "bot": "nobody"})).unwrap_err();
        assert_eq!(code, "not_found");
    }
}
