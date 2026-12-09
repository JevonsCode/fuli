//! A suggestion in plain words: what would change, built from its kind and its fields.
//! Never shows the kind's internal name or an id.

use fuli_domain::ProposalOp;
use fuli_ui_kit::Locale;
use serde_json::Value;

use crate::daemon::{count, list, text};

/// The longest piece of a suggestion's own text put into one sentence.
const CLIP: usize = 60;

pub fn clip(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.chars().count() > max {
        true => format!("{}…", text.chars().take(max).collect::<String>().trim_end()),
        false => text,
    }
}

/// `op` and `what` as one sentence. `title_of` names a piece of memory the suggestion
/// points at by id (an empty answer when it is not known).
pub fn sentence(op: &str, what: &Value, l: Locale, title_of: &dyn Fn(&str) -> String) -> String {
    let target = || {
        let named = title_of(text(what, "target_id"));
        match named.is_empty() {
            true => l.s("nods.unknown_piece").to_string(),
            false => clip(&named, CLIP),
        }
    };
    let Some(op) = ProposalOp::parse(op) else {
        return l.s("nods.op_other").to_string();
    };
    match op {
        ProposalOp::AddKnowledge => l.f(
            "nods.op_add_knowledge",
            &[("title", &clip(text(what, "title"), CLIP))],
        ),
        ProposalOp::UpdateKnowledge => {
            let title = match text(what, "title") {
                "" => target(),
                given => clip(given, CLIP),
            };
            l.f("nods.op_update_knowledge", &[("title", &title)])
        }
        ProposalOp::RetireKnowledge => l.f("nods.op_retire_knowledge", &[("title", &target())]),
        ProposalOp::AddHabit => {
            let content = clip(text(what, "content"), CLIP);
            match text(what, "class") {
                "hard_rule" => l.f("nods.op_add_rule", &[("what", &content)]),
                _ => l.f("nods.op_add_habit", &[("what", &content)]),
            }
        }
        ProposalOp::PromoteHabit => l.f(
            "nods.op_promote_habit",
            &[
                ("n", &count(what, "projects")),
                ("what", &clip(text(what, "content"), CLIP)),
            ],
        ),
        ProposalOp::AddWorkflow => l.f(
            "nods.op_add_workflow",
            &[
                ("title", &clip(text(what, "title"), CLIP)),
                ("n", &list(what, "steps").len()),
            ],
        ),
        ProposalOp::FlagConflict => l.f("nods.op_conflict", &[("title", &target())]),
    }
}

/// The ids of memory a suggestion points at, so their titles can be looked up.
pub fn targets(what: &Value) -> Vec<String> {
    ["target_id", "other_id"]
        .iter()
        .map(|field| text(what, field).to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Where a suggestion came from, in plain words.
pub fn origin(source: &str, l: Locale, bot_name: &dyn Fn(&str) -> Option<String>) -> String {
    match source.strip_prefix("bot:") {
        Some(id) => match bot_name(id) {
            Some(name) => l.f("nods.from_bot", &[("name", &name)]),
            None => l.s("nods.from_some_bot").to_string(),
        },
        None if source == "tidy" => l.s("nods.from_tidy").to_string(),
        None => l.s("nods.from_you").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known(id: &str) -> String {
        match id {
            "k1" => "Deploys go out on Fridays".into(),
            _ => String::new(),
        }
    }

    fn say(op: &str, what: Value, l: Locale) -> String {
        sentence(op, &what, l, &known)
    }

    #[test]
    fn each_kind_of_suggestion_reads_as_a_plain_chinese_sentence() {
        let zh = Locale::ZhCn;
        assert_eq!(
            say(
                "add_habit",
                json!({"class": "preference", "content": "提交前先跑测试"}),
                zh
            ),
            "记下一条习惯：提交前先跑测试"
        );
        assert_eq!(
            say(
                "add_habit",
                json!({"class": "hard_rule", "content": "不许直接推到主分支"}),
                zh
            ),
            "记下一条红线：不许直接推到主分支"
        );
        assert_eq!(
            say(
                "promote_habit",
                json!({"target_id": "h1", "content": "回复用中文", "projects": 3}),
                zh
            ),
            "把这条习惯提升为全局（已在 3 个项目里用）：回复用中文"
        );
        assert_eq!(
            say("add_knowledge", json!({"title": "测试库在 17699 端口"}), zh),
            "记下一条知识：测试库在 17699 端口"
        );
        assert_eq!(
            say(
                "update_knowledge",
                json!({"target_id": "k1", "title": "", "body": "x"}),
                zh
            ),
            "改一条知识：Deploys go out on Fridays"
        );
        assert_eq!(
            say("retire_knowledge", json!({"target_id": "k1"}), zh),
            "把一条知识标为过时：Deploys go out on Fridays"
        );
        assert_eq!(
            say(
                "add_workflow",
                json!({"title": "发版", "steps": ["a", "b", "c"]}),
                zh
            ),
            "记下一个做事流程：发版（3 步）"
        );
        assert_eq!(
            say(
                "flag_conflict",
                json!({"target_kind": "knowledge", "target_id": "k9", "note": "n"}),
                zh
            ),
            "有两条记忆说法不一：一条记忆"
        );
    }

    #[test]
    fn the_same_suggestions_read_in_english_without_internal_names() {
        let en = Locale::EnUs;
        assert_eq!(
            say(
                "add_habit",
                json!({"class": "preference", "content": "Run tests before a commit"}),
                en
            ),
            "Keep a habit: Run tests before a commit"
        );
        assert_eq!(
            say(
                "promote_habit",
                json!({"content": "Reply in English", "projects": 2}),
                en
            ),
            "Make this habit apply everywhere (used in 2 projects): Reply in English"
        );
        for op in [
            "add_knowledge",
            "update_knowledge",
            "retire_knowledge",
            "add_habit",
            "promote_habit",
            "add_workflow",
            "flag_conflict",
            "something_new",
        ] {
            for l in Locale::ALL {
                let said = say(
                    op,
                    json!({"target_id": "k-secret-id", "title": "t", "content": "c"}),
                    l,
                );
                assert!(
                    !said.contains('_') && !said.contains("k-secret-id"),
                    "{said}"
                );
            }
        }
    }

    #[test]
    fn long_text_is_clipped_and_origins_are_named() {
        let long = "一".repeat(80);
        let said = say("add_knowledge", json!({"title": long}), Locale::ZhCn);
        assert!(said.ends_with('…') && said.chars().count() < 75);
        assert_eq!(clip("  a \n  b  ", 10), "a b");

        let bots = |id: &str| (id == "b1").then(|| "Mira".to_string());
        assert_eq!(origin("tidy", Locale::ZhCn, &bots), "整理时发现");
        assert_eq!(origin("bot:b1", Locale::ZhCn, &bots), "Mira 提的");
        assert_eq!(origin("bot:b9", Locale::EnUs, &bots), "Suggested by a bot");
        assert_eq!(targets(&json!({"target_id": "k1", "other_id": ""})), ["k1"]);
    }
}
