//! What waits for the person's nod: suggestions from tidying or from a bot that FULI did
//! not put into effect on its own. Approving, rejecting and taking back.

use serde_json::{Value, json};

use fuli_domain::{Proposal, ProposalStatus};
use fuli_tidy::{BY_HUMAN, apply_proposal, undo_proposal};

use super::super::{Env, Outcome, ToolError, ToolResult, args, rows, said};
use super::{Action, Tier, in_reach, readable_project};

const LIST_LIMIT: usize = 50;
/// How many suggestions are looked through to find those in a bot's reach.
const BOT_SCAN_LIMIT: usize = 500;

pub const ACTIONS: &[Action] = &[
    Action {
        name: "proposal.list",
        tier: Tier::Read,
        about: "Suggestions about memory: waiting for the person by default.",
        args: "status (pending, applied, rejected, undone, all), project, limit",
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
        about: "Put a waiting suggestion into effect. A bot: only with the person's own yes, typed after it was asked.",
        args: "id, quote (a bot: the person's whole message saying yes, as they typed it)",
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
        tier: Tier::Person,
        about: "Let a turned-down suggestion wait again. The person only.",
        args: "id",
        run: reopen,
    },
    Action {
        name: "proposal.undo",
        tier: Tier::Person,
        about: "Take back a suggestion that was put into effect. The person only.",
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
    let limit = args::number(a, "limit").unwrap_or(LIST_LIMIT);
    let found = match env.source.is_person() {
        // The person's window lists everything unless a project is named.
        true => {
            let project_id = args::given(a, "project")
                .map(|_| args::need_project(env, a, "project"))
                .transpose()?
                .map(|p| p.id);
            env.store
                .list_proposals(status, project_id.as_deref(), limit)?
        }
        // A bot sees its own project's suggestions and the global ones.
        false => {
            let project = readable_project(env, a, "project")?;
            env.store
                .list_proposals(status, None, BOT_SCAN_LIMIT)?
                .into_iter()
                .filter(|p| {
                    p.project_id.is_none()
                        || p.project_id.as_deref() == project.as_ref().map(|x| x.id.as_str())
                })
                .take(limit)
                .collect()
        }
    };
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

/// The suggestion `id` names, when the caller may see it: the person sees every one, a
/// bot those of its own project and the global ones.
fn reachable(env: &Env<'_>, a: &Value) -> Result<Proposal, ToolError> {
    let id = args::required(a, "id")?;
    env.store
        .get_proposal(id)?
        .filter(|p| in_reach(env, p.project_id.as_deref()))
        .ok_or_else(|| ToolError::not_found(format!("there is no suggestion {id} in reach here")))
}

fn get(env: &Env<'_>, a: &Value) -> ToolResult {
    let proposal = reachable(env, a)?;
    Ok(Outcome::of(
        serde_json::to_value(&proposal).map_err(|e| ToolError::new("internal", e.to_string()))?,
    ))
}

fn approve(env: &Env<'_>, a: &Value) -> ToolResult {
    let asked = reachable(env, a)?;
    let id = asked.id.as_str();
    // The record says who passed the person's yes along.
    let decided_by = match env.source.is_person() {
        true => BY_HUMAN.to_string(),
        false => {
            if asked.status != ProposalStatus::Pending {
                return Err(ToolError::not_allowed(format!(
                    "this suggestion is {}, not waiting; only the person can put it into effect now, in the FULI window",
                    asked.status
                )));
            }
            person_said_yes(env, a, &asked)?;
            format!("via:{}", env.ctx.client)
        }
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

/// A bot passes a yes along only with the person's own words: the whole of one message
/// they typed in this conversation after the suggestion was made and after it was last
/// decided, and one that reads as a yes ([`said::reads_as_yes`]). A piece of a longer
/// message is not a yes, and neither is "no, don't do that", 不行 or 可以吗 typed whole. The
/// words stay in the call log with the approval.
fn person_said_yes(env: &Env<'_>, a: &Value, asked: &Proposal) -> Result<(), ToolError> {
    let ask = |why: &str| {
        ToolError::not_allowed(format!(
            "{why}. Ask the person: once they say yes here, pass their words as `quote`; or they can say yes in the FULI window"
        ))
    };
    let quote = args::given(a, "quote")
        .ok_or_else(|| ask("only the person can say yes to a suggestion"))?;
    if !said::reads_as_yes(quote) {
        return Err(ask(
            "those words do not read as a plain yes (a short message that is nothing but a yes such as yes, ok or 好的, and no question)",
        ));
    }
    let mut since = vec![asked.created_at.as_str()];
    since.extend(asked.decided_at.as_deref());
    match said::whole_message_after(env, quote, &since)? {
        Some(_) => Ok(()),
        None => Err(ask(
            "FULI cannot find those words as a whole message the person typed in this conversation since the suggestion was made",
        )),
    }
}

fn reject(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = reachable(env, a)?.id;
    let decided_by = match env.source.is_person() {
        true => BY_HUMAN.to_string(),
        false => format!("via:{}", env.ctx.client),
    };
    let rejected = env.store.reject_proposal(&id, &decided_by)?;
    Ok(Outcome::noted(
        json!({ "id": rejected.id, "status": rejected.status }),
        format!("{} rejected", rejected.op),
    ))
}

fn reopen(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = reachable(env, a)?.id;
    let waiting = env.store.reopen_proposal(&id)?;
    Ok(Outcome::noted(
        json!({ "id": waiting.id, "status": waiting.status }),
        format!("{} waits again", waiting.op),
    ))
}

fn undo(env: &Env<'_>, a: &Value) -> ToolResult {
    let id = reachable(env, a)?.id;
    let undone = undo_proposal(env.store, &id)?;
    Ok(Outcome::noted(
        json!({ "id": undone.id, "status": undone.status }),
        format!("{} taken back", undone.op),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::*;
    use crate::hooks::{handle, test_event};
    use fuli_clients::HookEventKind;
    use fuli_domain::{HabitAuthority, HabitStatus};
    use fuli_ipc::TraceCtx;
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

    /// The person types `text` in the bot's conversation, received at `at`.
    fn person_types(app: &crate::app::App, id: &str, text: &str, at: &str) {
        let event = test_event(
            "codex",
            HookEventKind::PromptSubmit,
            "s1",
            "/work/shop",
            text,
        );
        handle(app, id, event, &TraceCtx::default(), at);
    }

    #[test]
    fn a_bot_passes_a_yes_along_only_with_words_the_person_typed_after_the_question() {
        let app = app("proposals-yes");
        shop_with_mira(&app);
        // Typed before the suggestion existed: it cannot be the answer to it.
        person_types(&app, "ev-1", "yes, go ahead", "2026-12-05T08:00:00Z");
        let id = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "commit.size", "body": "Keep commits small.", "habit_class": "hard_rule"}),
        )
        .unwrap()["proposal_id"]
            .as_str()
            .unwrap()
            .to_string();
        let approve = |quote: Option<&str>| {
            let mut args = json!({"id": id});
            if let Some(quote) = quote {
                args["quote"] = json!(quote);
            }
            bot_call(
                &app,
                TOOL_MANAGE,
                json!({"action": "proposal.approve", "args": args}),
            )
        };

        let (code, why) = approve(None).unwrap_err();
        assert_eq!(code, "not_allowed");
        assert!(why.contains("FULI window"), "{why}");
        assert_eq!(
            approve(Some("yes, go ahead")).unwrap_err().0,
            "not_allowed",
            "a yes cannot come before the question"
        );
        assert_eq!(
            approve(Some("lgtm")).unwrap_err().0,
            "not_allowed",
            "words the person never typed"
        );

        person_types(&app, "ev-2", "OK, go ahead", "2099-01-01T00:00:00Z");
        let approved = approve(Some("OK, go ahead")).unwrap();
        assert_eq!(approved["status"], "applied");
        let store = app.store();
        let decided = store.get_proposal(&id).unwrap().unwrap();
        assert_eq!(decided.decided_by, "via:codex");
        assert!(!decided.auto_applied);
        let habits = store
            .list_habits(None, None, Some(HabitStatus::Active))
            .unwrap();
        assert_eq!(habits[0].authority, HabitAuthority::HumanConfirmed);
        assert!(habits[0].in_effect());
    }

    /// A habit suggestion from the bot that waits for the person; returns its id.
    fn waiting_rule(app: &crate::app::App, title: &str) -> String {
        bot_call(
            app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": title, "body": "Keep commits small.", "habit_class": "hard_rule"}),
        )
        .unwrap()["proposal_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn manage(
        app: &crate::app::App,
        by_bot: bool,
        action: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, (String, String)> {
        let call = json!({"action": action, "args": args});
        match by_bot {
            true => bot_call(app, TOOL_MANAGE, call),
            false => window_call(app, TOOL_MANAGE, call),
        }
    }

    #[test]
    fn a_piece_of_a_longer_message_is_never_a_yes() {
        let app = app("proposals-fragment");
        shop_with_mira(&app);
        let id = waiting_rule(&app, "commit.size");
        person_types(&app, "ev-1", "no, don't do that", "2099-01-01T00:00:00Z");
        let approve = |quote: &str| {
            manage(
                &app,
                true,
                "proposal.approve",
                json!({"id": id, "quote": quote}),
            )
        };
        assert_eq!(approve("do that").unwrap_err().0, "not_allowed");
        assert_eq!(approve("don't").unwrap_err().0, "not_allowed");
        person_types(&app, "ev-2", "Yes!", "2099-01-02T00:00:00Z");
        assert_eq!(
            approve("yes").unwrap()["status"],
            "applied",
            "the whole message, folded"
        );
    }

    #[test]
    fn a_whole_message_that_says_no_is_never_a_yes() {
        let app = app("proposals-no");
        shop_with_mira(&app);
        let id = waiting_rule(&app, "commit.size");
        let approve = |quote: &str| {
            manage(
                &app,
                true,
                "proposal.approve",
                json!({"id": id, "quote": quote}),
            )
        };
        person_types(&app, "ev-1", "no, don't do that", "2099-01-01T00:00:00Z");
        let (code, why) = approve("no, don't do that").unwrap_err();
        assert_eq!(code, "not_allowed");
        assert!(why.contains("plain yes"), "{why}");
        person_types(&app, "ev-2", "不行", "2099-01-02T00:00:00Z");
        assert_eq!(approve("不行").unwrap_err().0, "not_allowed");
        // A question with its mark dropped by the bot: what counts is what the person typed.
        person_types(&app, "ev-x", "ok?", "2099-01-02T12:00:00Z");
        assert_eq!(approve("ok").unwrap_err().0, "not_allowed");
        person_types(&app, "ev-y", "这样可以吗？", "2099-01-02T13:00:00Z");
        assert_eq!(approve("这样可以吗").unwrap_err().0, "not_allowed");
        let still = app.store().get_proposal(&id).unwrap().unwrap();
        assert_eq!(still.status, fuli_domain::ProposalStatus::Pending);

        person_types(&app, "ev-3", "好的，就这样", "2099-01-03T00:00:00Z");
        assert_eq!(approve("好的，就这样").unwrap()["status"], "applied");
    }

    #[test]
    fn a_bot_approves_only_what_waits_and_only_the_person_reopens_or_takes_back() {
        let app = app("proposals-status");
        shop_with_mira(&app);
        let id = waiting_rule(&app, "commit.size");
        person_types(&app, "ev-1", "yes", "2099-01-01T00:00:00Z");
        manage(&app, false, "proposal.reject", json!({"id": id})).unwrap();
        let (code, why) = manage(
            &app,
            true,
            "proposal.approve",
            json!({"id": id, "quote": "yes"}),
        )
        .unwrap_err();
        assert_eq!(code, "not_allowed", "the person said no in the window");
        assert!(why.contains("rejected"), "{why}");

        for action in ["proposal.reopen", "proposal.undo"] {
            let (code, _) = manage(&app, true, action, json!({"id": id})).unwrap_err();
            assert_eq!(code, "not_allowed", "{action}");
        }
        assert_eq!(
            manage(&app, false, "proposal.reopen", json!({"id": id})).unwrap()["status"],
            "pending"
        );
        manage(&app, false, "proposal.approve", json!({"id": id})).unwrap();
        let (code, _) = manage(&app, true, "proposal.undo", json!({"id": id})).unwrap_err();
        assert_eq!(code, "not_allowed");
        assert_eq!(
            manage(&app, false, "proposal.undo", json!({"id": id})).unwrap()["status"],
            "undone"
        );
    }

    #[test]
    fn a_bot_cannot_touch_a_suggestion_of_another_project() {
        let app = app("proposals-reach");
        shop_with_mira(&app);
        // Hold the store only while setting up: every tool call takes it itself.
        let elsewhere = {
            let store = app.store();
            let other = store.create_project("Blog", "writes posts").unwrap();
            store
                .add_proposal(&fuli_store::ProposalInput {
                    op: fuli_domain::ProposalOp::AddHabit,
                    project_id: Some(other.id.clone()),
                    payload: json!({"class": "preference", "aspect": "judgment", "key": "post.size",
                    "content": "Short posts.", "rationale": "", "work_kinds": [], "occasion": ""}),
                    quotes: vec![],
                    basis: fuli_domain::EvidenceBasis::Inferred,
                    reason: String::new(),
                    source: "tidy".into(),
                    tidy_run_id: None,
                })
                .unwrap()
        };
        person_types(&app, "ev-1", "yes", "2099-01-01T00:00:00Z");
        for (action, args) in [
            (
                "proposal.approve",
                json!({"id": elsewhere.id, "quote": "yes"}),
            ),
            ("proposal.reject", json!({"id": elsewhere.id})),
            ("proposal.get", json!({"id": elsewhere.id})),
        ] {
            let (code, _) = manage(&app, true, action, args).unwrap_err();
            assert_eq!(code, "not_found", "{action}");
        }
        let still = app.store().get_proposal(&elsewhere.id).unwrap().unwrap();
        assert_eq!(still.status, fuli_domain::ProposalStatus::Pending);
    }
}
