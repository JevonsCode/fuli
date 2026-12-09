//! `fuli_recall`: look something up, or read one piece in full.

use serde_json::{Value, json};

use fuli_domain::{
    EvidenceStatus, HabitScope, HitKind, RECALL_BUDGET_BYTES, RecallScope, TargetKind,
    redact_secrets,
};
use fuli_search::{DEFAULT_LIMIT, RecallRequest, recall};

use super::{Env, Outcome, ToolError, ToolResult, args, said};

/// Tried in this order when a piece is asked for by id without saying its kind.
const KINDS_BY_ID: [HitKind; 6] = [
    HitKind::Knowledge,
    HitKind::Habit,
    HitKind::Workflow,
    HitKind::BotMemory,
    HitKind::Episode,
    HitKind::SourceDoc,
];
/// A long text read by id keeps this many characters from its start and its end. One
/// turn can hold 48,000 characters a side; nobody needs all of it in one answer.
const HEAD_CHARS: usize = 4000;
const TAIL_CHARS: usize = 2000;
/// The text fields a piece read by id may carry.
const LONG_FIELDS: [&str; 6] = ["body", "prompt", "reply", "added", "summary", "content"];

pub fn run(env: &Env<'_>) -> ToolResult {
    let kinds: Vec<HitKind> = args::list(env.args, "kinds")
        .iter()
        .filter_map(|k| HitKind::parse(k))
        .collect();
    if let Some(id) = args::given(env.args, "id") {
        return read_one(env, &kinds, id);
    }
    let query = args::required(env.args, "query")?;
    // The person sees every project unless they name one, wherever the call comes from;
    // a bot sees its own.
    let project_id = match env.source.is_person() {
        true => match args::given(env.args, "project") {
            Some(_) => args::project(env, env.args, "project")?.map(|p| p.id),
            None => None,
        },
        false => env.ctx.project_id().map(str::to_string),
    };
    let request = RecallRequest {
        query: query.to_string(),
        scope: RecallScope {
            project_id,
            bot_id: env.ctx.bot_id().map(str::to_string),
            kinds,
        },
        limit: args::number(env.args, "limit").unwrap_or(DEFAULT_LIMIT),
        budget_bytes: RECALL_BUDGET_BYTES,
        for_bot: !env.source.is_person(),
    };
    let mut found = recall(env.store, &request)?;
    if let Some(live) = env.live {
        live.add_to(&mut found);
    }
    // "found" would only repeat itself; the other statuses are worth the words.
    let note = match found.status {
        EvidenceStatus::Found => format!("{} found", found.hits.len()),
        other => format!("{} found, {other}", found.hits.len()),
    };
    Ok(Outcome::noted(full(&found)?, note))
}

fn read_one(env: &Env<'_>, kinds: &[HitKind], id: &str) -> ToolResult {
    let order: &[HitKind] = if kinds.is_empty() {
        &KINDS_BY_ID
    } else {
        kinds
    };
    for kind in order {
        if let Some(mut piece) = read_kind(env, *kind, id)? {
            for field in LONG_FIELDS {
                cap(&mut piece, field);
            }
            return Ok(Outcome::noted(piece, format!("read one {kind}")));
        }
    }
    Err(ToolError::not_found(format!(
        "nothing with id {id} is in reach here"
    )))
}

/// One piece in full, when it exists and the caller may see it: a bot reads its own
/// project's memory, global memory, and its own notes and habits. Knowing an id is not
/// enough to read another project's or another bot's, nor an unfiled turn or workflow
/// while it works in a project.
fn read_kind(env: &Env<'_>, kind: HitKind, id: &str) -> Result<Option<Value>, ToolError> {
    let store = env.store;
    let person = env.source.is_person();
    let in_reach = |project_id: Option<&str>| {
        person || project_id.is_none() || project_id == env.ctx.project_id()
    };
    let own_or_shared =
        |bot_id: Option<&str>| person || bot_id.is_none() || bot_id == env.ctx.bot_id();
    // A raw turn or a workflow tied to no project is merely unfiled, not meant for every
    // project (search keeps the same rule): a bot working in a project reaches it only
    // when it is that bot's own.
    let unfiled_in_reach = |project_id: Option<&str>, bot_id: Option<&str>| match project_id {
        Some(_) => in_reach(project_id),
        None => {
            person
                || env.ctx.project_id().is_none()
                || bot_id.is_some_and(|b| Some(b) == env.ctx.bot_id())
        }
    };
    match kind {
        HitKind::Knowledge => {
            let Some(found) = store
                .get_knowledge(id)?
                .filter(|k| in_reach(k.project_id.as_deref()))
            else {
                return Ok(None);
            };
            let mut piece = full(&found)?;
            // The words it rests on and who said them, so a bot can judge how firm it is.
            let mut evidence = Vec::new();
            for e in store.evidence_for(TargetKind::Knowledge, id)? {
                evidence.push(said::quoted(store, &e.episode_id, &e.quote, &e.quote)?);
            }
            piece["evidence"] = Value::Array(evidence);
            if !person {
                // A bot asked for the whole piece: that is a use.
                store.note_recalled(std::slice::from_ref(&found.id))?;
            }
            Ok(Some(piece))
        }
        HitKind::Habit => store
            .get_habit(id)?
            .filter(|h| match h.scope {
                HabitScope::Global => true,
                HabitScope::Project => in_reach(Some(&h.scope_id)),
                HabitScope::Bot => own_or_shared(Some(&h.scope_id)),
            })
            .map(|h| full(&h))
            .transpose(),
        HitKind::Workflow => store
            .get_workflow(id)?
            .filter(|w| {
                unfiled_in_reach(w.project_id.as_deref(), w.bot_id.as_deref())
                    && own_or_shared(w.bot_id.as_deref())
            })
            .map(|w| full(&w))
            .transpose(),
        HitKind::BotMemory => store
            .get_bot_memory(id)?
            .filter(|n| person || Some(n.bot_id.as_str()) == env.ctx.bot_id())
            .map(|n| full(&n))
            .transpose(),
        HitKind::Episode => {
            let Some(mut turn) = store
                .get_episode(id)?
                .filter(|t| unfiled_in_reach(t.project_id.as_deref(), t.bot_id.as_deref()))
            else {
                return Ok(None);
            };
            // Raw words leave FULI only with secrets blanked out.
            turn.prompt = redact_secrets(&turn.prompt).into_owned();
            turn.reply = redact_secrets(&turn.reply).into_owned();
            turn.added = redact_secrets(&turn.added).into_owned();
            full(&turn).map(Some)
        }
        HitKind::SourceDoc => {
            let Some(doc) = store.get_source_doc(id)? else {
                return Ok(None);
            };
            let source = store.get_source(&doc.source_id)?;
            let reachable = person
                || source.is_some_and(|s| {
                    s.project_id.is_none() || s.project_id.as_deref() == env.ctx.project_id()
                });
            match reachable {
                true => full(&doc).map(Some),
                false => Ok(None),
            }
        }
    }
}

/// Keeps the start and the end of one long text and marks the cut with the full size,
/// so the bot knows what it is missing.
fn cap(piece: &mut Value, field: &str) {
    let Some(text) = piece.get(field).and_then(Value::as_str) else {
        return;
    };
    let total = text.chars().count();
    if total <= HEAD_CHARS + TAIL_CHARS {
        return;
    }
    let head: String = text.chars().take(HEAD_CHARS).collect();
    let tail: String = text.chars().skip(total - TAIL_CHARS).collect();
    let left_out = total - HEAD_CHARS - TAIL_CHARS;
    piece[field] = json!(format!(
        "{head}\n[… {left_out} of {total} characters left out …]\n{tail}"
    ));
}

fn full<T: serde::Serialize>(value: &T) -> Result<Value, ToolError> {
    serde_json::to_value(value).map_err(|e| ToolError::new("internal", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use fuli_domain::{QuoteRef, TargetKind};
    use fuli_ipc::tools::TOOL_RECALL;
    use fuli_store::{EpisodeStart, KnowledgeInput};
    use serde_json::json;

    #[test]
    fn a_bot_finds_its_projects_memory_and_reads_one_piece_in_full() {
        let app = app("recall");
        let (project_id, _) = shop_with_mira(&app);
        let (mine, theirs) = {
            let store = app.store();
            let other = store.create_project("Blog", "").unwrap();
            let mine = store
                .save_knowledge(&KnowledgeInput {
                    project_id: Some(project_id.clone()),
                    title: "Deploy script".into(),
                    body: "Run deploy.sh from the release branch.".into(),
                    ..Default::default()
                })
                .unwrap();
            let theirs = store
                .save_knowledge(&KnowledgeInput {
                    project_id: Some(other.id),
                    title: "Deploy script of the blog".into(),
                    body: "Push to pages.".into(),
                    ..Default::default()
                })
                .unwrap();
            // A bot said it while answering; the piece rests on those words.
            let turn = store
                .begin_episode(&EpisodeStart {
                    client_id: "codex".into(),
                    session_id: "s9".into(),
                    prompt: "how do we deploy".into(),
                    ..Default::default()
                })
                .unwrap();
            store
                .finish_episode(
                    "codex",
                    "s9",
                    "Run deploy.sh from the release branch.",
                    &[],
                    None,
                )
                .unwrap();
            let said = QuoteRef {
                episode_id: turn.id,
                text: "Run deploy.sh from the release branch.".into(),
            };
            store
                .add_evidence(TargetKind::Knowledge, &mine.id, &[said])
                .unwrap();
            (mine.id, theirs.id)
        };

        let found = bot_call(&app, TOOL_RECALL, json!({"query": "deploy script"})).unwrap();
        let ids: Vec<&str> = found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [mine.as_str()]);

        let piece = bot_call(&app, TOOL_RECALL, json!({"id": mine})).unwrap();
        assert_eq!(piece["body"], "Run deploy.sh from the release branch.");
        assert_eq!(
            piece["evidence"],
            json!([{"text": "Run deploy.sh from the release branch.", "said_by": "bot"}]),
            "a bot reading it sees whose words it rests on"
        );
        let (code, _) = bot_call(&app, TOOL_RECALL, json!({"id": theirs})).unwrap_err();
        assert_eq!(
            code, "not_found",
            "another project's memory is out of reach"
        );

        // The person's window sees every project.
        let all = window_call(&app, TOOL_RECALL, json!({"query": "deploy script"})).unwrap();
        assert_eq!(all["hits"].as_array().unwrap().len(), 2);
        assert_eq!(
            window_call(&app, TOOL_RECALL, json!({"id": theirs})).unwrap()["title"],
            "Deploy script of the blog"
        );

        let (code, _) = bot_call(&app, TOOL_RECALL, json!({})).unwrap_err();
        assert_eq!(code, "invalid");

        // Reading the whole piece is a use; the search that found it handed its body over too.
        let stored = app.store().get_knowledge(&mine).unwrap().unwrap();
        assert_eq!(stored.recall_count, 2);
    }

    #[test]
    fn knowing_an_id_does_not_reach_another_projects_habit_workflow_or_document() {
        use fuli_domain::{HabitScope, SourceKind};
        use fuli_store::{HabitInput, SourceDocInput, WorkflowInput};

        let app = app("recall-reach");
        shop_with_mira(&app);
        let (habit, workflow, doc, other_bots_habit) = {
            let store = app.store();
            let blog = store.create_project("Blog", "").unwrap();
            let otto = store.create_bot("Otto", "", "en", None).unwrap();
            let habit = store
                .save_habit(&HabitInput {
                    scope: HabitScope::Project,
                    scope_id: blog.id.clone(),
                    key: "post.length".into(),
                    content: "Posts stay under 800 words.".into(),
                    ..Default::default()
                })
                .unwrap();
            let other_bots_habit = store
                .save_habit(&HabitInput {
                    scope: HabitScope::Bot,
                    scope_id: otto.id.clone(),
                    key: "reply.style".into(),
                    content: "Otto answers in rhyme.".into(),
                    ..Default::default()
                })
                .unwrap();
            let workflow = store
                .save_workflow(&WorkflowInput {
                    project_id: Some(blog.id.clone()),
                    title: "Publish a post".into(),
                    steps: vec!["proofread".into(), "push".into()],
                    ..Default::default()
                })
                .unwrap();
            let source = store
                .create_source(Some(&blog.id), "Blog notes", SourceKind::Feishu, &json!({}))
                .unwrap();
            let (doc, _) = store
                .upsert_source_doc(
                    &source.id,
                    &SourceDocInput {
                        uri: "https://example.test/blog/style".into(),
                        title: "Style".into(),
                        body: "Short words.".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            (habit.id, workflow.id, doc.id, other_bots_habit.id)
        };
        for id in [&habit, &workflow, &doc, &other_bots_habit] {
            let (code, _) = bot_call(&app, TOOL_RECALL, json!({"id": id})).unwrap_err();
            assert_eq!(code, "not_found", "{id} is out of a Shop bot's reach");
            assert!(window_call(&app, TOOL_RECALL, json!({"id": id})).is_ok());
        }
        // Source documents are tried by id too.
        assert_eq!(
            window_call(&app, TOOL_RECALL, json!({"id": doc})).unwrap()["title"],
            "Style"
        );
    }

    #[test]
    fn an_unfiled_turn_or_workflow_read_by_id_stays_out_of_a_projects_bot_reach() {
        use fuli_store::WorkflowInput;

        let app = app("recall-unfiled");
        let (_, mira) = shop_with_mira(&app);
        let (turn, own_turn, workflow, own_workflow) = {
            let store = app.store();
            let turn = |session: &str, bot: Option<&str>| {
                let turn = store
                    .begin_episode(&EpisodeStart {
                        client_id: "dsh".into(),
                        session_id: session.into(),
                        bot_id: bot.map(str::to_string),
                        prompt: "where do the invoices live".into(),
                        ..Default::default()
                    })
                    .unwrap();
                store
                    .finish_episode("dsh", session, "In the drawer.", &[], None)
                    .unwrap();
                turn.id
            };
            let workflow = |bot: Option<&str>| {
                store
                    .save_workflow(&WorkflowInput {
                        bot_id: bot.map(str::to_string),
                        title: "File the invoices".into(),
                        steps: vec!["open the drawer".into()],
                        ..Default::default()
                    })
                    .unwrap()
                    .id
            };
            (
                turn("u1", None),
                turn("u2", Some(&mira)),
                workflow(None),
                workflow(Some(&mira)),
            )
        };
        for id in [&turn, &workflow] {
            let (code, _) = bot_call(&app, TOOL_RECALL, json!({"id": id})).unwrap_err();
            assert_eq!(code, "not_found", "{id} is unfiled, not the Shop's");
            assert!(window_call(&app, TOOL_RECALL, json!({"id": id})).is_ok());
            // A bot working in no project reaches it, as search lets it.
            let outside = call_as(
                &app,
                "mcp",
                "dsh",
                None,
                "/elsewhere",
                TOOL_RECALL,
                json!({"id": id}),
            );
            assert!(outside.is_ok(), "{outside:?}");
        }
        // The bot's own turn and its own workflow stay its own.
        for id in [&own_turn, &own_workflow] {
            assert!(bot_call(&app, TOOL_RECALL, json!({"id": id})).is_ok());
        }
    }

    #[test]
    fn a_long_turn_read_by_id_comes_as_its_start_and_end_with_the_cut_marked_and_no_secret() {
        let app = app("recall-long");
        let (shop, _) = shop_with_mira(&app);
        let turn = {
            let store = app.store();
            let turn = store
                .begin_episode(&EpisodeStart {
                    client_id: "codex".into(),
                    session_id: "s1".into(),
                    project_id: Some(shop),
                    prompt: "use ghp_abcdefghijklmnopqrstuvwxyz0123456789 to push".into(),
                    ..Default::default()
                })
                .unwrap();
            let reply = format!(
                "{}{}{}",
                "a".repeat(10_000),
                "b".repeat(30_000),
                "c".repeat(8_000)
            );
            let added = format!(
                "read in: token ghp_zyxwvutsrqponmlkjihgfedcba9876543210 {}",
                "d".repeat(20_000)
            );
            store
                .add_to_open_episode("codex", "s1", &added, "")
                .unwrap();
            store
                .finish_episode("codex", "s1", &reply, &[], None)
                .unwrap();
            turn.id
        };
        let piece = bot_call(&app, TOOL_RECALL, json!({"id": turn})).unwrap();
        // What the client added is cut the same way and leaves without secrets too.
        let added = piece["added"].as_str().unwrap();
        assert!(added.starts_with("read in: token "), "{added:.80}");
        assert!(!added.contains("ghp_zyxwvutsrqponmlkjihgfedcba9876543210"));
        assert!(added.contains("characters left out"));
        let reply = piece["reply"].as_str().unwrap();
        assert!(reply.starts_with(&"a".repeat(super::HEAD_CHARS)));
        assert!(reply.ends_with(&"c".repeat(super::TAIL_CHARS)));
        assert!(
            reply.contains("[… 42000 of 48000 characters left out …]"),
            "the cut and the whole size are named"
        );
        assert!(
            !piece["prompt"]
                .as_str()
                .unwrap()
                .contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789")
        );
    }

    #[test]
    fn the_person_on_the_command_line_sees_every_project_unless_naming_one() {
        let app = app("recall-cli");
        let (shop, _) = shop_with_mira(&app);
        {
            let store = app.store();
            let blog = store.create_project("Blog", "").unwrap();
            for (project, title) in [
                (&shop, "Deploy script"),
                (&blog.id, "Deploy script of the blog"),
            ] {
                store
                    .save_knowledge(&KnowledgeInput {
                        project_id: Some(project.clone()),
                        title: title.into(),
                        body: "Run it.".into(),
                        ..Default::default()
                    })
                    .unwrap();
            }
        }
        let from_shop_folder = |arguments: serde_json::Value| {
            call_as(
                &app,
                "cli",
                "cli",
                None,
                "/work/shop",
                TOOL_RECALL,
                arguments,
            )
            .unwrap()
        };
        let all = from_shop_folder(json!({"query": "deploy script"}));
        assert_eq!(all["hits"].as_array().unwrap().len(), 2);
        let named = from_shop_folder(json!({"query": "deploy script", "project": "Shop"}));
        assert_eq!(named["hits"].as_array().unwrap().len(), 1);
    }
}
