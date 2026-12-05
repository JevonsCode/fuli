//! What waits for the person's nod: suggestions from tidying or from a bot that FULI did
//! not put into effect on its own. Approving, rejecting and taking back.

use serde_json::{Value, json};

use fuli_domain::ProposalStatus;
use fuli_tidy::{BY_HUMAN, apply_proposal, undo_proposal};

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows, said};
use super::{Action, Tier};

const LIST_LIMIT: usize = 50;

pub const ACTIONS: &[Action] = &[
    Action {
        name: "proposal.list",
        tier: Tier::Read,
        about: "Suggestions about memory: waiting for the person by default.",
        args: "status (pending, applied, rejected, undone), project, all_projects (bool), limit",
        run: list,
    },
    Action {
        name: "proposal.get",
        tier: Tier::Read,
        about: "One suggestion in full, with the words it rests on.",
        args: "id",
        run: get,
    },
    Action {
        name: "proposal.approve",
        tier: Tier::Write,
        about: "Put a suggestion into effect. Only when the person said yes to it.",
        args: "id",
        run: approve,
    },
    Action {
        name: "proposal.reject",
        tier: Tier::Write,
        about: "Turn a suggestion down.",
        args: "id",
        run: reject,
    },
    Action {
        name: "proposal.reopen",
        tier: Tier::Write,
        about: "Let a turned-down suggestion wait for the person again.",
        args: "id",
        run: reopen,
    },
    Action {
        name: "proposal.undo",
        tier: Tier::Write,
        about: "Take back a suggestion that was put into effect.",
        args: "id",
        run: undo,
    },
];

fn list(env: &Env<'_>, a: &Value) -> ToolResult {
    let status = match args::given(a, "status") {
        None => Some(ProposalStatus::Pending),
        Some("all") => None,
        Some(raw) => Some(ProposalStatus::parse(raw).ok_or_else(|| {
            ToolError::invalid("`status` is pending, applied, rejected, undone or all")
        })?),
    };
    let project_id = match args::flag(a, "all_projects") || env.source.is_person() {
        // The person's window lists everything unless a project is named.
        true => args::given(a, "project")
            .map(|_| args::need_project(env, a, "project"))
            .transpose()?
            .map(|p| p.id),
        false => args::project(env, a, "project")?.map(|p| p.id),
    };
    let found = env.store.list_proposals(
        status,
        project_id.as_deref(),
        args::number(a, "limit").unwrap_or(LIST_LIMIT),
    )?;
    let mut listed = Vec::with_capacity(found.len());
    for p in &found {
        let mut quotes = Vec::with_capacity(p.quotes.len());
        for q in &p.quotes {
            quotes.push(said::quoted(
                env.store,
                &q.episode_id,
                &q.text,
                &rows::preview(&q.text),
            )?);
        }
        listed.push(rows::proposal(p, quotes));
    }
    Ok(Outcome::of(json!({
        "proposals": listed,
        "waiting_in_all": env.store.pending_proposal_count()?,
    })))
}

fn get(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let proposal = env
        .store
        .get_proposal(id)?
        .ok_or_else(|| ToolError::not_found(format!("there is no suggestion {id}")))?;
    Ok(Outcome::of(
        serde_json::to_value(&proposal).map_err(|e| ToolError::new("internal", e.to_string()))?,
    ))
}

fn approve(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    // The record says who passed the person's yes along.
    let decided_by = match env.source.is_person() {
        true => BY_HUMAN.to_string(),
        false => format!("via:{}", env.ctx.client),
    };
    let applied = apply_proposal(env.store, id, &decided_by)?;
    Ok(Outcome::noted(
        json!({
            "id": applied.id,
            "status": applied.status,
            "made": applied.applied_id,
            "kind": applied.applied_kind,
        }),
        format!("{} approved", applied.op),
    ))
}

fn reject(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let decided_by = match env.source.is_person() {
        true => BY_HUMAN.to_string(),
        false => format!("via:{}", env.ctx.client),
    };
    let rejected = env.store.reject_proposal(id, &decided_by)?;
    Ok(Outcome::noted(
        json!({ "id": rejected.id, "status": rejected.status }),
        format!("{} rejected", rejected.op),
    ))
}

fn reopen(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let waiting = env.store.reopen_proposal(id)?;
    Ok(Outcome::noted(
        json!({ "id": waiting.id, "status": waiting.status }),
        format!("{} waits again", waiting.op),
    ))
}

fn undo(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = args::required(a, "id")?;
    let undone = undo_proposal(env.store, id)?;
    Ok(Outcome::noted(
        json!({ "id": undone.id, "status": undone.status }),
        format!("{} taken back", undone.op),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use fuli_domain::HabitStatus;
    use fuli_ipc::tools::{TOOL_MANAGE, TOOL_SAVE};
    use serde_json::json;

    #[test]
    fn a_waiting_suggestion_is_approved_taken_back_and_another_rejected() {
        let app = app("proposals");
        shop_with_mira(&app);
        let save = |title: &str| {
            bot_call(
                &app,
                TOOL_SAVE,
                json!({"kind": "habit", "title": title, "body": "Keep commits small."}),
            )
            .unwrap()["proposal_id"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let first = save("commit.size");
        let second = save("commit.message");

        let waiting = bot_call(&app, TOOL_MANAGE, json!({"action": "proposal.list"})).unwrap();
        assert_eq!(waiting["proposals"].as_array().unwrap().len(), 2);
        assert_eq!(waiting["waiting_in_all"], 2);
        assert_eq!(
            waiting["proposals"][0]["what"]["content"],
            "Keep commits small."
        );

        let approved = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "proposal.approve", "args": {"id": first}}),
        )
        .unwrap();
        assert_eq!(approved["status"], "applied");
        let active = |app: &crate::app::App| {
            app.store()
                .list_habits(None, None, Some(HabitStatus::Active))
                .unwrap()
                .len()
        };
        assert_eq!(active(&app), 1);

        window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "proposal.undo", "args": {"id": first}}),
        )
        .unwrap();
        assert_eq!(active(&app), 0);

        bot_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "proposal.reject", "args": {"id": second}}),
        )
        .unwrap();
        let left = window_call(&app, TOOL_MANAGE, json!({"action": "proposal.list"})).unwrap();
        assert!(left["proposals"].as_array().unwrap().is_empty());
        let (code, _) = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "proposal.undo", "args": {"id": second}}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid", "only what is in effect can be taken back");

        // Turning one down can be taken back too: it waits again.
        let reopened = window_call(
            &app,
            TOOL_MANAGE,
            json!({"action": "proposal.reopen", "args": {"id": second}}),
        )
        .unwrap();
        assert_eq!(reopened["status"], "pending");
        let waiting = window_call(&app, TOOL_MANAGE, json!({"action": "proposal.list"})).unwrap();
        assert_eq!(waiting["proposals"][0]["id"], reopened["id"]);
    }
}
