//! `fuli_start`: what a bot needs to know before it begins a task, in one small answer.

use serde_json::{Value, json};

use fuli_domain::{
    BoardQuery, EvidenceStatus, Habit, HitKind, RecallScope, redact_secrets, rfc3339_hours_ago,
};
use fuli_search::{RecallRequest, recall};
use fuli_store::Store;

use super::start_size::{count_left_out, fit};
use super::{Env, Outcome, ToolError, ToolResult, args, rows};
use crate::calls::clip_chars;

const MAX_HABITS: usize = 12;
/// Keys of habits in conflict, and names of the bots that could be this session, given at
/// most; the rest are counted. Each is given whole, so the lists stay short instead.
const MAX_IN_CONFLICT: usize = 8;
const MAX_BOTS_HERE: usize = 8;
const MAX_WORK_ROWS: usize = 5;
const MAX_NOTES: usize = 5;
const MAX_OWNERS: usize = 8;
/// "When it applies" stays short: the model judges from it, it is not a rule text.
const WHEN_CHARS: usize = 80;
const MAX_RELATED: usize = 5;
/// A related title scoring under this share of the best one is left out.
const RELATED_SCORE_SHARE: f64 = 0.25;
const MAX_RECENT: usize = 3;
const RECENT_HOURS: i64 = 24;
const RECENT_PROMPT_CHARS: usize = 100;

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
                "duty": rows::preview(&b.duty),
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
            "about": rows::preview(&p.description),
        })),
        "rules": habits.hard_rules.iter().map(rule_line).collect::<Vec<_>>(),
        "habits": habits
            .preferences
            .iter()
            .take(MAX_HABITS)
            .map(habit_line)
            .collect::<Vec<_>>(),
    });
    let extra = data.as_object_mut().expect("built as an object above");
    // The folder the bot named, only when it is what placed this answer: its tool server
    // then works from there. A call already placed by its own folder or conversation
    // ignores the named one, and says nothing here.
    if let Some(folder) =
        args::given(env.args, "folder").filter(|f| ctx.project.is_some() && *f == ctx.cwd)
    {
        extra.insert("folder".into(), json!(folder));
    }
    if ctx.project.is_none() {
        extra.insert(
            "project_hint".into(),
            json!("This folder is in no FULI project, so only global memory applies. If you work in a project's folder, call fuli_start again with `folder`; otherwise the person can add this one to a project."),
        );
    }
    count_left_out(
        extra,
        "habits",
        habits.preferences.len().saturating_sub(MAX_HABITS),
    );
    if !habits.conflicts.is_empty() {
        // Two habits that disagree are the person's to settle; the bot is told, not asked to pick.
        let keys = habits.conflicts.iter().map(|c| c.key.as_str());
        extra.insert(
            "habits_in_conflict".into(),
            json!(keys.take(MAX_IN_CONFLICT).collect::<Vec<_>>()),
        );
        count_left_out(
            extra,
            "habits_in_conflict",
            habits.conflicts.len().saturating_sub(MAX_IN_CONFLICT),
        );
    }
    if bot.is_none() && !ctx.bot_candidates.is_empty() {
        let names = ctx.bot_candidates.iter().map(|b| b.name.as_str());
        extra.insert(
            "bots_here".into(),
            json!(names.take(MAX_BOTS_HERE).collect::<Vec<_>>()),
        );
        count_left_out(
            extra,
            "bots_here",
            ctx.bot_candidates.len().saturating_sub(MAX_BOTS_HERE),
        );
    }

    // Things one bot alone handles, whatever the project: the others hand that work over.
    let owned: Vec<Value> = store
        .list_bots(false)?
        .iter()
        .filter(|other| Some(other.id.as_str()) != bot_id && !other.permissions.owns.is_empty())
        .take(MAX_OWNERS)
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
        let mut lines = Vec::new();
        for row in &work {
            let by = match row.bot_id.as_deref() {
                Some(id) => store.get_bot(id)?.map(|b| b.name),
                None => None,
            };
            lines.push(rows::board_line(row, by.as_deref()));
        }
        extra.insert("work".into(), json!(lines));
        let recent = recent_elsewhere(env, project_id)?;
        if !recent.is_empty() {
            extra.insert("recent".into(), json!(recent));
        }
    }
    let waiting = store.pending_proposal_count_for(project_id)?;
    if waiting > 0 {
        extra.insert("waiting_for_you".into(), json!(waiting));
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
    if let Some(task) = args::given(env.args, "task") {
        let related = related(store, task, project_id, bot_id)?;
        if !related.is_empty() {
            extra.insert("related".into(), json!(related));
            extra.insert(
                "related_note".into(),
                json!("Titles only: fuli_recall with `id` reads one in full."),
            );
        }
    }
    let rule_names: Vec<String> = habits.hard_rules.iter().map(|r| r.key.clone()).collect();
    fit(&mut data, &rule_names);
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

/// A hard rule as one line, clipped, with when it applies.
fn rule_line(rule: &Habit) -> String {
    let mut line = rows::preview(&rule.content);
    let occasion = rule.applicability.occasion.trim();
    if !occasion.is_empty() {
        line.push_str(&format!(" (when: {})", clip_chars(occasion, WHEN_CHARS)));
    }
    line
}

/// A preference, clipped. Its id comes along only when the text was cut, to read it whole.
fn habit_line(habit: &Habit) -> Value {
    let content = rows::preview(&habit.content);
    let mut line = json!({ "key": habit.key, "content": content });
    if habit.content.chars().count() > rows::PREVIEW_CHARS {
        line["id"] = json!(habit.id);
    }
    let occasion = habit.applicability.occasion.trim();
    if !occasion.is_empty() {
        line["when"] = json!(clip_chars(occasion, WHEN_CHARS));
    }
    line
}

/// Workflows, knowledge and the bot's notes whose titles share words with the task, as
/// titles only. Fetched for this task, not pushed into every prompt.
fn related(
    store: &Store,
    task: &str,
    project_id: Option<&str>,
    bot_id: Option<&str>,
) -> Result<Vec<Value>, ToolError> {
    let found = recall(
        store,
        &RecallRequest {
            query: task.to_string(),
            scope: RecallScope {
                project_id: project_id.map(str::to_string),
                bot_id: bot_id.map(str::to_string),
                kinds: vec![HitKind::Workflow, HitKind::Knowledge, HitKind::BotMemory],
            },
            limit: MAX_RELATED,
            // Titles only: no body is sent, so none counts as used.
            budget_bytes: 0,
            for_bot: true,
        },
    )?;
    if found.status == EvidenceStatus::Insufficient {
        return Ok(Vec::new());
    }
    let best = found.hits.iter().map(|h| h.score).fold(0.0, f64::max);
    Ok(found
        .hits
        .iter()
        .filter(|h| h.score >= best * RELATED_SCORE_SHARE)
        .map(|h| json!({ "kind": h.kind, "id": h.id, "title": h.title }))
        .collect())
}

/// Other sessions in this project over the last day, newest first: where to pick up when
/// the person moved here from another client, even if no checkpoint was written.
fn recent_elsewhere(env: &Env<'_>, project_id: &str) -> Result<Vec<Value>, ToolError> {
    let store = env.store;
    let sessions = store.sessions_between(
        &rfc3339_hours_ago(RECENT_HOURS),
        // Any time from then on.
        "9999",
        Some(project_id),
        MAX_RECENT + 1,
    )?;
    let mut out = Vec::new();
    for s in sessions {
        if s.client_id == env.ctx.client
            && Some(s.session_id.as_str()) == env.ctx.session_id.as_deref()
        {
            continue;
        }
        let mut line = json!({
            "client": s.client_id,
            "at": s.last_at,
            "said": clip_chars(&redact_secrets(&s.last_prompt), RECENT_PROMPT_CHARS),
        });
        if let Some(last) = store
            .episodes_of_session(&s.client_id, &s.session_id, 1)?
            .pop()
        {
            line["episode"] = json!(last.id);
        }
        out.push(line);
        if out.len() == MAX_RECENT {
            break;
        }
    }
    Ok(out)
}

/// The board row to pick up again and where it was left, whole: a handoff cut short loses
/// what the next session needs. `start_size::fit` clips it only when the answer is too large.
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
        "last_checkpoint": last.as_ref().map(rows::checkpoint),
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
        // The board row is the caller's own project: no ids it cannot use, the bot by name.
        assert_eq!(data["work"][0]["bot"], "Mira");
        assert!(data["work"][0].get("project_id").is_none());
        assert!(data["work"][0].get("bot_id").is_none());
        assert!(data["work"][0].get("updated_at").is_none());
        assert!(data.get("waiting_for_you").is_none());
        assert!(data.get("recent").is_none());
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
        let hint = data["project_hint"].as_str().unwrap();
        assert!(hint.contains("no FULI project") && hint.contains("`folder`"));
        assert!(
            data.get("note").is_none(),
            "one note, not two saying the same"
        );
        let session = app.store().get_session("codex", "s9").unwrap().unwrap();
        assert_eq!(session.bot_id.as_deref(), Some(other.id.as_str()));

        let (code, _) =
            bot_call(&app, TOOL_START, json!({"task": "x", "bot": "nobody"})).unwrap_err();
        assert_eq!(code, "not_found");
    }

    #[test]
    fn start_names_the_memory_that_shares_words_with_the_task_as_titles_only() {
        use fuli_domain::WorkflowStatus;
        use fuli_store::{KnowledgeInput, WorkflowInput};

        let app = app("start-related");
        let (project_id, _) = shop_with_mira(&app);
        let steps = {
            let store = app.store();
            store
                .save_knowledge(&KnowledgeInput {
                    project_id: Some(project_id.clone()),
                    title: "Tea suppliers".into(),
                    body: "Two farms in the hills.".into(),
                    ..Default::default()
                })
                .unwrap();
            store
                .save_workflow(&WorkflowInput {
                    project_id: Some(project_id.clone()),
                    title: "Release steps".into(),
                    steps: vec!["tag".into(), "publish".into()],
                    status: WorkflowStatus::Active,
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let data = bot_call(&app, TOOL_START, json!({"task": "release 0.27.5"})).unwrap();
        assert_eq!(
            data["related"],
            json!([{"kind": "workflow", "id": steps, "title": "Release steps"}])
        );
        assert!(
            data["related_note"]
                .as_str()
                .unwrap()
                .contains("fuli_recall")
        );

        let plain = bot_call(&app, TOOL_START, json!({"task": "say hello"})).unwrap();
        assert!(plain.get("related").is_none() && plain.get("related_note").is_none());
    }

    #[test]
    fn start_shows_other_recent_sessions_of_the_project_but_not_the_callers_own() {
        use fuli_store::EpisodeStart;

        let app = app("start-recent");
        let (project_id, _) = shop_with_mira(&app);
        let theirs = {
            let store = app.store();
            let turn = |client: &str, session: &str, prompt: &str| {
                let turn = store
                    .begin_episode(&EpisodeStart {
                        client_id: client.into(),
                        session_id: session.into(),
                        project_id: Some(project_id.clone()),
                        prompt: prompt.into(),
                        ..Default::default()
                    })
                    .unwrap();
                store
                    .finish_episode(client, session, "ok", &[], None)
                    .unwrap();
                turn.id
            };
            turn("codex", "s1", "my own turn");
            turn("claude-code", "s7", "start the refund page");
            // Cut off by the quota: no Stop ever came.
            store
                .begin_episode(&EpisodeStart {
                    client_id: "claude-code".into(),
                    session_id: "s7".into(),
                    project_id: Some(project_id.clone()),
                    prompt: format!("wire the refund button {}", "x".repeat(300)),
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let data = bot_call(&app, TOOL_START, json!({"task": "go on"})).unwrap();
        let recent = data["recent"].as_array().unwrap();
        assert_eq!(recent.len(), 1, "{recent:?}");
        assert_eq!(recent[0]["client"], "claude-code");
        assert_eq!(recent[0]["episode"], theirs.as_str());
        let said = recent[0]["said"].as_str().unwrap();
        assert!(said.starts_with("wire the refund button"));
        assert_eq!(said.chars().count(), 100);
    }

    #[test]
    fn start_says_how_many_suggestions_wait_for_the_person_only_when_some_do() {
        use fuli_domain::{EvidenceBasis, ProposalOp};
        use fuli_store::ProposalInput;

        let app = app("start-waiting");
        let (project_id, _) = shop_with_mira(&app);
        let quiet = bot_call(&app, TOOL_START, json!({"task": "x"})).unwrap();
        assert!(quiet.get("waiting_for_you").is_none());
        {
            let store = app.store();
            let other = store.create_project("Blog", "").unwrap();
            for project in [Some(project_id.clone()), None, Some(other.id)] {
                store
                    .add_proposal(&ProposalInput {
                        op: ProposalOp::AddKnowledge,
                        project_id: project,
                        payload: json!({"title": "t", "body": "b"}),
                        quotes: Vec::new(),
                        basis: EvidenceBasis::Inferred,
                        reason: String::new(),
                        source: String::new(),
                        tidy_run_id: None,
                    })
                    .unwrap();
            }
        }
        let data = bot_call(&app, TOOL_START, json!({"task": "x"})).unwrap();
        assert_eq!(
            data["waiting_for_you"], 2,
            "this project's and the global one"
        );
    }

    #[test]
    fn long_habits_are_clipped_occasions_are_shown_and_the_answer_stays_small() {
        use fuli_domain::Applicability;

        let app = app("start-small");
        let (project_id, _) = shop_with_mira(&app);
        {
            let store = app.store();
            store
                .save_habit(&HabitInput {
                    scope: HabitScope::Project,
                    scope_id: project_id.clone(),
                    class: HabitClass::HardRule,
                    key: "copy.tone".into(),
                    content: "Plain words only.".into(),
                    applicability: Applicability {
                        occasion: "writing text people read".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .unwrap();
            for n in 0..15 {
                store
                    .save_habit(&HabitInput {
                        key: format!("habit.{n:02}"),
                        content: format!("{n} {}", "word ".repeat(80)),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        let data = bot_call(&app, TOOL_START, json!({"task": "x"})).unwrap();
        assert_eq!(
            data["rules"][0],
            "Plain words only. (when: writing text people read)"
        );
        let first = &data["habits"][0];
        assert!(first["content"].as_str().unwrap().chars().count() <= 160);
        assert!(
            first["id"].is_string(),
            "a clipped habit can be read whole by id"
        );
        assert_eq!(data["more_habits"], "3 more: fuli_manage habit.list");
        assert!(data.get("cut").is_none());

        // However many rules pile up, the answer keeps its size, says it was cut, and
        // leaves no hard rule out: the last ones come by name.
        for n in 0..60 {
            app.store()
                .save_habit(&HabitInput {
                    class: HabitClass::HardRule,
                    key: format!("rule.{n:02}"),
                    content: format!("{n} {}", "never ".repeat(60)),
                    ..Default::default()
                })
                .unwrap();
        }
        let data = bot_call(&app, TOOL_START, json!({"task": "x"})).unwrap();
        assert!(data.to_string().len() <= super::super::start_size::MAX_START_BYTES);
        assert!(data["cut"].as_str().unwrap().contains("habit.list"));
        let rules = data["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 61);
        assert!(
            rules
                .iter()
                .any(|r| r.as_str().unwrap().starts_with("rule."))
        );
    }

    #[test]
    fn long_resume_notes_a_long_about_and_duty_are_clipped_and_the_rules_stay() {
        let app = app("start-resume-size");
        let (project_id, bot_id) = shop_with_mira(&app);
        let long = "写了很长的交接说明，".repeat(200);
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
            let row = store
                .create_work_item(&project_id, Some(&bot_id), "Checkout page", &long)
                .unwrap();
            store
                .add_checkpoint(&CheckpointInput {
                    work_item_id: row.id.clone(),
                    goal: "Checkout page".into(),
                    state: long.clone(),
                    next_steps: vec![long.clone(); 9],
                    client_id: "claude-code".into(),
                    session_id: "old".into(),
                    ..Default::default()
                })
                .unwrap();
            row.id
        };
        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "bot.update", "args": {"bot": "Mira", "duty": long}}),
        )
        .unwrap();
        let data = bot_call(
            &app,
            TOOL_START,
            json!({"task": "finish checkout", "work_item_id": row_id}),
        )
        .unwrap();
        let size = data.to_string().len();
        assert!(size <= super::super::start_size::MAX_START_BYTES, "{size}");
        // The steps gave way; the person's hard rule did not.
        assert_eq!(data["rules"], json!(["Never push without asking."]));
        assert!(data["cut"].is_string());
        let resume = &data["resume"];
        assert!(resume["state"].as_str().unwrap().chars().count() <= 160);
        let last = &resume["last_checkpoint"];
        assert!(last["state"].as_str().unwrap().chars().count() <= 160);
        // Nine long steps were left; at most five come, and they are the first to give way.
        assert!(last["next_steps"].as_array().unwrap().len() <= 5);
        let note = resume["cut"].as_str().unwrap();
        assert!(
            note.contains("left out") && note.contains("fuli_board"),
            "{note}"
        );
        assert!(data["you"]["duty"].as_str().unwrap().chars().count() <= 160);
    }

    #[test]
    fn a_clipped_handoff_points_at_a_read_that_shows_everything_left_out() {
        use fuli_domain::{DecisionRecord, WorkStatus};
        use fuli_ipc::tools::TOOL_BOARD;
        use fuli_store::WorkItemUpdate;

        let app = app("start-resume-pointer");
        let (project_id, bot_id) = shop_with_mira(&app);
        let long = "写了很长的交接说明，".repeat(200);
        let steps: Vec<String> = (0..9).map(|n| format!("step {n}")).collect();
        let row_id = {
            let store = app.store();
            let row = store
                .create_work_item(&project_id, Some(&bot_id), "Checkout page", &long)
                .unwrap();
            store
                .add_checkpoint(&CheckpointInput {
                    work_item_id: row.id.clone(),
                    goal: "Checkout page".into(),
                    state: long.clone(),
                    next_steps: steps.clone(),
                    decisions: (0..9)
                        .map(|n| DecisionRecord {
                            decision: format!("decided {n}"),
                            reason: String::new(),
                        })
                        .collect(),
                    client_id: "claude-code".into(),
                    session_id: "old".into(),
                    ..Default::default()
                })
                .unwrap();
            // Done rows are left off the plain list; the pointer still has to reach this one.
            store
                .update_work_item(
                    &row.id,
                    &WorkItemUpdate {
                        status: Some(WorkStatus::Done),
                        next_steps: Some(steps.clone()),
                        ..Default::default()
                    },
                )
                .unwrap();
            row.id
        };
        let data = bot_call(&app, TOOL_START, json!({"work_item_id": row_id})).unwrap();
        let resume = &data["resume"];
        let note = resume["cut"].as_str().unwrap();
        let left_out: usize = note
            .split_whitespace()
            .find_map(|w| w.parse().ok())
            .expect("the note counts what was left out");
        let given = ["next_steps"]
            .iter()
            .map(|f| resume[f].as_array().unwrap().len())
            .sum::<usize>()
            + ["next_steps", "decisions"]
                .iter()
                .map(|f| resume["last_checkpoint"][f].as_array().unwrap().len())
                .sum::<usize>();
        assert!(
            note.contains("work_item_id") && note.contains("`full`"),
            "{note}"
        );

        // The read the note names shows the row whole, and every item left out.
        let whole = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "list", "work_item_id": row_id, "full": true}),
        )
        .unwrap();
        let rows = whole["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["id"], row_id.as_str());
        assert_eq!(row["state"], long.as_str());
        assert_eq!(row["next_steps"], json!(steps));
        let last = &row["last_checkpoint"];
        assert_eq!(last["state"], long.as_str());
        assert_eq!(last["next_steps"], json!(steps));
        assert_eq!(last["decisions"].as_array().unwrap().len(), 9);
        assert_eq!(last["decisions"][8]["decision"], "decided 8");
        assert_eq!(given + left_out, 27, "the count is what the read adds");
    }

    #[test]
    fn long_lists_of_bots_and_habits_in_conflict_are_capped_counted_and_given_whole() {
        use fuli_domain::{BotRole, DirKind};

        let app = app("start-capped-lists");
        let long_name = format!("Barista {}", "x".repeat(300));
        {
            let store = app.store();
            let cafe = store.create_project("Cafe", "").unwrap();
            store
                .add_project_dir(&cafe.id, DirKind::DirPath, "/work/cafe", "")
                .unwrap();
            // Twelve bots and no lead: the session could be any of them.
            for n in 0..12 {
                let name = match n {
                    0 => long_name.clone(),
                    n => format!("bot {n:02}"),
                };
                let bot = store.create_bot(&name, "", "en", None).unwrap();
                store
                    .join_project(&bot.id, &cafe.id, BotRole::Member)
                    .unwrap();
            }
            // Ten keys, each worded two ways in the same range.
            for n in 0..10 {
                for wording in ["short", "long"] {
                    store
                        .save_habit(&HabitInput {
                            key: format!("reply.{n:02}"),
                            content: format!("{wording} answers"),
                            ..Default::default()
                        })
                        .unwrap();
                }
            }
        }
        let data = call_as(
            &app,
            "mcp",
            "codex",
            Some("s1"),
            "/work/cafe",
            TOOL_START,
            json!({"task": "x"}),
        )
        .unwrap();
        let bots = data["bots_here"].as_array().unwrap();
        assert_eq!(bots.len(), 8);
        assert!(
            bots.iter().any(|b| *b == long_name.as_str()),
            "a name is never clipped"
        );
        assert_eq!(data["more_bots"], "4 more: fuli_manage bot.list");
        assert_eq!(data["habits_in_conflict"].as_array().unwrap().len(), 8);
        assert_eq!(data["more_in_conflict"], "2 more: fuli_manage habit.list");
        assert!(
            data.get("cut").is_none(),
            "short lists fit without trimming"
        );
    }

    #[test]
    fn a_handoff_that_fits_comes_whole() {
        let app = app("start-resume-whole");
        let (project_id, bot_id) = shop_with_mira(&app);
        let state = format!(
            "form built;{}",
            " payment needs the sandbox key.".repeat(20)
        );
        let steps: Vec<String> = (0..8).map(|n| format!("step {n}")).collect();
        let row_id = {
            let store = app.store();
            let row = store
                .create_work_item(&project_id, Some(&bot_id), "Checkout page", &state)
                .unwrap();
            store
                .add_checkpoint(&CheckpointInput {
                    work_item_id: row.id.clone(),
                    goal: "Checkout page".into(),
                    state: state.clone(),
                    next_steps: steps.clone(),
                    client_id: "claude-code".into(),
                    session_id: "old".into(),
                    ..Default::default()
                })
                .unwrap();
            row.id
        };
        let data = bot_call(&app, TOOL_START, json!({"work_item_id": row_id})).unwrap();
        assert!(state.chars().count() > 160);
        assert_eq!(data["resume"]["state"], state.as_str());
        assert_eq!(data["resume"]["last_checkpoint"]["state"], state.as_str());
        assert_eq!(
            data["resume"]["last_checkpoint"]["next_steps"],
            json!(steps)
        );
        assert!(data["resume"].get("cut").is_none() && data.get("cut").is_none());
    }
}
