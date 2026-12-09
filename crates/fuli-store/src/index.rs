//! The one search index (`memory_fts`). Every table that a bot may look up puts its rows
//! here through `index_put`, so search has a single place to ask.

use rusqlite::params;

use fuli_domain::HitKind;

use crate::error::StoreResult;
use crate::store::Store;
use crate::tokenizer::{build_fts5_match_query, tokenize_for_index, tokenize_query_terms};

/// What goes into the index for one row.
pub struct IndexEntry<'a> {
    pub kind: HitKind,
    pub ref_id: &'a str,
    /// `None` = not tied to a project (global knowledge, a bot's own memory).
    pub project_id: Option<&'a str>,
    /// Set for rows that belong to one bot (its memory, its workflows).
    pub bot_id: Option<&'a str>,
    pub title: &'a str,
    pub aliases: &'a [String],
    pub body: &'a str,
}

/// One raw match from the index, best first.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexMatch {
    pub kind: HitKind,
    pub ref_id: String,
    pub project_id: Option<String>,
    pub bot_id: Option<String>,
    /// Larger = better (BM25 with the title weighted highest, sign flipped).
    pub score: f64,
}

/// Which rows a search may see.
#[derive(Debug, Clone, Default)]
pub struct IndexFilter<'a> {
    /// Rows of this project, plus rows tied to no project that are meant for every
    /// project (a raw turn or a workflow with no project only reaches the person and a
    /// bot that is in no project either).
    pub project_id: Option<&'a str>,
    /// Rows of this bot, plus rows tied to no bot.
    pub bot_id: Option<&'a str>,
    /// Empty = every kind.
    pub kinds: &'a [HitKind],
    /// Set when a bot is asking. A missing `project_id` then means "rows tied to no
    /// project only" and a missing `bot_id` "rows tied to no bot only". Off is the
    /// person's own view, where a missing id means everything.
    pub for_bot: bool,
}

impl Store {
    /// Adds or replaces the index entry for one row.
    pub fn index_put(&self, entry: &IndexEntry<'_>) -> StoreResult<()> {
        self.index_remove(entry.kind, entry.ref_id)?;
        self.conn.execute(
            "INSERT INTO memory_fts (kind, ref_id, project_id, bot_id, title_tokens, alias_tokens, body_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.kind.as_str(),
                entry.ref_id,
                entry.project_id.unwrap_or(""),
                entry.bot_id.unwrap_or(""),
                tokenize_for_index(entry.title),
                tokenize_for_index(&entry.aliases.join(" ")),
                tokenize_for_index(entry.body),
            ],
        )?;
        Ok(())
    }

    pub fn index_remove(&self, kind: HitKind, ref_id: &str) -> StoreResult<()> {
        self.conn.execute(
            "DELETE FROM memory_fts WHERE kind = ?1 AND ref_id = ?2",
            params![kind.as_str(), ref_id],
        )?;
        Ok(())
    }

    /// Keyword search over the index. Returns at most `limit` matches, best first.
    /// An empty or unsearchable query returns nothing.
    pub fn index_search(
        &self,
        query: &str,
        filter: &IndexFilter<'_>,
        limit: usize,
    ) -> StoreResult<Vec<IndexMatch>> {
        let Some(match_query) = build_fts5_match_query(&tokenize_query_terms(query)) else {
            return Ok(Vec::new());
        };
        let kinds_csv = filter
            .kinds
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
            .join(",");
        // A row tied to no project is meant for every project only when its kind is global
        // by intent (knowledge, a habit) or it belongs to one bot. A raw turn or a workflow
        // with no project is merely unfiled: a bot working in some project does not see it.
        let mut stmt = self.conn.prepare(
            "SELECT kind, ref_id, project_id, bot_id, -bm25(memory_fts, 0.0, 0.0, 0.0, 0.0, 8.0, 5.0, 1.0) AS score
             FROM memory_fts
             WHERE memory_fts MATCH ?1
               AND (project_id = ?2
                    OR (?2 = '' AND ?6 = 0)
                    OR (project_id = '' AND (?2 = '' OR ?6 = 0 OR bot_id != ''
                                             OR kind NOT IN ('episode', 'workflow'))))
               AND (bot_id = '' OR bot_id = ?3 OR (?3 = '' AND ?6 = 0))
               AND (?4 = '' OR instr(',' || ?4 || ',', ',' || kind || ',') > 0)
             ORDER BY score DESC
             LIMIT ?5",
        )?;
        let rows = stmt
            .query_map(
                params![
                    match_query,
                    filter.project_id.unwrap_or(""),
                    filter.bot_id.unwrap_or(""),
                    kinds_csv,
                    limit as i64,
                    filter.for_bot as i64,
                ],
                |r| {
                    let kind_raw: String = r.get(0)?;
                    let project: String = r.get(2)?;
                    let bot: String = r.get(3)?;
                    Ok((
                        kind_raw,
                        r.get::<_, String>(1)?,
                        project,
                        bot,
                        r.get::<_, f64>(4)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(kind_raw, ref_id, project, bot, score)| {
                Some(IndexMatch {
                    kind: HitKind::parse(&kind_raw)?,
                    ref_id,
                    project_id: (!project.is_empty()).then_some(project),
                    bot_id: (!bot.is_empty()).then_some(bot),
                    score,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(
        store: &Store,
        kind: HitKind,
        id: &str,
        project: Option<&str>,
        bot: Option<&str>,
        title: &str,
        body: &str,
    ) {
        store
            .index_put(&IndexEntry {
                kind,
                ref_id: id,
                project_id: project,
                bot_id: bot,
                title,
                aliases: &[],
                body,
            })
            .unwrap();
    }

    #[test]
    fn search_sees_the_project_and_global_rows_but_not_another_projects() {
        let store = Store::open_in_memory().unwrap();
        put(
            &store,
            HitKind::Knowledge,
            "k-mine",
            Some("p1"),
            None,
            "发版流程",
            "先跑端到端测试再发版",
        );
        put(
            &store,
            HitKind::Knowledge,
            "k-other",
            Some("p2"),
            None,
            "发版流程",
            "直接发版",
        );
        put(
            &store,
            HitKind::Knowledge,
            "k-global",
            None,
            None,
            "发版规矩",
            "发版前通知所有人",
        );

        let filter = IndexFilter {
            project_id: Some("p1"),
            ..Default::default()
        };
        let ids: Vec<String> = store
            .index_search("发版", &filter, 10)
            .unwrap()
            .into_iter()
            .map(|m| m.ref_id)
            .collect();
        assert!(ids.contains(&"k-mine".to_string()));
        assert!(ids.contains(&"k-global".to_string()));
        assert!(!ids.contains(&"k-other".to_string()));
    }

    #[test]
    fn a_bots_own_memory_is_invisible_to_other_bots() {
        let store = Store::open_in_memory().unwrap();
        put(
            &store,
            HitKind::BotMemory,
            "m1",
            None,
            Some("b1"),
            "飞书命令行",
            "用 lark-cli 发消息",
        );
        let mine = IndexFilter {
            bot_id: Some("b1"),
            ..Default::default()
        };
        let theirs = IndexFilter {
            bot_id: Some("b2"),
            ..Default::default()
        };
        assert_eq!(store.index_search("飞书", &mine, 10).unwrap().len(), 1);
        assert!(store.index_search("飞书", &theirs, 10).unwrap().is_empty());
    }

    #[test]
    fn a_bot_asking_without_a_project_or_a_name_sees_only_what_belongs_to_no_one() {
        let store = Store::open_in_memory().unwrap();
        put(
            &store,
            HitKind::Knowledge,
            "k-p1",
            Some("p1"),
            None,
            "部署 手册",
            "x",
        );
        put(
            &store,
            HitKind::Knowledge,
            "k-global",
            None,
            None,
            "部署 规矩",
            "x",
        );
        put(
            &store,
            HitKind::BotMemory,
            "m-b1",
            None,
            Some("b1"),
            "部署 笔记",
            "x",
        );
        let ids = |filter: &IndexFilter<'_>| {
            let mut ids: Vec<String> = store
                .index_search("部署", filter, 10)
                .unwrap()
                .into_iter()
                .map(|m| m.ref_id)
                .collect();
            ids.sort();
            ids
        };

        // The person's own view: everything.
        assert_eq!(
            ids(&IndexFilter::default()),
            vec!["k-global", "k-p1", "m-b1"]
        );
        // A bot with neither a project nor a name.
        let nobody = IndexFilter {
            for_bot: true,
            ..Default::default()
        };
        assert_eq!(ids(&nobody), vec!["k-global"]);
        // A named bot outside any project sees its own memory, not the project's knowledge.
        let b1 = IndexFilter {
            bot_id: Some("b1"),
            for_bot: true,
            ..Default::default()
        };
        assert_eq!(ids(&b1), vec!["k-global", "m-b1"]);
        // Another bot inside the project sees the project, not b1's memory.
        let b2 = IndexFilter {
            project_id: Some("p1"),
            bot_id: Some("b2"),
            for_bot: true,
            ..Default::default()
        };
        assert_eq!(ids(&b2), vec!["k-global", "k-p1"]);
    }

    #[test]
    fn an_unfiled_turn_or_workflow_is_not_every_projects() {
        let store = Store::open_in_memory().unwrap();
        for (kind, id, bot) in [
            (HitKind::Episode, "turn", None),
            (HitKind::Workflow, "flow", None),
            (HitKind::Workflow, "b1-flow", Some("b1")),
            (HitKind::Knowledge, "fact", None),
            (HitKind::Habit, "habit", None),
        ] {
            put(&store, kind, id, None, bot, "发版 步骤", "x");
        }
        let ids = |filter: &IndexFilter<'_>| {
            let mut ids: Vec<String> = store
                .index_search("发版", filter, 10)
                .unwrap()
                .into_iter()
                .map(|m| m.ref_id)
                .collect();
            ids.sort();
            ids
        };
        let bot_in_p1 = IndexFilter {
            project_id: Some("p1"),
            bot_id: Some("b1"),
            for_bot: true,
            ..Default::default()
        };
        assert_eq!(ids(&bot_in_p1), vec!["b1-flow", "fact", "habit"]);
        let bot_nowhere = IndexFilter {
            for_bot: true,
            ..Default::default()
        };
        assert_eq!(ids(&bot_nowhere), vec!["fact", "flow", "habit", "turn"]);
        let person_in_p1 = IndexFilter {
            project_id: Some("p1"),
            ..Default::default()
        };
        assert_eq!(ids(&person_in_p1).len(), 5);
    }

    #[test]
    fn putting_a_row_again_replaces_it_and_kinds_can_be_narrowed() {
        let store = Store::open_in_memory().unwrap();
        put(
            &store,
            HitKind::Knowledge,
            "k1",
            None,
            None,
            "旧标题 alpha",
            "body",
        );
        put(
            &store,
            HitKind::Knowledge,
            "k1",
            None,
            None,
            "新标题 beta",
            "body",
        );
        put(
            &store,
            HitKind::Habit,
            "h1",
            None,
            None,
            "beta 习惯",
            "body",
        );

        let all = IndexFilter::default();
        assert!(store.index_search("alpha", &all, 10).unwrap().is_empty());
        assert_eq!(store.index_search("beta", &all, 10).unwrap().len(), 2);

        let only_habits = IndexFilter {
            kinds: &[HitKind::Habit],
            ..Default::default()
        };
        let hits = store.index_search("beta", &only_habits, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].ref_id, "h1");

        store.index_remove(HitKind::Habit, "h1").unwrap();
        assert!(
            store
                .index_search("beta", &only_habits, 10)
                .unwrap()
                .is_empty()
        );
        assert!(store.index_search("", &all, 10).unwrap().is_empty());
    }

    #[test]
    fn a_title_match_ranks_above_a_body_match() {
        let store = Store::open_in_memory().unwrap();
        put(
            &store,
            HitKind::Knowledge,
            "in-body",
            None,
            None,
            "别的事情",
            "这里提到了 rollback 一次",
        );
        put(
            &store,
            HitKind::Knowledge,
            "in-title",
            None,
            None,
            "rollback 手册",
            "步骤说明",
        );
        let hits = store
            .index_search("rollback", &IndexFilter::default(), 10)
            .unwrap();
        assert_eq!(hits[0].ref_id, "in-title");
    }
}
