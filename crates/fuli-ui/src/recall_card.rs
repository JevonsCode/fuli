//! 找记忆的效果：AI 来问 FULI 时找到了多少、找到的有没有被用上。
//!
//! Renders the `recall_stats` field of the dashboard snapshot (computed by
//! `fuli_store::recall_stats`; see that module for what each number means).

use fuli_ui_kit::{Locale, colors, kv_row, section_card, section_header, stat_tile, typography};
use gpui_kit::*;
use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RecallWindowData {
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub with_hits: i64,
    #[serde(default)]
    pub empty: i64,
    #[serde(default)]
    pub succeeded: i64,
    #[serde(default)]
    pub stale_flagged: i64,
    #[serde(default)]
    pub used_embeddings: i64,
    #[serde(default)]
    pub hit_rate: Option<f64>,
    #[serde(default)]
    pub success_rate: Option<f64>,
    #[serde(default)]
    pub empty_rate: Option<f64>,
    #[serde(default)]
    pub stale_rate: Option<f64>,
    #[serde(default)]
    pub p50_latency_ms: Option<f64>,
    #[serde(default)]
    pub p95_latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RecallProjectData {
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub stats: RecallWindowData,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RecallOverviewData {
    #[serde(default)]
    pub last_7_days: RecallWindowData,
    #[serde(default)]
    pub last_30_days: RecallWindowData,
    #[serde(default)]
    pub by_project_30_days: Vec<RecallProjectData>,
}

fn pct(rate: Option<f64>) -> String {
    rate.map_or_else(|| "—".to_string(), |r| format!("{:.0}%", r * 100.0))
}

fn ms(v: Option<f64>) -> String {
    v.map_or_else(|| "—".to_string(), |v| format!("{v:.0}"))
}

/// One line per project: "问 12 次 · 找到 83% · 用上 40%".
fn project_line(l: Locale, s: &RecallWindowData) -> String {
    l.f(
        "recall.project_line",
        &[
            ("n", &s.requests),
            ("hit", &pct(s.hit_rate)),
            ("used", &pct(s.success_rate)),
        ],
    )
}

pub fn render(l: Locale, data: &RecallOverviewData) -> Div {
    let week = &data.last_7_days;
    let month = &data.last_30_days;
    let mut card = section_card()
        .child(section_header(l.s("recall.title"), None))
        .child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(l.s("recall.subtitle")),
        );

    if month.requests == 0 {
        return card.child(
            div()
                .text_size(typography::body_size())
                .text_color(colors::muted())
                .child(l.s("recall.empty")),
        );
    }

    let tile = |value: String, label: &'static str, sub: String| {
        div()
            .flex_1()
            .min_w(px(0.0))
            .child(stat_tile(value, label, sub))
    };
    card = card
        .child(
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(l.f("recall.week_heading", &[("n", &week.requests)])),
        )
        .child(
            div()
                .flex()
                .gap(px(10.0))
                .child(tile(
                    pct(week.hit_rate),
                    l.s("recall.found"),
                    l.f(
                        "recall.found_sub",
                        &[("n", &week.requests), ("m", &week.with_hits)],
                    ),
                ))
                .child(tile(
                    pct(week.success_rate),
                    l.s("recall.used"),
                    l.f("recall.used_sub", &[("m", &week.succeeded)]),
                ))
                .child(tile(
                    pct(week.empty_rate),
                    l.s("recall.missed"),
                    l.f("recall.missed_sub", &[("m", &week.empty)]),
                ))
                .child(tile(
                    pct(week.stale_rate),
                    l.s("recall.stale"),
                    l.f("recall.stale_sub", &[("m", &week.stale_flagged)]),
                )),
        )
        .child(kv_row(
            l.s("recall.speed"),
            l.f(
                "recall.speed_value",
                &[
                    ("p50", &ms(week.p50_latency_ms)),
                    ("p95", &ms(week.p95_latency_ms)),
                ],
            ),
        ))
        .child(kv_row(l.s("recall.month"), project_line(l, month)))
        .child(kv_row(
            l.s("recall.semantic"),
            l.f("recall.semantic_value", &[("n", &month.used_embeddings)]),
        ));

    for p in data.by_project_30_days.iter().take(6) {
        let name = p
            .agent_name
            .clone()
            .unwrap_or_else(|| l.s("recall.no_project").to_string());
        card = card.child(kv_row(name, project_line(l, &p.stats)));
    }

    card.child(
        div()
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(l.s("recall.footnote")),
    )
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the gpui glob import shadows `#[test]`.
    use super::{RecallOverviewData, ms, pct, project_line};
    use fuli_ui_kit::Locale;

    #[test]
    fn snapshot_json_parses_and_formats_plainly() {
        let v = serde_json::json!({
            "last_7_days": { "requests": 4, "with_hits": 3, "hit_rate": 0.75,
                "success_rate": null, "p50_latency_ms": 1.6 },
            "by_project_30_days": [{ "agent_id": null, "agent_name": null,
                "stats": { "requests": 1 } }]
        });
        let d: RecallOverviewData = serde_json::from_value(v).unwrap();
        assert_eq!(pct(d.last_7_days.hit_rate), "75%");
        assert_eq!(pct(d.last_7_days.success_rate), "—");
        assert_eq!(ms(d.last_7_days.p50_latency_ms), "2");
        assert_eq!(d.by_project_30_days[0].stats.requests, 1);
        let line = project_line(Locale::ZhCn, &d.last_7_days);
        assert!(line.contains("75%"), "{line}");
        assert!(!line.contains('{'), "{line}");
    }
}
