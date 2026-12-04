//! 待你点头 / Your nod: what tidying or a bot suggests keeping, each as one plain
//! sentence with the person's own words behind it, and 同意 / 不要. The second tab
//! lists what already took effect, each with 撤销.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, Locale, Tone, badge, button, card, colors, divider,
    drawer, empty_line, field, group_label, icon_button, icons, page, page_header, quote, row_meta,
    stagger, tab, text_block, typography,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Value, json};
use std::rc::Rc;

use crate::daemon::{Daemon, UiError, flag, list, text};
use crate::pages::PageView;
use crate::pages::frame::{body, close_button, header_right};
use crate::pages::names::Names;
use crate::ui::{Loaded, Ui};
use crate::when::ago;

pub mod sentence;

use sentence::{clip, origin, targets};

/// One suggestion as the page shows it: already in plain words.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub id: String,
    pub sentence: String,
    pub origin: String,
    pub project: String,
    pub quotes: Vec<String>,
    /// The full text it would keep, for the drawer.
    pub detail: String,
    pub reason: String,
    pub auto_applied: bool,
    pub at: String,
}

pub struct NodsData {
    pending: Vec<Suggestion>,
    applied: Vec<Suggestion>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Waiting,
    Applied,
}

pub struct NodsPage {
    ui: Ui,
    loaded: Loaded<NodsData>,
    tab: Tab,
    open: Option<String>,
    /// Suggestions with an answer on its way, so a second click does nothing.
    busy: HashSet<String>,
}

/// The full text a suggestion would keep.
fn detail_of(what: &Value) -> String {
    let steps: Vec<String> = list(what, "steps")
        .iter()
        .enumerate()
        .map(|(i, s)| match s.as_str() {
            Some(step) => format!("{}. {step}", i + 1),
            None => format!("{}. {}", i + 1, text(s, "title")),
        })
        .collect();
    let mut parts: Vec<String> = ["body", "content", "summary", "note"]
        .iter()
        .map(|f| text(what, f).to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if !steps.is_empty() {
        parts.push(steps.join("\n"));
    }
    parts.join("\n\n")
}

/// The title of a piece of memory read by id, empty when it cannot be read.
fn title_by_id(daemon: &Daemon, id: &str) -> String {
    daemon
        .read_one(id, None)
        .map(|piece| match text(&piece, "title") {
            "" => text(&piece, "content").to_string(),
            title => title.to_string(),
        })
        .unwrap_or_default()
}

/// Reads one list of suggestions and turns each into plain words.
fn read_list(
    daemon: &Daemon,
    status: &str,
    names: &Names,
    l: Locale,
    titles: &mut HashMap<String, String>,
) -> Result<Vec<Suggestion>, UiError> {
    let answer = daemon.manage("proposal.list", json!({ "status": status, "limit": 100 }))?;
    let rows = list(&answer, "proposals");
    for row in rows {
        for id in targets(row.get("what").unwrap_or(&Value::Null)) {
            titles
                .entry(id)
                .or_insert_with_key(|id| title_by_id(daemon, id));
        }
    }
    Ok(rows
        .iter()
        .map(|row| {
            let what = row.get("what").cloned().unwrap_or(Value::Null);
            let title_of = |id: &str| titles.get(id).cloned().unwrap_or_default();
            let bot_name = |id: &str| names.bot(id).map(str::to_string);
            Suggestion {
                id: text(row, "id").to_string(),
                sentence: sentence::sentence(text(row, "op"), &what, l, &title_of),
                origin: origin(text(row, "source"), l, &bot_name),
                project: names
                    .project(text(row, "project_id"))
                    .unwrap_or_default()
                    .to_string(),
                quotes: list(row, "quotes")
                    .iter()
                    .filter_map(|q| q.as_str().or_else(|| q.get("text").and_then(Value::as_str)))
                    .map(str::to_string)
                    .collect(),
                detail: detail_of(&what),
                reason: text(row, "reason").to_string(),
                auto_applied: flag(row, "auto_applied"),
                at: text(row, "created_at").to_string(),
            }
        })
        .filter(|s| !s.id.is_empty())
        .collect())
}

impl NodsPage {
    pub fn new(ui: Ui, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            tab: Tab::Waiting,
            open: None,
            busy: HashSet::new(),
        };
        page.reload(cx);
        page
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let generation = self.loaded.start();
        let l = self.ui.l;
        self.ui.run(
            cx,
            move |daemon| {
                let names = Names::load(daemon)?;
                let mut titles = HashMap::new();
                let pending = read_list(daemon, "pending", &names, l, &mut titles)?;
                let applied = read_list(daemon, "applied", &names, l, &mut titles)?;
                Ok(NodsData { pending, applied })
            },
            move |page, result, cx| {
                page.loaded.finish(generation, result);
                cx.notify();
            },
        );
        cx.notify();
    }

    fn find(&self, id: &str) -> Option<&Suggestion> {
        let data = self.loaded.data.as_ref()?;
        data.pending
            .iter()
            .chain(&data.applied)
            .find(|s| s.id == id)
    }

    /// 同意 / 不要 / 撤销: one call, then a toast naming the suggestion.
    fn answer(&mut self, id: String, action: &'static str, cx: &mut Context<Self>) {
        let Some(what) = self.find(&id).map(|found| clip(&found.sentence, 40)) else {
            return;
        };
        self.send(id, what, action, cx);
    }

    /// `what` names the suggestion in the toast. It is carried along because a turned-down
    /// suggestion is on neither list any more when its 撤销 is clicked.
    fn send(&mut self, id: String, what: String, action: &'static str, cx: &mut Context<Self>) {
        if !self.busy.insert(id.clone()) {
            return;
        }
        let l = self.ui.l;
        let said = match action {
            "proposal.approve" => l.f("nods.approved", &[("what", &what)]),
            "proposal.reject" => l.f("nods.rejected", &[("what", &what)]),
            _ => l.f("nods.undone", &[("what", &what)]),
        };
        // What 撤销 on the toast does: an agreed one is taken back, a turned-down one
        // waits again.
        let take_back = match action {
            "proposal.approve" => Some("proposal.undo"),
            "proposal.reject" => Some("proposal.reopen"),
            _ => None,
        };
        self.open = None;
        let call_id = id.clone();
        self.ui.run(
            cx,
            move |daemon| daemon.manage(action, json!({ "id": call_id })),
            move |page, result, cx| {
                page.busy.remove(&id);
                match (result, take_back) {
                    (Ok(_), Some(take_back)) => {
                        let entity = cx.entity();
                        page.ui.done_with_undo(
                            cx,
                            said,
                            Rc::new(move |_, cx| {
                                let (id, what) = (id.clone(), what.clone());
                                entity.update(cx, |page, cx| page.send(id, what, take_back, cx));
                            }),
                        );
                    }
                    (Ok(_), None) => page.ui.done(cx, said),
                    (Err(err), _) => page.ui.failed(cx, &err),
                }
                page.reload(cx);
            },
        );
        cx.notify();
    }

    fn tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let waiting = self.loaded.data.as_ref().map_or(0, |d| d.pending.len());
        let waiting_label: SharedString = match waiting {
            0 => l.s("nods.tab_waiting").into(),
            n => l.f("nods.tab_waiting_n", &[("n", &n)]).into(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(
                tab("tab-waiting", waiting_label, self.tab == Tab::Waiting).on_click(cx.listener(
                    |page, _, _, cx| {
                        page.tab = Tab::Waiting;
                        cx.notify();
                    },
                )),
            )
            .child(
                tab(
                    "tab-applied",
                    l.s("nods.tab_applied"),
                    self.tab == Tab::Applied,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    page.tab = Tab::Applied;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn meta(&self, s: &Suggestion) -> String {
        let l = self.ui.l;
        let mut parts = vec![s.origin.clone()];
        if !s.project.is_empty() {
            parts.push(s.project.clone());
        }
        let when = ago(&s.at, Utc::now(), l);
        if !when.is_empty() {
            parts.push(when);
        }
        parts.join(" · ")
    }

    fn waiting_card(&self, s: &Suggestion, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let busy = self.busy.contains(&s.id);
        let (open_id, yes_id, no_id) = (s.id.clone(), s.id.clone(), s.id.clone());
        let element = card()
            .id(SharedString::from(format!("nod-{}", s.id)))
            .cursor_pointer()
            .on_click(cx.listener(move |page, _, _, cx| {
                page.open = Some(open_id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .text_size(typography::row_size())
                    .font_weight(typography::WEIGHT_MEDIUM)
                    .text_color(colors::ink())
                    .child(s.sentence.clone()),
            )
            .children(s.quotes.first().map(|q| quote(clip(q, 90))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().flex_1().min_w(px(0.0)).child(row_meta(self.meta(s))))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .gap(px(8.0))
                            .opacity(if busy { 0.5 } else { 1.0 })
                            .child(
                                button(
                                    SharedString::from(format!("no-{}", s.id)),
                                    ButtonKind::Secondary,
                                    l.s("nods.reject"),
                                    ControlSize::Sm,
                                )
                                .on_click(cx.listener(
                                    move |page, _, _, cx| {
                                        cx.stop_propagation();
                                        page.answer(no_id.clone(), "proposal.reject", cx)
                                    },
                                )),
                            )
                            .child(
                                button(
                                    SharedString::from(format!("yes-{}", s.id)),
                                    ButtonKind::Primary,
                                    l.s("nods.approve"),
                                    ControlSize::Sm,
                                )
                                .on_click(cx.listener(
                                    move |page, _, _, cx| {
                                        cx.stop_propagation();
                                        page.answer(yes_id.clone(), "proposal.approve", cx)
                                    },
                                )),
                            ),
                    ),
            );
        stagger(
            SharedString::from(format!("nod-in-{}", s.id)),
            index,
            element.into_any_element(),
        )
    }

    fn applied_row(&self, s: &Suggestion, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let (open_id, undo_id) = (s.id.clone(), s.id.clone());
        let mut meta = self.meta(s);
        if s.auto_applied {
            meta = format!("{meta} · {}", l.s("nods.auto_applied"));
        }
        fuli_ui_kit::row_card(SharedString::from(format!("applied-{}", s.id)))
            .on_click(cx.listener(move |page, _, _, cx| {
                page.open = Some(open_id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(fuli_ui_kit::row_title(s.sentence.clone()))
                    .child(row_meta(meta)),
            )
            .child(
                button(
                    SharedString::from(format!("undo-{}", s.id)),
                    ButtonKind::Ghost,
                    l.s("common.undo"),
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    cx.stop_propagation();
                    page.answer(undo_id.clone(), "proposal.undo", cx)
                })),
            )
            .into_any_element()
    }

    fn list(&self, data: &NodsData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        match self.tab {
            Tab::Waiting if data.pending.is_empty() => {
                empty_line(l.s("nods.empty")).into_any_element()
            }
            Tab::Applied if data.applied.is_empty() => {
                empty_line(l.s("nods.applied_empty")).into_any_element()
            }
            Tab::Waiting => div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .children(
                    data.pending
                        .iter()
                        .enumerate()
                        .map(|(i, s)| self.waiting_card(s, i, cx)),
                )
                .into_any_element(),
            Tab::Applied => div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .children(data.applied.iter().map(|s| self.applied_row(s, cx)))
                .into_any_element(),
        }
    }

    fn drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.ui.l;
        let s = self.find(self.open.as_deref()?)?.clone();
        let waiting = self
            .loaded
            .data
            .as_ref()
            .is_some_and(|d| d.pending.iter().any(|p| p.id == s.id));
        let mut parts = div().flex().flex_col().gap(px(16.0));
        if !s.detail.is_empty() {
            parts = parts.child(field(
                l.s("nods.what_it_keeps"),
                text_block(s.detail.clone()),
            ));
        }
        if !s.quotes.is_empty() {
            parts = parts.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(group_label(l.s("nods.your_words")))
                    .children(s.quotes.iter().map(|q| quote(q.clone()))),
            );
        }
        if !s.reason.is_empty() {
            parts = parts.child(field(l.s("nods.why"), text_block(s.reason.clone())));
        }
        parts = parts.child(divider()).child(field(
            l.s("nods.from_label"),
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(s.origin.clone())
                .children(
                    s.auto_applied
                        .then(|| badge(l.s("nods.auto_applied"), Tone::Neutral)),
                ),
        ));
        let footer = match waiting {
            true => {
                let (yes_id, no_id) = (s.id.clone(), s.id.clone());
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        button(
                            "drawer-no",
                            ButtonKind::Secondary,
                            l.s("nods.reject"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.answer(no_id.clone(), "proposal.reject", cx)
                        })),
                    )
                    .child(
                        button(
                            "drawer-yes",
                            ButtonKind::Primary,
                            l.s("nods.approve"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.answer(yes_id.clone(), "proposal.approve", cx)
                        })),
                    )
            }
            false => {
                let undo_id = s.id.clone();
                div().child(
                    button(
                        "drawer-undo",
                        ButtonKind::Secondary,
                        l.s("common.undo"),
                        ControlSize::Md,
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.answer(undo_id.clone(), "proposal.undo", cx)
                    })),
                )
            }
        };
        let close = cx.listener(|page, _, _, cx| {
            page.open = None;
            cx.notify();
        });
        let entity = cx.entity();
        Some(drawer(
            "nods-drawer",
            DrawerParts {
                title: s.sentence.clone().into(),
                subtitle: Some(self.meta(&s).into()),
                close: close_button(close),
                body: parts.into_any_element(),
                footer: Some(footer.into_any_element()),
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

impl PageView for NodsPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.drawer(cx)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }
}

impl Render for NodsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        let refresh = icon_button("nods-refresh", icons::REFRESH, ControlSize::Md)
            .on_click(cx.listener(|page, _, _, cx| page.reload(cx)));
        let header = page_header(
            l.s("nav.nods"),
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
                l.s("nods.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        page("nods-scroll", header, Some(self.tabs(cx)), content)
    }
}
