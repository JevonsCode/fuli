//! Outside sources that are asked live (Feishu, Notion) during a lookup.
//!
//! They answer over the network, so they are asked before the tool call takes the
//! database: a slow source must never hold up a hook or another client's call. The
//! database is taken only to see which sources apply, and again afterwards to note which
//! of them need authorizing again.

use fuli_connectors::{ConnectorFederation, DegradedReason, FederatedBatch};
use fuli_domain::{
    EvidenceStatus, HitKind, RECALL_BUDGET_BYTES, RecallHit, RecallResult, Source, SourceMode,
    SourceStatus,
};
use fuli_ipc::tools::TOOL_RECALL;
use fuli_search::DEFAULT_LIMIT;
use fuli_store::{ProjectFilter, Store};

use crate::app::App;
use crate::calls::clip_chars;
use crate::context;
use crate::tools::{Source as Caller, ToolCall, args};

/// A live source's snippet is cut to this; the whole page is one link away.
const SNIPPET_CHARS: usize = 600;

/// What the live sources said for one lookup.
#[derive(Debug, Default)]
pub struct LiveAnswer {
    pub hits: Vec<RecallHit>,
    /// One plain line per source that could not answer.
    pub notes: Vec<String>,
    needs_reauth: Vec<String>,
    recovered: Vec<String>,
}

/// Asks the live sources this lookup may see. `None` when the call is not a lookup that
/// names outside sources, or no live source applies.
pub fn ask(app: &App, call: &ToolCall, caller: Caller) -> Option<LiveAnswer> {
    if call.tool != TOOL_RECALL || args::given(&call.arguments, "id").is_some() {
        return None;
    }
    let query = args::given(&call.arguments, "query")?;
    let named = args::list(&call.arguments, "kinds")
        .iter()
        .any(|k| HitKind::parse(k) == Some(HitKind::SourceDoc));
    if !named {
        return None;
    }
    let sources = sources_in_reach(app, call, caller)?;
    let (ready, waiting): (Vec<Source>, Vec<Source>) = sources
        .into_iter()
        .partition(|s| s.status != SourceStatus::NeedsReauth);
    let mut answer = LiveAnswer {
        notes: waiting
            .iter()
            .map(|s| note(&s.name, DegradedReason::NeedsReauth))
            .collect(),
        ..LiveAnswer::default()
    };
    if !ready.is_empty() {
        let limit = args::number(&call.arguments, "limit").unwrap_or(DEFAULT_LIMIT);
        let batch =
            ConnectorFederation::new(app.secrets()).search(&ready, &[query.to_string()], limit);
        answer.take(&ready, batch);
    }
    (!answer.hits.is_empty() || !answer.notes.is_empty()).then_some(answer)
}

/// The live sources of the caller's project plus the global ones. The person sees every
/// project's unless they name one.
fn sources_in_reach(app: &App, call: &ToolCall, caller: Caller) -> Option<Vec<Source>> {
    let store = app.store();
    let project_id = if caller.is_person() {
        match args::given(&call.arguments, "project") {
            Some(named) => Some(
                store
                    .get_project(named)
                    .ok()
                    .flatten()
                    .or_else(|| store.find_project_by_name(named).ok().flatten())?
                    .id,
            ),
            None => None,
        }
    } else {
        let ctx = context::resolve(
            app,
            &store,
            &call.caller.client,
            call.caller.session_id.as_deref(),
            &call.caller.cwd,
        )
        .ok()?;
        ctx.project_id().map(str::to_string)
    };
    let filter = match (project_id, caller.is_person()) {
        (Some(id), _) => ProjectFilter::ProjectOrGlobal(id),
        (None, true) => ProjectFilter::Any,
        (None, false) => ProjectFilter::Global,
    };
    let live: Vec<Source> = store
        .list_sources(&filter)
        .ok()?
        .into_iter()
        .filter(|s| s.mode == SourceMode::Federated)
        .collect();
    (!live.is_empty()).then_some(live)
}

fn note(source_name: &str, reason: DegradedReason) -> String {
    format!("{source_name}：{}", reason.label_zh())
}

impl LiveAnswer {
    fn take(&mut self, asked: &[Source], batch: FederatedBatch) {
        let source = |id: &str| asked.iter().find(|s| s.id == id);
        for hit in batch.hits {
            let Some(from) = source(&hit.source_id) else {
                continue;
            };
            self.hits.push(RecallHit {
                kind: HitKind::SourceDoc,
                id: hit.uri.clone(),
                title: hit.title,
                body: Some(clip_chars(&hit.snippet, SNIPPET_CHARS)),
                score: hit.score.clamp(0.0, 1.0),
                project_id: from.project_id.clone(),
                updated: hit
                    .updated_at
                    .get(..10)
                    .unwrap_or(&hit.updated_at)
                    .to_string(),
                by: hit.author,
                review: false,
                conflicts_with: Vec::new(),
                cite: format!("[{}: {}]({})", from.kind.cite_label(), from.name, hit.uri),
                aliases: Vec::new(),
            });
        }
        for (id, reason) in batch.failed {
            if let Some(from) = source(&id) {
                self.notes.push(note(&from.name, reason));
            }
            if reason == DegradedReason::NeedsReauth {
                self.needs_reauth.push(id);
            }
        }
        for id in batch.answered {
            if source(&id).is_some_and(|s| s.status != SourceStatus::Ok) {
                self.recovered.push(id);
            }
        }
    }

    /// Notes on each source how this round went, so the window can say which need
    /// authorizing again. A source removed in the meantime is skipped.
    pub fn record(&self, store: &Store) {
        for id in &self.needs_reauth {
            let _ = store.set_source_status(
                id,
                SourceStatus::NeedsReauth,
                DegradedReason::NeedsReauth.label_zh(),
            );
        }
        for id in &self.recovered {
            let _ = store.set_source_status(id, SourceStatus::Ok, "");
        }
    }

    /// Puts the live hits after what the local memory found, inside the same size budget
    /// (past it they come as titles with their link), and says which sources could not
    /// answer.
    pub fn add_to(&self, found: &mut RecallResult) {
        if !self.hits.is_empty() && found.status == EvidenceStatus::Insufficient {
            // The local miss note no longer holds: something did answer.
            found.status = EvidenceStatus::Found;
            found.note.clear();
        }
        for hit in &self.hits {
            let mut hit = hit.clone();
            let size = hit.body.as_deref().map_or(0, str::len);
            if found.bytes + size <= RECALL_BUDGET_BYTES {
                found.bytes += size;
            } else {
                hit.body = None;
            }
            found.hits.push(hit);
        }
        if !self.notes.is_empty() {
            let said = self.notes.join("；");
            found.note = match found.note.is_empty() {
                true => said,
                false => format!("{}；{said}", found.note),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fuli_connectors::ExternalCandidate;
    use fuli_domain::SourceKind;

    fn source(id: &str, name: &str, status: SourceStatus) -> Source {
        Source {
            id: id.into(),
            project_id: Some("p1".into()),
            name: name.into(),
            kind: SourceKind::Feishu,
            config: serde_json::json!({}),
            secret_ref: format!("source:{id}"),
            mode: SourceMode::Federated,
            cursor: String::new(),
            status,
            status_note: String::new(),
            last_ok_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn nothing_found() -> RecallResult {
        RecallResult {
            status: EvidenceStatus::Insufficient,
            hits: Vec::new(),
            omitted: 0,
            bytes: 0,
            not_mentioned: Vec::new(),
            recent_turns: Vec::new(),
            note: "nothing matched".into(),
        }
    }

    fn candidate(title: &str, snippet: &str) -> ExternalCandidate {
        ExternalCandidate {
            source_id: "a".into(),
            uri: format!("https://example.test/wiki/{title}"),
            title: title.into(),
            snippet: snippet.into(),
            score: 0.5,
            updated_at: "2026-11-30T08:00:00Z".into(),
            author: "Wiki editor".into(),
        }
    }

    #[test]
    fn live_snippets_are_clipped_and_counted_inside_the_size_budget() {
        let mut answer = LiveAnswer::default();
        answer.take(
            &[source("a", "团队 Wiki", SourceStatus::Ok)],
            FederatedBatch {
                hits: vec![
                    candidate("long", &"长".repeat(5000)),
                    candidate("short", "先跑单测"),
                ],
                failed: Vec::new(),
                answered: vec!["a".into()],
            },
        );
        let long = answer.hits[0].body.as_deref().unwrap();
        assert_eq!(long.chars().count(), SNIPPET_CHARS);
        assert_eq!(answer.hits[0].updated, "2026-11-30");
        assert_eq!(answer.hits[0].by, "Wiki editor");

        let mut found = nothing_found();
        found.bytes = RECALL_BUDGET_BYTES - 100;
        answer.add_to(&mut found);
        assert!(
            found.hits[0].body.is_none(),
            "past the budget: title and link only"
        );
        assert!(found.hits[1].body.is_some());
        assert!(found.bytes <= RECALL_BUDGET_BYTES);
    }

    #[test]
    fn live_hits_join_the_result_and_failed_sources_are_named() {
        let asked = [
            source("a", "团队 Wiki", SourceStatus::Error),
            source("b", "产品文档", SourceStatus::Ok),
        ];
        let mut answer = LiveAnswer::default();
        answer.take(
            &asked,
            FederatedBatch {
                hits: vec![ExternalCandidate {
                    source_id: "a".into(),
                    uri: "https://example.test/wiki/release".into(),
                    title: "发版流程".into(),
                    snippet: "先跑单测再推 tag".into(),
                    score: 1.4,
                    updated_at: String::new(),
                    author: String::new(),
                }],
                failed: vec![("b".into(), DegradedReason::NeedsReauth)],
                answered: vec!["a".into()],
            },
        );
        assert_eq!(answer.hits.len(), 1);
        assert_eq!(answer.hits[0].score, 1.0, "scores stay within 0..=1");
        assert_eq!(
            answer.hits[0].cite,
            "[飞书: 团队 Wiki](https://example.test/wiki/release)"
        );
        assert_eq!(answer.notes, vec!["产品文档：需要重新授权".to_string()]);
        assert_eq!(answer.needs_reauth, vec!["b".to_string()]);
        assert_eq!(answer.recovered, vec!["a".to_string()], "it answers again");

        let mut found = nothing_found();
        answer.add_to(&mut found);
        assert_eq!(found.status, EvidenceStatus::Found);
        assert_eq!(found.hits[0].title, "发版流程");
        assert_eq!(found.bytes, "先跑单测再推 tag".len());
        // The local "nothing matched" no longer holds once a source answered.
        assert_eq!(found.note, "产品文档：需要重新授权");
    }

    #[test]
    fn a_round_with_only_failures_leaves_the_status_alone() {
        let mut answer = LiveAnswer::default();
        answer.take(
            &[source("a", "团队 Wiki", SourceStatus::Ok)],
            FederatedBatch {
                hits: Vec::new(),
                failed: vec![("a".into(), DegradedReason::Timeout)],
                answered: Vec::new(),
            },
        );
        let mut found = nothing_found();
        found.note.clear();
        answer.add_to(&mut found);
        assert_eq!(found.status, EvidenceStatus::Insufficient);
        assert_eq!(found.note, "团队 Wiki：响应太慢，这次先跳过");
        assert!(answer.needs_reauth.is_empty());
    }

    /// No test here lets a source be asked for real: the only live source is one that
    /// waits for a new sign-in, which is reported without going to the network.
    #[test]
    fn live_sources_are_asked_only_when_a_lookup_names_outside_sources() {
        use crate::tools::testing::{app, bot_call, shop_with_mira};
        use fuli_ipc::tools::{TOOL_RECALL, TOOL_SAVE};
        use fuli_ipc::{Caller as IpcCaller, TraceCtx};
        use serde_json::json;

        let app = app("live-gate");
        let (project_id, _) = shop_with_mira(&app);
        let wiki = {
            let store = app.store();
            let wiki = store
                .create_source(
                    Some(&project_id),
                    "团队 Wiki",
                    SourceKind::Feishu,
                    &json!({}),
                )
                .unwrap();
            store
                .set_source_status(&wiki.id, SourceStatus::NeedsReauth, "")
                .unwrap();
            let other = store.create_project("Other", "").unwrap();
            store
                .create_source(Some(&other.id), "别的项目", SourceKind::Notion, &json!({}))
                .unwrap();
            wiki
        };
        let lookup = |tool: &str, arguments: serde_json::Value| ToolCall {
            tool: tool.into(),
            arguments,
            caller: IpcCaller {
                client: "claude-code".into(),
                session_id: Some("s1".into()),
                session_hint: None,
                cwd: "/work/shop".into(),
                fuli_internal: false,
            },
            trace: TraceCtx::default(),
            source: String::new(),
        };

        let plain = lookup(TOOL_RECALL, json!({"query": "发版"}));
        assert!(ask(&app, &plain, Caller::Bot).is_none());
        let by_id = lookup(TOOL_RECALL, json!({"id": "x", "kinds": ["source_doc"]}));
        assert!(ask(&app, &by_id, Caller::Bot).is_none());
        let other_tool = lookup(TOOL_SAVE, json!({"query": "发版", "kinds": ["source_doc"]}));
        assert!(ask(&app, &other_tool, Caller::Bot).is_none());

        let named = lookup(
            TOOL_RECALL,
            json!({"query": "发版", "kinds": ["source_doc"]}),
        );
        let answer = ask(&app, &named, Caller::Bot).unwrap();
        assert!(answer.hits.is_empty());
        assert_eq!(
            answer.notes,
            vec!["团队 Wiki：需要重新授权".to_string()],
            "its own project's source only"
        );

        // The bot is told in the lookup's own answer.
        let found = bot_call(
            &app,
            TOOL_RECALL,
            json!({"query": "发版", "kinds": ["source_doc"]}),
        )
        .unwrap();
        assert!(
            found["note"]
                .as_str()
                .unwrap()
                .contains("团队 Wiki：需要重新授权"),
            "{found}"
        );
        assert_eq!(
            app.store().get_source(&wiki.id).unwrap().unwrap().status,
            SourceStatus::NeedsReauth
        );
    }
}
