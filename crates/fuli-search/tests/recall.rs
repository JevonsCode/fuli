//! Recall against a real (in-memory) store. Synthetic data only.

use fuli_domain::{
    EdgeKind, EpisodeOrigin, EvidenceStatus, HabitAuthority, HabitScope, HitKind, KnowledgeStatus,
    RecallScope, TargetKind,
};
use fuli_search::{RecallRequest, recall};
use fuli_store::{EpisodeStart, HabitInput, KnowledgeInput, Store};

fn knowledge(store: &Store, project: Option<&str>, title: &str, body: &str) -> String {
    store
        .save_knowledge(&KnowledgeInput {
            project_id: project.map(str::to_string),
            title: title.into(),
            body: body.into(),
            ..Default::default()
        })
        .unwrap()
        .id
}

fn scope(project: Option<&str>, bot: Option<&str>) -> RecallScope {
    RecallScope {
        project_id: project.map(str::to_string),
        bot_id: bot.map(str::to_string),
        kinds: vec![],
    }
}

fn ids(store: &Store, query: &str, scope: RecallScope) -> Vec<String> {
    let mut ids: Vec<String> = recall(store, &RecallRequest::for_bot(query, scope))
        .unwrap()
        .hits
        .into_iter()
        .map(|h| h.id)
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_bot_sees_its_project_the_global_pieces_and_its_own_notes_and_nothing_else() {
    let store = Store::open_in_memory().unwrap();
    let p1 = store.create_project("alpha", "").unwrap().id;
    let p2 = store.create_project("beta", "").unwrap().id;
    let b1 = store.create_bot("ada", "", "zh-CN", None).unwrap().id;
    let b2 = store.create_bot("bob", "", "zh-CN", None).unwrap().id;

    let mine = knowledge(&store, Some(&p1), "发版流程", "alpha 发版前先跑端到端测试");
    let other = knowledge(&store, Some(&p2), "发版流程", "beta 直接发版");
    let global = knowledge(&store, None, "发版规矩", "发版前通知所有人");
    let note = store
        .save_bot_memory(&b1, None, "发版小抄", "ada 自己记的发版命令", false)
        .unwrap()
        .id;

    let mut expected = vec![mine.clone(), global.clone(), note.clone()];
    expected.sort();
    assert_eq!(ids(&store, "发版", scope(Some(&p1), Some(&b1))), expected);

    let seen_by_bob = ids(&store, "发版", scope(Some(&p1), Some(&b2)));
    assert!(
        !seen_by_bob.contains(&note),
        "another bot's notes stay private"
    );
    assert!(!seen_by_bob.contains(&other));

    // Outside any project and without a name: only what belongs to everyone.
    assert_eq!(ids(&store, "发版", scope(None, None)), vec![global.clone()]);

    // The person's own window sees everything.
    let mut request = RecallRequest::for_bot("发版", scope(None, None));
    request.for_bot = false;
    assert_eq!(recall(&store, &request).unwrap().hits.len(), 4);
}

#[test]
fn bodies_stop_at_the_size_budget_and_the_rest_come_as_titles() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    for n in 0..6 {
        knowledge(
            &store,
            Some(&p),
            &format!("部署手册 {n}"),
            &format!("部署步骤 {n}：{}", "x".repeat(900)),
        );
    }
    let mut request = RecallRequest::for_bot("部署手册", scope(Some(&p), None));
    request.limit = 4;
    request.budget_bytes = 2000;
    let result = recall(&store, &request).unwrap();

    assert_eq!(result.hits.len(), 4);
    assert_eq!(result.omitted, 2);
    let with_body = result.hits.iter().filter(|h| h.body.is_some()).count();
    assert_eq!(with_body, 2, "two bodies of about 900 bytes fit in 2000");
    assert!(result.bytes <= 2000);
    assert_eq!(
        result.bytes,
        result
            .hits
            .iter()
            .filter_map(|h| h.body.as_deref())
            .map(str::len)
            .sum::<usize>()
    );
    assert!(result.hits.iter().all(|h| !h.title.is_empty()));
}

#[test]
fn the_result_says_whether_it_is_enough() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let run = |query: &str| {
        recall(
            &store,
            &RecallRequest::for_bot(query, scope(Some(&p), None)),
        )
        .unwrap()
    };

    let nothing = run("回滚步骤");
    assert_eq!(nothing.status, EvidenceStatus::Insufficient);
    assert!(nothing.hits.is_empty());
    assert!(nothing.note.contains("Nothing matched"));

    let a = knowledge(
        &store,
        Some(&p),
        "测试环境地址",
        "测试环境在 staging.example.test",
    );
    assert_eq!(
        run("测试环境的地址是什么").status,
        EvidenceStatus::Sufficient
    );

    let partial = run("测试环境的地址和数据库口令");
    assert_eq!(partial.status, EvidenceStatus::Partial);
    assert!(partial.note.contains("数据库口令"), "{}", partial.note);

    let b = knowledge(
        &store,
        Some(&p),
        "测试环境地址（旧）",
        "测试环境在 old.example.test",
    );
    store
        .add_edge(
            TargetKind::Knowledge,
            &a,
            TargetKind::Knowledge,
            &b,
            EdgeKind::ConflictsWith,
            "",
        )
        .unwrap();
    let conflicting = run("测试环境地址");
    assert_eq!(conflicting.status, EvidenceStatus::Conflicting);
    let first = conflicting.hits.iter().find(|h| h.id == a).unwrap();
    let second = conflicting.hits.iter().find(|h| h.id == b).unwrap();
    assert_eq!(first.conflicts_with, vec![b.clone()]);
    assert_eq!(second.conflicts_with, vec![a.clone()]);
}

#[test]
fn only_what_is_in_effect_comes_back() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let active = knowledge(&store, Some(&p), "缓存策略", "缓存十分钟");
    store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            status: KnowledgeStatus::Pending,
            title: "缓存策略（待定）".into(),
            body: "缓存一小时".into(),
            ..Default::default()
        })
        .unwrap();
    let retired = knowledge(&store, Some(&p), "缓存策略（作废）", "不缓存");
    store
        .retire_knowledge(&retired, "不再这样做", "human", None)
        .unwrap();

    let habit = |key: &str, authority| {
        store
            .save_habit(&HabitInput {
                scope: HabitScope::Project,
                scope_id: p.clone(),
                key: key.into(),
                content: "缓存相关的改动要先说明影响".into(),
                authority,
                ..Default::default()
            })
            .unwrap()
            .id
    };
    let stated = habit("cache.changes", HabitAuthority::HumanExplicit);
    habit("cache.guess", HabitAuthority::AiProposal);

    let mut expected = vec![active, stated];
    expected.sort();
    assert_eq!(ids(&store, "缓存", scope(Some(&p), None)), expected);
}

#[test]
fn raw_words_are_searched_only_when_asked_for() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    store
        .begin_episode(&EpisodeStart {
            client_id: "claude-code".into(),
            session_id: "s1".into(),
            project_id: Some(p.clone()),
            prompt: "帮我看一下限流阈值".into(),
            origin: EpisodeOrigin::User,
            ..Default::default()
        })
        .unwrap();
    store
        .finish_episode("claude-code", "s1", "限流阈值现在是每秒 50 次", &[], None)
        .unwrap();

    assert!(ids(&store, "限流阈值", scope(Some(&p), None)).is_empty());

    let named = RecallScope {
        project_id: Some(p.clone()),
        bot_id: None,
        kinds: vec![HitKind::Episode],
    };
    let result = recall(&store, &RecallRequest::for_bot("限流阈值", named)).unwrap();
    assert_eq!(result.hits.len(), 1);
    let body = result.hits[0].body.as_deref().unwrap();
    assert!(
        body.contains("帮我看一下限流阈值") && body.contains("每秒 50 次"),
        "{body}"
    );
}

#[test]
fn being_recalled_is_counted_on_knowledge() {
    let store = Store::open_in_memory().unwrap();
    let id = knowledge(&store, None, "日志位置", "日志在 logs 目录");
    let run = || {
        recall(
            &store,
            &RecallRequest::for_bot("日志位置", scope(None, None)),
        )
        .unwrap()
    };
    run();
    run();
    let stored = store.get_knowledge(&id).unwrap().unwrap();
    assert_eq!(stored.recall_count, 2);
    assert!(stored.last_recalled_at.is_some());
}
