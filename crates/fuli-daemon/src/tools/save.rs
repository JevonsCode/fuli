//! `fuli_save`: keep something. A bot's own note is saved at once. Shared memory goes
//! through the same gate as tidying: applied when the person said it outright inside a
//! project, otherwise it waits for the person.

use serde_json::json;

use fuli_domain::{
    ApplyDecision, ApplyPolicy, Episode, EvidenceBasis, ProposalOp, QuoteRef, contains_secret,
    decide_apply,
};
use fuli_store::ProposalInput;
use fuli_tidy::{BY_HUMAN, BY_POLICY, apply_proposal};

use super::{Env, Outcome, ToolError, ToolResult, args};
use crate::settings;

/// How many of the session's latest turns are searched for the quoted words.
const QUOTE_SEARCH_TURNS: usize = 30;

pub fn run(env: &Env<'_>) -> ToolResult {
    let kind = args::required(env.args, "kind")?;
    let title = args::required(env.args, "title")?;
    let body = args::required(env.args, "body")?;
    if contains_secret(title) || contains_secret(body) {
        return Err(ToolError::invalid(
            "this looks like a password or key; FULI does not keep secrets. Save where the secret is kept instead.",
        ));
    }
    match kind {
        "note" => note(env, title, body),
        "knowledge" | "habit" | "workflow" => shared(env, kind, title, body),
        other => Err(ToolError::invalid(format!(
            "`kind` is note, knowledge, habit or workflow, not {other}"
        ))),
    }
}

fn note(env: &Env<'_>, title: &str, body: &str) -> ToolResult {
    let bot = args::need_bot(env, env.args, "bot")?;
    let id = args::given(env.args, "id");
    if let Some(id) = id {
        let owner = env.store.get_bot_memory(id)?.map(|n| n.bot_id);
        if owner.as_deref() != Some(bot.id.as_str()) {
            return Err(ToolError::not_found(format!(
                "{} has no note {id}",
                bot.name
            )));
        }
    }
    let pinned = args::flag(env.args, "pinned");
    let saved = env
        .store
        .save_bot_memory(&bot.id, id, title, body, pinned)?;
    Ok(Outcome::noted(
        json!({ "status": "saved", "id": saved.id }),
        format!("note for {}", bot.name),
    ))
}

fn shared(env: &Env<'_>, kind: &str, title: &str, body: &str) -> ToolResult {
    let store = env.store;
    let is_global = args::text(env.args, "scope") == "global";
    let project_id = match is_global {
        true => None,
        false => Some(args::need_project(env, env.args, "project")?.id),
    };
    let (op, payload) = match kind {
        "knowledge" => (
            ProposalOp::AddKnowledge,
            json!({
                "kind": args::given(env.args, "knowledge_kind").unwrap_or("fact"),
                "title": title,
                "body": body,
                "aliases": [],
            }),
        ),
        "habit" => {
            let class = args::given(env.args, "habit_class").unwrap_or("preference");
            (
                ProposalOp::AddHabit,
                json!({
                    "class": class,
                    "aspect": if class == "hard_rule" { "hard_rule" } else { "judgment" },
                    "key": title,
                    "content": body,
                    "rationale": "",
                    "work_kinds": [],
                    "occasion": "",
                }),
            )
        }
        _ => {
            let steps = args::list(env.args, "steps");
            if steps.is_empty() {
                return Err(ToolError::invalid("a workflow needs its `steps`"));
            }
            (
                ProposalOp::AddWorkflow,
                json!({ "title": title, "summary": body, "steps": steps }),
            )
        }
    };

    // The words are trusted only when FULI itself finds them in what the person typed.
    let quotes = quoted_from_person(env)?;
    let basis = match quotes.is_empty() {
        true => EvidenceBasis::Inferred,
        false => EvidenceBasis::Stated,
    };
    let proposal = store.add_proposal(&ProposalInput {
        op,
        project_id,
        payload,
        quotes: quotes.clone(),
        basis,
        reason: String::new(),
        source: saved_by(env),
        tidy_run_id: None,
    })?;

    let read_only_bot = env
        .ctx
        .bot
        .as_ref()
        .is_some_and(|b| b.permissions.read_only);
    let (decision, decided_by) = if env.source.is_person() {
        // The person saving something themself is the approval.
        (ApplyDecision::ApplyNow, BY_HUMAN)
    } else {
        let policy = match read_only_bot {
            true => ApplyPolicy::AskAll,
            false => settings::tidy_settings(store)?.policy,
        };
        (
            decide_apply(policy, op, is_global, basis, quotes.len(), 0, 0),
            BY_POLICY,
        )
    };
    if decision == ApplyDecision::AskPerson {
        return Ok(Outcome::noted(
            json!({
                "status": "waiting",
                "proposal_id": proposal.id,
                "note": "Kept as a suggestion; it takes effect when the person approves it.",
            }),
            format!("{kind} waits for the person"),
        ));
    }
    let applied = apply_proposal(store, &proposal.id, decided_by)?;
    Ok(Outcome::noted(
        json!({ "status": "applied", "id": applied.applied_id, "proposal_id": applied.id }),
        format!("{kind} in effect"),
    ))
}

/// The `quote` argument as evidence, when the person really typed those words in this
/// session. Anything else (words from the bot's own reply, a paraphrase) is no evidence.
fn quoted_from_person(env: &Env<'_>) -> Result<Vec<QuoteRef>, ToolError> {
    let (Some(quote), Some(session_id)) = (
        args::given(env.args, "quote"),
        env.ctx.session_id.as_deref(),
    ) else {
        return Ok(Vec::new());
    };
    let turns = env
        .store
        .episodes_of_session(&env.ctx.client, session_id, QUOTE_SEARCH_TURNS)?;
    Ok(turns
        .iter()
        .find(|turn| person_said(turn, quote))
        .map(|turn| QuoteRef {
            episode_id: turn.id.clone(),
            text: quote.to_string(),
        })
        .into_iter()
        .collect())
}

fn person_said(turn: &Episode, quote: &str) -> bool {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let needle = flat(quote);
    !needle.is_empty() && flat(&turn.prompt).contains(&needle)
}

fn saved_by(env: &Env<'_>) -> String {
    match (&env.ctx.bot, env.source.is_person()) {
        (_, true) => "person".to_string(),
        (Some(bot), false) => format!("bot:{}", bot.id),
        (None, false) => format!("client:{}", env.ctx.client),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use crate::hooks::{handle, test_event};
    use fuli_clients::HookEventKind;
    use fuli_domain::{HabitStatus, KnowledgeStatus, ProposalStatus};
    use fuli_ipc::TraceCtx;
    use fuli_ipc::tools::TOOL_SAVE;
    use fuli_store::KnowledgeFilter;
    use serde_json::json;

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
    fn what_the_person_said_outright_takes_effect_and_a_guess_waits() {
        let app = app("save");
        shop_with_mira(&app);
        person_types(
            &app,
            "ev-1",
            "from now on always run the tests before a commit",
        );

        let stated = bot_call(
            &app,
            TOOL_SAVE,
            json!({
                "kind": "habit",
                "title": "commit.tests",
                "body": "Run the tests before every commit.",
                "habit_class": "hard_rule",
                "quote": "always run the tests before a commit",
            }),
        )
        .unwrap();
        assert_eq!(stated["status"], "applied");

        // Words the person never typed are not evidence, so this one waits.
        let guessed = bot_call(
            &app,
            TOOL_SAVE,
            json!({
                "kind": "knowledge",
                "title": "Release day",
                "body": "Releases happen on Thursday.",
                "quote": "we always release on Thursday",
            }),
        )
        .unwrap();
        assert_eq!(guessed["status"], "waiting");

        // A global habit always waits, even when stated.
        let global = bot_call(
            &app,
            TOOL_SAVE,
            json!({
                "kind": "habit",
                "title": "commit.tests",
                "body": "Run the tests before every commit.",
                "scope": "global",
                "quote": "always run the tests before a commit",
            }),
        )
        .unwrap();
        assert_eq!(global["status"], "waiting");

        let store = app.store();
        let habits = store
            .list_habits(None, None, Some(HabitStatus::Active))
            .unwrap();
        assert_eq!(habits.len(), 1);
        assert!(habits[0].in_effect());
        assert!(
            store
                .list_knowledge(&KnowledgeFilter {
                    status: Some(KnowledgeStatus::Active),
                    ..Default::default()
                })
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .list_proposals(Some(ProposalStatus::Pending), None, 10)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn a_note_is_the_bots_own_and_a_secret_is_never_kept() {
        let app = app("save-note");
        let (_, bot_id) = shop_with_mira(&app);
        let saved = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "note", "title": "Staging", "body": "staging lives on the blue box"}),
        )
        .unwrap();
        assert_eq!(saved["status"], "saved");
        let rewritten = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "note", "id": saved["id"], "title": "Staging", "body": "moved to the green box"}),
        )
        .unwrap();
        assert_eq!(rewritten["id"], saved["id"]);
        let notes = app.store().list_bot_memory(&bot_id, false).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].body, "moved to the green box");

        let (code, _) = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "note", "title": "Token", "body": "ghp_abcdefghijklmnopqrstuvwxyz0123456789"}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid");
        let (code, _) = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "workflow", "title": "Ship", "body": "how we ship"}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid", "a workflow without steps is refused");
    }

    #[test]
    fn the_person_saving_from_the_window_needs_no_approval() {
        let app = app("save-person");
        let (project_id, _) = shop_with_mira(&app);
        let saved = window_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Hours", "body": "Open 9 to 5.", "project": project_id}),
        )
        .unwrap();
        assert_eq!(saved["status"], "applied");
    }
}
