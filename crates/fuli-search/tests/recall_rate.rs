//! Recall rate: how often the right piece reaches a bot, and what comes with it.
//!
//! A fictional personal space with two projects. Every case states its right answer, so
//! a number here means "the right thing arrived", not "something arrived". Nothing names
//! a real person, project, host or path: addresses use example.test and 192.0.2.0/24.
//!
//! `cargo test -p fuli-search --test recall_rate -- --nocapture` prints the table.
//!
//! What this ruler cannot say: the world is small (a few dozen pieces), so competition is
//! light, and the questions were written by someone who knew the answers. It shows that
//! the real recall code agrees with the written answers on this world, and which way a
//! change moves the numbers. It does not predict the rate on a person's real memory.

use fuli_domain::{HabitAuthority, HabitScope, RecallScope};
use fuli_search::{RecallRequest, recall};
use fuli_store::{HabitInput, KnowledgeInput, Store};

const LEDGER: &str = "潮池账本";
const SITE: &str = "灯笼鱼官网";

/// (key, project, title, body). `None` project = global.
const KNOWLEDGE: &[(&str, Option<&str>, &str, &str)] = &[
    // --- the ledger: addresses, commands, decisions, runbooks ---
    (
        "lg-staging-url",
        Some(LEDGER),
        "潮池账本的预发布环境",
        "潮池账本的预发布环境地址是 https://staging.tidepool.example.test，内网入口 192.0.2.17。",
    ),
    (
        "lg-verify-command",
        Some(LEDGER),
        "潮池账本的验收命令",
        "潮池账本跑验收用 npm run verify:ledger，不要直接跑 npm test。",
    ),
    (
        "lg-settlement-day",
        Some(LEDGER),
        "结算日",
        "结算日按账户所在地的本地时间计算，每月 3 日 02:00 本地时间触发。",
    ),
    (
        "lg-release-runbook",
        Some(LEDGER),
        "潮池账本的发布流程",
        "发布潮池账本：先打 tag，再跑 npm run publish:ledger，最后在值班频道贴变更说明。",
    ),
    (
        "lg-error-codes",
        Some(LEDGER),
        "错误码约定",
        "错误码一律用 TPL-#### 四位数字，不要自己编字母前缀。",
    ),
    (
        "lg-oncall-channel",
        Some(LEDGER),
        "潮池账本的值班频道",
        "潮池账本的值班频道是 #tidepool-oncall，线上故障先在那里喊人。",
    ),
    (
        "lg-staging-port",
        Some(LEDGER),
        "预发布端口",
        "预发布环境监听 8443 端口，只收 HTTPS。",
    ),
    (
        "lg-review-owner",
        Some(LEDGER),
        "评审负责人",
        "账务相关改动由结算组拍板，接口改动由平台组拍板。",
    ),
    (
        "lg-product-principle",
        Some(LEDGER),
        "潮池账本的产品原则",
        "潮池账本只做记账和对账，不做风控；任何新功能先问「不做行不行」，默认值要能直接用。",
    ),
    (
        "lg-data-retention",
        Some(LEDGER),
        "潮池账本的数据留存",
        "流水永久保留，快照保留 18 个月；历史版本和当前答案分开存。",
    ),
    (
        "lg-import-format",
        Some(LEDGER),
        "潮池账本的导入格式",
        "对账文件只收 UTF-8 的 CSV，列顺序固定，表头必须存在。",
    ),
    (
        "lg-rate-limit",
        Some(LEDGER),
        "潮池账本的限流",
        "对外接口每个租户每分钟 600 次，超出返回 TPL-4290。",
    ),
    (
        "lg-backup",
        Some(LEDGER),
        "潮池账本的备份",
        "潮池账本每天 04:00 全量备份一次，备份保留 30 天。",
    ),
    (
        "lg-feature-flag",
        Some(LEDGER),
        "潮池账本的灰度开关",
        "新功能先在灰度开关后面开给 5% 的租户，观察一周再全量。",
    ),
    // --- the site; three pieces share a name with a ledger piece ---
    (
        "st-deploy-url",
        Some(SITE),
        "灯笼鱼官网的生产环境",
        "灯笼鱼官网发布到 https://www.lanternfish.example.test，构建产物放 dist/。",
    ),
    (
        "st-build-command",
        Some(SITE),
        "灯笼鱼官网的构建命令",
        "灯笼鱼官网构建用 npm run build:site，构建前要先生成图标。",
    ),
    (
        "st-copy-tone",
        Some(SITE),
        "灯笼鱼官网的文案语气",
        "官网文案用生活里的词，不用行业黑话，一句话讲清一件事。",
    ),
    (
        "st-release-runbook",
        Some(SITE),
        "灯笼鱼官网的发布流程",
        "发布灯笼鱼官网：合并到 main 后自动部署，不打 tag，部署完更新站点公告。",
    ),
    (
        "st-oncall-channel",
        Some(SITE),
        "灯笼鱼官网的值班频道",
        "灯笼鱼官网的值班频道是 #lanternfish-oncall，页面打不开先在那里喊人。",
    ),
    (
        "st-error-codes",
        Some(SITE),
        "官网的错误码",
        "官网前端的错误码用 LFS-### 三位数字，只出现在浏览器控制台里。",
    ),
    // --- near misses: plausible, share words, wrong answer ---
    (
        "nm-ledger-palette",
        Some(LEDGER),
        "潮池账本的报表配色",
        "报表配色用低饱和的蓝绿，不要用红色表示负数。",
    ),
    (
        "nm-ledger-icon",
        Some(LEDGER),
        "潮池账本的图标规范",
        "图标统一 24 像素线性风格，描边 1.5 像素。",
    ),
    (
        "nm-site-analytics",
        Some(SITE),
        "灯笼鱼官网的统计口径",
        "官网访问量只统计去重后的独立访客，不统计爬虫。",
    ),
    (
        "nm-ledger-sprint",
        Some(LEDGER),
        "潮池账本的迭代节奏",
        "两周一个迭代，迭代第一天定范围，最后一天演示。",
    ),
    (
        "nm-ledger-glossary",
        Some(LEDGER),
        "潮池账本的名词表",
        "「流水」指单条记账，「账期」指一个结算周期，不要混用。",
    ),
    (
        "nm-ledger-logging",
        Some(LEDGER),
        "潮池账本的日志",
        "日志只记结构化字段，不要把整个请求体打进去。",
    ),
];

/// Pieces that stopped being true: (key, project, title, body). A lookup must not hand
/// them over as the answer.
const RETIRED: &[(&str, &str, &str, &str)] = &[
    (
        "lg-settlement-day-old",
        LEDGER,
        "结算日（旧）",
        "结算日按 UTC 计算，每月 3 日 02:00 UTC 触发。",
    ),
    (
        "lg-staging-port-old",
        LEDGER,
        "预发布端口（旧）",
        "预发布环境监听 8080 端口。",
    ),
];

/// Habits the person stated: (key, project, content). `None` = global.
const HABITS: &[(&str, Option<&str>, &str)] = &[
    (
        "pref-reply-language",
        None,
        "所有回复用中文，只讲要点，不要客套。",
    ),
    ("pref-no-emoji", None, "回复里不要用表情符号。"),
    (
        "pref-commit-style",
        Some(LEDGER),
        "潮池账本的提交信息用英文，格式 fix(scope): 一句话讲清行为变化。",
    ),
    (
        "pref-bilingual-ui",
        Some(LEDGER),
        "界面文案中文和英文两套都要有，产品里不要只写一种语言。",
    ),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    /// The question uses the answer's own words.
    Plain,
    /// The same piece name exists in both projects.
    SameName,
    /// The question is in other words than the answer's.
    OtherWords,
    /// A current piece has a retired twin.
    Replaced,
    /// A habit the person stated.
    Habit,
}

struct Case {
    group: Group,
    project: &'static str,
    question: &'static str,
    answer: &'static str,
}

const fn case(
    group: Group,
    project: &'static str,
    question: &'static str,
    answer: &'static str,
) -> Case {
    Case {
        group,
        project,
        question,
        answer,
    }
}

const CASES: &[Case] = &[
    case(
        Group::Plain,
        LEDGER,
        "预发布环境的地址是什么",
        "lg-staging-url",
    ),
    case(
        Group::Plain,
        LEDGER,
        "跑验收用哪个命令",
        "lg-verify-command",
    ),
    case(Group::Plain, LEDGER, "错误码怎么编", "lg-error-codes"),
    case(Group::Plain, LEDGER, "账务改动谁拍板", "lg-review-owner"),
    case(
        Group::Plain,
        LEDGER,
        "产品原则是什么",
        "lg-product-principle",
    ),
    case(Group::Plain, LEDGER, "快照保留多久", "lg-data-retention"),
    case(
        Group::Plain,
        LEDGER,
        "对账文件收什么格式的 CSV",
        "lg-import-format",
    ),
    case(Group::Plain, LEDGER, "接口限流是多少", "lg-rate-limit"),
    case(Group::Plain, LEDGER, "备份保留几天", "lg-backup"),
    case(Group::Plain, LEDGER, "灰度开关怎么放量", "lg-feature-flag"),
    case(Group::Plain, SITE, "官网发布到哪个地址", "st-deploy-url"),
    case(Group::Plain, SITE, "官网怎么构建", "st-build-command"),
    case(Group::Plain, SITE, "文案用什么语气", "st-copy-tone"),
    case(Group::SameName, LEDGER, "发布流程", "lg-release-runbook"),
    case(Group::SameName, SITE, "发布流程", "st-release-runbook"),
    case(Group::SameName, LEDGER, "值班频道", "lg-oncall-channel"),
    case(Group::SameName, SITE, "值班频道", "st-oncall-channel"),
    case(Group::SameName, LEDGER, "错误码", "lg-error-codes"),
    case(Group::SameName, SITE, "错误码", "st-error-codes"),
    case(
        Group::Replaced,
        LEDGER,
        "结算日按什么时间算",
        "lg-settlement-day",
    ),
    case(
        Group::Replaced,
        LEDGER,
        "预发布环境监听哪个端口",
        "lg-staging-port",
    ),
    case(Group::OtherWords, LEDGER, "怎么上线", "lg-release-runbook"),
    case(
        Group::OtherWords,
        LEDGER,
        "出事故了找谁",
        "lg-oncall-channel",
    ),
    case(
        Group::OtherWords,
        LEDGER,
        "staging address",
        "lg-staging-url",
    ),
    case(
        Group::OtherWords,
        LEDGER,
        "数据能存多长时间",
        "lg-data-retention",
    ),
    case(
        Group::OtherWords,
        SITE,
        "网站挂了去哪里喊人",
        "st-oncall-channel",
    ),
    case(
        Group::Habit,
        LEDGER,
        "提交信息用什么格式",
        "pref-commit-style",
    ),
    case(
        Group::Habit,
        LEDGER,
        "回复用什么语言",
        "pref-reply-language",
    ),
    case(
        Group::Habit,
        SITE,
        "回复里能不能用表情符号",
        "pref-no-emoji",
    ),
    case(
        Group::Habit,
        LEDGER,
        "界面文案要几种语言",
        "pref-bilingual-ui",
    ),
];

/// Questions with no answer in the asking project: (project, question).
const NO_ANSWER: &[(&str, &str)] = &[
    (LEDGER, "明天天气怎么样"),
    (LEDGER, "官网构建前要生成什么"),
    (SITE, "对账接口失败后怎么重试"),
    (SITE, "灰度开关开给多少租户"),
];

struct World {
    store: Store,
    /// (key, id, project id) of every piece.
    pieces: Vec<(&'static str, String, Option<String>)>,
    ledger: String,
    site: String,
}

impl World {
    fn build() -> Self {
        let store = Store::open_in_memory().unwrap();
        let ledger = store.create_project(LEDGER, "记账和对账").unwrap().id;
        let site = store.create_project(SITE, "对外的官网").unwrap().id;
        let project_id = |name: Option<&str>| match name {
            Some(LEDGER) => Some(ledger.clone()),
            Some(_) => Some(site.clone()),
            None => None,
        };
        let mut pieces = Vec::new();
        let save = |project: Option<String>, title: &str, body: &str| {
            store
                .save_knowledge(&KnowledgeInput {
                    project_id: project,
                    title: title.into(),
                    body: body.into(),
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        for (key, project, title, body) in KNOWLEDGE {
            let project = project_id(*project);
            pieces.push((*key, save(project.clone(), title, body), project));
        }
        for (key, project, title, body) in RETIRED {
            let project = project_id(Some(project));
            let id = save(project.clone(), title, body);
            store
                .retire_knowledge(&id, "换了做法", "human", None)
                .unwrap();
            pieces.push((*key, id, project));
        }
        for (key, project, content) in HABITS {
            let project = project_id(*project);
            let id = store
                .save_habit(&HabitInput {
                    scope: match project {
                        Some(_) => HabitScope::Project,
                        None => HabitScope::Global,
                    },
                    scope_id: project.clone().unwrap_or_default(),
                    key: (*key).into(),
                    content: (*content).into(),
                    authority: HabitAuthority::HumanExplicit,
                    ..Default::default()
                })
                .unwrap()
                .id;
            pieces.push((*key, id, project));
        }
        World {
            store,
            pieces,
            ledger,
            site,
        }
    }

    fn project(&self, name: &str) -> &str {
        if name == LEDGER {
            &self.ledger
        } else {
            &self.site
        }
    }

    fn key_of(&self, id: &str) -> &'static str {
        self.pieces
            .iter()
            .find(|(_, piece, _)| piece == id)
            .map_or("?", |(key, _, _)| key)
    }

    fn project_of(&self, id: &str) -> Option<&str> {
        self.pieces
            .iter()
            .find(|(_, piece, _)| piece == id)
            .and_then(|(_, _, project)| project.as_deref())
    }

    /// What one lookup hands a bot of `project`: the keys in order, and the bytes of text.
    fn ask(&self, project: &str, question: &str) -> (Vec<&'static str>, usize) {
        let scope = RecallScope {
            project_id: Some(self.project(project).to_string()),
            bot_id: None,
            kinds: vec![],
        };
        let found = recall(&self.store, &RecallRequest::for_bot(question, scope)).unwrap();
        for hit in &found.hits {
            let from = self.project_of(&hit.id);
            assert!(
                from.is_none() || from == Some(self.project(project)),
                "{question}: a piece of another project came back"
            );
        }
        let keys = found.hits.iter().map(|h| self.key_of(&h.id)).collect();
        (keys, found.bytes)
    }
}

#[derive(Default)]
struct Tally {
    cases: usize,
    first: usize,
    delivered: usize,
    /// Sum of 1/rank of the right answer.
    reciprocal: f64,
    handed_over: usize,
    bytes: usize,
}

impl Tally {
    fn add(&mut self, rank: Option<usize>, handed_over: usize, bytes: usize) {
        self.cases += 1;
        self.handed_over += handed_over;
        self.bytes += bytes;
        if let Some(rank) = rank {
            self.delivered += 1;
            self.reciprocal += 1.0 / rank as f64;
            if rank == 1 {
                self.first += 1;
            }
        }
    }

    fn line(&self, name: &str) -> String {
        let n = self.cases.max(1) as f64;
        format!(
            "{name:<22} {:>2}/{:<2} first {:>2}/{:<2}  MRR {:.3}  {:.1} pieces  {:.0} B",
            self.delivered,
            self.cases,
            self.first,
            self.cases,
            self.reciprocal / n,
            self.handed_over as f64 / n,
            self.bytes as f64 / n,
        )
    }
}

#[test]
fn the_right_piece_arrives_and_nothing_of_another_project_does() {
    let world = World::build();
    let groups = [
        (Group::Plain, "its own words"),
        (Group::SameName, "same name, two projects"),
        (Group::Replaced, "has a retired twin"),
        (Group::Habit, "stated habits"),
        (Group::OtherWords, "other words"),
    ];
    let mut tallies: Vec<Tally> = groups.iter().map(|_| Tally::default()).collect();
    let mut missed = Vec::new();
    for case in CASES {
        let (keys, bytes) = world.ask(case.project, case.question);
        for retired in RETIRED {
            assert!(
                !keys.contains(&retired.0),
                "{}: a retired piece came back",
                case.question
            );
        }
        let rank = keys.iter().position(|k| *k == case.answer).map(|i| i + 1);
        if rank.is_none() {
            missed.push(format!(
                "  {} / {} -> {}",
                case.project, case.question, case.answer
            ));
        }
        let at = groups.iter().position(|(g, _)| *g == case.group).unwrap();
        tallies[at].add(rank, keys.len(), bytes);
    }

    let mut quiet = 0;
    let mut noise = Vec::new();
    for (project, question) in NO_ANSWER {
        let (keys, _) = world.ask(project, question);
        if keys.is_empty() {
            quiet += 1;
        } else {
            noise.push(format!("  {project} / {question} -> {keys:?}"));
        }
    }

    println!("recall rate, {} pieces in 2 projects", world.pieces.len());
    for ((_, name), tally) in groups.iter().zip(&tallies) {
        println!("{}", tally.line(name));
    }
    println!(
        "no answer here         {quiet}/{} stayed empty",
        NO_ANSWER.len()
    );
    if !missed.is_empty() {
        println!("not delivered:\n{}", missed.join("\n"));
    }
    if !noise.is_empty() {
        println!(
            "handed over although nothing answers:\n{}",
            noise.join("\n")
        );
    }

    // Floors, not targets: a change that drops below them made recall worse on a world
    // this small. Raise them when the numbers go up; never lower them to pass.
    let delivered = |group: Group| {
        let at = groups.iter().position(|(g, _)| *g == group).unwrap();
        (tallies[at].delivered, tallies[at].cases)
    };
    assert_eq!(delivered(Group::Plain), (13, 13));
    assert_eq!(delivered(Group::SameName), (6, 6));
    assert_eq!(delivered(Group::Replaced), (2, 2));
    assert_eq!(delivered(Group::Habit), (4, 4));
    // Keyword search alone: a question that shares no word with its answer is not found.
    assert!(delivered(Group::OtherWords).0 >= 3, "{missed:?}");
    assert_eq!(quiet, NO_ANSWER.len(), "{noise:?}");
}
