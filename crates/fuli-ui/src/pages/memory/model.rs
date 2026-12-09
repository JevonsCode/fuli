//! The pieces of memory the page lists: knowledge rows and habit rows read from the
//! service, in the order the person needs them, and where each applies in plain words.

use fuli_ui_kit::Locale;
use serde_json::Value;

use crate::daemon::{flag, list, text};
use crate::pages::names::Names;

#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeRow {
    pub id: String,
    pub project_id: String,
    pub status: String,
    pub title: String,
    pub body: String,
    pub needs_review: bool,
    pub updated_at: String,
}

impl KnowledgeRow {
    pub fn retired(&self) -> bool {
        self.status == "retired"
    }
}

pub fn parse_knowledge(answer: &Value) -> Vec<KnowledgeRow> {
    list(answer, "knowledge")
        .iter()
        .map(|k| KnowledgeRow {
            id: text(k, "id").to_string(),
            project_id: text(k, "project_id").to_string(),
            status: text(k, "status").to_string(),
            title: text(k, "title").to_string(),
            body: text(k, "body").to_string(),
            needs_review: flag(k, "needs_review"),
            updated_at: text(k, "updated_at").to_string(),
        })
        .filter(|k| !k.id.is_empty())
        .collect()
}

/// Search hits from `fuli_recall` as knowledge rows (only knowledge is asked for).
pub fn parse_hits(answer: &Value) -> Vec<KnowledgeRow> {
    list(answer, "hits")
        .iter()
        .filter(|h| matches!(text(h, "kind"), "" | "knowledge"))
        .map(|h| KnowledgeRow {
            id: text(h, "id").to_string(),
            project_id: text(h, "project_id").to_string(),
            status: "active".into(),
            title: text(h, "title").to_string(),
            body: text(h, "body").to_string(),
            needs_review: h.get("review").and_then(Value::as_bool).unwrap_or(false),
            // A lookup says the day a piece last changed as `updated`.
            updated_at: Some(text(h, "updated"))
                .filter(|day| !day.is_empty())
                .unwrap_or(text(h, "updated_at"))
                .to_string(),
        })
        .filter(|k| !k.id.is_empty())
        .collect()
}

/// In use first (newest first), retired last.
pub fn order_knowledge(rows: &mut [KnowledgeRow]) {
    rows.sort_by(|a, b| {
        a.retired()
            .cmp(&b.retired())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
}

#[derive(Debug, Clone, PartialEq)]
pub struct HabitRow {
    pub id: String,
    pub scope: String,
    pub scope_id: String,
    pub hard_rule: bool,
    pub content: String,
    pub on: bool,
    pub updated_at: String,
}

pub fn parse_habits(answer: &Value) -> Vec<HabitRow> {
    let mut rows: Vec<HabitRow> = list(answer, "habits")
        .iter()
        .map(|h| HabitRow {
            id: text(h, "id").to_string(),
            scope: text(h, "scope").to_string(),
            scope_id: text(h, "scope_id").to_string(),
            hard_rule: text(h, "class") == "hard_rule",
            content: text(h, "content").to_string(),
            on: text(h, "status") == "active",
            updated_at: text(h, "updated_at").to_string(),
        })
        .filter(|h| !h.id.is_empty())
        .collect();
    // Hard rules first, then what is switched on, newest first.
    rows.sort_by(|a, b| {
        b.hard_rule
            .cmp(&a.hard_rule)
            .then_with(|| b.on.cmp(&a.on))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    rows
}

/// Where a piece applies: everywhere, one project, one bot.
pub fn reach(scope: &str, id: &str, names: &Names, l: Locale) -> String {
    match (scope, id) {
        ("bot", id) => match names.bot(id) {
            Some(bot) => l.f("memory.for_bot", &[("name", &bot)]),
            None => l.s("memory.for_a_bot").to_string(),
        },
        (_, "") | ("global", _) => l.s("memory.everywhere").to_string(),
        (_, id) => names
            .project(id)
            .map_or_else(|| l.s("memory.one_project").to_string(), str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn knowledge_in_use_comes_before_retired_and_hits_keep_only_knowledge() {
        let mut rows = parse_knowledge(&json!({"knowledge": [
            {"id": "old", "status": "retired", "title": "a", "updated_at": "2026-12-05T10:00:00Z"},
            {"id": "k1", "status": "active", "title": "b", "updated_at": "2026-12-01T10:00:00Z"},
            {"id": "k2", "status": "active", "title": "c", "updated_at": "2026-12-04T10:00:00Z"},
        ]}));
        order_knowledge(&mut rows);
        let ids: Vec<&str> = rows.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(ids, ["k2", "k1", "old"]);
        let hits = parse_hits(&json!({"hits": [
            {"kind": "knowledge", "id": "k1", "title": "t"},
            {"kind": "habit", "id": "h1", "title": "x"},
        ]}));
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn hard_rules_come_first_and_each_habit_says_where_it_applies() {
        let habits = parse_habits(&json!({"habits": [
            {"id": "h1", "class": "preference", "status": "active", "scope": "global", "content": "a", "updated_at": "2026-12-05T10:00:00Z"},
            {"id": "h2", "class": "hard_rule", "status": "active", "scope": "project", "scope_id": "p1", "content": "b", "updated_at": "2026-12-01T10:00:00Z"},
            {"id": "h3", "class": "preference", "status": "disabled", "scope": "bot", "scope_id": "b1", "content": "c", "updated_at": "2026-12-06T10:00:00Z"},
        ]}));
        let ids: Vec<&str> = habits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["h2", "h1", "h3"]);
        assert!(habits[0].hard_rule && !habits[2].on);
        let names = Names::from_answers(
            &json!({"projects": [{"id": "p1", "name": "Shop"}]}),
            &json!({"bots": [{"id": "b1", "name": "Mira"}]}),
        );
        let zh = Locale::ZhCn;
        assert_eq!(reach("project", "p1", &names, zh), "Shop");
        assert_eq!(reach("global", "", &names, zh), "所有项目");
        assert_eq!(reach("bot", "b1", &names, zh), "只给 Mira");
        assert_eq!(
            reach("project", "gone", &names, Locale::EnUs),
            "One project"
        );
    }
}
