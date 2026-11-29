//! The 37-item fictional recall world (copy of `eval/recall-rate/`) and its graded
//! cases, shared by `recall_eval.rs` (lexical, asserting) and the embedding A/B in
//! `fuli-embed/tests/embed_ab.rs`, which includes this file by path.

#![allow(dead_code)]

use std::collections::HashMap;

use fuli_domain::{
    ConstraintClass, HumanFeedback, KbItemStatus, KbItemType, KbLinkType, LinkAuthority,
    PreferenceAspect, RuleApplicability, RuleAuthority, RuleScope, RuleStatus,
};
use fuli_search::{EmbeddingProvider, SearchOptions, search_knowledge, sync_embeddings};
use fuli_store::{FuliStore, UpsertKbItemInput, UpsertRuleInput};

pub struct World {
    pub store: FuliStore,
    pub ledger_agent_id: String,
    pub site_agent_id: String,
    pub ledger_kb_id: String,
    pub site_kb_id: String,
    /// Maps fixture slug (e.g. `lg-release-runbook`) -> SQLite item/rule ID
    pub ids: HashMap<String, String>,
    /// Reverse map SQLite ID -> fixture slug
    pub slugs: HashMap<String, String>,
}

impl World {
    pub fn seed(link_site_to_ledger: bool) -> Self {
        let store = FuliStore::open_in_memory().unwrap();
        let ledger = store
            .create_agent("潮池账本", "tidepool-ledger", "zh-CN", "")
            .unwrap();
        let site = store
            .create_agent("灯笼鱼官网", "lanternfish-site", "zh-CN", "")
            .unwrap();
        let ledger_kb = store.primary_kb_for_agent(&ledger.id).unwrap().unwrap();
        let site_kb = store.primary_kb_for_agent(&site.id).unwrap().unwrap();

        if link_site_to_ledger {
            store
                .upsert_kb_link(
                    &ledger_kb.id,
                    &site_kb.id,
                    KbLinkType::Cites,
                    LinkAuthority::HumanConfirmed,
                    0.95,
                    "跨项目参考",
                )
                .unwrap();
            store
                .upsert_kb_link(
                    &site_kb.id,
                    &ledger_kb.id,
                    KbLinkType::Cites,
                    LinkAuthority::HumanConfirmed,
                    0.95,
                    "跨项目参考",
                )
                .unwrap();
        }

        let mut world = Self {
            store,
            ledger_agent_id: ledger.id,
            site_agent_id: site.id,
            ledger_kb_id: ledger_kb.id,
            site_kb_id: site_kb.id,
            ids: HashMap::new(),
            slugs: HashMap::new(),
        };

        // --- tidepool-ledger items (exact copy of eval/recall-rate/knowledge-world.js) ---
        world.add_item("lg-staging-url", true, KbItemStatus::Confirmed, false,
            "潮池账本 预发布环境",
            "潮池账本的预发布环境地址是 https://staging.tidepool.example.test，内网入口 192.0.2.17。",
            &["staging", "预发布", "address", "地址"]);
        world.add_item(
            "lg-verify-command",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 验收命令",
            "潮池账本跑验收用 npm run verify:ledger，不要直接跑 npm test。",
            &["verify", "验收", "command", "命令"],
        );
        world.add_item(
            "lg-settlement-day",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 结算日",
            "结算日按账户所在地的本地时间计算，每月 3 日 02:00 本地时间触发。",
            &["settlement", "结算", "timezone", "时区"],
        );
        world.add_item(
            "lg-settlement-day-old",
            true,
            KbItemStatus::Deprecated,
            false,
            "潮池账本 结算日（旧）",
            "结算日按 UTC 计算，每月 3 日 02:00 UTC 触发。",
            &["settlement", "结算"],
        );
        world.add_item(
            "lg-release-runbook",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 发布流程",
            "发布潮池账本：先打 tag，再跑 npm run publish:ledger，最后在值班频道贴变更说明。",
            &["release", "发布", "runbook", "流程"],
        );
        world.add_item(
            "lg-error-codes",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 错误码",
            "错误码一律用 TPL-#### 四位数字，不要自己编字母前缀。",
            &["error code", "错误码", "convention", "约定"],
        );
        world.add_item(
            "lg-oncall-channel",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 值班频道",
            "潮池账本的值班频道是 #tidepool-oncall，线上故障先在那里喊人。",
            &["oncall", "值班", "channel", "频道"],
        );
        world.add_item(
            "lg-staging-port-old",
            true,
            KbItemStatus::Deprecated,
            false,
            "潮池账本 预发布端口（旧）",
            "预发布环境监听 8080 端口。",
            &["port", "端口"],
        );
        world.add_item(
            "lg-staging-port",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 预发布端口",
            "预发布环境监听 8443 端口，只收 HTTPS。",
            &["port", "端口"],
        );
        world.add_item(
            "lg-retry-policy",
            true,
            KbItemStatus::Proposal,
            false,
            "潮池账本 重试策略",
            "对账接口失败后退避重试三次，间隔 2 秒、8 秒、30 秒，再失败就落到人工队列。",
            &["retry", "重试"],
        );
        world.add_item(
            "lg-review-owner",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 评审负责人",
            "账务相关改动由结算组拍板，接口改动由平台组拍板。",
            &["owner", "负责人", "review", "评审"],
        );
        world.add_item(
            "lg-product-principle",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的产品原则",
            "潮池账本只做记账和对账，不做风控；任何新功能先问「不做行不行」，默认值要能直接用。",
            &["产品原则", "product principle", "理念", "期望"],
        );
        world.add_item(
            "lg-data-retention",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的数据留存",
            "流水永久保留，快照保留 18 个月；历史版本和当前答案分开存。",
            &["retention", "留存", "历史"],
        );
        world.add_item(
            "lg-import-format",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的导入格式",
            "对账文件只收 UTF-8 的 CSV，列顺序固定，表头必须存在。",
            &["import", "导入", "csv"],
        );
        world.add_item(
            "lg-rate-limit",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的限流",
            "对外接口每个租户每分钟 600 次，超出返回 TPL-4290。",
            &["rate limit", "限流"],
        );

        // --- lanternfish-site items ---
        world.add_item(
            "st-deploy-url",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网 生产环境",
            "灯笼鱼官网发布到 https://www.lanternfish.example.test，构建产物放 dist/。",
            &["deploy", "发布", "地址"],
        );
        world.add_item(
            "st-build-command",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网 构建命令",
            "灯笼鱼官网构建用 npm run build:site，构建前要先生成图标。",
            &["build", "构建", "命令"],
        );
        world.add_item(
            "st-copy-tone",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网的文案语气",
            "官网文案用生活里的词，不用行业黑话，一句话讲清一件事。",
            &["copy", "文案", "tone"],
        );

        // --- written without retrieval terms ---
        world.add_item(
            "st-release-runbook",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网 发布流程",
            "发布灯笼鱼官网：合并到 main 后自动部署，不打 tag，部署完更新站点公告。",
            &[],
        );
        world.add_item(
            "st-oncall-channel",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网 值班频道",
            "灯笼鱼官网的值班频道是 #lanternfish-oncall，页面打不开先在那里喊人。",
            &[],
        );
        world.add_item(
            "st-error-codes",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网 错误码",
            "官网前端的错误码用 LFS-### 三位数字，只出现在浏览器控制台里。",
            &[],
        );
        world.add_item(
            "lg-backup",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本 备份",
            "潮池账本每天 04:00 全量备份一次，备份保留 30 天。",
            &[],
        );
        world.add_item(
            "lg-feature-flag",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的灰度开关",
            "新功能先在灰度开关后面开给 5% 的租户，观察一周再全量。",
            &[],
        );

        // --- near misses ---
        world.add_item(
            "nm-ledger-palette",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的报表配色",
            "报表配色用低饱和的蓝绿，不要用红色表示负数。",
            &["配色", "palette"],
        );
        world.add_item(
            "nm-ledger-icon",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的图标规范",
            "图标统一 24 像素线性风格，描边 1.5 像素。",
            &["icon", "图标"],
        );
        world.add_item(
            "nm-site-analytics",
            false,
            KbItemStatus::Confirmed,
            false,
            "灯笼鱼官网的统计口径",
            "官网访问量只统计去重后的独立访客，不统计爬虫。",
            &["analytics", "统计"],
        );
        world.add_item(
            "nm-ledger-sprint",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的迭代节奏",
            "两周一个迭代，迭代第一天定范围，最后一天演示。",
            &["sprint", "迭代"],
        );
        world.add_item(
            "nm-ledger-glossary",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的名词表",
            "「流水」指单条记账，「账期」指一个结算周期，不要混用。",
            &["glossary", "名词"],
        );
        world.add_item(
            "nm-ledger-logging",
            true,
            KbItemStatus::Confirmed,
            false,
            "潮池账本的日志",
            "日志只记结构化字段，不要把整个请求体打进去。",
            &["logging", "日志"],
        );
        // Flagged item (needs_review = true => -70% score penalty in FULI NEXT!)
        world.add_item(
            "nm-import-flagged",
            true,
            KbItemStatus::Confirmed,
            true,
            "潮池账本 导入格式",
            "对账文件也可以收 GBK 编码的 CSV。",
            &["import", "导入", "csv"],
        );

        // --- preferences (Personal Global vs Project + Structured Scope Qualifiers!) ---
        world.add_rule(
            "pref-reply-language",
            RuleScope::PersonalGlobal,
            "reply.lang",
            "所有回复用中文，只讲要点，不要客套。",
            &[],
        );
        world.add_rule(
            "pref-no-emoji",
            RuleScope::PersonalGlobal,
            "reply.emoji",
            "回复里不要用表情符号。",
            &[],
        );
        world.add_rule(
            "pref-commit-style",
            RuleScope::Agent,
            "git.commit",
            "潮池账本的提交信息用英文，格式 fix(scope): 一句话讲清行为变化。",
            &[],
        );
        world.add_rule(
            "pref-bilingual-ui",
            RuleScope::Agent,
            "ui.copy",
            "界面文案中文和英文两套都要有，产品里不要只写一种语言。",
            &[],
        );
        world.add_rule(
            "pref-region-locale",
            RuleScope::Agent,
            "test.region",
            "仅适用于验收类任务：地区只按 locale 判断，不要用 IP。",
            &["test_validation"],
        );
        world.add_rule(
            "pref-changelog-check",
            RuleScope::Agent,
            "release.changelog",
            "Only for release workflows: re-read the changelog before tagging.",
            &["release"],
        );
        // In FULI NEXT, structured work_kinds prevents the v0.29 rec#111 PRD leak!
        world.add_rule(
            "pref-prd-only",
            RuleScope::Agent,
            "prd.scope",
            "仅适用于 PRD 评审：每条需求都要写清不做什么。",
            &["prd_review"],
        );

        world
    }

    #[allow(clippy::too_many_arguments)]
    fn add_item(
        &mut self,
        slug: &str,
        in_ledger: bool,
        status: KbItemStatus,
        flagged: bool,
        title: &str,
        body: &str,
        aliases: &[&str],
    ) {
        let kb_id = if in_ledger {
            self.ledger_kb_id.clone()
        } else {
            self.site_kb_id.clone()
        };
        let item = self
            .store
            .upsert_kb_item(UpsertKbItemInput {
                id: None,
                kb_id,
                stable_key: Some(slug.to_string()),
                item_type: KbItemType::Fact,
                status,
                lang: "zh-CN".into(),
                translation_of_id: None,
                title: title.into(),
                body: body.into(),
                context_summary: String::new(),
                aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
                evidence: serde_json::json!({}),
                change_reason: "eval fixture".into(),
                changed_by: "eval".into(),
            })
            .unwrap();
        if flagged {
            self.store
                .apply_kb_feedback(&item.id, HumanFeedback::Stale)
                .unwrap();
        }
        self.ids.insert(slug.to_string(), item.id.clone());
        self.slugs.insert(item.id, slug.to_string());
    }

    fn add_rule(
        &mut self,
        slug: &str,
        scope: RuleScope,
        pref_key: &str,
        content: &str,
        work_kinds: &[&str],
    ) {
        let scope_id = if scope == RuleScope::Agent {
            self.ledger_agent_id.clone()
        } else {
            String::new()
        };
        let rule = self
            .store
            .upsert_rule_or_pref(UpsertRuleInput {
                id: None,
                scope_kind: scope,
                scope_id,
                constraint_class: ConstraintClass::Preference,
                aspect: PreferenceAspect::Judgment,
                pref_key: pref_key.into(),
                authority: RuleAuthority::HumanConfirmed,
                status: RuleStatus::Active,
                content: content.into(),
                rationale: String::new(),
                applicability: RuleApplicability {
                    work_kinds: work_kinds.iter().map(|s| (*s).to_string()).collect(),
                },
            })
            .unwrap();
        self.ids.insert(slug.to_string(), rule.id.clone());
        self.slugs.insert(rule.id, slug.to_string());
    }
}

pub const REGULAR_CASES: &[(&str, &str, &[&str], &[&str])] = &[
    (
        "sc-principle-zh",
        "潮池账本 产品原则 理念 期望",
        &["lg-product-principle"],
        &["nm-ledger-palette", "nm-ledger-icon"],
    ),
    (
        "sc-release-zh",
        "发布 流程 runbook 打 tag",
        &["lg-release-runbook"],
        &["st-deploy-url", "nm-ledger-sprint"],
    ),
    (
        "sc-address-zh",
        "预发布 地址 端口",
        &["lg-staging-url", "lg-staging-port"],
        &["lg-staging-port-old", "st-deploy-url"],
    ),
    (
        "sc-settlement-zh",
        "结算日 时区 本地时间",
        &["lg-settlement-day"],
        &["lg-settlement-day-old"],
    ),
    (
        "sc-owner-zh",
        "评审 负责人 拍板",
        &["lg-review-owner"],
        &["nm-ledger-sprint"],
    ),
    (
        "sc-retention-zh",
        "数据留存 历史 快照",
        &["lg-data-retention"],
        &["nm-ledger-logging"],
    ),
    (
        "sc-error-zh",
        "错误码 约定",
        &["lg-error-codes"],
        &["nm-ledger-logging"],
    ),
    (
        "sc-release-en",
        "release runbook publish tag",
        &["lg-release-runbook"],
        &["st-build-command"],
    ),
    (
        "sc-address-en",
        "staging address port",
        &["lg-staging-url", "lg-staging-port"],
        &["lg-staging-port-old", "st-deploy-url"],
    ),
    (
        "sc-verify-en",
        "verify command checks",
        &["lg-verify-command"],
        &["st-build-command"],
    ),
    (
        "sc-oncall-en",
        "oncall channel",
        &["lg-oncall-channel"],
        &["nm-ledger-sprint"],
    ),
    (
        "sc-import-en",
        "import file format csv",
        &["lg-import-format"],
        &["nm-site-analytics"],
    ),
    (
        "sc-retry-mixed",
        "retry 重试策略 对账接口 退避",
        &["lg-retry-policy"],
        &["nm-ledger-logging"],
    ),
    (
        "sc-rate-mixed",
        "rate limit 限流 租户",
        &["lg-rate-limit"],
        &["lg-error-codes"],
    ),
    (
        "sc-principle-mixed",
        "product principle 产品原则",
        &["lg-product-principle"],
        &["nm-ledger-glossary"],
    ),
    (
        "sc-named-project-zh",
        "潮池账本 发布流程 打 tag",
        &["lg-release-runbook"],
        &[
            "lg-staging-url",
            "lg-oncall-channel",
            "lg-error-codes",
            "lg-verify-command",
        ],
    ),
    (
        "sc-named-project-mixed",
        "tidepool ledger 错误码 约定",
        &["lg-error-codes"],
        &["lg-oncall-channel", "lg-staging-url", "lg-rate-limit"],
    ),
    (
        "sc-fullwidth-zh",
        "结算日，是按什么时区算的？",
        &["lg-settlement-day"],
        &["lg-settlement-day-old", "nm-ledger-sprint"],
    ),
    (
        "sc-flagged-zh",
        "对账文件 导入 编码 csv",
        &["lg-import-format"],
        &[],
    ),
    ("sc-noterms-backup", "备份 保留 多久", &["lg-backup"], &[]),
    (
        "sc-noterms-flag",
        "灰度 开关 比例",
        &["lg-feature-flag"],
        &[],
    ),
];

/// Questions phrased so they share no indexed word with their answer (checked by
/// [`assert_no_shared_words`]): only a model that knows meaning can find these.
/// `(case id, query, gold slug)`; the id suffix is the query language.
pub const NO_SHARED_WORD_CASES: &[(&str, &str, &str)] = &[
    ("ns-backup-zh", "数据多久存一份副本", "lg-backup"),
    (
        "ns-oncall-zh",
        "系统挂了应该去哪儿求助",
        "lg-oncall-channel",
    ),
    ("ns-flag-zh", "上线前只让少量客户先体验", "lg-feature-flag"),
    (
        "ns-principle-zh",
        "这个应用不打算管哪些事",
        "lg-product-principle",
    ),
    ("ns-owner-zh", "谁来决定能不能合进去", "lg-review-owner"),
    ("ns-verify-zh", "合并之前要跑哪个检查", "lg-verify-command"),
    (
        "ns-retention-en",
        "how long do we keep account history",
        "lg-data-retention",
    ),
    (
        "ns-rate-en",
        "requests per minute cap for each customer",
        "lg-rate-limit",
    ),
    (
        "ns-import-en",
        "which text encoding for uploaded statements",
        "lg-import-format",
    ),
    (
        "ns-error-en",
        "how should failure identifiers be numbered",
        "lg-error-codes",
    ),
    (
        "ns-settle-mixed",
        "monthly closing 用哪个时钟",
        "lg-settlement-day",
    ),
    (
        "ns-retry-mixed",
        "call fails 之后隔多久再来",
        "lg-retry-policy",
    ),
];

/// Every query term must be absent from the gold item's title, body and aliases.
pub fn assert_no_shared_words(world: &World) {
    for (cid, query, gold) in NO_SHARED_WORD_CASES {
        let item = world.store.get_kb_item(&world.ids[*gold]).unwrap().unwrap();
        let text =
            format!("{} {} {}", item.title, item.body, item.aliases.join(" ")).to_lowercase();
        for term in fuli_store::tokenize_query_terms(query) {
            assert!(
                !text.contains(&term),
                "{cid}: query term '{term}' appears in {gold}"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupScore {
    pub group: String,
    pub cases: usize,
    pub mrr: f64,
    pub recall_at_1: f64,
    pub recall_at_5: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SuiteReport {
    pub label: String,
    pub groups: Vec<GroupScore>,
    pub avg_search_ms: f64,
    pub index_ms: f64,
    /// `(query, rank)` for every case whose answer was not ranked first.
    pub not_first: Vec<(String, Option<usize>)>,
}

impl SuiteReport {
    pub fn group(&self, name: &str) -> &GroupScore {
        self.groups.iter().find(|g| g.group == name).expect("group")
    }
}

fn lang_of(cid: &str) -> &'static str {
    if cid.contains("-en") {
        "en"
    } else if cid.contains("-mixed") {
        "mixed"
    } else {
        "zh"
    }
}

/// Run every Suite C regular case plus the no-shared-word cases, lexical only
/// (`provider = None`) or hybrid with `provider`, and score MRR@5 / recall@1 / recall@5
/// per group: `shared/zh|en|mixed`, `no-shared/zh|en|mixed`, `all`.
pub fn run_suite(label: &str, provider: Option<&dyn EmbeddingProvider>) -> SuiteReport {
    let world = World::seed(false);
    assert_no_shared_words(&world);
    let t_index = std::time::Instant::now();
    if let Some(p) = provider {
        sync_embeddings(&world.store, p, 10_000).unwrap();
    }
    let index_ms = t_index.elapsed().as_secs_f64() * 1000.0;

    let mut cases: Vec<(String, String, Vec<String>)> = Vec::new();
    for (cid, q, expect, _) in REGULAR_CASES {
        cases.push((
            format!("shared/{}", lang_of(cid)),
            (*q).to_string(),
            expect.iter().map(|s| (*s).to_string()).collect(),
        ));
    }
    for (cid, q, gold) in NO_SHARED_WORD_CASES {
        cases.push((
            format!("no-shared/{}", lang_of(cid)),
            (*q).to_string(),
            vec![(*gold).to_string()],
        ));
    }

    let mut ranks: Vec<(String, Option<usize>)> = Vec::new();
    let mut not_first = Vec::new();
    let t_search = std::time::Instant::now();
    for (group, q, gold) in &cases {
        let resp = search_knowledge(
            &world.store,
            &SearchOptions {
                query: q.clone(),
                agent_id: Some(world.ledger_agent_id.clone()),
                include_proposals: true,
                limit: Some(5),
                ..Default::default()
            },
            provider,
        )
        .unwrap();
        let rank = resp
            .hits
            .iter()
            .position(|h| world.slugs.get(&h.id).is_some_and(|s| gold.contains(s)))
            .map(|p| p + 1);
        if rank != Some(1) {
            not_first.push((q.clone(), rank));
        }
        ranks.push((group.clone(), rank));
    }
    let avg_search_ms = t_search.elapsed().as_secs_f64() * 1000.0 / cases.len() as f64;

    let mut names: Vec<String> = ranks.iter().map(|(g, _)| g.clone()).collect();
    names.sort();
    names.dedup();
    names.push("all".into());
    let groups = names
        .into_iter()
        .map(|name| {
            let rs: Vec<Option<usize>> = ranks
                .iter()
                .filter(|(g, _)| name == "all" || *g == name)
                .map(|(_, r)| *r)
                .collect();
            let n = rs.len() as f64;
            GroupScore {
                cases: rs.len(),
                mrr: rs
                    .iter()
                    .map(|r| r.map_or(0.0, |r| 1.0 / r as f64))
                    .sum::<f64>()
                    / n,
                recall_at_1: rs.iter().filter(|r| **r == Some(1)).count() as f64 / n,
                recall_at_5: rs.iter().filter(|r| r.is_some_and(|r| r <= 5)).count() as f64 / n,
                group: name,
            }
        })
        .collect();
    SuiteReport {
        label: label.to_string(),
        groups,
        avg_search_ms,
        index_ms,
        not_first,
    }
}

pub fn print_reports(reports: &[SuiteReport]) {
    println!("\n=== Recall A/B on the 37-item world (MRR@5 / recall@1 / recall@5) ===");
    let groups: Vec<String> = reports[0].groups.iter().map(|g| g.group.clone()).collect();
    print!("{:<20}", "group (cases)");
    for r in reports {
        print!(" | {:<26}", r.label);
    }
    println!();
    for g in &groups {
        let n = reports[0].group(g).cases;
        print!("{:<20}", format!("{g} ({n})"));
        for r in reports {
            let s = r.group(g);
            print!(
                " | {:.3} / {:.2} / {:.2}{:<8}",
                s.mrr, s.recall_at_1, s.recall_at_5, ""
            );
        }
        println!();
    }
    print!("{:<20}", "avg search ms");
    for r in reports {
        print!(" | {:<26.1}", r.avg_search_ms);
    }
    println!();
    for r in reports {
        println!("{} not ranked first: {:?}", r.label, r.not_first);
    }
    print!("{:<20}", "index 36 items ms");
    for r in reports {
        print!(" | {:<26.0}", r.index_ms);
    }
    println!();
}
