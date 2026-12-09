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
fn the_result_says_what_it_found_and_which_words_nothing_mentions() {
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
    assert!(
        nothing.note.contains("kinds [\"episode\"]"),
        "a miss names where else to look: {}",
        nothing.note
    );

    let a = knowledge(
        &store,
        Some(&p),
        "测试环境地址",
        "测试环境在 staging.example.test",
    );
    let found = run("测试环境的地址");
    assert_eq!(found.status, EvidenceStatus::Found);
    assert!(found.not_mentioned.is_empty());
    assert!(found.note.is_empty(), "{}", found.note);

    let partly = run("测试环境的地址，数据库口令");
    assert_eq!(partly.status, EvidenceStatus::Found);
    assert_eq!(partly.not_mentioned, vec!["数据库口令".to_string()]);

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
        .add_to_open_episode(
            "claude-code",
            "s1",
            "附加：限流配置文件 token ghp_zyxwvutsrqponmlkjihgfedcba9876543210",
            "",
        )
        .unwrap();
    store
        .finish_episode(
            "claude-code",
            "s1",
            "限流阈值现在是每秒 50 次，口令 ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            &[],
            None,
        )
        .unwrap();

    let default = recall(
        &store,
        &RecallRequest::for_bot("限流阈值", scope(Some(&p), None)),
    )
    .unwrap();
    assert!(default.hits.is_empty());
    // The miss points at the turn without handing its words over.
    assert_eq!(default.recent_turns.len(), 1);
    assert_eq!(default.recent_turns[0].kind, HitKind::Episode);
    assert!(default.recent_turns[0].body.is_none());
    assert_eq!(default.recent_turns[0].by, "claude-code");

    let named = RecallScope {
        project_id: Some(p.clone()),
        bot_id: None,
        kinds: vec![HitKind::Episode],
    };
    let result = recall(&store, &RecallRequest::for_bot("限流阈值", named.clone())).unwrap();
    assert_eq!(result.hits.len(), 1);
    assert!(result.recent_turns.is_empty());
    assert_eq!(result.hits[0].updated.len(), "2026-12-06".len());
    let body = result.hits[0].body.as_deref().unwrap();
    assert!(
        body.contains("prompt: 帮我看一下限流阈值")
            && body.contains("reply: 限流阈值现在是每秒 50 次"),
        "{body}"
    );
    assert!(
        !body.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "raw words leave with secrets blanked out: {body}"
    );
    assert!(
        body.contains("added by the client: 附加：限流配置文件")
            && !body.contains("ghp_zyxwvutsrqponmlkjihgfedcba9876543210"),
        "what the client added comes named apart, secrets blanked out: {body}"
    );

    // Past conversation was searched and still nothing: the clients' own sessions are next.
    let missed = recall(&store, &RecallRequest::for_bot("发票模板", named)).unwrap();
    assert!(missed.note.contains("session.find"), "{}", missed.note);
}

#[test]
fn being_recalled_is_counted_only_when_the_words_were_handed_over() {
    let store = Store::open_in_memory().unwrap();
    let id = knowledge(&store, None, "日志位置", "日志在 logs 目录");
    let run = |query: &str, budget_bytes: usize| {
        let mut request = RecallRequest::for_bot(query, scope(None, None));
        request.budget_bytes = budget_bytes;
        recall(&store, &request).unwrap()
    };
    run("日志位置", 4096);
    run("日志位置", 4096);
    // Sent as a title only: not a use.
    assert!(run("日志位置", 0).hits[0].body.is_none());
    let stored = store.get_knowledge(&id).unwrap().unwrap();
    assert_eq!(stored.recall_count, 2);
    assert!(stored.last_recalled_at.is_some());
}

#[test]
fn a_question_about_something_not_stored_returns_at_most_three_titles_and_no_body() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    for (title, body) in [
        ("Font licence", "We do ship only open fonts."),
        ("Background colour", "We do not use red for the background."),
        ("Release notes", "Write the notes the way we talk."),
        ("Office hours", "We do answer the phone before noon."),
        ("Lunch", "The team eats at one; we do not book."),
    ] {
        knowledge(&store, Some(&p), title, body);
    }
    let result = recall(
        &store,
        &RecallRequest::for_bot(
            "how do we roll back the payment service",
            scope(Some(&p), None),
        ),
    )
    .unwrap();
    assert!(result.hits.len() <= 3, "{:?}", result.hits);
    assert!(!result.hits.is_empty(), "filler words still match a few");
    assert!(result.omitted >= 2);
    assert_eq!(result.bytes, 0);
    assert!(result.hits.iter().all(|h| h.body.is_none()));
    assert_eq!(result.status, EvidenceStatus::Insufficient);
    assert!(result.note.contains("none of the words"), "{}", result.note);
}

#[test]
fn a_match_far_weaker_than_the_best_comes_as_a_title_only() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let strong = knowledge(
        &store,
        Some(&p),
        "Staging deploy address",
        "Deploy staging to staging.example.test; the staging address never changes.",
    );
    let weak = knowledge(
        &store,
        Some(&p),
        "Team lunch",
        &format!(
            "{} Someone once asked about an address for the lunch place.",
            "We eat together on Fridays and talk about anything at all. ".repeat(20)
        ),
    );
    let result = recall(
        &store,
        &RecallRequest::for_bot("staging deploy address", scope(Some(&p), None)),
    )
    .unwrap();
    let find = |id: &str| result.hits.iter().find(|h| h.id == id).unwrap();
    assert!(find(&strong).body.is_some());
    assert!(find(&weak).body.is_none(), "kept, but by title only");
    assert_eq!(result.status, EvidenceStatus::Found);
}

#[test]
fn a_lookup_leaves_out_the_habits_start_has_already_ruled_out() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let habit = |scope: HabitScope, scope_id: &str, key: &str, content: &str| {
        store
            .save_habit(&HabitInput {
                scope,
                scope_id: scope_id.into(),
                key: key.into(),
                content: content.into(),
                ..Default::default()
            })
            .unwrap()
            .id
    };
    let global = habit(HabitScope::Global, "", "reply.style", "回复写长一点");
    let project = habit(HabitScope::Project, &p, "reply.style", "回复只讲要点");
    let found = ids(&store, "回复", scope(Some(&p), None));
    assert_eq!(found, vec![project.clone()]);
    assert!(!found.contains(&global), "the narrower habit wins");

    // Two wordings in one range are the person's to settle: both come back, marked.
    let other = habit(HabitScope::Project, &p, "reply.style", "回复先给结论");
    let result = recall(
        &store,
        &RecallRequest::for_bot("回复", scope(Some(&p), None)),
    )
    .unwrap();
    assert_eq!(result.status, EvidenceStatus::Conflicting);
    let first = result.hits.iter().find(|h| h.id == project).unwrap();
    assert_eq!(first.conflicts_with, vec![other.clone()]);
}

#[test]
fn a_hit_says_when_it_changed_who_wrote_it_and_whether_it_waits_for_checking() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let id = knowledge(&store, Some(&p), "构建命令", "构建用 make build");
    let result = recall(
        &store,
        &RecallRequest::for_bot("构建命令", scope(Some(&p), None)),
    )
    .unwrap();
    let hit = &result.hits[0];
    assert_eq!(hit.updated.len(), "2026-12-06".len());
    assert_eq!(hit.by, "person");
    assert!(!hit.review);

    store.set_knowledge_needs_review(&id, true).unwrap();
    let result = recall(
        &store,
        &RecallRequest::for_bot("构建命令", scope(Some(&p), None)),
    )
    .unwrap();
    assert!(result.hits[0].review);
    assert!(
        result.note.contains("Marked for checking") && result.note.contains(&id),
        "{}",
        result.note
    );
}

#[test]
fn a_piece_found_by_its_other_language_name_is_not_called_loosely_related() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    let id = store
        .save_knowledge(&KnowledgeInput {
            project_id: Some(p.clone()),
            title: "发版流程".into(),
            body: "先跑端到端测试再打 tag".into(),
            aliases: vec!["release".into(), "release process".into()],
            ..Default::default()
        })
        .unwrap()
        .id;
    let result = recall(
        &store,
        &RecallRequest::for_bot("release process", scope(Some(&p), None)),
    )
    .unwrap();
    assert_eq!(result.status, EvidenceStatus::Found, "{}", result.note);
    assert_eq!(result.hits[0].id, id);
    assert!(result.hits[0].body.is_some());
    assert!(result.not_mentioned.is_empty());
}

#[test]
fn a_long_body_whose_only_match_is_past_8_kb_is_not_judged_a_miss() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    // About 10 KB of other words, then the one the question asks about.
    let body = format!(
        "{}Payments roll back with rollback.sh.",
        "Check the config and the deps before each deploy. ".repeat(200)
    );
    assert!(body.find("rollback").unwrap() > 8 * 1024);
    let id = knowledge(&store, Some(&p), "Deploy handbook", &body);
    let result = recall(
        &store,
        &RecallRequest::for_bot("rollback", scope(Some(&p), None)),
    )
    .unwrap();
    assert_eq!(result.status, EvidenceStatus::Found, "{}", result.note);
    assert_eq!(result.hits[0].id, id);
    assert!(result.note.contains("read it by id"), "{}", result.note);
}

#[test]
fn a_body_held_back_for_size_still_answers_and_points_at_reading_by_id() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    // About 4,500 bytes: over the whole budget, so it is sent as a title only.
    let body = format!(
        "{}出了问题先回滚到上一个 tag。",
        "部署前要检查配置和依赖。".repeat(120)
    );
    let id = knowledge(&store, Some(&p), "部署手册", &body);
    let result = recall(
        &store,
        &RecallRequest::for_bot("回滚", scope(Some(&p), None)),
    )
    .unwrap();
    assert_eq!(result.status, EvidenceStatus::Found, "{}", result.note);
    assert_eq!(result.hits[0].id, id);
    assert!(result.hits[0].body.is_none(), "too large for the budget");
    assert!(result.note.contains("read by id"), "{}", result.note);
    // The bot was not handed the word; the note says where it is.
    assert_eq!(result.not_mentioned, vec!["回滚".to_string()]);
}

#[test]
fn a_turn_is_judged_on_all_of_it_and_sent_cut_short() {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("alpha", "").unwrap().id;
    store
        .begin_episode(&EpisodeStart {
            client_id: "claude-code".into(),
            session_id: "s1".into(),
            project_id: Some(p.clone()),
            prompt: "说一下部署的事".into(),
            origin: EpisodeOrigin::User,
            ..Default::default()
        })
        .unwrap();
    let reply = format!("{}最后，回滚用上一个 tag。", "部署要先看配置。".repeat(200));
    store
        .finish_episode("claude-code", "s1", &reply, &[], None)
        .unwrap();
    let named = RecallScope {
        project_id: Some(p.clone()),
        bot_id: None,
        kinds: vec![HitKind::Episode],
    };
    let result = recall(&store, &RecallRequest::for_bot("回滚", named)).unwrap();
    assert_eq!(result.status, EvidenceStatus::Found, "{}", result.note);
    let body = result.hits[0].body.as_deref().unwrap();
    assert!(body.ends_with('…') && !body.contains("回滚"), "cut short");
    assert!(result.note.contains("read by id"), "{}", result.note);
}
