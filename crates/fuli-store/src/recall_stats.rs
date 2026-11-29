//! Recall statistics: how often an Agent's `search_knowledge` call found something,
//! and how often what it found was then actually used. Local only, never sent anywhere.
//!
//! # What is recorded
//!
//! - **Request** (`recall_requests`): one row per `search_knowledge` call from an AI
//!   client (the desktop window's own searches are not counted). Who asked (client,
//!   session, resolved project), the tokenized query terms (<= 200 bytes, no prompt
//!   text), number of returned hits, top score, latency, and whether a query embedding
//!   was used (plus which model).
//! - **Hits** (`recall_hits`): the returned item IDs and revisions, in rank order.
//! - **Outcomes** (`recall_outcomes`): signals that already exist elsewhere in FULI,
//!   attributed back to the request that returned the item:
//!   - `reused`: the Agent listed the item in a checkpoint's `reusedRefs` (this is
//!     what bumps `kb_items.reuse_count`; it is the Agent saying "I used this").
//!   - `helpful` / `stale` / `wrong`: the user's feedback on the item.
//!
//! Attribution rule: an outcome for item X goes to the **latest** request in the last
//! [`RECALL_ATTRIBUTION_DAYS`] days that returned X, preferring a request from the same
//! client when the signal knows its client. Each (request, item, kind) counts once.
//! An outcome with no such request is not recorded (the item was found some other way).
//!
//! There is no explicit "nothing matched" signal from Agents today; an empty result is
//! the only no-match evidence and is counted as such.
//!
//! # What is computed (per window, optionally per project)
//!
//! - hit rate = requests with >= 1 hit / all requests
//! - empty-result rate = requests with 0 hits / all requests
//! - success rate = requests where >= 1 returned item was later `reused` or marked
//!   `helpful` / all requests. Outcomes arrive later than requests, so the newest days
//!   read low; and an Agent that uses an item without reporting it is not counted, so
//!   this is a lower bound.
//! - stale-feedback rate = requests where >= 1 returned item was later marked `stale`
//!   or `wrong` / requests with >= 1 hit
//! - p50 / p95 latency: nearest-rank percentiles of the request latency
//!
//! Retention: rows older than [`RECALL_STATS_KEEP_DAYS`] days are pruned.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::tokenizer::tokenize_query_terms;
use crate::{FuliStore, StoreResult};

pub const RECALL_STATS_KEEP_DAYS: i64 = 90;
pub const RECALL_ATTRIBUTION_DAYS: i64 = 7;
const QUERY_TERMS_MAX_BYTES: usize = 200;

/// One finished `search_knowledge` call, as the caller saw it.
#[derive(Debug, Clone, Default)]
pub struct RecallRequestInput {
    pub client_id: String,
    pub session_id: String,
    pub agent_id: Option<String>,
    /// Raw query text; only its tokenized terms are stored.
    pub query: String,
    /// Returned `(item_id, revision)` in rank order.
    pub hits: Vec<(String, i64)>,
    pub top_score: Option<f64>,
    pub latency_us: i64,
    pub used_embeddings: bool,
    pub embed_model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallOutcomeKind {
    Reused,
    Helpful,
    Stale,
    Wrong,
}

impl RecallOutcomeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reused => "reused",
            Self::Helpful => "helpful",
            Self::Stale => "stale",
            Self::Wrong => "wrong",
        }
    }
}

/// Numbers for one window. Rates are `None` when their denominator is 0.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecallStats {
    pub days: i64,
    pub requests: i64,
    pub with_hits: i64,
    pub empty: i64,
    pub succeeded: i64,
    pub stale_flagged: i64,
    pub used_embeddings: i64,
    pub hit_rate: Option<f64>,
    pub success_rate: Option<f64>,
    pub empty_rate: Option<f64>,
    pub stale_rate: Option<f64>,
    pub p50_latency_ms: Option<f64>,
    pub p95_latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectRecallStats {
    /// `None` = requests made outside any known project.
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub stats: RecallStats,
}

/// What the status card shows: last 7 and 30 days, plus 30 days per project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecallStatsOverview {
    pub last_7_days: RecallStats,
    pub last_30_days: RecallStats,
    pub by_project_30_days: Vec<ProjectRecallStats>,
}

fn since(days: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::days(days))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn ratio(num: i64, den: i64) -> Option<f64> {
    (den > 0).then(|| num as f64 / den as f64)
}

fn clip_terms(query: &str) -> String {
    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();
    for t in tokenize_query_terms(query) {
        if !seen.insert(t.clone()) {
            continue;
        }
        let extra = t.len() + usize::from(!out.is_empty());
        if out.len() + extra > QUERY_TERMS_MAX_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&t);
    }
    out
}

impl FuliStore {
    /// Record one Agent `search_knowledge` call. Returns the request ID.
    pub fn record_recall_request(&self, input: &RecallRequestInput) -> StoreResult<String> {
        let id = fuli_domain::new_id();
        let now = fuli_domain::now_rfc3339();
        self.conn.execute(
            "INSERT INTO recall_requests (id, client_id, session_id, agent_id, query_terms,
                hit_count, top_score, latency_us, used_embeddings, embed_model, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                input.client_id,
                input.session_id,
                input.agent_id,
                clip_terms(&input.query),
                input.hits.len() as i64,
                input.top_score,
                input.latency_us.max(0),
                input.used_embeddings,
                input.embed_model,
                now
            ],
        )?;
        let mut stmt = self.conn.prepare_cached(
            "INSERT INTO recall_hits (request_id, rank, item_id, item_rev) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (rank, (item_id, rev)) in input.hits.iter().enumerate() {
            stmt.execute(params![id, rank as i64 + 1, item_id, rev])?;
        }
        Ok(id)
    }

    /// Attribute an outcome signal on `item_id` to the latest recent request that returned
    /// it (same client first when known). Returns whether a new outcome row was written.
    pub fn attribute_recall_outcome(
        &self,
        item_id: &str,
        kind: RecallOutcomeKind,
        client_id: Option<&str>,
    ) -> StoreResult<bool> {
        let since = since(RECALL_ATTRIBUTION_DAYS);
        let request_id: Option<String> = self
            .conn
            .query_row(
                "SELECT r.id FROM recall_requests r
                 JOIN recall_hits h ON h.request_id = r.id
                 WHERE h.item_id = ?1 AND r.created_at >= ?2
                 ORDER BY (r.client_id = COALESCE(?3, '')) DESC, r.created_at DESC, r.id DESC
                 LIMIT 1",
                params![item_id, since, client_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(request_id) = request_id else {
            return Ok(false);
        };
        let written = self.conn.execute(
            "INSERT OR IGNORE INTO recall_outcomes (request_id, item_id, kind, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                request_id,
                item_id,
                kind.as_str(),
                fuli_domain::now_rfc3339()
            ],
        )?;
        Ok(written > 0)
    }

    /// Numbers for the last `days` days, for one project or (`None`) all of them.
    pub fn recall_stats(&self, days: i64, agent_id: Option<&str>) -> StoreResult<RecallStats> {
        self.recall_stats_where(days, agent_id.map(Some))
    }

    /// `project`: `None` = every request; `Some(None)` = requests with no project;
    /// `Some(Some(id))` = one project.
    fn recall_stats_where(
        &self,
        days: i64,
        project: Option<Option<&str>>,
    ) -> StoreResult<RecallStats> {
        let since = since(days);
        let (filter, pid) = match project {
            None => ("1 = 1", None),
            Some(None) => ("r.agent_id IS NULL", None),
            Some(Some(id)) => ("r.agent_id = ?2", Some(id)),
        };
        let sql = format!(
            "SELECT COUNT(*),
                    COALESCE(SUM(r.hit_count > 0), 0),
                    COALESCE(SUM(r.hit_count = 0), 0),
                    COALESCE(SUM(r.used_embeddings), 0),
                    COALESCE(SUM(EXISTS(SELECT 1 FROM recall_outcomes o WHERE o.request_id = r.id
                        AND o.kind IN ('reused', 'helpful'))), 0),
                    COALESCE(SUM(EXISTS(SELECT 1 FROM recall_outcomes o WHERE o.request_id = r.id
                        AND o.kind IN ('stale', 'wrong'))), 0)
             FROM recall_requests r WHERE r.created_at >= ?1 AND ({filter})"
        );
        let counts = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            ))
        };
        let (requests, with_hits, empty, used_embeddings, succeeded, stale_flagged) = match pid {
            Some(id) => self.conn.query_row(&sql, params![since, id], counts)?,
            None => self.conn.query_row(&sql, params![since], counts)?,
        };

        let pct_sql = format!(
            "SELECT r.latency_us FROM recall_requests r WHERE r.created_at >= ?1 AND ({filter})
             ORDER BY r.latency_us LIMIT 1 OFFSET {{off}}"
        );
        let percentile = |p: f64| -> StoreResult<Option<f64>> {
            if requests == 0 {
                return Ok(None);
            }
            let off = ((p * requests as f64).ceil() as i64 - 1).clamp(0, requests - 1);
            let sql = pct_sql.replace("{off}", &off.to_string());
            let us: Option<i64> = match pid {
                Some(id) => self
                    .conn
                    .query_row(&sql, params![since, id], |r| r.get(0))
                    .optional()?,
                None => self
                    .conn
                    .query_row(&sql, params![since], |r| r.get(0))
                    .optional()?,
            };
            Ok(us.map(|v| v as f64 / 1000.0))
        };

        Ok(RecallStats {
            days,
            requests,
            with_hits,
            empty,
            succeeded,
            stale_flagged,
            used_embeddings,
            hit_rate: ratio(with_hits, requests),
            success_rate: ratio(succeeded, requests),
            empty_rate: ratio(empty, requests),
            stale_rate: ratio(stale_flagged, with_hits),
            p50_latency_ms: percentile(0.50)?,
            p95_latency_ms: percentile(0.95)?,
        })
    }

    pub fn recall_stats_overview(&self) -> StoreResult<RecallStatsOverview> {
        let since30 = since(30);
        let mut stmt = self.conn.prepare(
            "SELECT r.agent_id, a.name, COUNT(*) AS n FROM recall_requests r
             LEFT JOIN agents a ON a.id = r.agent_id
             WHERE r.created_at >= ?1
             GROUP BY r.agent_id ORDER BY n DESC LIMIT 12",
        )?;
        let projects: Vec<(Option<String>, Option<String>)> = stmt
            .query_map([since30], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut by_project = Vec::with_capacity(projects.len());
        for (agent_id, agent_name) in projects {
            let stats = self.recall_stats_where(30, Some(agent_id.as_deref()))?;
            by_project.push(ProjectRecallStats {
                agent_id,
                agent_name,
                stats,
            });
        }
        Ok(RecallStatsOverview {
            last_7_days: self.recall_stats(7, None)?,
            last_30_days: self.recall_stats(30, None)?,
            by_project_30_days: by_project,
        })
    }

    /// Drop requests (and their hits and outcomes) older than `keep_days`.
    pub fn prune_recall_stats(&self, keep_days: i64) -> StoreResult<usize> {
        Ok(self.conn.execute(
            "DELETE FROM recall_requests WHERE created_at < ?1",
            [since(keep_days)],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UpsertKbItemInput;
    use fuli_domain::{HumanFeedback, KbItemStatus, KbItemType};

    fn item(store: &FuliStore, kb_id: &str, title: &str) -> String {
        store
            .upsert_kb_item(UpsertKbItemInput {
                id: None,
                kb_id: kb_id.into(),
                stable_key: None,
                item_type: KbItemType::Fact,
                status: KbItemStatus::Confirmed,
                lang: "zh-CN".into(),
                translation_of_id: None,
                title: title.into(),
                body: title.into(),
                context_summary: String::new(),
                aliases: Vec::new(),
                evidence: serde_json::json!({}),
                change_reason: "test".into(),
                changed_by: "test".into(),
            })
            .unwrap()
            .id
    }

    fn request(
        store: &FuliStore,
        client: &str,
        agent: Option<&str>,
        hits: &[&str],
        latency_us: i64,
    ) -> String {
        store
            .record_recall_request(&RecallRequestInput {
                client_id: client.into(),
                session_id: "s1".into(),
                agent_id: agent.map(ToOwned::to_owned),
                query: "发布 流程 release".into(),
                hits: hits.iter().map(|h| ((*h).to_string(), 1)).collect(),
                top_score: hits.first().map(|_| 3.2),
                latency_us,
                used_embeddings: false,
                embed_model: String::new(),
            })
            .unwrap()
    }

    #[test]
    fn rates_follow_the_documented_definitions() {
        let store = FuliStore::open_in_memory().unwrap();
        let agent = store.create_agent("潮池账本", "", "zh-CN", "").unwrap();
        let kb = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
        let a = item(&store, &kb.id, "发布流程");
        let b = item(&store, &kb.id, "预发布地址");

        request(&store, "claude-code", Some(&agent.id), &[&a, &b], 1_000);
        request(&store, "claude-code", Some(&agent.id), &[&b], 2_000);
        request(&store, "codex", Some(&agent.id), &[], 3_000);
        request(&store, "codex", None, &[], 10_000);

        // Reuse through a checkpoint bumps reuse_count AND attributes to the latest request.
        store
            .record_compounding_event(&agent.id, None, "kb_item", &a, 1, "claude-code", "")
            .unwrap();
        // The user marks b stale: goes to the latest request returning b (the 2nd one).
        store.apply_kb_feedback(&b, HumanFeedback::Stale).unwrap();
        // Same signal twice counts once.
        store.apply_kb_feedback(&b, HumanFeedback::Stale).unwrap();

        let s = store.recall_stats(7, None).unwrap();
        assert_eq!((s.requests, s.with_hits, s.empty), (4, 2, 2));
        assert_eq!(s.succeeded, 1);
        assert_eq!(s.stale_flagged, 1);
        assert_eq!(s.hit_rate, Some(0.5));
        assert_eq!(s.success_rate, Some(0.25));
        assert_eq!(s.empty_rate, Some(0.5));
        assert_eq!(s.stale_rate, Some(0.5));
        assert_eq!(s.p50_latency_ms, Some(2.0));
        assert_eq!(s.p95_latency_ms, Some(10.0));

        let proj = store.recall_stats(30, Some(&agent.id)).unwrap();
        assert_eq!(proj.requests, 3);
        let ov = store.recall_stats_overview().unwrap();
        assert_eq!(ov.by_project_30_days.len(), 2);
        assert_eq!(
            ov.by_project_30_days[0].agent_name.as_deref(),
            Some("潮池账本")
        );
        assert_eq!(ov.by_project_30_days[1].agent_id, None);
        assert_eq!(ov.by_project_30_days[1].stats.requests, 1);
    }

    #[test]
    fn outcomes_prefer_same_client_and_ignore_items_never_returned() {
        let store = FuliStore::open_in_memory().unwrap();
        let agent = store.create_agent("灯笼鱼官网", "", "zh-CN", "").unwrap();
        let kb = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
        let a = item(&store, &kb.id, "部署地址");
        let other = item(&store, &kb.id, "从没被检索到");

        let first = request(&store, "claude-code", Some(&agent.id), &[&a], 500);
        request(&store, "codex", Some(&agent.id), &[&a], 500);

        assert!(
            store
                .attribute_recall_outcome(&a, RecallOutcomeKind::Reused, Some("claude-code"))
                .unwrap()
        );
        let owner: String = store
            .conn
            .query_row(
                "SELECT request_id FROM recall_outcomes WHERE kind = 'reused'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(owner, first);
        assert!(
            !store
                .attribute_recall_outcome(&other, RecallOutcomeKind::Helpful, None)
                .unwrap()
        );
    }

    #[test]
    fn empty_window_has_no_rates_and_prune_cascades() {
        let store = FuliStore::open_in_memory().unwrap();
        let s = store.recall_stats(7, None).unwrap();
        assert_eq!(s.requests, 0);
        assert_eq!(s.hit_rate, None);
        assert_eq!(s.p50_latency_ms, None);

        let agent = store.create_agent("甲", "", "zh-CN", "").unwrap();
        let kb = store.primary_kb_for_agent(&agent.id).unwrap().unwrap();
        let a = item(&store, &kb.id, "条目");
        let id = request(&store, "codex", Some(&agent.id), &[&a], 100);
        store
            .attribute_recall_outcome(&a, RecallOutcomeKind::Helpful, None)
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE recall_requests SET created_at = '2000-01-01T00:00:00Z' WHERE id = ?1",
                [&id],
            )
            .unwrap();
        assert_eq!(store.prune_recall_stats(RECALL_STATS_KEEP_DAYS).unwrap(), 1);
        let left: i64 = store
            .conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM recall_hits) + (SELECT COUNT(*) FROM recall_outcomes)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn query_terms_are_tokenized_deduped_and_bounded() {
        let long = "发布 ".repeat(10) + &"term ".repeat(200) + &"x".repeat(300);
        let t = clip_terms(&long);
        assert!(t.len() <= QUERY_TERMS_MAX_BYTES);
        assert!(!t.contains("发布 发布"));
    }

    #[test]
    fn v4_database_gains_recall_tables_on_open() {
        let dir = std::env::temp_dir().join(format!("fuli-v5-{}", fuli_domain::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fuli.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            crate::schema::initialize_database(&conn).unwrap();
            conn.execute_batch(
                "DROP TABLE recall_outcomes; DROP TABLE recall_hits; DROP TABLE recall_requests;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 4).unwrap();
        }
        let store = FuliStore::open_path(&path).unwrap();
        assert_eq!(store.recall_stats(7, None).unwrap().requests, 0);
        let v: i32 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, crate::schema::SCHEMA_VERSION);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
