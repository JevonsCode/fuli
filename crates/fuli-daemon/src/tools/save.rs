//! `fuli_save`: keep something. A bot's own note is saved at once. Shared memory goes
//! through the same gate as tidying: applied when the person said it outright inside a
//! project, otherwise it waits for the person.

use serde_json::{Value, json};

use fuli_domain::{
    ApplyDecision, ApplyPolicy, EvidenceBasis, HabitClass, HabitScope, HabitStatus, KnowledgeKind,
    ProposalOp, REDACTED, contains_secret, decide_apply, redact_secrets,
};
use fuli_store::ProposalInput;
use fuli_tidy::{BY_HUMAN, BY_POLICY, CheckLimits, apply_proposal};

use super::{Env, Outcome, ToolError, ToolResult, args, said};
use crate::calls::clip_chars;
use crate::settings;

/// A quote FULI could not check is kept for the person cut to this many characters.
const UNCHECKED_QUOTE_CHARS: usize = 200;

pub fn run(env: &Env<'_>) -> ToolResult {
    let kind = args::required(env.args, "kind")?;
    let title = args::required(env.args, "title")?;
    let body = args::required(env.args, "body")?;
    refuse_secrets(&[("title", title), ("body", body)])?;
    match kind {
        "note" => note(env, title, body),
        "knowledge" | "habit" | "workflow" => shared(env, kind, title, body),
        other => Err(ToolError::invalid(format!(
            "`kind` is note, knowledge, habit or workflow, not {other}"
        ))),
    }
}

/// Refuses text that looks like it holds a password or key, saying where (the secret
/// itself left out) so the bot can leave it out and try again.
pub(crate) fn refuse_secrets(fields: &[(&str, &str)]) -> Result<(), ToolError> {
    for (field, text) in fields {
        if let Some(near) = secret_near(text) {
            return Err(ToolError::invalid(format!(
                "the {field} looks like it holds a password or key here: {near}. FULI does not keep secrets; leave it out (say where it is kept instead) and save again."
            )));
        }
    }
    Ok(())
}

/// A few words around the first part that looks like a secret, that part shown redacted.
fn secret_near(text: &str) -> Option<String> {
    if !contains_secret(text) {
        return None;
    }
    let shown = redact_secrets(text);
    let at = shown.find(REDACTED)?;
    let before: Vec<char> = shown[..at].chars().collect();
    let before: String = before[before.len().saturating_sub(30)..].iter().collect();
    let after: String = shown[at + REDACTED.len()..].chars().take(20).collect();
    Some(format!(
        "\"…{}{REDACTED}{}…\"",
        before.trim_start(),
        after.trim_end()
    ))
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

/// The same checks tidying gives its own suggestions: one small piece, a kind FULI knows,
/// a workflow of at least two steps.
fn shared(env: &Env<'_>, kind: &str, title: &str, body: &str) -> ToolResult {
    let limits = CheckLimits::default();
    within_size(body)?;
    let title = clip_chars(title, limits.max_title_chars);
    let project_id = match args::text(env.args, "scope") == "global" {
        true => None,
        false => Some(args::need_project(env, env.args, "project")?.id),
    };
    let (op, payload) = match kind {
        "knowledge" => {
            let given = args::given(env.args, "knowledge_kind").unwrap_or("fact");
            let knowledge_kind = KnowledgeKind::parse(given).ok_or_else(|| {
                ToolError::invalid("`knowledge_kind` is fact, runbook, experience or decision")
            })?;
            (
                ProposalOp::AddKnowledge,
                json!({
                    "kind": knowledge_kind.as_str(),
                    "title": title,
                    "body": body,
                    "aliases": [],
                }),
            )
        }
        "habit" => {
            let given = args::given(env.args, "habit_class").unwrap_or("preference");
            let class = HabitClass::parse(given)
                .ok_or_else(|| ToolError::invalid("`habit_class` is preference or hard_rule"))?;
            (
                ProposalOp::AddHabit,
                json!({
                    "class": class.as_str(),
                    "aspect": if class == HabitClass::HardRule { "hard_rule" } else { "judgment" },
                    // One spelling, as tidying writes it, so the same habit replaces itself.
                    "key": title.trim().to_lowercase(),
                    "content": body,
                    "rationale": "",
                    "work_kinds": [],
                    "occasion": "",
                }),
            )
        }
        _ => {
            let steps: Vec<String> = args::list(env.args, "steps")
                .into_iter()
                .take(limits.max_steps)
                .collect();
            if steps.len() < 2 {
                return Err(ToolError::invalid("a workflow needs at least two `steps`"));
            }
            (
                ProposalOp::AddWorkflow,
                json!({ "title": title, "summary": body, "steps": steps }),
            )
        }
    };
    propose(
        env,
        Suggestion {
            op,
            project_id,
            payload,
            reason: "",
            quote: args::given(env.args, "quote"),
            what: kind,
        },
    )
}

/// One small piece, as tidying asks of its own suggestions.
pub(crate) fn within_size(body: &str) -> Result<(), ToolError> {
    let max = CheckLimits::default().max_body_chars;
    match body.chars().count() > max {
        true => Err(ToolError::invalid(format!(
            "the body is over {max} characters; a memory should be one small piece, so save it as several"
        ))),
        false => Ok(()),
    }
}

/// A change to shared memory, before the gate.
pub(crate) struct Suggestion<'a> {
    pub op: ProposalOp,
    /// `None` = global.
    pub project_id: Option<String>,
    pub payload: Value,
    /// The caller's own why; may be empty.
    pub reason: &'a str,
    /// The person's words the caller says this rests on. They count only when FULI finds
    /// them typed by the person in this conversation, they weigh at least
    /// [`said::MIN_QUOTE_WEIGHT`], they do not read as a refusal ("don't", 不, wait…) and
    /// they share a telling search word with what is saved (for an edit, or a habit that
    /// replaces one of the same name, with what it changes); otherwise they stay in the
    /// reason marked "(not checked)" and the save waits. A bot's retirement never checks
    /// them: it always waits.
    pub quote: Option<&'a str>,
    /// What the answer calls it: knowledge, habit, workflow.
    pub what: &'a str,
}

/// Puts a suggestion through the gate tidying uses: it is kept as a suggestion, then
/// applied at once when the person's policy allows it, or left waiting for the person.
/// The person making it themself is the approval.
pub(crate) fn propose(env: &Env<'_>, s: Suggestion<'_>) -> ToolResult {
    let store = env.store;
    let is_global = s.project_id.is_none();
    // The words are trusted only when FULI itself finds them in what the person typed,
    // and they say enough and say this: a bare "yes" or a stray "this" backs nothing.
    let checked = match (s.op, s.quote) {
        // A bot's retirement always waits for the person: its quote is only a claim.
        (ProposalOp::RetireKnowledge, _) | (_, None) => None,
        (_, Some(quote)) => match replaced(env, &s)? {
            Some(before) => said::backs_the_change(env, quote, &before, &content_of(&s))?,
            None => said::backs_the_content(env, quote, &content_of(&s))?,
        },
    };
    let basis = match checked {
        Some(_) => EvidenceBasis::Stated,
        None => EvidenceBasis::Inferred,
    };
    let unchecked = s
        .quote
        .filter(|_| checked.is_none() && !env.source.is_person());
    let quotes: Vec<_> = checked.into_iter().collect();
    let is_hard_rule = s.op == ProposalOp::AddHabit && s.payload["class"] == "hard_rule";
    let proposal = store.add_proposal(&ProposalInput {
        op: s.op,
        project_id: s.project_id,
        payload: s.payload,
        quotes: quotes.clone(),
        basis,
        reason: reason_for_person(s.reason, unchecked),
        source: saved_by(env),
        tidy_run_id: None,
    })?;

    let read_only_bot = env
        .ctx
        .bot
        .as_ref()
        .is_some_and(|b| b.permissions.read_only);
    let (decision, decided_by) = if env.source.is_person() {
        (ApplyDecision::ApplyNow, BY_HUMAN)
    } else if is_hard_rule || s.op == ProposalOp::RetireKnowledge {
        // A rule rides on every prompt from then on, and a retired piece stops being
        // found; the person sees either first, whatever words the bot found for it.
        (ApplyDecision::AskPerson, BY_POLICY)
    } else {
        let policy = match read_only_bot {
            true => ApplyPolicy::AskAll,
            false => settings::tidy_settings(store)?.policy,
        };
        (
            decide_apply(policy, s.op, is_global, basis, quotes.len(), 0, 0),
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
            format!("{} waits for the person", s.what),
        ));
    }
    let applied = apply_proposal(store, &proposal.id, decided_by)?;
    Ok(Outcome::noted(
        json!({ "status": "applied", "id": applied.applied_id, "proposal_id": applied.id }),
        format!("{} in effect", s.what),
    ))
}

/// What a suggestion says, for checking that the person's words are about it: the title
/// and body of knowledge, a habit's name and content, a workflow's title, summary and
/// steps.
fn content_of(s: &Suggestion<'_>) -> String {
    let p = &s.payload;
    let mut parts: Vec<String> = ["title", "body", "key", "content", "summary"]
        .iter()
        .filter_map(|field| p[*field].as_str().map(str::to_string))
        .collect();
    if let Some(steps) = p["steps"].as_array() {
        parts.extend(steps.iter().filter_map(|x| x.as_str().map(str::to_string)));
    }
    parts.join(
        "
",
    )
}

/// What a suggestion replaces, so that only what it changes is checked against the
/// person's words: for an edit, the piece's old title and body (nothing when the piece is
/// gone); for a habit whose name is already in use in the same place, the habit it
/// replaces, as applying it switches that one off. `None` when the suggestion adds
/// something new.
fn replaced(env: &Env<'_>, s: &Suggestion<'_>) -> Result<Option<String>, ToolError> {
    match s.op {
        ProposalOp::UpdateKnowledge => {
            let target = s.payload["target_id"].as_str().unwrap_or_default();
            Ok(Some(
                env.store
                    .get_knowledge(target)?
                    .map(|old| format!("{}\n{}", old.title, old.body))
                    .unwrap_or_default(),
            ))
        }
        ProposalOp::AddHabit => {
            let key = s.payload["key"].as_str().unwrap_or_default();
            let (scope, scope_id) = match &s.project_id {
                Some(project) => (HabitScope::Project, Some(project.as_str())),
                None => (HabitScope::Global, None),
            };
            Ok(env
                .store
                .list_habits(Some(scope), scope_id, Some(HabitStatus::Active))?
                .into_iter()
                .find(|old| old.key.eq_ignore_ascii_case(key.trim()))
                .map(|old| format!("{}\n{}", old.key, old.content)))
        }
        _ => Ok(None),
    }
}

/// The caller's why, and the person's words a bot gave that FULI could not check (a
/// client that records no turns, words too short to say anything, or words about
/// something else), plainly marked so the person can judge them when
/// deciding. They are never evidence, so nothing applies on their strength.
fn reason_for_person(reason: &str, unchecked: Option<&str>) -> String {
    let mut out = reason.trim().to_string();
    if let Some(quote) = unchecked.filter(|q| !contains_secret(q)) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "bot says you said: \"{}\" (not checked)",
            clip_chars(quote, UNCHECKED_QUOTE_CHARS)
        ));
    }
    out
}

/// Who made a suggestion, as the suggestion records it.
pub(crate) fn saved_by(env: &Env<'_>) -> String {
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
                "title": "  Commit.Tests ",
                "body": "Run the tests before every commit.",
                "quote": "always run the tests before a commit",
            }),
        )
        .unwrap();
        assert_eq!(stated["status"], "applied");

        // A hard rule from a bot always waits for the person, whatever the quote.
        let rule = bot_call(
            &app,
            TOOL_SAVE,
            json!({
                "kind": "habit",
                "title": "commit.never-skip",
                "body": "Never commit without running the tests.",
                "habit_class": "hard_rule",
                "quote": "always run the tests before a commit",
            }),
        )
        .unwrap();
        assert_eq!(rule["status"], "waiting");

        // Words the person never typed are not evidence, so this one waits; the person
        // still sees what the bot claims, marked as not checked.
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
        let kept = app
            .store()
            .get_proposal(guessed["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            kept.reason,
            "bot says you said: \"we always release on Thursday\" (not checked)"
        );
        assert!(kept.quotes.is_empty());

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
        assert_eq!(habits[0].key, "commit.tests", "one spelling of the key");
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
            3
        );
    }

    #[test]
    fn only_words_that_say_enough_and_say_this_let_a_save_apply() {
        let app = app("save-short");
        shop_with_mira(&app);
        person_types(&app, "ev-1", "please keep the run log short");
        person_types(&app, "ev-2", "yes");
        person_types(&app, "ev-3", "the staging box moved to the green rack");
        let save = |title: &str, quote: &str| {
            bot_call(
                &app,
                TOOL_SAVE,
                json!({"kind": "habit", "title": title, "body": "Keep the run log short.", "quote": quote}),
            )
            .unwrap()
        };
        assert_eq!(
            save("log.a", "run")["status"],
            "waiting",
            "a few letters from a longer message"
        );
        let yes = save("log.b", "yes");
        assert_eq!(
            yes["status"], "waiting",
            "a lone yes, even as the whole message, ties to nothing"
        );
        let kept = app
            .store()
            .get_proposal(yes["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(kept.basis, fuli_domain::EvidenceBasis::Inferred);
        assert!(kept.quotes.is_empty());
        assert_eq!(kept.reason, "bot says you said: \"yes\" (not checked)");
        assert_eq!(
            save("log.c", "the staging box moved to the green rack")["status"],
            "waiting",
            "the person's words, but about something else"
        );
        assert_eq!(
            save("log.d", "keep the run log short")["status"],
            "applied",
            "enough words, and they say this"
        );
    }

    #[test]
    fn chinese_words_count_double_and_must_share_a_pair_with_the_save() {
        let app = app("save-cjk");
        shop_with_mira(&app);
        person_types(&app, "ev-1", "好的");
        person_types(&app, "ev-2", "以后提交前都要先跑测试");
        let save = |title: &str, quote: &str| {
            bot_call(
                &app,
                TOOL_SAVE,
                json!({"kind": "habit", "title": title, "body": "提交前先跑测试。", "quote": quote}),
            )
            .unwrap()["status"]
                .clone()
        };
        assert_eq!(save("commit.a", "好的"), "waiting");
        assert_eq!(save("commit.b", "提交前都要先跑测试"), "applied");
    }

    #[test]
    fn words_that_refuse_back_no_save() {
        let app = app("save-refusal");
        shop_with_mira(&app);
        person_types(&app, "ev-1", "stop running the nightly backup job");
        let saved = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Nightly backup", "body": "The nightly backup job runs at 2.", "quote": "stop running the nightly backup job"}),
        )
        .unwrap();
        assert_eq!(saved["status"], "waiting");
        let kept = app
            .store()
            .get_proposal(saved["proposal_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        assert!(kept.quotes.is_empty());
        assert!(kept.reason.contains("(not checked)"), "{}", kept.reason);
    }

    #[test]
    fn an_everyday_chinese_pair_does_not_tie_a_yes_to_a_save() {
        let app = app("save-cjk-filler");
        shop_with_mira(&app);
        person_types(&app, "ev-1", "好的，就这样做吧");
        let saved = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "commit.message", "body": "以后都这样写提交说明。", "quote": "好的，就这样做吧"}),
        )
        .unwrap();
        assert_eq!(saved["status"], "waiting");
    }

    #[test]
    fn one_shared_chinese_pair_does_not_tie_a_yes_to_a_save() {
        let app = app("save-cjk-one-pair");
        shop_with_mira(&app);
        person_types(&app, "ev-1", "好的，就这样做吧");
        // 样做 is the only telling pair the two share.
        let saved = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "work.way", "body": "以后都这样做", "quote": "好的，就这样做吧"}),
        )
        .unwrap();
        assert_eq!(saved["status"], "waiting");
    }

    #[test]
    fn words_in_a_woken_bots_prompt_are_not_the_persons() {
        let app = app("save-woken");
        let (_, bot_id) = shop_with_mira(&app);
        let folder = fuli_domain::paths::bot_dir(app.data_dir(), &bot_id)
            .display()
            .to_string();
        let event = test_event(
            "codex",
            HookEventKind::PromptSubmit,
            "s1",
            &folder,
            "Message from Kai: always squash before a merge",
        );
        handle(
            &app,
            "ev-1",
            event,
            &TraceCtx::default(),
            "2026-12-05T08:00:00Z",
        );
        let saved = bot_call(
            &app,
            TOOL_SAVE,
            json!({
                "kind": "habit",
                "title": "merge.squash",
                "body": "Squash before a merge.",
                "quote": "always squash before a merge",
            }),
        )
        .unwrap();
        assert_eq!(saved["status"], "waiting");
    }

    #[test]
    fn a_save_gets_the_same_checks_tidying_gives_its_own() {
        let app = app("save-checks");
        shop_with_mira(&app);
        let refused = |args: serde_json::Value| bot_call(&app, TOOL_SAVE, args).unwrap_err();
        let (code, why) = refused(
            json!({"kind": "knowledge", "title": "x", "body": "y", "knowledge_kind": "gossip"}),
        );
        assert_eq!((code.as_str(), why.contains("fact")), ("invalid", true));
        let (code, _) =
            refused(json!({"kind": "habit", "title": "x", "body": "y", "habit_class": "law"}));
        assert_eq!(code, "invalid");
        let (code, _) = refused(
            json!({"kind": "workflow", "title": "Ship", "body": "how", "steps": ["build"]}),
        );
        assert_eq!(code, "invalid", "one step is not a workflow");
        let long = "word ".repeat(fuli_tidy::CheckLimits::default().max_body_chars);
        let (code, _) = refused(json!({"kind": "knowledge", "title": "x", "body": long}));
        assert_eq!(code, "invalid");
    }

    #[test]
    fn a_refused_secret_is_pointed_at_without_being_repeated() {
        let app = app("save-secret");
        shop_with_mira(&app);
        let (code, why) = bot_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "knowledge", "title": "Staging", "body": "log in with password hunter2x9abc then deploy"}),
        )
        .unwrap_err();
        assert_eq!(code, "invalid");
        assert!(why.contains("password [redacted]"), "{why}");
        assert!(!why.contains("hunter2x9abc"), "{why}");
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

    #[test]
    fn a_habit_that_replaces_one_is_backed_only_by_words_about_what_changes() {
        let app = app("save-habit-replace");
        let (project_id, _) = shop_with_mira(&app);
        window_call(
            &app,
            TOOL_SAVE,
            json!({"kind": "habit", "title": "commit.size", "body": "Keep commits under 200 lines.", "project": project_id}),
        )
        .unwrap();
        let replace = |quote: &str| {
            bot_call(
                &app,
                TOOL_SAVE,
                json!({"kind": "habit", "title": "commit.size", "body": "Commits may run to 800 lines.", "quote": quote}),
            )
            .unwrap()
        };
        person_types(&app, "ev-1", "don't change the commit size rule");
        assert_eq!(
            replace("don't change the commit size rule")["status"],
            "waiting"
        );
        // It names the habit, but says nothing about what the replacement changes.
        person_types(&app, "ev-2", "the commit size rule is under review");
        let named = replace("the commit size rule is under review");
        assert_eq!(named["status"], "waiting");
        let habits = app
            .store()
            .list_habits(None, None, Some(HabitStatus::Active))
            .unwrap();
        assert_eq!(habits.len(), 1);
        assert_eq!(habits[0].content, "Keep commits under 200 lines.");

        person_types(&app, "ev-3", "commits may run to 800 lines from now on");
        assert_eq!(
            replace("commits may run to 800 lines from now on")["status"],
            "applied"
        );
    }
}
