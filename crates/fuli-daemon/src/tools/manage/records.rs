//! Looking back: the call log with its chains, tidying's status and history, and the
//! numbers the window's first page shows.

use serde_json::{Value, json};

use fuli_domain::{BoardQuery, CallQuery, CallSource, WorkStatus};
use fuli_llm::SourceChoice;

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows};
use super::{Action, Tier};
use crate::model_source;
use crate::scheduler::TidyRequest;
use crate::settings;

pub const ACTIONS: &[Action] = &[
    Action {
        name: "overview",
        tier: Tier::Read,
        about: "The numbers at a glance: what waits for the person, what is in progress. `changes` rises whenever anything is written.",
        args: "(none)",
        run: overview,
    },
    Action {
        name: "call.list",
        tier: Tier::Read,
        about: "The log of every use of FULI, newest first.",
        args: "project, bot, client, source (hook, mcp, tidy, wake, ui, cli), tool (fuli_manage covers all its actions), session, before (time), before_id (the last call shown, for the next page), limit",
        run: call_list,
    },
    Action {
        name: "call.chain",
        tier: Tier::Read,
        about: "Every call of one chain, in order.",
        args: "trace_id",
        run: call_chain,
    },
    Action {
        name: "call.body",
        tier: Tier::Read,
        about: "What one call was given and what it answered.",
        args: "id",
        run: call_body,
    },
    Action {
        name: "tidy.status",
        tier: Tier::Read,
        about: "Whether tidying can run, with which model, and what waits.",
        args: "(none)",
        run: tidy_status,
    },
    Action {
        name: "tidy.runs",
        tier: Tier::Read,
        about: "Past tidying runs.",
        args: "limit",
        run: tidy_runs,
    },
    Action {
        name: "tidy.run",
        tier: Tier::Write,
        about: "Tidy the waiting turns now instead of waiting for an idle moment. From a bot this is only an early look: tidying still has to be switched on, under the daily limit and patient.",
        args: "(none)",
        run: tidy_run,
    },
];

fn overview(env: &Env<'_>, _a: &Value) -> ToolResult {
    let store = env.store;
    let open = store.board(&BoardQuery {
        include_done: false,
        limit: Some(500),
        ..Default::default()
    })?;
    let waiting_turns: usize = store.waiting_batches()?.iter().map(|b| b.turns).sum();
    Ok(Outcome::of(json!({
        "projects": store.list_projects(false)?.len(),
        "bots": store.list_bots(false)?.len(),
        "work_in_progress": open.iter().filter(|w| w.status == WorkStatus::Doing).count(),
        "work_waiting_for_you": open.iter().filter(|w| w.status == WorkStatus::WaitingYou).count(),
        "suggestions_waiting": store.pending_proposal_count()?,
        "turns_not_tidied": waiting_turns,
        "changes": store.changes()?,
    })))
}

fn call_list(env: &Env<'_>, a: &Value) -> ToolResult {
    let source = args::given(a, "source")
        .map(|raw| {
            CallSource::parse(raw)
                .ok_or_else(|| ToolError::invalid("`source` is hook, mcp, tidy, wake, ui or cli"))
        })
        .transpose()?;
    let calls = env.store.calls(&CallQuery {
        project_id: named_project(env, a)?,
        bot_id: args::given(a, "bot")
            .map(|_| args::need_bot(env, a, "bot"))
            .transpose()?
            .map(|b| b.id),
        client_id: args::given(a, "client").map(fuli_domain::normalize_client_id),
        session_id: args::given(a, "session").map(str::to_string),
        trace_id: args::given(a, "trace_id").map(str::to_string),
        source,
        tool: args::given(a, "tool").map(str::to_string),
        before: args::given(a, "before").map(str::to_string),
        before_id: args::given(a, "before_id").map(str::to_string),
        limit: Some(args::number(a, "limit").unwrap_or(50)),
    })?;
    Ok(Outcome::of(json!({
        "calls": calls.iter().map(rows::call).collect::<Vec<_>>(),
    })))
}

fn call_chain(env: &Env<'_>, a: &Value) -> ToolResult {
    let chain = env.store.call_chain(args::required(a, "trace_id")?)?;
    Ok(Outcome::of(json!({
        "calls": chain.iter().map(rows::call).collect::<Vec<_>>(),
    })))
}

fn call_body(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let call = env
        .store
        .get_call(id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no call {id}")))?;
    let mut data = rows::call(&call);
    data["body"] = json!(env.store.call_body(id)?);
    Ok(Outcome::of(data))
}

fn tidy_status(env: &Env<'_>, _a: &Value) -> ToolResult {
    let store = env.store;
    let choice = model_source::choose(store, &model_source::installed_clients())?;
    let source = match &choice {
        SourceChoice::ApiKey => json!({
            "kind": "api_key",
            "name": settings::text(store, settings::MODEL_NAME)?,
        }),
        SourceChoice::Client(id) => json!({ "kind": "client", "name": id }),
        SourceChoice::None { reason } => json!({
            "kind": "none",
            "why": model_source::why_none(*reason),
        }),
    };
    let waiting: Vec<Value> = store
        .waiting_batches()?
        .iter()
        .map(|batch| {
            let project = batch
                .project_id
                .as_deref()
                .and_then(|id| store.get_project(id).ok().flatten())
                .map(|p| p.name);
            json!({
                "project": project,
                "turns": batch.turns,
                "oldest": batch.oldest_started_at,
                "last_activity": batch.last_activity_at,
            })
        })
        .collect();
    Ok(Outcome::of(json!({
        "enabled": settings::flag(store, settings::TIDY_ENABLED, true)?,
        "policy": settings::tidy_settings(store)?.policy,
        "source": source,
        "waiting": waiting,
        "suggestions_waiting": store.pending_proposal_count()?,
        "paused_until": Some(settings::text(store, settings::TIDY_BACKOFF_UNTIL)?).filter(|t| !t.is_empty()),
        "last_run": store.last_tidy_run()?.as_ref().map(rows::tidy_run),
    })))
}

fn tidy_runs(env: &Env<'_>, a: &Value) -> ToolResult {
    let runs = env
        .store
        .tidy_runs(args::number(a, "limit").unwrap_or(20))?;
    Ok(Outcome::of(json!({
        "runs": runs.iter().map(rows::tidy_run).collect::<Vec<_>>(),
    })))
}

fn tidy_run(env: &Env<'_>, _a: &Value) -> ToolResult {
    // A person asking again after a failure means "try now". A bot asking does not lift
    // the wait, nor the person's own limits (switched off, the daily cap, waiting for a
    // quiet moment): it would only spend the person's quota.
    let by_person = env.source.is_person();
    let paused_until = Some(settings::text(env.store, settings::TIDY_BACKOFF_UNTIL)?)
        .filter(|t| !t.is_empty() && !by_person);
    let switched_off = !by_person && !settings::flag(env.store, settings::TIDY_ENABLED, true)?;
    if by_person {
        env.store.delete_setting(settings::TIDY_BACKOFF_UNTIL)?;
    }
    let started = env.app.request_tidy(TidyRequest::RunNow { by_person });
    let note = match (started, &paused_until) {
        (false, _) => "The background service is not tidying in this mode.".to_string(),
        (true, _) if switched_off => {
            "The person switched tidying off; only they can run it now.".to_string()
        }
        (true, Some(until)) => {
            format!("Tidying is paused after errors until {until}; only the person can lift that.")
        }
        (true, None) if by_person => {
            "Tidying started in the background; tidy.status shows the result.".to_string()
        }
        (true, None) => "Tidying will look now, within the person's limits (a daily cap,             enough waiting turns, a quiet moment); tidy.status shows the result."
            .to_string(),
    };
    Ok(Outcome::noted(
        json!({ "started": started, "note": note }),
        "tidy asked for",
    ))
}

/// The project a list is narrowed to, only when one was named.
fn named_project(env: &Env<'_>, a: &Value) -> Result<Option<String>, ToolError> {
    Ok(args::given(a, "project")
        .map(|_| args::need_project(env, a, "project"))
        .transpose()?
        .map(|p| p.id))
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use crate::scheduler::TidyRequest;
    use fuli_ipc::tools::{TOOL_BOARD, TOOL_MANAGE, TOOL_SAVE};
    use serde_json::json;

    #[test]
    fn the_log_shows_what_was_done_and_the_overview_counts_it() {
        let app = app("records");
        shop_with_mira(&app);
        bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "open", "title": "Checkout page"}),
        )
        .unwrap();
        bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "update", "needs_decision": "Stripe or PayPal?"}),
        )
        .unwrap();
        bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Hours", "body": "Open 9 to 5."}),
        )
        .unwrap();

        let overview = window_call(&app, TOOL_MANAGE, json!({"action": "overview"})).unwrap();
        assert_eq!(overview["projects"], 1);
        assert_eq!(overview["work_waiting_for_you"], 1);
        assert_eq!(overview["suggestions_waiting"], 1);

        let log = window_call(&app, TOOL_MANAGE, json!({"action": "call.list"})).unwrap();
        let calls = log["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 3, "the window's own looking is not logged");
        assert_eq!(calls[0]["tool"], "fuli_save");
        let saves = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "call.list", "args": {"tool": "fuli_save", "project": "Shop"}}),
        )
        .unwrap();
        assert_eq!(saves["calls"].as_array().unwrap().len(), 1);
        let body = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "call.body", "args": {"id": calls[0]["id"]}}),
        )
        .unwrap();
        assert!(body["body"].as_str().unwrap().contains("Open 9 to 5."));
        let chain = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "call.chain", "args": {"trace_id": calls[0]["trace_id"]}}),
        )
        .unwrap();
        assert_eq!(chain["calls"].as_array().unwrap().len(), 1);

        // Looking writes nothing, so the window can ask as often as it likes.
        let again = window_call(&app, TOOL_MANAGE, json!({"action": "overview"})).unwrap();
        assert_eq!(overview["changes"], again["changes"]);
        bot_call(
            &app,
            TOOL_BOARD,
            json!({"action": "update", "state": "Card form done"}),
        )
        .unwrap();
        let after = window_call(&app, TOOL_MANAGE, json!({"action": "overview"})).unwrap();
        assert!(
            after["changes"].as_u64() > overview["changes"].as_u64(),
            "a bot's progress is a change the window can see"
        );
    }

    #[test]
    fn tidying_reports_what_waits_and_says_when_it_cannot_run() {
        let app = app("records-tidy");
        shop_with_mira(&app);
        {
            let store = app.store();
            // No model address and no client allowed: nothing can tidy.
            store
                .set_setting(crate::settings::TIDY_ALLOW_CLIENTS, "false")
                .unwrap();
        }
        let status = window_call(&app, TOOL_MANAGE, json!({"action": "tidy.status"})).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["policy"], "auto_routine");
        assert_eq!(status["source"]["kind"], "none");
        assert!(status["waiting"].as_array().unwrap().is_empty());
        let asked = window_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert_eq!(asked["started"], false, "no background thread in a test");

        // Only the person lifts a wait after errors; a bot's "tidy now" leaves it.
        let paused =
            || crate::settings::text(&app.store(), crate::settings::TIDY_BACKOFF_UNTIL).unwrap();
        app.store()
            .set_setting(crate::settings::TIDY_BACKOFF_UNTIL, "2999-01-01T00:00:00Z")
            .unwrap();
        bot_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert_eq!(paused(), "2999-01-01T00:00:00Z");
        window_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert!(paused().is_empty());

        // A bot's "tidy now" reaches the thread as an early look; the person's as theirs.
        let (sender, requests) = std::sync::mpsc::channel();
        app.set_tidy_requests(sender);
        let from_bot = bot_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert_eq!(from_bot["started"], true);
        assert!(
            from_bot["note"].as_str().unwrap().contains("limits"),
            "{from_bot}"
        );
        assert_eq!(
            requests.try_recv().unwrap(),
            TidyRequest::RunNow { by_person: false }
        );
        window_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert_eq!(
            requests.try_recv().unwrap(),
            TidyRequest::RunNow { by_person: true }
        );
        app.store()
            .set_setting(crate::settings::TIDY_ENABLED, "false")
            .unwrap();
        let off = bot_call(&app, TOOL_MANAGE, json!({"action": "tidy.run"})).unwrap();
        assert!(
            off["note"]
                .as_str()
                .unwrap()
                .contains("switched tidying off"),
            "{off}"
        );
        assert!(
            window_call(&app, TOOL_MANAGE, json!({"action": "tidy.runs"})).unwrap()["runs"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
