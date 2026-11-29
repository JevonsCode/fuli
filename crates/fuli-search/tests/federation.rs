use std::cell::RefCell;

use fuli_domain::{
    DegradedReason, KbItemStatus, KbItemType, KbSourceKind, KbSourceStatus, MountScope,
};
use fuli_search::{
    ExternalCandidate, FederatedBatch, FederatedRequest, FederationPort, SearchOptions,
    search_knowledge, search_knowledge_federated,
};
use fuli_store::{FuliStore, SourceDocInput, UpsertKbItemInput};
use serde_json::json;

fn curated(store: &FuliStore, kb_id: &str, title: &str, body: &str, evidence: serde_json::Value) {
    store
        .upsert_kb_item(UpsertKbItemInput {
            id: None,
            kb_id: kb_id.into(),
            stable_key: None,
            item_type: KbItemType::Runbook,
            status: KbItemStatus::Confirmed,
            lang: "zh-CN".into(),
            translation_of_id: None,
            title: title.into(),
            body: body.into(),
            context_summary: String::new(),
            aliases: vec![],
            evidence,
            change_reason: "seed".into(),
            changed_by: "test".into(),
        })
        .unwrap();
}

fn doc(rel: &str, title: &str, body: &str) -> SourceDocInput {
    SourceDocInput {
        uri: format!("file:///vault/{rel}"),
        rel_path: rel.into(),
        title: title.into(),
        body: body.into(),
        content_hash: body.into(),
        links: vec![],
        author: String::new(),
        updated_at: String::new(),
    }
}

fn opts(agent_id: &str, q: &str) -> SearchOptions {
    SearchOptions {
        query: q.into(),
        agent_id: Some(agent_id.into()),
        ..Default::default()
    }
}

#[test]
fn cached_source_hits_are_scoped_cited_and_lose_ties_to_curated() {
    let store = FuliStore::open_in_memory().unwrap();
    let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
    let primary = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
    curated(
        &store,
        &primary.id,
        "发版流程",
        "先跑单测再推 tag",
        json!({}),
    );

    let (kb, _) = store
        .create_kb_source(
            "团队笔记",
            KbSourceKind::LocalMarkdown,
            &json!({"path": "/vault"}),
        )
        .unwrap();
    store
        .upsert_source_doc(
            &kb.id,
            &doc("Saturn/release.md", "发版流程", "先跑单测再推 tag"),
        )
        .unwrap();
    store
        .upsert_source_doc(
            &kb.id,
            &doc("Other/release.md", "发版流程", "别的项目的发版"),
        )
        .unwrap();
    let scope = MountScope {
        path_globs: vec!["Saturn".into()],
        roots: vec![],
    };
    store
        .mount_source_to_agent(&agent.id, &kb.id, &scope)
        .unwrap();

    let res = search_knowledge(&store, &opts(&agent.id, "发版流程"), None).unwrap();
    assert_eq!(res.hits.len(), 2, "{:#?}", res.hits);
    assert!(res.hits[0].source.is_none(), "curated wins the tie");
    let ext = &res.hits[1];
    let src = ext.source.as_ref().unwrap();
    assert_eq!(src.uri, "file:///vault/Saturn/release.md");
    assert_eq!(
        src.citation(),
        "[本地笔记: 发版流程](file:///vault/Saturn/release.md)"
    );
    assert!(res.degraded_sources.is_empty());
    // External text never becomes a curated item.
    assert!(store.list_kb_items(Some(&kb.id), None).unwrap().is_empty());

    // Another project without the mount sees nothing from the source.
    let other = store.create_agent("Jupiter", "", "zh-CN", "").unwrap();
    let res2 = search_knowledge(&store, &opts(&other.id, "发版流程"), None).unwrap();
    assert!(res2.hits.iter().all(|h| h.source.is_none()));
}

struct MockPort {
    batch: FederatedBatch,
    seen: RefCell<Vec<FederatedRequest>>,
}

impl FederationPort for MockPort {
    fn search(&self, requests: &[FederatedRequest], _q: &[String], _k: usize) -> FederatedBatch {
        self.seen.borrow_mut().extend_from_slice(requests);
        self.batch.clone()
    }
}

fn cand(kb_id: &str, uri: &str, title: &str, score: f64) -> ExternalCandidate {
    ExternalCandidate {
        kb_id: kb_id.into(),
        uri: uri.into(),
        title: title.into(),
        snippet: "摘要".into(),
        score,
        updated_at: String::new(),
        author: String::new(),
    }
}

#[test]
fn federated_sources_merge_dedupe_degrade_and_mark_reauth() {
    let store = FuliStore::open_in_memory().unwrap();
    let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
    let primary = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
    // The human already saved one Feishu page as curated knowledge.
    curated(
        &store,
        &primary.id,
        "预发布端口",
        "预发布环境固定 8443",
        json!({"source_uri": "https://x.feishu.cn/wiki/SAVED"}),
    );
    let (fs, _) = store
        .create_kb_source("飞书 Wiki", KbSourceKind::Feishu, &json!({}))
        .unwrap();
    let (fs2, _) = store
        .create_kb_source("飞书 Wiki 2", KbSourceKind::Feishu, &json!({}))
        .unwrap();
    let (nt, _) = store
        .create_kb_source("Notion", KbSourceKind::Notion, &json!({}))
        .unwrap();
    let scope = MountScope {
        path_globs: vec![],
        roots: vec!["SPACE1".into()],
    };
    store
        .mount_source_to_agent(&agent.id, &fs.id, &scope)
        .unwrap();
    store
        .mount_source_to_agent(&agent.id, &fs2.id, &MountScope::default())
        .unwrap();
    store
        .mount_source_to_agent(&agent.id, &nt.id, &MountScope::default())
        .unwrap();

    let port = MockPort {
        batch: FederatedBatch {
            hits: vec![
                cand(&fs.id, "https://x.feishu.cn/wiki/A", "端口说明", 0.9),
                cand(&fs2.id, "https://x.feishu.cn/wiki/A", "端口说明", 0.4),
                cand(&fs.id, "https://x.feishu.cn/wiki/SAVED", "预发布端口", 1.0),
            ],
            failed: vec![(nt.id.clone(), DegradedReason::NeedsReauth)],
            answered: vec![fs.id.clone(), fs2.id.clone()],
        },
        seen: RefCell::new(vec![]),
    };
    let res = search_knowledge_federated(
        &store,
        &opts(&agent.id, "预发布 端口"),
        None,
        None,
        Some(&port),
    )
    .unwrap();

    let uris: Vec<&str> = res
        .hits
        .iter()
        .filter_map(|h| h.source.as_ref().map(|s| s.uri.as_str()))
        .collect();
    assert_eq!(
        uris,
        vec!["https://x.feishu.cn/wiki/A"],
        "deduped, saved one dropped"
    );
    assert!(res.hits[0].source.is_none(), "curated first");
    assert_eq!(res.degraded_sources.len(), 1);
    assert_eq!(res.degraded_sources[0].kb_name, "Notion");
    assert_eq!(res.degraded_sources[0].reason, DegradedReason::NeedsReauth);
    assert_eq!(
        store.get_kb_source(&nt.id).unwrap().unwrap().status,
        KbSourceStatus::NeedsReauth
    );
    let seen = port.seen.borrow();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen.iter().find(|r| r.kb_id == fs.id).unwrap().scope, scope);
    // Secrets are never part of what the port receives from the store.
    assert!(
        seen.iter()
            .all(|r| !r.source.config.to_string().contains("token"))
    );
}

#[test]
fn search_without_connector_layer_still_answers_and_reports_sources() {
    let store = FuliStore::open_in_memory().unwrap();
    let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
    let primary = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
    curated(&store, &primary.id, "发版流程", "先跑单测", json!({}));
    let (nt, _) = store
        .create_kb_source("Notion", KbSourceKind::Notion, &json!({}))
        .unwrap();
    store
        .mount_source_to_agent(&agent.id, &nt.id, &MountScope::default())
        .unwrap();
    let res = search_knowledge(&store, &opts(&agent.id, "发版"), None).unwrap();
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.degraded_sources[0].reason, DegradedReason::Unsupported);
}

#[test]
fn external_hits_respect_byte_budget_and_overflow_titles() {
    let store = FuliStore::open_in_memory().unwrap();
    let agent = store.create_agent("Saturn", "", "zh-CN", "").unwrap();
    let (kb, _) = store
        .create_kb_source("笔记", KbSourceKind::LocalMarkdown, &json!({}))
        .unwrap();
    for i in 0..8 {
        store
            .upsert_source_doc(
                &kb.id,
                &doc(
                    &format!("n{i}.md"),
                    &format!("部署 {i}"),
                    &"部署步骤说明".repeat(80),
                ),
            )
            .unwrap();
    }
    store
        .mount_source_to_agent(&agent.id, &kb.id, &MountScope::default())
        .unwrap();
    let mut o = opts(&agent.id, "部署");
    o.byte_budget = Some(1500);
    let res = search_knowledge(&store, &o, None).unwrap();
    assert!(res.budget.used_bytes <= 1500 || res.hits.len() == 1);
    assert!(!res.budget.complete);
    assert!(!res.more_titles.is_empty());
}
