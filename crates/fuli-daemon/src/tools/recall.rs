//! `fuli_recall`: look something up, or read one piece in full.

use serde_json::Value;

use fuli_domain::{HitKind, RECALL_BUDGET_BYTES, RecallScope, TargetKind};
use fuli_search::{DEFAULT_LIMIT, RecallRequest, recall};

use super::{Env, Outcome, ToolError, ToolResult, args, said};

/// Tried in this order when a piece is asked for by id without saying its kind.
const KINDS_BY_ID: [HitKind; 5] = [
    HitKind::Knowledge,
    HitKind::Habit,
    HitKind::Workflow,
    HitKind::BotMemory,
    HitKind::Episode,
];

pub fn run(env: &Env<'_>) -> ToolResult {
    let kinds: Vec<HitKind> = args::list(env.args, "kinds")
        .iter()
        .filter_map(|k| HitKind::parse(k))
        .collect();
    if let Some(id) = args::given(env.args, "id") {
        return read_one(env, &kinds, id);
    }
    let query = args::required(env.args, "query")?;
    // The person sees every project unless they name one; a bot sees its own.
    let project_id = match env.source.is_person() {
        true => args::project(env, env.args, "project")?.map(|p| p.id),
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
    let note = format!("{} found, {}", found.hits.len(), found.status);
    Ok(Outcome::noted(full(&found)?, note))
}

fn read_one(env: &Env<'_>, kinds: &[HitKind], id: &str) -> ToolResult {
    let order: &[HitKind] = if kinds.is_empty() {
        &KINDS_BY_ID
    } else {
        kinds
    };
    for kind in order {
        if let Some(piece) = read_kind(env, *kind, id)? {
            return Ok(Outcome::noted(piece, format!("read one {kind}")));
        }
    }
    Err(ToolError::not_found(format!(
        "nothing with id {id} is in reach here"
    )))
}

/// One piece in full, when it exists and the caller may see it: a bot reads its own
/// project's memory, global memory, and its own notes.
fn read_kind(env: &Env<'_>, kind: HitKind, id: &str) -> Result<Option<Value>, ToolError> {
    let store = env.store;
    let in_reach = |project_id: Option<&str>| {
        env.source.is_person() || project_id.is_none() || project_id == env.ctx.project_id()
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
            Ok(Some(piece))
        }
        HitKind::Habit => store.get_habit(id)?.map(|h| full(&h)).transpose(),
        HitKind::Workflow => store
            .get_workflow(id)?
            .filter(|w| in_reach(w.project_id.as_deref()))
            .map(|w| full(&w))
            .transpose(),
        HitKind::BotMemory => store
            .get_bot_memory(id)?
            .filter(|n| env.source.is_person() || Some(n.bot_id.as_str()) == env.ctx.bot_id())
            .map(|n| full(&n))
            .transpose(),
        HitKind::Episode => store
            .get_episode(id)?
            .filter(|t| in_reach(t.project_id.as_deref()))
            .map(|t| full(&t))
            .transpose(),
        HitKind::SourceDoc => store.get_source_doc(id)?.map(|d| full(&d)).transpose(),
    }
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
    }
}
