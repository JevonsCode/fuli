//! Looking after settled memory: knowledge, habits and workflows. Listing, switching
//! off and on, correcting, and erasing for good.

use serde_json::{Value, json};

use fuli_domain::{HabitScope, HabitStatus, KnowledgeStatus, TargetKind, WorkflowStatus};
use fuli_store::{KnowledgeFilter, KnowledgeInput, ProjectFilter};

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows};
use super::{Action, Tier};

pub const ACTIONS: &[Action] = &[
    Action {
        name: "knowledge.list",
        tier: Tier::Read,
        about: "Knowledge of a project (with the global pieces), or all of it.",
        args: "project, global (bool: only global), all (bool), status (active, pending, retired), limit",
        run: knowledge_list,
    },
    Action {
        name: "knowledge.history",
        tier: Tier::Read,
        about: "Earlier versions of one piece of knowledge.",
        args: "id",
        run: knowledge_history,
    },
    Action {
        name: "knowledge.edit",
        tier: Tier::Write,
        about: "Correct a piece of knowledge; the old wording is kept as history.",
        args: "id, title, body, reason",
        run: knowledge_edit,
    },
    Action {
        name: "knowledge.retire",
        tier: Tier::Write,
        about: "Mark knowledge as no longer true; it stops being found.",
        args: "id, reason",
        run: knowledge_retire,
    },
    Action {
        name: "knowledge.restore",
        tier: Tier::Write,
        about: "Bring retired knowledge back.",
        args: "id",
        run: knowledge_restore,
    },
    Action {
        name: "habit.list",
        tier: Tier::Read,
        about: "Habits and rules: what applies here, or all of them.",
        args: "all (bool), scope (global, project, bot), project, status (active, pending, disabled)",
        run: habit_list,
    },
    Action {
        name: "habit.disable",
        tier: Tier::Write,
        about: "Switch a habit off.",
        args: "id",
        run: habit_disable,
    },
    Action {
        name: "habit.enable",
        tier: Tier::Write,
        about: "Switch a habit back on.",
        args: "id",
        run: habit_enable,
    },
    Action {
        name: "workflow.list",
        tier: Tier::Read,
        about: "Workflows of a project.",
        args: "project, status (active, proposed, retired)",
        run: workflow_list,
    },
    Action {
        name: "workflow.retire",
        tier: Tier::Write,
        about: "Stop offering a workflow.",
        args: "id",
        run: workflow_retire,
    },
    Action {
        name: "workflow.activate",
        tier: Tier::Write,
        about: "Offer a workflow (again).",
        args: "id",
        run: workflow_activate,
    },
    Action {
        name: "memory.forget",
        tier: Tier::Admin,
        about: "Erase a piece of memory for good, with what was built only on it.",
        args: "kind (knowledge, habit, workflow), id, reason",
        run: forget,
    },
];

fn knowledge_list(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = match (args::flag(a, "all"), args::flag(a, "global")) {
        (true, _) => ProjectFilter::Any,
        (false, true) => ProjectFilter::Global,
        (false, false) => match args::project(env, a, "project")? {
            Some(project) => ProjectFilter::ProjectOrGlobal(project.id),
            // The window with no project picked shows everything.
            None if env.source.is_person() => ProjectFilter::Any,
            None => ProjectFilter::Global,
        },
    };
    let status = match args::given(a, "status") {
        None => Some(KnowledgeStatus::Active),
        Some("all") => None,
        Some(raw) => Some(
            KnowledgeStatus::parse(raw)
                .ok_or_else(|| ToolError::invalid("`status` is active, pending, retired or all"))?,
        ),
    };
    let found = env.store.list_knowledge(&KnowledgeFilter {
        project,
        status,
        limit: Some(args::number(a, "limit").unwrap_or(50)),
    })?;
    Ok(Outcome::of(json!({
        "knowledge": found.iter().map(rows::knowledge).collect::<Vec<_>>(),
        "more": "fuli_recall with `id` reads one in full",
    })))
}

fn knowledge_history(env: &Env<'_>, a: &Value) -> ToolResult {
    let versions = env.store.knowledge_versions(args::required(a, "id")?)?;
    Ok(Outcome::of(json!({
        "versions": versions
            .iter()
            .map(|v| json!({
                "revision": v.revision,
                "title": v.title,
                "body": v.body,
                "status": v.status,
                "why": v.change_reason,
                "by": v.changed_by,
                "at": v.created_at,
            }))
            .collect::<Vec<_>>(),
    })))
}

fn knowledge_edit(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let current = env
        .store
        .get_knowledge(id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no knowledge {id}")))?;
    let saved = env.store.save_knowledge(&KnowledgeInput {
        id: Some(current.id.clone()),
        project_id: current.project_id.clone(),
        kind: current.kind,
        status: current.status,
        title: args::given(a, "title")
            .unwrap_or(&current.title)
            .to_string(),
        body: args::given(a, "body").unwrap_or(&current.body).to_string(),
        aliases: current.aliases.clone(),
        lang: current.lang.clone(),
        valid_from: None,
        created_by: editor(env),
        change_reason: args::text(a, "reason").to_string(),
    })?;
    Ok(Outcome::noted(
        rows::knowledge(&saved),
        "knowledge corrected",
    ))
}

fn knowledge_retire(env: &Env<'_>, a: &Value) -> ToolResult {
    let retired = env.store.retire_knowledge(
        args::required(a, "id")?,
        args::text(a, "reason"),
        &editor(env),
        None,
    )?;
    Ok(Outcome::noted(
        rows::knowledge(&retired),
        "knowledge retired",
    ))
}

fn knowledge_restore(env: &Env<'_>, a: &Value) -> ToolResult {
    let restored = env.store.restore_knowledge(args::required(a, "id")?)?;
    Ok(Outcome::noted(
        rows::knowledge(&restored),
        "knowledge restored",
    ))
}

fn habit_list(env: &Env<'_>, a: &Value) -> ToolResult {
    let store = env.store;
    let status = args::given(a, "status")
        .map(|raw| {
            HabitStatus::parse(raw)
                .ok_or_else(|| ToolError::invalid("`status` is active, pending or disabled"))
        })
        .transpose()?;
    let wants_everything = args::flag(a, "all") || args::given(a, "scope").is_some();
    let habits =
        if wants_everything || (env.source.is_person() && args::given(a, "project").is_none()) {
            let scope = args::given(a, "scope")
                .map(|raw| {
                    HabitScope::parse(raw)
                        .ok_or_else(|| ToolError::invalid("`scope` is global, project or bot"))
                })
                .transpose()?;
            store.list_habits(scope, None, status)?
        } else {
            // What applies where the caller works: global, this project's, this bot's.
            let project = args::project(env, a, "project")?;
            store
                .habits_for(project.as_ref().map(|p| p.id.as_str()), env.ctx.bot_id())?
                .into_iter()
                .filter(|h| status.is_none_or(|s| h.status == s))
                .collect()
        };
    Ok(Outcome::of(json!({
        "habits": habits.iter().map(rows::habit).collect::<Vec<_>>(),
    })))
}

fn habit_disable(env: &Env<'_>, a: &Value) -> ToolResult {
    let habit = env
        .store
        .set_habit_status(args::required(a, "id")?, HabitStatus::Disabled)?;
    Ok(Outcome::noted(rows::habit(&habit), "habit switched off"))
}

fn habit_enable(env: &Env<'_>, a: &Value) -> ToolResult {
    let habit = env
        .store
        .set_habit_status(args::required(a, "id")?, HabitStatus::Active)?;
    Ok(Outcome::noted(rows::habit(&habit), "habit switched on"))
}

fn workflow_list(env: &Env<'_>, a: &Value) -> ToolResult {
    let project = args::project(env, a, "project")?;
    let status =
        match args::given(a, "status") {
            None => Some(WorkflowStatus::Active),
            Some("all") => None,
            Some(raw) => Some(WorkflowStatus::parse(raw).ok_or_else(|| {
                ToolError::invalid("`status` is active, proposed, retired or all")
            })?),
        };
    let found = env
        .store
        .list_workflows(None, project.as_ref().map(|p| p.id.as_str()), status)?;
    Ok(Outcome::of(json!({
        "workflows": found.iter().map(rows::workflow).collect::<Vec<_>>(),
    })))
}

fn workflow_retire(env: &Env<'_>, a: &Value) -> ToolResult {
    let workflow = env
        .store
        .set_workflow_status(args::required(a, "id")?, WorkflowStatus::Retired)?;
    Ok(Outcome::noted(
        rows::workflow(&workflow),
        "workflow retired",
    ))
}

fn workflow_activate(env: &Env<'_>, a: &Value) -> ToolResult {
    let workflow = env
        .store
        .set_workflow_status(args::required(a, "id")?, WorkflowStatus::Active)?;
    Ok(Outcome::noted(
        rows::workflow(&workflow),
        "workflow offered",
    ))
}

fn forget(env: &Env<'_>, a: &Value) -> ToolResult {
    let kind = match args::required(a, "kind")? {
        "knowledge" => TargetKind::Knowledge,
        "habit" => TargetKind::Habit,
        "workflow" => TargetKind::Workflow,
        other => {
            return Err(ToolError::invalid(format!(
                "`kind` is knowledge, habit or workflow, not {other}"
            )));
        }
    };
    let id = args::required(a, "id")?;
    let report = env
        .store
        .forget(kind, id, args::text(a, "reason"), &editor(env))?;
    let pairs = |items: &[(TargetKind, String)]| {
        items
            .iter()
            .map(|(kind, id)| json!({ "kind": kind, "id": id }))
            .collect::<Vec<_>>()
    };
    Ok(Outcome::noted(
        json!({
            "erased": pairs(&report.removed),
            // Still rests on something else that is alive, so it was kept and marked.
            "marked_for_review": pairs(&report.flagged),
        }),
        format!(
            "{} erased, {} marked",
            report.removed.len(),
            report.flagged.len()
        ),
    ))
}

fn editor(env: &Env<'_>) -> String {
    match (&env.ctx.bot, env.source.is_person()) {
        (_, true) => "human".to_string(),
        (Some(bot), false) => format!("bot:{}", bot.id),
        (None, false) => format!("client:{}", env.ctx.client),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_SAVE};
    use serde_json::json;

    #[test]
    fn knowledge_is_listed_corrected_retired_and_only_the_person_erases_it() {
        let app = app("memory");
        let (project_id, _) = shop_with_mira(&app);
        let id = window_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Hours", "body": "Open 9 to 5.", "project": project_id}),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "knowledge.list"})).unwrap();
        assert_eq!(listed["knowledge"][0]["title"], "Hours");

        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.edit", "args": {"id": id, "body": "Open 10 to 6.", "reason": "new hours"}}),
        )
        .unwrap();
        let history = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.history", "args": {"id": id}}),
        )
        .unwrap();
        assert!(history["versions"].to_string().contains("Open 9 to 5."));

        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.retire", "args": {"id": id, "reason": "closed"}}),
        )
        .unwrap();
        assert!(
            bot_call(&app, TOOL_MANAGE, json!({"action": "knowledge.list"})).unwrap()["knowledge"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.restore", "args": {"id": id}}),
        )
        .unwrap();

        let forget = json!({"action": "memory.forget", "args": {"kind": "knowledge", "id": id, "reason": "wrong"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, forget.clone()).unwrap_err().0,
            "not_allowed"
        );
        let erased = window_call(&app, TOOL_MANAGE, forget).unwrap();
        assert_eq!(erased["erased"][0]["id"], id.as_str());
    }

    #[test]
    fn habits_are_listed_where_they_apply_and_switched_off_and_on() {
        let app = app("memory-habits");
        let (project_id, _) = shop_with_mira(&app);
        let id = window_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "reply.style", "body": "Short answers.", "project": project_id}),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        window_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "names", "body": "Plain names.", "scope": "global"}),
        )
        .unwrap();

        let here = bot_call(&app, TOOL_MANAGE, json!({"action": "habit.list"})).unwrap();
        assert_eq!(here["habits"].as_array().unwrap().len(), 2);
        let off = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "habit.disable", "args": {"id": id}}),
        )
        .unwrap();
        assert_eq!(off["in_effect"], false);
        let active = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "habit.list", "args": {"status": "active"}}),
        )
        .unwrap();
        assert_eq!(active["habits"].as_array().unwrap().len(), 1);
        let on = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "habit.enable", "args": {"id": id}}),
        )
        .unwrap();
        assert_eq!(on["in_effect"], true);
        let global = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "habit.list", "args": {"scope": "global"}}),
        )
        .unwrap();
        assert_eq!(global["habits"][0]["key"], "names");
    }
}
