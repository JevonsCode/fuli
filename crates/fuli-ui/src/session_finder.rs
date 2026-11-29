//! 查找模式 answer card: "之前我在哪开发的 xxx 相关的" → a list of candidate sessions.
//!
//! ```text
//! ┌ 可能在这些会话里 ───────────────────────────────────────────┐
//! │ [C] Claude Code · fuli                                       │
//! │     Roundtable timeout tests                    [ 打开 ]     │
//! │     开始于 9 天前 · 最近活跃 2 小时前                         │
//! │     可能性 ▓▓▓▓▓▓▓░░░ 72%                                    │
//! │ ...                                                          │
//! │ 还有 18% 的可能不在这些会话里                                  │
//! └──────────────────────────────────────────────────────────────┘
//! ```
//!
//! Data comes from the daemon (`find_sessions` UI action → `fuli_session_finder::search`);
//! 打开 sends `open_found_session {client, session_id}` and the daemon builds the command
//! from its own index, so nothing typed here reaches a shell.
// Not wired into the concierge thread yet; see the hook notes in the handoff.

use fuli_ui_kit::{
    BadgeTone, ControlSize, Locale, colors, layout, primary_button, progress_bar, secondary_button,
    tag_chip, typography, with_tooltip,
};
use gpui_kit::*;
use serde::Deserialize;
use serde_json::json;

use crate::FuliAppView;
use crate::state::dispatch_ui_action;

/// Mirror of `fuli_session_finder::SessionMatch` as it arrives over IPC.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct SessionMatchData {
    pub client: String,
    pub session_id: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub started_at: u64,
    #[serde(default)]
    pub last_active_at: u64,
    pub likelihood: f64,
}

fn client_name(l: Locale, client: &str) -> &'static str {
    match client {
        "claude-code" => "Claude Code",
        "claude-desktop" => l.s("finder.client_claude_desktop"),
        "codex" => "Codex",
        "codex-app" => l.s("finder.client_codex_app"),
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "kiro" => "Kiro",
        _ => l.s("finder.client_other"),
    }
}

/// One-letter tile standing in for the client's logo.
fn client_initial(client: &str) -> &'static str {
    match client {
        "claude-code" | "claude-desktop" => "C",
        "codex" | "codex-app" => "X",
        "opencode" => "O",
        "cursor" => "U",
        "kiro" => "K",
        _ => "?",
    }
}

/// "2 小时前" style time; `0` means the client did not record it.
pub(crate) fn relative_time(l: Locale, at: u64, now: u64) -> String {
    if at == 0 {
        return l.s("finder.time_unknown").to_string();
    }
    let secs = now.saturating_sub(at);
    match secs {
        0..=89 => l.s("finder.time_just_now").to_string(),
        90..=3_599 => l.f("finder.time_minutes", &[("n", &(secs / 60))]),
        3_600..=86_399 => l.f("finder.time_hours", &[("n", &(secs / 3_600))]),
        86_400..=5_183_999 => l.f("finder.time_days", &[("n", &(secs / 86_400))]),
        _ => l.f("finder.time_months", &[("n", &(secs / 2_592_000))]),
    }
}

/// Whole percent, never shown as 0% or 100% (it is an estimate either way).
pub(crate) fn likelihood_pct(p: f64) -> u32 {
    ((p * 100.0).round() as u32).clamp(1, 99)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl FuliAppView {
    /// Send 打开 for one candidate and report the outcome as a toast.
    pub(crate) fn open_found_session(&mut self, m: &SessionMatchData, cx: &mut Context<Self>) {
        let l = self.locale();
        match dispatch_ui_action(
            &self.endpoint,
            "open_found_session",
            json!({ "client": m.client, "session_id": m.session_id }),
        ) {
            Ok(_) => self.push_toast(l.s("finder.opened"), BadgeTone::Success, cx),
            Err(err) => self.push_toast(
                l.f("finder.open_failed", &[("err", &err)]),
                BadgeTone::Danger,
                cx,
            ),
        }
    }

    /// The answer card for a find-intent turn. `key` keeps element ids unique per turn.
    pub(crate) fn render_session_finder_card(
        &self,
        key: &str,
        matches: &[SessionMatchData],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.locale();
        let card = div()
            .w_full()
            .max_w(px(560.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(12.0))
            .rounded(layout::radius_card())
            .bg(colors::surface())
            .border_1()
            .border_color(colors::border());

        if matches.is_empty() {
            return card
                .child(
                    div()
                        .text_size(typography::body_size())
                        .text_color(colors::muted())
                        .child(l.s("finder.empty")),
                )
                .into_any_element();
        }

        let now = now_secs();
        let mut card = card.child(
            div()
                .pb(px(6.0))
                .text_size(typography::card_title_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(colors::ink())
                .child(l.s("finder.heading")),
        );
        for (i, m) in matches.iter().enumerate() {
            if i > 0 {
                card = card.child(div().h(px(1.0)).bg(colors::border()));
            }
            card = card.child(self.render_session_match_row(key, i, m, now, cx));
        }
        let shown: f64 = matches.iter().map(|m| m.likelihood).sum();
        let elsewhere = ((1.0 - shown) * 100.0).round();
        if elsewhere >= 10.0 {
            card = card.child(
                div()
                    .pt(px(6.0))
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.f("finder.elsewhere", &[("pct", &(elsewhere as u32))])),
            );
        }
        card.into_any_element()
    }

    fn render_session_match_row(
        &self,
        key: &str,
        i: usize,
        m: &SessionMatchData,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = self.locale();
        let pct = likelihood_pct(m.likelihood);
        let project = if m.project.is_empty() {
            l.s("finder.unknown_project").to_string()
        } else {
            m.project.clone()
        };
        let tile = div()
            .size(px(22.0))
            .flex_shrink_0()
            .rounded(px(6.0))
            .bg(colors::subtle())
            .border_1()
            .border_color(colors::border())
            .flex()
            .items_center()
            .justify_center()
            .text_size(typography::meta_size())
            .font_weight(typography::WEIGHT_STRONG)
            .text_color(colors::ink())
            .child(client_initial(&m.client));

        let source_line = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_w(px(0.0))
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(client_name(l, &m.client))
            .child("·")
            .child(div().truncate().child(project));

        let title = div()
            .min_w(px(0.0))
            .truncate()
            .text_size(typography::body_size())
            .font_weight(typography::WEIGHT_MEDIUM)
            .text_color(colors::ink())
            .child(if m.title.is_empty() {
                l.s("finder.untitled").to_string()
            } else {
                m.title.clone()
            });

        let times = div()
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(format!(
                "{} · {}",
                l.f(
                    "finder.started",
                    &[("when", &relative_time(l, m.started_at, now))]
                ),
                l.f(
                    "finder.active",
                    &[("when", &relative_time(l, m.last_active_at, now))]
                ),
            ));

        let tone = if i == 0 {
            BadgeTone::Gold
        } else {
            BadgeTone::Neutral
        };
        let likelihood = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(typography::meta_size())
            .text_color(colors::muted())
            .child(l.s("finder.likelihood"))
            .child(
                div()
                    .w(px(112.0))
                    .child(progress_bar(m.likelihood as f32, tone)),
            )
            .child(
                div()
                    .text_color(colors::ink())
                    .font_weight(typography::WEIGHT_MEDIUM)
                    .child(format!("{pct}%")),
            );

        let target = m.clone();
        let button_id = format!("finder-open-{key}-{i}");
        let button = if i == 0 {
            primary_button(button_id, l.s("finder.open"), ControlSize::Sm)
        } else {
            secondary_button(button_id, l.s("finder.open"), ControlSize::Sm)
        }
        .on_click(cx.listener(move |this, _, _, cx| this.open_found_session(&target, cx)));
        let hint = if m.client == "cursor" {
            l.s("finder.open_project")
        } else if m.client.ends_with("-app") || m.client == "claude-desktop" {
            l.s("finder.open_in_app")
        } else {
            l.s("finder.open_in_terminal")
        };

        let mut body = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(source_line)
            .child(title)
            .child(times)
            .child(likelihood);
        if m.client == "cursor" {
            body = body.child(tag_chip(l.s("finder.cursor_hint")));
        }

        div()
            .py(px(8.0))
            .flex()
            .items_start()
            .gap(px(10.0))
            .child(tile)
            .child(body)
            .child(with_tooltip(button, hint, None))
    }
}

#[cfg(test)]
mod tests {
    use super::{Locale, SessionMatchData, client_name, likelihood_pct, relative_time};

    #[test]
    fn formats_relative_times() {
        let l = Locale::ZhCn;
        let now = 1_795_900_000;
        assert_eq!(relative_time(l, 0, now), "时间不详");
        assert_eq!(relative_time(l, now - 30, now), "刚刚");
        assert_eq!(relative_time(l, now - 600, now), "10 分钟前");
        assert_eq!(relative_time(l, now - 7_200, now), "2 小时前");
        assert_eq!(relative_time(l, now - 3 * 86_400, now), "3 天前");
        assert_eq!(relative_time(l, now - 90 * 86_400, now), "3 个月前");
    }

    #[test]
    fn likelihood_never_claims_certainty() {
        assert_eq!(likelihood_pct(0.999), 99);
        assert_eq!(likelihood_pct(0.001), 1);
        assert_eq!(likelihood_pct(0.724), 72);
    }

    #[test]
    fn parses_daemon_matches() {
        let raw = r#"{"matches":[{"client":"codex-app","client_name":"Codex 桌面版",
            "session_id":"019d","project":"fuli","cwd":"/w/fuli","title":"GPUI titlebar",
            "started_at":1,"last_active_at":2,"likelihood":0.6,"matched_terms":["gpui"],
            "open_hint":"x"}]}"#;
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let parsed: Vec<SessionMatchData> = serde_json::from_value(v["matches"].clone()).unwrap();
        assert_eq!(parsed[0].client, "codex-app");
        assert_eq!(client_name(Locale::ZhCn, "codex-app"), "Codex 桌面版");
    }
}
