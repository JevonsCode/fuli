//! 调用记录 / Call log: everything bots, hooks, tidying and waking did through FULI,
//! newest first, filtered by project, source and kind. A row opens the full answer and
//! the chain of calls it belonged to.

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, LoadingSize, Tone, badge, button, colors, divider,
    drawer, empty_line, field, group_label, icon_button, icons, loading_row, page, page_header,
    row_card, row_meta, row_title, text_block, typography,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Value, json};

use crate::daemon::{UiError, text};
use crate::pages::PageView;
use crate::pages::choice_filter::ChoiceFilter;
use crate::pages::frame::{body, close_button, header_right};
use crate::pages::names::Names;
use crate::ui::{Loaded, Ui};
use crate::when::clock;

pub mod model;
mod note_words;

use model::{
    CallRow, SOURCES, duration, heading, indent_chain, parse_calls, readable_body, source_word,
    tokens, tool_word, who_and_where,
};

/// Calls read per page of the log.
const PAGE: usize = 50;

pub struct CallsData {
    rows: Vec<CallRow>,
    names: Names,
    /// Fewer than a full page came back: there is nothing older.
    at_end: bool,
}

pub struct CallDetail {
    id: String,
    body: String,
    chain: Vec<(usize, CallRow)>,
}

pub struct CallsPage {
    ui: Ui,
    loaded: Loaded<CallsData>,
    /// Rises with every fresh read, so an older page of the log is not added to a
    /// list read since.
    generation: u64,
    loading_more: bool,
    project: ChoiceFilter,
    source: ChoiceFilter,
    tool: ChoiceFilter,
    /// Every kind of call seen so far, so the kind filter keeps its options after a pick.
    tools_seen: Vec<String>,
    open: Option<String>,
    detail: Loaded<CallDetail>,
}

impl CallsPage {
    pub fn new(ui: Ui, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let l = ui.l;
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            generation: 0,
            loading_more: false,
            project: ChoiceFilter::new(l.s("filter.all_projects"), 180.0),
            source: ChoiceFilter::new(l.s("calls.all_sources"), 150.0),
            tool: ChoiceFilter::new(l.s("calls.all_tools"), 200.0),
            tools_seen: Vec::new(),
            open: None,
            detail: Loaded::default(),
        };
        page.reload(cx);
        page
    }

    /// `after` is the id of the last call shown, when asking for the next page.
    fn args(&self, after: Option<String>) -> Value {
        let mut args = json!({ "limit": PAGE });
        let picks = [
            ("project", self.project.selected()),
            ("source", self.source.selected()),
            ("tool", self.tool.selected()),
        ];
        for (name, value) in picks {
            if let Some(value) = value {
                args[name] = json!(value);
            }
        }
        if let Some(after) = after {
            args["before_id"] = json!(after);
        }
        args
    }

    fn note_tools(&mut self, rows: &[CallRow]) {
        for row in rows {
            if !self.tools_seen.contains(&row.tool) {
                self.tools_seen.push(row.tool.clone());
            }
        }
    }

    /// Reads the newest calls for the current filters.
    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.loaded.start();
        let args = self.args(None);
        self.ui.run(
            cx,
            move |daemon| -> Result<CallsData, UiError> {
                let rows = parse_calls(&daemon.manage("call.list", args)?);
                Ok(CallsData {
                    at_end: rows.len() < PAGE,
                    rows,
                    names: Names::load(daemon)?,
                })
            },
            move |page, result, cx| {
                if let Ok(data) = &result {
                    page.note_tools(&data.rows);
                }
                page.loaded.finish(generation, result);
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Reads the page of calls older than the last one shown.
    fn more(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.loaded.data.as_ref().and_then(|d| d.rows.last()) else {
            return;
        };
        if self.loading_more {
            return;
        }
        self.loading_more = true;
        let generation = self.generation;
        let args = self.args(Some(last.id.clone()));
        self.ui.run(
            cx,
            move |daemon| daemon.manage("call.list", args).map(|a| parse_calls(&a)),
            move |page, result, cx| {
                page.loading_more = false;
                if generation != page.generation {
                    return;
                }
                match result {
                    Ok(rows) => {
                        page.note_tools(&rows);
                        if let Some(data) = &mut page.loaded.data {
                            data.at_end = rows.len() < PAGE;
                            for row in rows {
                                if !data.rows.iter().any(|r| r.id == row.id) {
                                    data.rows.push(row);
                                }
                            }
                        }
                    }
                    Err(err) => page.ui.failed(cx, &err),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn open(&mut self, row: CallRow, cx: &mut Context<Self>) {
        self.open = Some(row.id.clone());
        self.detail = Loaded::default();
        let generation = self.detail.start();
        self.ui.run(
            cx,
            move |daemon| -> Result<CallDetail, UiError> {
                let answer = daemon.manage("call.body", json!({ "id": row.id }))?;
                let chain = match row.trace_id.is_empty() {
                    true => vec![row.clone()],
                    false => parse_calls(
                        &daemon.manage("call.chain", json!({ "trace_id": row.trace_id }))?,
                    ),
                };
                Ok(CallDetail {
                    id: row.id.clone(),
                    body: readable_body(text(&answer, "body")),
                    chain: indent_chain(&chain),
                })
            },
            move |page, result, cx| {
                page.detail.finish(generation, result);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn who(&self, row: &CallRow, names: &Names) -> String {
        who_and_where(row, names.bot(&row.bot_id), self.ui.l)
    }

    fn toolbar(&self) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(self.project.render())
            .child(self.source.render())
            .child(self.tool.render())
            .into_any_element()
    }

    fn row(&self, row: &CallRow, names: &Names, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let mut meta = vec![self.who(row, names)];
        if !row.detail.is_empty() {
            meta.push(note_words::in_words(&row.detail, l));
        }
        let what = heading(row, l);
        let cost = [duration(row.ms), tokens(row.tokens)]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let (word, tone) = match row.ok {
            true => (l.s("calls.ok"), Tone::Success),
            false => (l.s("calls.failed"), Tone::Danger),
        };
        let open = row.clone();
        row_card(SharedString::from(format!("call-{}", row.id)))
            .on_click(cx.listener(move |page, _, _, cx| page.open(open.clone(), cx)))
            .child(
                div()
                    .w(px(44.0))
                    .flex_shrink_0()
                    .text_size(typography::group_size())
                    .text_color(colors::muted())
                    .child(clock(&row.at)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(what))
                    .child(row_meta(meta.join(" · "))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.0))
                    .child(badge(word, tone))
                    .child(
                        div()
                            .h(px(16.0))
                            .text_size(typography::group_size())
                            .text_color(colors::muted())
                            .child(cost),
                    ),
            )
            .into_any_element()
    }

    fn list(&self, data: &CallsData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        if data.rows.is_empty() {
            return empty_line(l.s("calls.empty")).into_any_element();
        }
        let more = match (data.at_end, self.loading_more) {
            (true, _) => None,
            (false, true) => Some(loading_row(
                "calls-more",
                LoadingSize::Inline,
                l.s("calls.loading_more"),
            )),
            (false, false) => Some(
                button(
                    "calls-more",
                    ButtonKind::Secondary,
                    l.s("calls.more"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(|page, _, _, cx| page.more(cx)))
                .into_any_element(),
            ),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(data.rows.iter().map(|r| self.row(r, &data.names, cx)))
            .children(more.map(|m| div().pt(px(8.0)).flex().justify_center().child(m)))
            .into_any_element()
    }

    fn chain_line(&self, depth: usize, call: &CallRow, current: bool) -> AnyElement {
        let what = heading(call, self.ui.l);
        div()
            .pl(px(16.0 * depth as f32))
            .h(px(26.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(typography::body_size())
            .child(
                div()
                    .w(px(40.0))
                    .flex_shrink_0()
                    .text_size(typography::group_size())
                    .text_color(colors::muted())
                    .child(clock(&call.at)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(match call.ok {
                        true => colors::ink(),
                        false => colors::danger(),
                    })
                    .font_weight(match current {
                        true => typography::WEIGHT_STRONG,
                        false => typography::WEIGHT_REGULAR,
                    })
                    .child(what),
            )
            .into_any_element()
    }

    fn drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.ui.l;
        let data = self.loaded.data.as_ref()?;
        let row = data
            .rows
            .iter()
            .find(|r| Some(&r.id) == self.open.as_ref())?;
        let detail = body(
            &self.detail,
            l,
            l.s("calls.loading_detail"),
            cx.listener(|page, _, _, cx| {
                let row = page
                    .loaded
                    .data
                    .as_ref()
                    .and_then(|d| d.rows.iter().find(|r| Some(&r.id) == page.open.as_ref()))
                    .cloned();
                if let Some(row) = row {
                    page.open(row, cx);
                }
            }),
            |detail| {
                let mut parts = div().flex().flex_col().gap(px(16.0));
                if detail.chain.len() > 1 {
                    parts = parts.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(group_label(l.s("calls.chain")))
                            .children(
                                detail
                                    .chain
                                    .iter()
                                    .map(|(d, c)| self.chain_line(*d, c, c.id == detail.id)),
                            ),
                    );
                }
                parts
                    .child(field(
                        l.s("calls.answer"),
                        match detail.body.is_empty() {
                            true => row_meta(l.s("calls.no_body")).into_any_element(),
                            false => text_block(detail.body.clone()).into_any_element(),
                        },
                    ))
                    .into_any_element()
            },
        );
        let facts = [
            tool_word(&row.tool, l),
            duration(row.ms),
            tokens(row.tokens),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let subtitle = format!("{} · {}", clock(&row.at), self.who(row, &data.names));
        let content = div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(field(l.s("calls.what"), facts))
            .children((!row.ok).then(|| badge(l.s("calls.failed"), Tone::Danger)))
            .child(divider())
            .child(detail);
        let close = cx.listener(|page, _, _, cx| {
            page.open = None;
            cx.notify();
        });
        let entity = cx.entity();
        Some(drawer(
            "calls-drawer",
            DrawerParts {
                title: heading(row, l).into(),
                subtitle: Some(subtitle.into()),
                close: close_button(close),
                body: content.into_any_element(),
                footer: None,
            },
            Rc::new(move |_, cx| {
                entity.update(cx, |page, cx| {
                    page.open = None;
                    cx.notify();
                })
            }),
        ))
    }
}

impl PageView for CallsPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.drawer(cx)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.fetch(cx);
    }
}

impl Render for CallsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        if let Some(data) = &self.loaded.data {
            let projects = data.names.projects.clone();
            self.project.sync(
                &projects,
                window,
                cx,
                |page, cx| page.fetch(cx),
                |page| &mut page.project,
            );
        }
        let sources: Vec<(String, String)> = SOURCES
            .iter()
            .map(|s| (s.to_string(), source_word(s, l)))
            .collect();
        self.source.sync(
            &sources,
            window,
            cx,
            |page, cx| page.fetch(cx),
            |page| &mut page.source,
        );
        let tools: Vec<(String, String)> = self
            .tools_seen
            .iter()
            .map(|t| (t.clone(), tool_word(t, l)))
            .collect();
        self.tool.sync(
            &tools,
            window,
            cx,
            |page, cx| page.fetch(cx),
            |page| &mut page.tool,
        );

        let refresh = icon_button("calls-refresh", icons::REFRESH, ControlSize::Md)
            .on_click(cx.listener(|page, _, _, cx| page.reload(cx)));
        let header = page_header(
            l.s("nav.calls"),
            Some(header_right(
                self.loaded.pending,
                Some(refresh.into_any_element()),
            )),
        );
        let content = match &self.loaded.data {
            Some(data) => self.list(data, cx),
            None => body(
                &self.loaded,
                l,
                l.s("calls.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        page("calls-scroll", header, Some(self.toolbar()), content)
    }
}
