//! `fuli_board`: the progress board. One row per piece of work, kept current by the bot
//! doing it, read by the person and by whoever picks the work up next.

use serde_json::{Value, json};

use fuli_domain::{BoardQuery, DecisionRecord, WorkItem, WorkStatus, normalize_name_key};
use fuli_store::{CheckpointInput, WorkItemUpdate};

use super::{Env, Outcome, ToolError, ToolResult, args, rows};

const LIST_LIMIT: usize = 30;

pub fn run(env: &Env<'_>) -> ToolResult {
    match args::required(env.args, "action")? {
        "list" => list(env),
        "open" => open(env),
        "update" => update(env),
        "checkpoint" => checkpoint(env, false),
        "done" => checkpoint(env, true),
        other => Err(ToolError::invalid(format!(
            "`action` is list, open, update, checkpoint or done, not {other}"
        ))),
    }
}

fn list(env: &Env<'_>) -> ToolResult {
    let full = args::flag(env.args, "full");
    // One row by id, wherever it is and done or not: the one fuli_start picked up.
    if args::given(env.args, "work_item_id").is_some() {
        let row = target_row(env)?;
        return Ok(listed(vec![shape(env, &row, full)?]));
    }
    let everywhere = args::flag(env.args, "all_projects");
    let project_id = match everywhere {
        true => None,
        false => args::project(env, env.args, "project")?.map(|p| p.id),
    };
    if project_id.is_none() && !everywhere && !env.source.is_person() {
        return Err(ToolError::invalid(
            "this folder is in no FULI project; pass `all_projects` to see every project's board",
        ));
    }
    let rows_found = env.store.board(&BoardQuery {
        project_id,
        bot_id: None,
        include_done: args::flag(env.args, "include_done"),
        limit: Some(args::number(env.args, "limit").unwrap_or(LIST_LIMIT)),
    })?;
    let shaped = rows_found
        .iter()
        .map(|row| shape(env, row, full))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(listed(shaped))
}

/// The window shows whole rows. A bot's list stays short: it gets a row in full when it
/// resumes it through fuli_start, or here with `full`.
fn shape(env: &Env<'_>, row: &WorkItem, full: bool) -> Result<Value, ToolError> {
    Ok(match full {
        true => rows::work_in_full(row, env.store.latest_checkpoint(&row.id)?.as_ref()),
        false => rows::work(row),
    })
}

fn listed(rows: Vec<Value>) -> Outcome {
    let count = rows.len();
    let mut outcome = Outcome::noted(json!({ "rows": rows }), format!("{count} rows"));
    outcome.worth_logging = false;
    outcome
}

fn open(env: &Env<'_>) -> ToolResult {
    let store = env.store;
    let project = args::need_project(env, env.args, "project")?;
    let title = args::required(env.args, "title")?;
    // Opening the same work twice gives the row that is already there.
    let key = normalize_name_key(title);
    let existing = store
        .board(&BoardQuery {
            project_id: Some(project.id.clone()),
            bot_id: None,
            include_done: false,
            limit: Some(200),
        })?
        .into_iter()
        .find(|row| normalize_name_key(&row.title) == key);
    let (row, was_open) = match existing {
        Some(row) => (row, true),
        None => (
            store.create_work_item(
                &project.id,
                env.ctx.bot_id(),
                title,
                args::text(env.args, "state"),
            )?,
            false,
        ),
    };
    remember_in_session(env, &row.id)?;
    Ok(Outcome::noted(
        json!({ "row": rows::work(&row), "already_open": was_open }),
        match was_open {
            true => "row was already open",
            false => "row opened",
        },
    ))
}

fn update(env: &Env<'_>) -> ToolResult {
    let row = target_row(env)?;
    let needs_decision = env
        .args
        .get("needs_decision")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let status =
        match args::given(env.args, "status") {
            Some(raw) => Some(WorkStatus::parse(raw).ok_or_else(|| {
                ToolError::invalid("`status` is doing, waiting_you, paused or done")
            })?),
            // Saying what the person must decide is saying the work waits for them.
            None if needs_decision.as_deref().is_some_and(|d| !d.is_empty()) => {
                Some(WorkStatus::WaitingYou)
            }
            None => None,
        };
    let updated = env.store.update_work_item(
        &row.id,
        &WorkItemUpdate {
            title: args::given(env.args, "title").map(str::to_string),
            status,
            state: args::given(env.args, "state").map(str::to_string),
            next_steps: env
                .args
                .get("next_steps")
                .map(|_| args::list(env.args, "next_steps")),
            needs_decision,
            ..Default::default()
        },
    )?;
    Ok(Outcome::noted(
        json!({ "row": rows::work(&updated) }),
        format!("row is {}", updated.status),
    ))
}

/// Writes down where the work stands, so another session or another client can go on.
fn checkpoint(env: &Env<'_>, finished: bool) -> ToolResult {
    let store = env.store;
    let row = target_row(env)?;
    let summary = match args::given(env.args, "summary").or(args::given(env.args, "state")) {
        Some(summary) => summary.to_string(),
        None if finished => row.state.clone(),
        None => return Err(ToolError::invalid("a checkpoint needs its `summary`")),
    };
    let next_steps = args::list(env.args, "next_steps");
    let decisions: Vec<DecisionRecord> = args::list(env.args, "decisions")
        .into_iter()
        .map(|decision| DecisionRecord {
            decision,
            reason: String::new(),
        })
        .collect();
    let saved = store.in_transaction(|s| {
        let point = s.add_checkpoint(&CheckpointInput {
            work_item_id: row.id.clone(),
            goal: row.title.clone(),
            state: summary.clone(),
            decisions: decisions.clone(),
            next_steps: next_steps.clone(),
            client_id: env.ctx.client.clone(),
            session_id: env.ctx.session_id().to_string(),
            bot_id: env.ctx.bot_id().map(str::to_string),
        })?;
        let row = s.update_work_item(
            &row.id,
            &WorkItemUpdate {
                status: finished.then_some(WorkStatus::Done),
                state: Some(summary.clone()),
                next_steps: Some(next_steps.clone()),
                ..Default::default()
            },
        )?;
        Ok((point, row))
    })?;
    if finished && let Some(session_id) = env.ctx.session_id.as_deref() {
        // The session is free for the next piece of work.
        if store.get_session(&env.ctx.client, session_id)?.is_some() {
            store.set_session_work_item(&env.ctx.client, session_id, None)?;
        }
    }
    Ok(Outcome::noted(
        json!({ "row": rows::work(&saved.1), "checkpoint": saved.0.seq }),
        match finished {
            true => "work done",
            false => "checkpoint saved",
        },
    ))
}

/// The row a call is about: the one it names, else the one this session opened.
fn target_row(env: &Env<'_>) -> Result<WorkItem, ToolError> {
    let named = args::given(env.args, "work_item_id").map(str::to_string);
    let id = named
        .or_else(|| {
            env.ctx
                .session
                .as_ref()
                .and_then(|s| s.work_item_id.clone())
        })
        .ok_or_else(|| {
            ToolError::invalid("say which row with `work_item_id` (fuli_board list shows them)")
        })?;
    env.store
        .get_work_item(&id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no board row {id}")))
}

fn remember_in_session(env: &Env<'_>, work_item_id: &str) -> Result<(), ToolError> {
    let Some(session_id) = env.ctx.session_id.as_deref() else {
        return Ok(());
    };
    env.store.touch_session(
        &env.ctx.client,
        session_id,
        &env.ctx.cwd,
        "",
        env.ctx.project_id(),
        env.ctx.bot_id(),
    )?;
    env.store
        .set_session_work_item(&env.ctx.client, session_id, Some(work_item_id))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use fuli_ipc::tools::TOOL_BOARD;
    use serde_json::json;

    #[test]
    fn a_piece_of_work_goes_from_open_to_done_on_the_board() {
        let app = app("board");
        shop_with_mira(&app);

        let opened = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "open", "title": "Checkout page"}),
        )
        .unwrap();
        assert_eq!(opened["already_open"], false);
        let again = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "open", "title": "  checkout   PAGE"}),
        )
        .unwrap();
        assert_eq!(again["already_open"], true);
        assert_eq!(again["row"]["id"], opened["row"]["id"]);

        // No id needed: the session remembers its row.
        let waiting = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "update", "needs_decision": "Stripe or PayPal?", "state": "form built"}),
        )
        .unwrap();
        assert_eq!(waiting["row"]["status"], "waiting_you");
        assert_eq!(waiting["row"]["needs_decision"], "Stripe or PayPal?");

        let resumed = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "update", "status": "doing"}),
        )
        .unwrap();
        assert_eq!(resumed["row"]["needs_decision"], "");

        let point = bot_call(
            &app,
            TOOL_BOARD,
            json!({
                "action": "checkpoint",
                "summary": "payment wired",
                "next_steps": "- test refunds\n- ship",
                "decisions": "- Stripe, not PayPal",
            }),
        )
        .unwrap();
        assert_eq!(point["checkpoint"], 1);
        let row_id = point["row"]["id"].as_str().unwrap().to_string();
        let kept = app.store().latest_checkpoint(&row_id).unwrap().unwrap();
        assert_eq!(
            kept.decisions[0].decision, "Stripe, not PayPal",
            "what was decided is kept"
        );
        let (code, _) = bot_call(&app, TOOL_BOARD, json!({"action": "checkpoint"})).unwrap_err();
        assert_eq!(code, "invalid");

        let whole = bot_call(&app, TOOL_BOARD, json!({"action": "list", "full": true})).unwrap();
        assert_eq!(whole["rows"][0]["next_steps"][0], "test refunds");
        let last = &whole["rows"][0]["last_checkpoint"];
        assert_eq!(last["state"], "payment wired");
        assert_eq!(last["decisions"][0]["decision"], "Stripe, not PayPal");
        let listed = bot_call(&app, TOOL_BOARD, json!({"action": "list"})).unwrap();
        assert!(listed["rows"][0].get("next_steps").is_none());
        assert_eq!(listed["rows"].as_array().unwrap().len(), 1);

        let done = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "done", "summary": "shipped"}),
        )
        .unwrap();
        assert_eq!(done["row"]["status"], "done");
        assert_eq!(done["checkpoint"], 2);
        let after = bot_call(&app, TOOL_BOARD, json!({"action": "list"})).unwrap();
        assert!(after["rows"].as_array().unwrap().is_empty());
        // Read by id, a finished row is still there, as a short row unless asked whole.
        let one = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "list", "work_item_id": row_id}),
        )
        .unwrap();
        assert_eq!(one["rows"][0]["status"], "done");
        assert!(one["rows"][0].get("last_checkpoint").is_none());
        let (code, _) = bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "list", "work_item_id": "nope"}),
        )
        .unwrap_err();
        assert_eq!(code, "not_found");
        let (code, _) =
            bot_call(&app, TOOL_BOARD, json!({"action": "update", "state": "x"})).unwrap_err();
        assert_eq!(code, "invalid", "the session let go of the finished row");
    }

    #[test]
    fn a_folder_in_no_project_cannot_open_a_row() {
        let app = app("board-none");
        let (code, message) = call_as(
            &app,
            "mcp",
            "codex",
            Some("s1"),
            "/elsewhere",
            TOOL_BOARD,
            json!({"action": "open", "title": "X"}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid");
        assert!(message.contains("no FULI project"));
    }
}
