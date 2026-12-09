//! Looking after settled memory: knowledge, habits and workflows. Listing, switching
//! off and on, correcting, and erasing for good. A bot looks at its own project and the
//! global pieces; what it changes in shared knowledge goes through the same gate as
//! fuli_save, and only the person switches something back on.

use serde_json::{Value, json};

use fuli_domain::{
    EvidenceBasis, HabitScope, HabitStatus, Knowledge, KnowledgeStatus, ProposalOp, TargetKind,
    WorkflowStatus,
};
use fuli_store::{KnowledgeFilter, KnowledgeInput, ProjectFilter, ProposalInput};

use super::super::save::{Suggestion, propose, refuse_secrets, saved_by, within_size};
use super::super::{Env, Outcome, ToolError, ToolResult, args, rows};
use super::{Action, Tier, in_reach, readable_project};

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
        about: "Correct a piece of knowledge; the old wording is kept. A bot's correction is a suggestion, as with fuli_save.",
        args: "id, title, body, reason, quote (the person's words about what the edit changes)",
        run: knowledge_edit,
    },
    Action {
        name: "knowledge.retire",
        tier: Tier::Write,
        about: "Mark knowledge as no longer true; it stops being found. From a bot it always waits for the person.",
        args: "id, reason, quote (shown to the person as the bot's claim, not checked)",
        run: knowledge_retire,
    },
    Action {
        name: "knowledge.doubt",
        tier: Tier::Write,
        about: "Say a piece of knowledge looks wrong; the person decides, nothing changes meanwhile.",
        args: "id, reason",
        run: knowledge_doubt,
    },
    Action {
        name: "knowledge.restore",
        tier: Tier::Person,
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
        tier: Tier::Person,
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
        tier: Tier::Person,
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
    let project = if env.source.is_person() {
        match (args::flag(a, "all"), args::flag(a, "global")) {
            (true, _) => ProjectFilter::Any,
            (false, true) => ProjectFilter::Global,
            (false, false) => match args::project(env, a, "project")? {
                Some(project) => ProjectFilter::ProjectOrGlobal(project.id),
                // The window with no project picked shows everything.
                None => ProjectFilter::Any,
            },
        }
    } else if args::flag(a, "global") {
        ProjectFilter::Global
    } else {
        // For a bot, "all" is all it may see: its own project and the global pieces.
        match readable_project(env, a, "project")? {
            Some(project) => ProjectFilter::ProjectOrGlobal(project.id),
            None => ProjectFilter::Global,
        }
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
    let piece = reachable_knowledge(env, a)?;
    let versions = env.store.knowledge_versions(&piece.id)?;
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

/// The piece of knowledge `id` names, when the caller may see it.
fn reachable_knowledge(env: &Env<'_>, a: &Value) -> Result<Knowledge, ToolError> {
    let id = args::required(a, "id")?;
    env.store
        .get_knowledge(id)?
        .filter(|k| in_reach(env, k.project_id.as_deref()))
        .ok_or_else(|| ToolError::not_found(format!("there is no knowledge {id} in reach here")))
}

fn knowledge_edit(env: &Env<'_>, a: &Value) -> ToolResult {
    let current = reachable_knowledge(env, a)?;
    let title = args::given(a, "title").unwrap_or(&current.title);
    let body = args::given(a, "body").unwrap_or(&current.body);
    let reason = args::text(a, "reason");
    refuse_secrets(&[("title", title), ("body", body), ("reason", reason)])?;
    if !env.source.is_person() {
        // Shared memory changes only the way a save does: as the person's policy allows,
        // or when the person says yes.
        within_size(body)?;
        return propose(
            env,
            Suggestion {
                op: ProposalOp::UpdateKnowledge,
                project_id: current.project_id.clone(),
                payload: json!({ "target_id": current.id, "title": title, "body": body }),
                reason,
                quote: args::given(a, "quote"),
                what: "knowledge",
            },
        );
    }
    let saved = env.store.save_knowledge(&KnowledgeInput {
        id: Some(current.id.clone()),
        project_id: current.project_id.clone(),
        kind: current.kind,
        status: current.status,
        title: title.to_string(),
        body: body.to_string(),
        aliases: current.aliases.clone(),
        lang: current.lang.clone(),
        valid_from: None,
        created_by: editor(env),
        change_reason: reason.to_string(),
    })?;
    Ok(Outcome::noted(
        rows::knowledge(&saved),
        "knowledge corrected",
    ))
}

fn knowledge_retire(env: &Env<'_>, a: &Value) -> ToolResult {
    let current = reachable_knowledge(env, a)?;
    let reason = args::text(a, "reason");
    if !env.source.is_person() {
        refuse_secrets(&[("reason", reason)])?;
        return propose(
            env,
            Suggestion {
                op: ProposalOp::RetireKnowledge,
                project_id: current.project_id.clone(),
                payload: json!({ "target_id": current.id }),
                reason,
                quote: args::given(a, "quote"),
                what: "knowledge",
            },
        );
    }
    let retired = env
        .store
        .retire_knowledge(&current.id, reason, &editor(env), None)?;
    Ok(Outcome::noted(
        rows::knowledge(&retired),
        "knowledge retired",
    ))
}

/// A bot's safe way to say "this looks wrong": a suggestion for the person, and the piece
/// itself stays exactly as it is until they decide.
fn knowledge_doubt(env: &Env<'_>, a: &Value) -> ToolResult {
    let current = reachable_knowledge(env, a)?;
    let reason = args::required(a, "reason")?;
    refuse_secrets(&[("reason", reason)])?;
    let proposal = env.store.add_proposal(&ProposalInput {
        op: ProposalOp::FlagConflict,
        project_id: current.project_id.clone(),
        payload: json!({
            "target_kind": TargetKind::Knowledge.as_str(),
            "target_id": current.id,
            "other_kind": null,
            "other_id": null,
            "note": reason,
        }),
        quotes: Vec::new(),
        basis: EvidenceBasis::Inferred,
        reason: reason.to_string(),
        source: saved_by(env),
        tidy_run_id: None,
    })?;
    Ok(Outcome::noted(
        json!({ "status": "waiting", "proposal_id": proposal.id }),
        "knowledge waits for the person",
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
    let scope = args::given(a, "scope")
        .map(|raw| {
            HabitScope::parse(raw)
                .ok_or_else(|| ToolError::invalid("`scope` is global, project or bot"))
        })
        .transpose()?;
    let everything = env.source.is_person()
        && (args::flag(a, "all") || scope.is_some() || args::given(a, "project").is_none());
    let habits = if everything {
        store.list_habits(scope, None, status)?
    } else {
        // What applies where the caller works: global, this project's, this bot's. A bot
        // sees no further than that, whatever it asks for.
        let project = readable_project(env, a, "project")?;
        store
            .habits_for(project.as_ref().map(|p| p.id.as_str()), env.ctx.bot_id())?
            .into_iter()
            .filter(|h| status.is_none_or(|s| h.status == s))
            .filter(|h| scope.is_none_or(|s| h.scope == s))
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
    let project = readable_project(env, a, "project")?;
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
        "workflows": found
            .iter()
            .filter(|w| in_reach(env, w.project_id.as_deref()))
            // Another bot's own workflow is private to it, as in search and read by id.
            .filter(|w| {
                env.source.is_person() || w.bot_id.is_none() || w.bot_id.as_deref() == env.ctx.bot_id()
            })
            .map(rows::workflow)
            .collect::<Vec<_>>(),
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
    use crate::hooks::{handle, test_event};
    use fuli_clients::HookEventKind;
    use fuli_domain::{ProposalOp, ProposalStatus};
    use fuli_ipc::TraceCtx;
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_SAVE};
    use serde_json::json;

    /// The person types `text` in the bot's conversation (Codex session `s1`).
    fn person_types(app: &crate::app::App, id: &str, text: &str) {
        let event = test_event(
            "codex",
            HookEventKind::PromptSubmit,
            "s1",
            "/work/shop",
            text,
        );
        handle(app, id, event, &TraceCtx::default(), "2026-12-05T08:00:00Z");
    }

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

        // A bot's correction is a suggestion: with nothing the person said, it waits and
        // the piece stays as it was.
        let body_now =
            |app: &crate::app::App| app.store().get_knowledge(&id).unwrap().unwrap().body;
        let guessed = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.edit", "args": {"id": id, "body": "Open 10 to 6.", "reason": "new hours"}}),
        )
        .unwrap();
        assert_eq!(guessed["status"], "waiting");
        assert_eq!(body_now(&app), "Open 9 to 5.");
        // With the person's own words about the change, it goes through like a save would.
        person_types(&app, "ev-1", "we are closed on sundays from now on");
        let new_body = "Open 9 to 5, closed on Sundays.";
        let stated = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.edit", "args": {"id": id, "body": new_body, "quote": "we are closed on sundays"}}),
        )
        .unwrap();
        assert_eq!(stated["status"], "applied");
        assert_eq!(body_now(&app), new_body);
        let history = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.history", "args": {"id": id}}),
        )
        .unwrap();
        assert!(history["versions"].to_string().contains("Open 9 to 5."));

        // Retiring from a bot always waits for the person.
        let retire = json!({"action": "knowledge.retire", "args": {"id": id, "reason": "closed"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, retire.clone()).unwrap()["status"],
            "waiting"
        );
        let listed = bot_call(&app, TOOL_MANAGE, json!({"action": "knowledge.list"})).unwrap();
        assert_eq!(listed["knowledge"].as_array().unwrap().len(), 1);
        window_call(&app, TOOL_MANAGE, retire).unwrap();
        assert!(
            bot_call(&app, TOOL_MANAGE, json!({"action": "knowledge.list"})).unwrap()["knowledge"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let restore = json!({"action": "knowledge.restore", "args": {"id": id}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, restore.clone()).unwrap_err().0,
            "not_allowed",
            "bringing it back is the person's say"
        );
        window_call(&app, TOOL_MANAGE, restore).unwrap();

        let forget = json!({"action": "memory.forget", "args": {"kind": "knowledge", "id": id, "reason": "wrong"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, forget.clone()).unwrap_err().0,
            "not_allowed"
        );
        let erased = window_call(&app, TOOL_MANAGE, forget).unwrap();
        assert_eq!(erased["erased"][0]["id"], id.as_str());
    }

    /// Shop hours as the person saved them from the window; returns the piece's id.
    fn shop_hours(app: &crate::app::App) -> String {
        let (project_id, _) = shop_with_mira(app);
        window_call(
            app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Hours", "body": "Open 9 to 5.", "project": project_id}),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn an_edit_is_backed_only_by_words_about_what_it_changes() {
        let app = app("memory-edit-change");
        let id = shop_hours(&app);
        // The quote shares "hours" with the unchanged title, but nothing with the change.
        person_types(&app, "ev-1", "don't change the opening hours");
        let edited = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.edit", "args": {"id": id, "body": "Open 10 to 6.", "quote": "don't change the opening hours"}}),
        )
        .unwrap();
        assert_eq!(edited["status"], "waiting");
        let store = app.store();
        assert_eq!(
            store.get_knowledge(&id).unwrap().unwrap().body,
            "Open 9 to 5."
        );
        let kept = store
            .get_proposal(edited["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert!(kept.quotes.is_empty());
        assert!(kept.reason.contains("(not checked)"), "{}", kept.reason);
    }

    #[test]
    fn words_that_refuse_back_no_edit_even_when_they_name_the_change() {
        let app = app("memory-edit-refusal");
        let id = shop_hours(&app);
        let edit = |quote: &str| {
            bot_call(
                &app,
                TOOL_MANAGE,
                json!({"action": "knowledge.edit", "args": {"id": id, "body": "Opening hours: 10 to 6.", "quote": quote}}),
            )
            .unwrap()
        };
        // "opening" is a word the edit brings in, yet the person said not to change it.
        person_types(&app, "ev-1", "don't change the opening hours");
        let refused = edit("don't change the opening hours");
        assert_eq!(refused["status"], "waiting");
        let kept = app
            .store()
            .get_proposal(refused["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert!(kept.quotes.is_empty());
        assert!(kept.reason.contains("(not checked)"), "{}", kept.reason);
        assert_eq!(
            app.store().get_knowledge(&id).unwrap().unwrap().body,
            "Open 9 to 5."
        );

        // Nor does the part after "don't": the person's whole message still refuses.
        let cut = edit("change the opening hours");
        assert_eq!(cut["status"], "waiting");
        assert_eq!(
            app.store().get_knowledge(&id).unwrap().unwrap().body,
            "Open 9 to 5."
        );

        person_types(&app, "ev-2", "the opening hours are 10 to 6 from today");
        assert_eq!(
            edit("the opening hours are 10 to 6 from today")["status"],
            "applied"
        );
    }

    #[test]
    fn a_bots_retirement_always_waits_and_its_quote_is_not_checked() {
        let app = app("memory-retire-quote");
        let id = shop_hours(&app);
        person_types(
            &app,
            "ev-1",
            "we closed the shop, those opening hours are gone",
        );
        let retired = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.retire", "args": {"id": id, "reason": "closed", "quote": "we closed the shop, those opening hours are gone"}}),
        )
        .unwrap();
        assert_eq!(retired["status"], "waiting");
        let store = app.store();
        let kept = store
            .get_proposal(retired["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(kept.basis, fuli_domain::EvidenceBasis::Inferred);
        assert!(kept.quotes.is_empty());
        assert_eq!(
            kept.reason,
            "closed
bot says you said: \"we closed the shop, those opening hours are gone\" (not checked)"
        );
        assert_eq!(
            store.get_knowledge(&id).unwrap().unwrap().status,
            fuli_domain::KnowledgeStatus::Active
        );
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
        // Switching it back on is the person's say, not a bot's.
        let enable = json!({"action": "habit.enable", "args": {"id": id}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, enable.clone()).unwrap_err().0,
            "not_allowed"
        );
        let on = window_call(&app, TOOL_MANAGE, enable).unwrap();
        assert_eq!(on["in_effect"], true);
        let global = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "habit.list", "args": {"scope": "global"}}),
        )
        .unwrap();
        assert_eq!(global["habits"][0]["key"], "names");
    }

    #[test]
    fn a_bot_looks_at_its_own_project_and_the_global_pieces_only() {
        let app = app("memory-reach");
        let (shop, _) = shop_with_mira(&app);
        let blog = app.store().create_project("Blog", "").unwrap().id;
        let save = |title: &str, project: Option<&str>| {
            let mut args = json!({"kind": "knowledge", "title": title, "body": "x"});
            match project {
                Some(p) => args["project"] = json!(p),
                None => args["scope"] = json!("global"),
            }
            window_call(&app, TOOL_SAVE, args).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        };
        save("Shop hours", Some(&shop));
        save("Plain names", None);
        let theirs = save("Blog drafts", Some(&blog));
        let titles = |found: serde_json::Value| {
            let mut titles: Vec<String> = found["knowledge"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k["title"].as_str().unwrap().to_string())
                .collect();
            titles.sort();
            titles
        };
        let everything = json!({"action": "knowledge.list", "args": {"all": true}});
        assert_eq!(
            titles(bot_call(&app, TOOL_MANAGE, everything.clone()).unwrap()),
            ["Plain names", "Shop hours"]
        );
        assert_eq!(
            titles(window_call(&app, TOOL_MANAGE, everything).unwrap()).len(),
            3
        );
        let elsewhere = json!({"action": "knowledge.list", "args": {"project": "Blog"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, elsewhere).unwrap_err().0,
            "not_allowed"
        );
        let history = json!({"action": "knowledge.history", "args": {"id": theirs}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, history.clone()).unwrap_err().0,
            "not_found"
        );
        window_call(&app, TOOL_MANAGE, history).unwrap();
        let workflows = json!({"action": "workflow.list", "args": {"project": "Blog"}});
        assert_eq!(
            bot_call(&app, TOOL_MANAGE, workflows).unwrap_err().0,
            "not_allowed"
        );
    }

    #[test]
    fn a_bot_lists_shared_workflows_and_its_own_but_not_another_bots() {
        use fuli_store::WorkflowInput;

        let app = app("memory-workflow-list");
        let (shop, mira) = shop_with_mira(&app);
        {
            let store = app.store();
            let otto = store.create_bot("Otto", "", "en", None).unwrap();
            for (bot, title) in [
                (None, "Shared"),
                (Some(mira.clone()), "Mira's own"),
                (Some(otto.id), "Otto's own"),
            ] {
                store
                    .save_workflow(&WorkflowInput {
                        bot_id: bot,
                        project_id: Some(shop.clone()),
                        title: title.into(),
                        steps: vec!["do it".into()],
                        status: fuli_domain::WorkflowStatus::Active,
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        let list = json!({"action": "workflow.list"});
        let titles = |found: serde_json::Value| -> Vec<String> {
            let mut titles: Vec<String> = found["workflows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w["title"].as_str().unwrap().to_string())
                .collect();
            titles.sort();
            titles
        };
        assert_eq!(
            titles(bot_call(&app, TOOL_MANAGE, list).unwrap()),
            ["Mira's own", "Shared"]
        );
        let everything = json!({"action": "workflow.list", "args": {"project": "Shop"}});
        assert_eq!(
            titles(window_call(&app, TOOL_MANAGE, everything).unwrap()).len(),
            3
        );
    }

    #[test]
    fn a_bots_doubt_waits_for_the_person_and_changes_nothing() {
        let app = app("memory-doubt");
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
        let doubted = bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "knowledge.doubt", "args": {"id": id, "reason": "the sign on the door says 10 to 6"}}),
        )
        .unwrap();
        assert_eq!(doubted["status"], "waiting");
        let store = app.store();
        let waiting = store
            .get_proposal(doubted["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(waiting.op, ProposalOp::FlagConflict);
        assert_eq!(waiting.status, ProposalStatus::Pending);
        assert_eq!(waiting.payload["target_id"], id.as_str());
        let piece = store.get_knowledge(&id).unwrap().unwrap();
        assert_eq!(piece.body, "Open 9 to 5.");
        assert!(!piece.needs_review);
    }
}
