//! 运行日志：每次对话里 FULI 做了哪几步（Hook / MCP），每步一个 tag。
//!
//! Left: recent sessions. Right: the selected session as a timeline, one group per
//! Hook event or MCP call, each step a coloured tag + one-line title + short detail.
//! A step with full content opens in place: the person's message, the exact injected text,
//! tool arguments and results, the reply, or everything the model received that turn.

use std::collections::{HashMap, HashSet};

use fuli_ui_kit::{
    BadgeTone, ControlSize, Locale, TimelineEntry, colors, copy_icon_button, empty_state,
    fuli_icon, fuli_timeline, ghost_button, hover_fill, layout, section_card, section_header,
    typography,
};
use gpui_kit::*;
use serde::Deserialize;
use serde_json::json;

use super::FuliAppView;

#[derive(Debug, Clone, Deserialize)]
pub struct RunSessionRow {
    pub client_id: String,
    pub session_id: String,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub traces: i64,
    pub steps: i64,
    pub tokens_est: i64,
    pub last_at: String,
    #[serde(default)]
    pub recording: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunStepRow {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub has_body: bool,
    pub trace_id: String,
    pub source: String,
    pub tag: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub duration_us: i64,
    pub tokens_est: i64,
    pub created_at: String,
}

#[derive(Default)]
pub struct RunLogState {
    pub sessions: Vec<RunSessionRow>,
    pub selected: Option<(String, String)>,
    pub steps: Vec<RunStepRow>,
    /// Indices of expanded traces (newest one opens by default).
    pub expanded: HashSet<usize>,
    pub error: Option<String>,
    /// Full content of the steps opened so far, by step id.
    pub opened: HashMap<String, StepContent>,
    /// Open sections inside a step's "everything the model received": (step, group, section).
    pub open_sections: HashSet<(String, usize, usize)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContextSection {
    pub title: String,
    pub chars: usize,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContextGroup {
    pub title: String,
    pub sections: Vec<ContextSection>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TurnContextData {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub groups: Vec<ContextGroup>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone)]
pub enum StepContent {
    Text(String),
    Context(TurnContextData),
    Failed(String),
}

/// Longest text drawn in place; the copy button always copies all of it.
const SHOWN_CHARS: usize = 20_000;

/// A fenced block the Markdown view shows as selectable text with a copy button.
fn fenced(text: &str) -> String {
    let shown: String = text.chars().take(SHOWN_CHARS).collect();
    let lang = if shown.trim_start().starts_with('{') || shown.trim_start().starts_with('[') {
        "json"
    } else {
        "text"
    };
    // A fence longer than any run of backticks inside, so nothing breaks out of it.
    let mut fence = "```".to_string();
    while shown.contains(&fence) {
        fence.push('`');
    }
    format!("{fence}{lang}\n{shown}\n{fence}")
}

fn opens(st: &RunStepRow) -> bool {
    st.has_body || st.tag == "context"
}

/// Plain-language tag label + chip colours (bg, fg). Colours come from kit tokens.
fn tag_style(l: Locale, tag: &str) -> (&'static str, Rgba, Rgba) {
    match tag {
        "trigger" => (l.s("runlog.tag_trigger"), colors::ink(), colors::surface()),
        "project" => (
            l.s("runlog.tag_project"),
            colors::gold_soft(),
            colors::gold(),
        ),
        "rules" => (
            l.s("runlog.tag_rules"),
            colors::warning_bg(),
            colors::warning(),
        ),
        "inbox" => (
            l.s("runlog.tag_inbox"),
            colors::warning_bg(),
            colors::warning(),
        ),
        "workstream" => (
            l.s("runlog.tag_workstream"),
            colors::subtle(),
            colors::ink(),
        ),
        "dedup" => (l.s("runlog.tag_dedup"), colors::subtle(), colors::muted()),
        "skip" => (l.s("runlog.tag_skip"), colors::subtle(), colors::muted()),
        "search" => (
            l.s("runlog.tag_search"),
            colors::success_bg(),
            colors::success(),
        ),
        "hit" => (
            l.s("runlog.tag_hit"),
            colors::success_bg(),
            colors::success(),
        ),
        "miss" => (l.s("runlog.tag_miss"), colors::subtle(), colors::muted()),
        "write" => (l.s("runlog.tag_write"), colors::gold_soft(), colors::gold()),
        "epoch" => (l.s("runlog.tag_epoch"), colors::gold_soft(), colors::gold()),
        "diff" => (l.s("runlog.tag_diff"), colors::gold_soft(), colors::gold()),
        "reply" => (l.s("runlog.tag_reply"), colors::subtle(), colors::ink()),
        "context" => (
            l.s("runlog.tag_context"),
            colors::gold_soft(),
            colors::gold(),
        ),
        "error" => (
            l.s("runlog.tag_error"),
            colors::danger_bg(),
            colors::danger(),
        ),
        "return" => (l.s("runlog.tag_return"), colors::subtle(), colors::ink()),
        _ => (l.s("runlog.tag_step"), colors::subtle(), colors::muted()),
    }
}

fn tag_chip_colored(l: Locale, tag: &str) -> Div {
    let (label, bg, fg) = tag_style(l, tag);
    div()
        .flex_shrink_0()
        .w(px(52.0))
        .h(px(20.0))
        .rounded(layout::radius_pill())
        .bg(bg)
        .text_color(fg)
        .text_size(typography::meta_size())
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(label)
}

fn short_time(ts: &str) -> String {
    ts.get(11..19).unwrap_or(ts).to_string()
}

/// Tone for the one-line trace summary: errors first, then hits, misses, deliveries.
fn trace_tone(steps: &[&RunStepRow]) -> BadgeTone {
    let has = |t: &str| steps.iter().any(|s| s.tag == t);
    if has("error") {
        BadgeTone::Danger
    } else if has("hit") || has("write") {
        BadgeTone::Success
    } else if has("miss") || has("skip") {
        BadgeTone::Neutral
    } else if steps.first().is_some_and(|s| s.source == "hook") {
        BadgeTone::Gold
    } else {
        BadgeTone::Warning
    }
}

/// "识别到 Saturn · 命中 5 条 · 返回 ~1332 tok" — the steps that matter, in order.
fn trace_summary(steps: &[&RunStepRow]) -> String {
    steps
        .iter()
        .skip(1)
        .filter(|s| !matches!(s.tag.as_str(), "dedup" | "workstream"))
        .map(|s| s.title.clone())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl RunLogState {
    fn trace_count(&self) -> usize {
        let mut n = 0;
        let mut last = "";
        for st in &self.steps {
            if st.trace_id != last {
                n += 1;
                last = &st.trace_id;
            }
        }
        n
    }

    pub fn load(endpoint: &str) -> Self {
        let mut st = Self::default();
        match crate::state::dispatch_ui_action(endpoint, "run_sessions", json!({ "limit": 40 })) {
            Ok(v) => {
                st.sessions = serde_json::from_value(v["sessions"].clone()).unwrap_or_default();
            }
            Err(e) => st.error = Some(e),
        }
        if let Some(first) = st.sessions.first() {
            let key = (first.client_id.clone(), first.session_id.clone());
            st.select(endpoint, key);
        }
        st
    }

    pub fn select(&mut self, endpoint: &str, key: (String, String)) {
        match crate::state::dispatch_ui_action(
            endpoint,
            "run_steps",
            json!({ "client": key.0, "session": key.1 }),
        ) {
            Ok(v) => {
                self.steps = serde_json::from_value(v["steps"].clone()).unwrap_or_default();
                self.error = None;
                self.expanded.clear();
                self.opened.clear();
                self.open_sections.clear();
                let traces = self.trace_count();
                if traces > 0 {
                    self.expanded.insert(traces - 1);
                }
            }
            Err(e) => self.error = Some(e),
        }
        self.selected = Some(key);
    }
}

impl RunLogState {
    /// Open or close a step's full content (fetched once, then kept while the page lives).
    pub fn toggle_step(&mut self, endpoint: &str, step_id: &str) {
        if self.opened.remove(step_id).is_some() {
            return;
        }
        let content = match crate::state::dispatch_ui_action(
            endpoint,
            "run_step_body",
            json!({ "id": step_id }),
        ) {
            Ok(v) => match serde_json::from_value::<TurnContextData>(v["context"].clone()) {
                Ok(ctx) if v.get("context").is_some() => StepContent::Context(ctx),
                _ => StepContent::Text(v["body"].as_str().unwrap_or_default().to_string()),
            },
            Err(e) => StepContent::Failed(e),
        };
        self.opened.insert(step_id.to_string(), content);
    }
}

fn text_block(id: String, text: &str) -> AnyElement {
    let full = text.to_string();
    let cut = text.chars().count() > SHOWN_CHARS;
    let md = fuli_ui_kit::render_markdown_with_diagrams(id.clone(), &fenced(text), |tv| {
        tv.selectable(true).code_block_actions(|block, _, _| {
            let code = block.code().to_string();
            copy_icon_button("runlog-copy", false, ControlSize::Sm).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
            })
        })
    });
    let mut col = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w(px(0.0))
        .child(md);
    if cut {
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(format!(
                    "太长了，这里只显示前 {SHOWN_CHARS} 字（共 {} 字）",
                    full.chars().count()
                ))
                .child(
                    ghost_button(format!("{id}-all"), "复制全部", ControlSize::Sm).on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full.clone()));
                        },
                    ),
                ),
        );
    }
    col.into_any_element()
}

impl FuliAppView {
    fn render_step_content(&self, st: &RunStepRow, cx: &mut Context<Self>) -> Option<AnyElement> {
        let content = self.run_log.opened.get(&st.id)?;
        let muted = |t: String| {
            div()
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(t)
        };
        Some(match content {
            StepContent::Failed(e) => muted(format!("没读到：{e}")).into_any_element(),
            StepContent::Text(t) if t.is_empty() => {
                muted("这一步没有更多内容".into()).into_any_element()
            }
            StepContent::Text(t) => text_block(format!("runlog-body-{}", st.id), t),
            StepContent::Context(ctx) => {
                let mut col = div().flex().flex_col().gap(px(10.0)).min_w(px(0.0));
                let mut head = format!("来自 {}", ctx.path);
                if let Some(m) = &ctx.model {
                    head = format!("模型 {m} · {head}");
                }
                col = col.child(muted(head));
                if !ctx.note.is_empty() {
                    col = col.child(muted(ctx.note.clone()));
                }
                for (gi, g) in ctx.groups.iter().enumerate() {
                    let total: usize = g.sections.iter().map(|s| s.chars).sum();
                    let mut group = div().flex().flex_col().gap(px(4.0)).child(
                        div()
                            .text_size(typography::body_size())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors::ink())
                            .child(format!("{} · {total} 字", g.title)),
                    );
                    for (si, s) in g.sections.iter().enumerate() {
                        let key = (st.id.clone(), gi, si);
                        let open = self.run_log.open_sections.contains(&key);
                        let toggle_key = key.clone();
                        let row = div()
                            .id(SharedString::from(format!("ctx-{}-{gi}-{si}", st.id)))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(layout::radius_control())
                            .cursor_pointer()
                            .relative()
                            .child(hover_fill(
                                "hover",
                                layout::radius_control(),
                                colors::hover(),
                            ))
                            .child(fuli_icon(
                                if open {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                12.0,
                                colors::muted(),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(typography::meta_size())
                                    .text_color(colors::ink())
                                    .child(s.title.clone()),
                            )
                            .child(muted(format!("{} 字", s.chars)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.run_log.open_sections.remove(&toggle_key) {
                                    this.run_log.open_sections.insert(toggle_key.clone());
                                }
                                cx.notify();
                            }));
                        group = group.child(row);
                        if open {
                            group = group.child(div().pl(px(20.0)).child(text_block(
                                format!("ctx-body-{}-{gi}-{si}", st.id),
                                &s.text,
                            )));
                        }
                    }
                    col = col.child(group);
                }
                col.into_any_element()
            }
        })
    }

    pub(crate) fn render_run_log(&self, cx: &mut Context<Self>) -> Div {
        let l = self.locale();
        let log = &self.run_log;

        let mut list = div().flex().flex_col().gap(px(6.0));
        if log.sessions.is_empty() {
            list = list.child(empty_state(l.s("runlog.empty"), l.s("runlog.empty_hint")));
        }
        for (i, s) in log.sessions.iter().enumerate() {
            let key = (s.client_id.clone(), s.session_id.clone());
            let active = log.selected.as_ref() == Some(&key);
            let project = s
                .agent_name
                .clone()
                .unwrap_or_else(|| l.s("runlog.no_project").to_string());
            let row = div()
                .id(("run-session", i))
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(layout::radius_control())
                .border_1()
                .border_color(if active {
                    colors::ink()
                } else {
                    colors::border()
                })
                .bg(if active {
                    colors::surface()
                } else {
                    colors::canvas()
                })
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .relative()
                .child(hover_fill(
                    "hover",
                    layout::radius_control(),
                    colors::hover(),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(typography::body_size())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colors::ink())
                                .child(project),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .children(match s.recording.as_str() {
                                    "capture_paused" => Some(fuli_ui_kit::status_badge(
                                        l.s("runlog.badge_paused"),
                                        BadgeTone::Warning,
                                    )),
                                    "disabled" => Some(fuli_ui_kit::status_badge(
                                        l.s("runlog.badge_off"),
                                        BadgeTone::Neutral,
                                    )),
                                    _ => None,
                                })
                                .child(
                                    div()
                                        .text_size(typography::meta_size())
                                        .text_color(colors::muted())
                                        .child(short_time(&s.last_at)),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(typography::meta_size())
                        .text_color(colors::muted())
                        .child(l.f(
                            "runlog.session_meta",
                            &[
                                (
                                    "client",
                                    &match &s.model {
                                        Some(m) => format!("{} · {m}", s.client_id),
                                        None => s.client_id.clone(),
                                    },
                                ),
                                ("session", &s.session_id.chars().take(8).collect::<String>()),
                                ("traces", &s.traces),
                                ("steps", &s.steps),
                                ("tokens", &s.tokens_est),
                            ],
                        )),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_log.select(&this.endpoint, key.clone());
                    cx.notify();
                }));
            list = list.child(row);
        }

        // Right: one timeline entry per trace (one Hook event / one MCP call); expanding
        // it shows every step with its tag.
        let mut groups: Vec<(String, Vec<&RunStepRow>)> = Vec::new();
        for st in &log.steps {
            match groups.last_mut() {
                Some((id, v)) if *id == st.trace_id => v.push(st),
                _ => groups.push((st.trace_id.clone(), vec![st])),
            }
        }
        let mut entries = Vec::new();
        for (gi, (_, steps)) in groups.iter().enumerate() {
            let head = steps[0];
            let tokens: i64 = steps.iter().map(|s| s.tokens_est).sum();
            let mut detail = div().flex().flex_col().gap(px(8.0)).pt(px(4.0));
            // The first step is the entry's own title; it shows here only to open its content.
            for (si, st) in steps.iter().enumerate() {
                if si == 0 && !opens(st) {
                    continue;
                }
                let mut text = div().flex().flex_col().gap(px(2.0)).min_w(px(0.0)).child(
                    div()
                        .text_size(typography::body_size())
                        .text_color(colors::ink())
                        .child(st.title.clone()),
                );
                if !st.detail.is_empty() {
                    text = text.child(
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child(st.detail.clone()),
                    );
                }
                if opens(st) {
                    let open = log.opened.contains_key(&st.id);
                    let id = st.id.clone();
                    let label = match (open, st.tag.as_str()) {
                        (true, _) => "收起",
                        (false, "context") => "看模型收到的全部内容",
                        (false, _) => "看完整内容",
                    };
                    text = text.child(
                        div().flex().child(
                            ghost_button(format!("runlog-open-{}", st.id), label, ControlSize::Sm)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_log.toggle_step(&this.endpoint, &id);
                                    cx.notify();
                                })),
                        ),
                    );
                    if let Some(body) = self.render_step_content(st, cx) {
                        text = text.child(body);
                    }
                }
                detail = detail.child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .items_start()
                        .child(tag_chip_colored(l, &st.tag))
                        .child(text),
                );
            }
            let source = if head.source == "hook" { "Hook" } else { "MCP" };
            let summary = trace_summary(steps);
            let mut entry = TimelineEntry::new(source, trace_tone(steps), head.title.clone())
                .time(short_time(&head.created_at))
                .duration(format!(
                    "{:.2} ms · ~{tokens} tok",
                    head.duration_us as f64 / 1000.0
                ))
                .detail(detail.into_any_element())
                .expanded(log.expanded.contains(&gi));
            if !summary.is_empty() {
                entry = entry.subtitle(summary);
            }
            entries.push(entry);
        }
        let timeline = if groups.is_empty() {
            div().child(empty_state(l.s("runlog.no_steps"), ""))
        } else {
            div().child(fuli_timeline(
                "run-timeline-list",
                entries,
                cx.listener(|this, idx: &usize, _, cx| {
                    if !this.run_log.expanded.remove(idx) {
                        this.run_log.expanded.insert(*idx);
                    }
                    cx.notify();
                }),
            ))
        };

        let mut header = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .mb(px(12.0))
            .child(section_header(l.s("runlog.title"), None))
            .child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("runlog.subtitle")),
            );
        // Whether FULI records the selected session, with one-click switches.
        if let Some(sel) = log.selected.clone()
            && let Some(row) = log
                .sessions
                .iter()
                .find(|s| s.client_id == sel.0 && s.session_id == sel.1)
        {
            let mode = if row.recording.is_empty() {
                "normal"
            } else {
                row.recording.as_str()
            };
            let (status, tone) = match mode {
                "capture_paused" => (l.s("runlog.recording_paused"), BadgeTone::Warning),
                "disabled" => (l.s("runlog.recording_off"), BadgeTone::Neutral),
                _ => (l.s("runlog.recording_on"), BadgeTone::Success),
            };
            let mut buttons = div().flex().items_center().gap(px(6.0));
            for (target, label) in [
                ("normal", l.s("runlog.resume")),
                ("capture_paused", l.s("runlog.pause")),
                ("disabled", l.s("runlog.close")),
            ] {
                if target == mode {
                    continue;
                }
                let key = sel.clone();
                buttons = buttons.child(
                    fuli_ui_kit::secondary_button(
                        format!("runlog-rec-{target}"),
                        label,
                        ControlSize::Sm,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match crate::state::dispatch_ui_action(
                            &this.endpoint,
                            "set_session_recording",
                            json!({ "client": key.0, "session": key.1, "mode": target }),
                        ) {
                            Ok(_) => {
                                for s in &mut this.run_log.sessions {
                                    if s.client_id == key.0 && s.session_id == key.1 {
                                        s.recording = target.to_string();
                                    }
                                }
                            }
                            Err(e) => this.run_log.error = Some(e),
                        }
                        cx.notify();
                    })),
                );
            }
            header = header.child(
                div()
                    .mt(px(8.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(fuli_ui_kit::status_badge(status, tone))
                    .child(buttons),
            );
            header = header.child(
                div()
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(l.s("runlog.recording_hint")),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .gap(px(16.0))
            .child(
                div()
                    .w(px(300.0))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(fuli_icon("list-clock", 16.0, colors::ink()))
                            .child(
                                div()
                                    .text_size(typography::section_size())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(l.s("runlog.recent_sessions")),
                            ),
                    )
                    .child(
                        div()
                            .id("run-session-list")
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .child(list),
                    ),
            )
            .child(
                div()
                    .id("run-timeline")
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_y_scroll()
                    .child(section_card().child(header).child(timeline)),
            )
    }
}
