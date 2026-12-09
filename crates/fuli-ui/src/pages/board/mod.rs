//! 进度看板 / Board: every project's open work, what waits for the person first. The
//! numbers at the top lead to the pages where they can be acted on.

use chrono::Utc;
use fuli_domain::WorkStatus;
use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, Tone, badge, button, card, checkbox, colors, divider,
    drawer, empty_line, field, group_label, icon_button, icons, page, page_header, row_card,
    row_meta, row_title, stagger, stat_tile, tab, typography,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::Value;
use std::rc::Rc;

use crate::daemon::{UiError, count};
use crate::pages::choice_filter::ChoiceFilter;
use crate::pages::frame::{body, close_button, header_right};
use crate::pages::names::Names;
use crate::pages::{Page, PageView};
use crate::ui::{Loaded, Ui};
use crate::when::ago;

pub mod model;
pub mod recap;

use model::{ProjectGroup, WorkRow, group, parse_rows, waits_for_person};
use recap::{Recap, Stretch};

/// The three numbers at the top of the board.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overview {
    pub work_waiting: u64,
    pub suggestions_waiting: u64,
    pub turns_not_tidied: u64,
    /// Rises whenever the service writes anything.
    pub changes: u64,
}

impl Overview {
    pub fn from_answer(answer: &Value) -> Self {
        Self {
            work_waiting: count(answer, "work_waiting_for_you"),
            suggestions_waiting: count(answer, "suggestions_waiting"),
            turns_not_tidied: count(answer, "turns_not_tidied"),
            changes: count(answer, "changes"),
        }
    }
}

pub struct BoardData {
    overview: Overview,
    rows: Vec<WorkRow>,
    names: Names,
}

pub struct BoardPage {
    ui: Ui,
    loaded: Loaded<BoardData>,
    include_done: bool,
    filter: ChoiceFilter,
    /// The row whose drawer is open.
    open: Option<String>,
    open_first: bool,
    /// 回顾 is open, looking this far back.
    looking_back: Option<Stretch>,
    recap: Loaded<Recap>,
}

impl BoardPage {
    pub fn new(ui: Ui, open_first: bool, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let l = ui.l;
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            include_done: false,
            filter: ChoiceFilter::new(l.s("filter.all_projects"), 200.0),
            open: None,
            open_first,
            looking_back: None,
            recap: Loaded::default(),
        };
        page.reload(cx);
        page
    }

    fn load(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let generation = match quiet {
            true => self.loaded.start_quietly(),
            false => self.loaded.start(),
        };
        let include_done = self.include_done;
        self.ui.run(
            cx,
            move |daemon| -> Result<BoardData, UiError> {
                let overview = Overview::from_answer(&daemon.manage("overview", Value::Null)?);
                let names = Names::load(daemon)?;
                let rows = parse_rows(&daemon.board(include_done)?);
                Ok(BoardData {
                    overview,
                    rows,
                    names,
                })
            },
            move |page, result, cx| {
                page.loaded.finish(generation, result);
                if page.open_first
                    && let Some(first) = page.loaded.data.as_ref().and_then(|d| d.rows.first())
                {
                    page.open = Some(first.id.clone());
                    page.open_first = false;
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Opens 回顾 on `stretch`, or moves it there. What was shown stays until the new
    /// stretch is read, except when the drawer was closed in between.
    pub(crate) fn look_back(&mut self, stretch: Stretch, cx: &mut Context<Self>) {
        if self.looking_back.is_none() {
            self.recap = Loaded::default();
        }
        self.looking_back = Some(stretch);
        self.open = None;
        let generation = self.recap.start();
        self.ui.run(
            cx,
            move |daemon| {
                let args = serde_json::json!({ "since": stretch.since(), "limit": 12 });
                Ok(recap::parse(&daemon.manage("summary.facts", args)?))
            },
            move |page, result, cx| {
                page.recap.finish(generation, result);
                cx.notify();
            },
        );
        cx.notify();
    }

    /// What 回顾 shows, once read.
    #[cfg(test)]
    pub(crate) fn looked_back(&self) -> Option<&Recap> {
        self.looking_back.and(self.recap.data.as_ref())
    }

    fn recap_drawer(&self, stretch: Stretch, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let tabs = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .children(Stretch::ALL.map(|s| {
                tab(
                    SharedString::from(format!("recap-{}", s.since())),
                    s.label(l),
                    s == stretch,
                )
                .on_click(cx.listener(move |page, _, _, cx| page.look_back(s, cx)))
            }));
        let content = body(
            &self.recap,
            l,
            l.s("recap.loading"),
            cx.listener(move |page, _, _, cx| page.look_back(stretch, cx)),
            |data| recap::body(data, Utc::now(), l),
        );
        let close = cx.listener(|page, _, _, cx| {
            page.looking_back = None;
            cx.notify();
        });
        let dismiss = cx.listener(|page, _: &(), _, cx| {
            page.looking_back = None;
            cx.notify();
        });
        let subtitle = match &self.recap.data {
            Some(data) => l.f(
                "recap.total",
                &[("sessions", &data.sessions), ("turns", &data.turns)],
            ),
            None => l.s("recap.subtitle").to_string(),
        };
        drawer(
            "recap-drawer",
            DrawerParts {
                title: l.s("recap.title").into(),
                subtitle: Some(subtitle.into()),
                close: close_button(close),
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(tabs)
                    .child(content)
                    .into_any_element(),
                footer: None,
            },
            Rc::new(move |window, cx| dismiss(&(), window, cx)),
        )
    }

    fn stat_tiles(&self, data: &BoardData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let o = &data.overview;
        let tiles: [(&str, u64, &str, Page); 3] = [
            (
                "tile-work",
                o.work_waiting,
                l.s("board.tile_work"),
                Page::Board,
            ),
            (
                "tile-nods",
                o.suggestions_waiting,
                l.s("board.tile_nods"),
                Page::Nods,
            ),
            (
                "tile-tidy",
                o.turns_not_tidied,
                l.s("board.tile_tidy"),
                Page::Settings,
            ),
        ];
        div()
            .w_full()
            .flex()
            .gap(px(12.0))
            .children(tiles.into_iter().map(|(id, value, label, target)| {
                let ui = self.ui.clone();
                stat_tile(
                    id,
                    value.to_string(),
                    label,
                    value > 0 && target != Page::Settings,
                )
                .on_click(cx.listener(move |_, _, _, cx| ui.goto(cx, target)))
            }))
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(self.filter.render())
            .child(checkbox(
                "include-done",
                l.s("board.include_done"),
                self.include_done,
                cx.listener(|page, checked: &bool, _, cx| {
                    page.include_done = *checked;
                    page.reload(cx);
                }),
            ))
            .into_any_element()
    }

    fn status_badge(&self, row: &WorkRow) -> AnyElement {
        let l = self.ui.l;
        let (label, tone) = match row.status {
            _ if waits_for_person(row) => (l.s("board.status_waiting"), Tone::Gold),
            WorkStatus::Doing | WorkStatus::WaitingYou => {
                (l.s("board.status_doing"), Tone::Success)
            }
            WorkStatus::Paused => (l.s("board.status_paused"), Tone::Neutral),
            WorkStatus::Done => (l.s("board.status_done"), Tone::Neutral),
        };
        badge(label, tone).into_any_element()
    }

    fn row(
        &self,
        row: &WorkRow,
        names: &Names,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.ui.l;
        let who = names.bot(&row.bot_id).unwrap_or_default();
        let when = ago(&row.updated_at, Utc::now(), l);
        let meta: SharedString = match (who.is_empty(), when.is_empty()) {
            (true, _) => when.into(),
            (false, true) => who.to_string().into(),
            (false, false) => format!("{who} · {when}").into(),
        };
        let second = match waits_for_person(row) && !row.needs_decision.is_empty() {
            true => div()
                .h(px(18.0))
                .min_w(px(0.0))
                .text_size(typography::group_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::gold())
                .truncate()
                .child(l.f("board.decide", &[("what", &row.needs_decision)])),
            false => row_meta(match row.state.is_empty() {
                true => l.s("board.no_state").to_string(),
                false => row.state.clone(),
            }),
        };
        let id = row.id.clone();
        let element = row_card(SharedString::from(format!("work-{}", row.id)))
            .on_click(cx.listener(move |page, _, _, cx| {
                page.open = Some(id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(row.title.clone()))
                    .child(second),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.0))
                    .child(self.status_badge(row))
                    .child(
                        div()
                            .h(px(16.0))
                            .text_size(typography::group_size())
                            .text_color(colors::muted())
                            .child(meta),
                    ),
            );
        stagger(
            SharedString::from(format!("work-in-{}", row.id)),
            index,
            element.into_any_element(),
        )
    }

    fn groups(&self, data: &BoardData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let groups: Vec<ProjectGroup> = group(&data.rows, &data.names, self.filter.selected());
        if groups.is_empty() {
            return empty_line(l.s("board.empty")).into_any_element();
        }
        let mut index = 0;
        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .children(groups.iter().map(|g| {
                let name = match g.project_name.is_empty() {
                    true => l.s("board.unnamed_project").to_string(),
                    false => g.project_name.clone(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(group_label(name))
                    .children(g.rows.iter().map(|r| {
                        index += 1;
                        self.row(r, &data.names, index, cx)
                    }))
            }))
            .into_any_element()
    }

    fn drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.ui.l;
        let data = self.loaded.data.as_ref()?;
        let row = data
            .rows
            .iter()
            .find(|r| Some(&r.id) == self.open.as_ref())?;
        let project = data.names.project(&row.project_id).unwrap_or_default();
        let bot = data.names.bot(&row.bot_id).unwrap_or_default();
        let when = ago(&row.updated_at, Utc::now(), l);
        let subtitle = [project, bot, when.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" · ");
        let mut parts = div().flex().flex_col().gap(px(16.0));
        if !row.needs_decision.is_empty() {
            parts = parts.child(
                card()
                    .bg(colors::gold_soft())
                    .border_color(colors::gold_soft())
                    .child(group_label(l.s("board.decide_label")))
                    .child(
                        div()
                            .text_size(typography::row_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::ink())
                            .child(row.needs_decision.clone()),
                    ),
            );
        }
        parts = parts
            .child(field(
                l.s("board.state_label"),
                match row.state.is_empty() {
                    true => l.s("board.no_state").to_string(),
                    false => row.state.clone(),
                },
            ))
            .children((!row.next_steps.is_empty()).then(|| {
                let steps: Vec<String> = row
                    .next_steps
                    .iter()
                    .enumerate()
                    .map(|(i, step)| format!("{}. {step}", i + 1))
                    .collect();
                field(l.s("board.next_label"), steps.join("\n"))
            }))
            .child(divider())
            // The row keeps the badge its own width; a column would stretch it across.
            .child(field(
                l.s("board.status_label"),
                div().flex().child(self.status_badge(row)),
            ));
        let close = cx.listener(|page, _, _, cx| {
            page.open = None;
            cx.notify();
        });
        let dismiss = cx.listener(|page, _: &(), _, cx| {
            page.open = None;
            cx.notify();
        });
        Some(drawer(
            "board-drawer",
            DrawerParts {
                title: row.title.clone().into(),
                subtitle: Some(subtitle.into()),
                close: close_button(close),
                body: parts.into_any_element(),
                footer: None,
            },
            Rc::new(move |window, cx| dismiss(&(), window, cx)),
        ))
    }
}

impl PageView for BoardPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.looking_back {
            Some(stretch) => Some(self.recap_drawer(stretch, cx)),
            None => self.drawer(cx),
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(false, cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(true, cx);
    }
}

impl Render for BoardPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        if let Some(data) = &self.loaded.data {
            let projects = data.names.projects.clone();
            self.filter.sync(
                &projects,
                window,
                cx,
                |_, cx| cx.notify(),
                |page| &mut page.filter,
            );
        }
        let refresh = icon_button("board-refresh", icons::REFRESH, ControlSize::Md)
            .on_click(cx.listener(|page, _, _, cx| page.reload(cx)));
        let look_back = button(
            "board-recap",
            ButtonKind::Secondary,
            l.s("board.recap"),
            ControlSize::Md,
        )
        .on_click(cx.listener(|page, _, _, cx| page.look_back(Stretch::Today, cx)));
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(look_back)
            .child(refresh);
        let header = page_header(
            l.s("nav.board"),
            Some(header_right(
                self.loaded.pending,
                Some(actions.into_any_element()),
            )),
        );
        let content = match &self.loaded.data {
            Some(data) => div()
                .flex()
                .flex_col()
                .gap(px(20.0))
                .child(self.stat_tiles(data, cx))
                .child(self.groups(data, cx))
                .into_any_element(),
            None => body(
                &self.loaded,
                l,
                l.s("board.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        page("board-scroll", header, Some(self.toolbar(cx)), content)
    }
}
