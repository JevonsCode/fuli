//! Ranking sessions for a "where did I work on X" query.
//!
//! **Formula** (all inputs are local; nothing is sent anywhere):
//!
//! 1. Query terms `T` = `fuli_store::tokenize_query_terms(query)` (CJK bigrams + ASCII
//!    identifiers and their parts) minus filler words ("之前", "相关", "session", ...).
//! 2. Each term gets an IDF weight over the whole index, `w(t) = ln(1 + N / (1 + df(t)))`,
//!    so rare words ("圆桌", "gpui") count more than common ones ("修复", "test").
//! 3. Each session's best field for a term gives `f(t)`: title 1.0, project folder 0.9,
//!    user prompts / chat sample 0.7, touched file paths 0.6, otherwise 0.
//! 4. `text = Σ w(t)·f(t) / Σ w(t)` ∈ [0, 1] — sessions with `text = 0` are not candidates.
//! 5. `recency = 0.5 ^ (days since last active / 21)` (three-week half-life).
//! 6. `score = 0.85·text + 0.15·recency`.
//! 7. 可能性 over the top 8 candidates is a softmax with a "none of these" option:
//!    `p_i = e^(6·score_i) / (e^(6·0.45) + Σ_j e^(6·score_j))`.
//!    The shares therefore add up to less than 100%; the remainder is the chance that the
//!    session is not among them (e.g. it lived in a client FULI cannot read). One perfect
//!    match lands around 90%+, two equal matches split it, and a lone weak match stays low.
//!    Results under 3% are dropped.

use std::collections::HashMap;

use fuli_store::tokenize_query_terms;
use serde::{Deserialize, Serialize};

use crate::open::open_plan;
use crate::text::project_terms;
use crate::{Client, SessionRecord};

const W_TITLE: f64 = 1.0;
const W_PROJECT: f64 = 0.9;
const W_TEXT: f64 = 0.7;
const W_PATH: f64 = 0.6;
const TEXT_SHARE: f64 = 0.85;
const HALF_LIFE_DAYS: f64 = 21.0;
const SHARPNESS: f64 = 6.0;
const NONE_OF_THESE: f64 = 0.45;
const POOL: usize = 8;
const MIN_LIKELIHOOD: f64 = 0.03;

/// One candidate, ready for the answer card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMatch {
    /// `Client::id()`, e.g. `"claude-code"`.
    pub client: String,
    pub client_name: String,
    pub session_id: String,
    /// Folder name, e.g. `fuli` (empty when the client does not record one).
    pub project: String,
    pub cwd: String,
    pub title: String,
    pub started_at: u64,
    pub last_active_at: u64,
    /// 0.0–1.0; shown as 可能性.
    pub likelihood: f64,
    /// Query words found in this session (lowercase), for "为什么是它".
    pub matched_terms: Vec<String>,
    /// Plain-language label for the open button's tooltip, e.g. "在终端里继续这个会话".
    pub open_hint: String,
    /// Set when the client cannot jump to the exact chat (Cursor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_note: Option<String>,
}

/// Words that describe the question rather than the work.
const FILLER: [&str; 33] = [
    "之前", "以前", "上次", "我在", "在哪", "哪里", "哪个", "个会", "会话", "对话", "相关", "关的",
    "开发", "发的", "做的", "做过", "弄的", "写的", "改的", "那个", "一下", "找找", "找一", "客户",
    "户端", "where", "did", "work", "worked", "working", "on", "the", "which",
];

pub(crate) fn query_terms(query: &str) -> Vec<String> {
    tokenize_query_terms(query)
        .into_iter()
        .filter(|t| !FILLER.contains(&t.as_str()))
        .filter(|t| t.chars().count() >= 2 || t.chars().all(|c| c.is_ascii_digit()))
        .collect()
}

/// Rank `sessions` for `query` (see the module docs for the formula).
pub fn search(
    sessions: &[SessionRecord],
    query: &str,
    now_secs: u64,
    limit: usize,
) -> Vec<SessionMatch> {
    let terms = query_terms(query);
    if terms.is_empty() || sessions.is_empty() {
        return Vec::new();
    }
    let projects: Vec<Vec<String>> = sessions.iter().map(|s| project_terms(&s.cwd)).collect();

    let n = sessions.len() as f64;
    let mut df: HashMap<&str, usize> = HashMap::new();
    for (s, proj) in sessions.iter().zip(&projects) {
        for t in &terms {
            if field_weight(s, proj, t) > 0.0 {
                *df.entry(t.as_str()).or_default() += 1;
            }
        }
    }
    let weights: Vec<f64> = terms
        .iter()
        .map(|t| (1.0 + n / (1.0 + *df.get(t.as_str()).unwrap_or(&0) as f64)).ln())
        .collect();
    let total_w: f64 = weights.iter().sum();
    if total_w <= 0.0 {
        return Vec::new();
    }

    let mut scored: Vec<(f64, usize, Vec<String>)> = Vec::new();
    for (i, (s, proj)) in sessions.iter().zip(&projects).enumerate() {
        let mut hit = 0.0;
        let mut matched = Vec::new();
        for (t, w) in terms.iter().zip(&weights) {
            let f = field_weight(s, proj, t);
            if f > 0.0 {
                hit += w * f;
                matched.push(t.clone());
            }
        }
        if hit <= 0.0 {
            continue;
        }
        let text = hit / total_w;
        let age_days = now_secs.saturating_sub(s.last_active_at) as f64 / 86_400.0;
        let recency = 0.5f64.powf(age_days / HALF_LIFE_DAYS);
        let score = TEXT_SHARE * text + (1.0 - TEXT_SHARE) * recency;
        scored.push((score, i, matched));
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                sessions[b.1]
                    .last_active_at
                    .cmp(&sessions[a.1].last_active_at),
            )
    });
    scored.truncate(POOL);

    let denom: f64 = (SHARPNESS * NONE_OF_THESE).exp()
        + scored
            .iter()
            .map(|(s, _, _)| (SHARPNESS * s).exp())
            .sum::<f64>();
    scored
        .into_iter()
        .map(|(score, i, matched)| ((SHARPNESS * score).exp() / denom, i, matched))
        .filter(|(p, _, _)| *p >= MIN_LIKELIHOOD)
        .take(limit.max(1))
        .map(|(p, i, matched)| to_match(&sessions[i], p, matched))
        .collect()
}

fn field_weight(s: &SessionRecord, project: &[String], term: &str) -> f64 {
    let has = |v: &[String]| v.iter().any(|x| x == term);
    if has(&s.title_terms) {
        W_TITLE
    } else if has(project) {
        W_PROJECT
    } else if has(&s.text_terms) {
        W_TEXT
    } else if has(&s.path_terms) {
        W_PATH
    } else {
        0.0
    }
}

fn to_match(s: &SessionRecord, likelihood: f64, matched_terms: Vec<String>) -> SessionMatch {
    let plan = open_plan(s);
    SessionMatch {
        client: s.client.id().to_string(),
        client_name: Client::display_name(s.client).to_string(),
        session_id: s.session_id.clone(),
        project: s.project_label(),
        cwd: s.cwd.clone(),
        title: s.headline().to_string(),
        started_at: s.started_at,
        last_active_at: s.last_active_at,
        likelihood,
        matched_terms,
        open_hint: plan.label,
        open_note: plan.note,
    }
}
