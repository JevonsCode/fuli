//! 知识和习惯 / Knowledge and habits: what FULI remembers. Knowledge can be searched,
//! read in full with the person's own words behind it and its history, corrected,
//! retired and brought back. Habits (hard rules set apart) switch off and on. Both can
//! be added by hand and erased for good after one question.

use fuli_ui_kit::{
    ButtonKind, ControlSize, InputEvent, InputState, TextareaState, button, page, page_header, tab,
    text_input,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};
use serde_json::{Value, json};

use crate::daemon::{UiError, list, text};
use crate::pages::PageView;
use crate::pages::choice_filter::ChoiceFilter;
use crate::pages::frame::{body, header_right};
use crate::pages::names::Names;
use crate::ui::{Loaded, Ui};

mod dialogs;
mod habits;
mod knowledge;
pub mod model;

use model::{HabitRow, KnowledgeRow, order_knowledge, parse_habits, parse_hits, parse_knowledge};

pub struct MemoryData {
    knowledge: Vec<KnowledgeRow>,
    habits: Vec<HabitRow>,
    names: Names,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Knowledge,
    Habits,
}

/// The piece whose drawer is open.
#[derive(Clone, PartialEq, Eq)]
pub enum Piece {
    Knowledge(String),
    Habit(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub revision: u64,
    pub title: String,
    pub why: String,
    pub by: String,
    pub at: String,
}

/// One piece read in full.
#[derive(Debug, Clone, PartialEq)]
pub struct PieceDetail {
    pub id: String,
    pub title: String,
    pub body: String,
    pub evidence: Vec<String>,
    pub history: Vec<Version>,
}

/// What kind of thing the add dialog keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AddKind {
    Knowledge,
    Habit,
    HardRule,
}

pub enum Dialog {
    Edit {
        id: String,
        title: Entity<InputState>,
        body: Entity<TextareaState>,
    },
    Add {
        kind: AddKind,
        title: Entity<InputState>,
        body: Entity<TextareaState>,
        /// `None` = applies everywhere.
        project: Option<String>,
    },
    Forget {
        kind: &'static str,
        id: String,
        title: String,
    },
}

pub struct MemoryPage {
    ui: Ui,
    loaded: Loaded<MemoryData>,
    tab: Tab,
    filter: ChoiceFilter,
    search: Entity<InputState>,
    /// What was searched for and what came back; `None` shows the plain list.
    found: Option<(String, Loaded<Vec<KnowledgeRow>>)>,
    open: Option<Piece>,
    piece: Loaded<PieceDetail>,
    dialog: Option<Dialog>,
    _subscriptions: Vec<Subscription>,
}

impl MemoryPage {
    pub fn new(ui: Ui, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(ui.l.s("memory.search_hint")));
        let watch = cx.subscribe_in(&search, window, |page, input, event, _, cx| match event {
            InputEvent::PressEnter { .. } => {
                let query = input.read(cx).value().trim().to_string();
                page.search_for(query, cx);
            }
            InputEvent::Change if input.read(cx).value().trim().is_empty() => {
                page.found = None;
                cx.notify();
            }
            _ => {}
        });
        let l = ui.l;
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            tab: Tab::Knowledge,
            filter: ChoiceFilter::new(l.s("filter.all_projects"), 180.0),
            search,
            found: None,
            open: None,
            piece: Loaded::default(),
            dialog: None,
            _subscriptions: vec![watch],
        };
        page.reload(cx);
        page
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let generation = self.loaded.start();
        let project = self.filter.selected().map(str::to_string);
        self.ui.run(
            cx,
            move |daemon| -> Result<MemoryData, UiError> {
                let mut args = json!({ "status": "all", "limit": 300 });
                match &project {
                    Some(project) => args["project"] = json!(project),
                    None => args["all"] = json!(true),
                }
                let mut knowledge = parse_knowledge(&daemon.manage("knowledge.list", args)?);
                order_knowledge(&mut knowledge);
                let mut habits =
                    parse_habits(&daemon.manage("habit.list", json!({ "all": true }))?);
                if let Some(project) = &project {
                    habits.retain(|h| h.scope != "project" || &h.scope_id == project);
                }
                Ok(MemoryData {
                    knowledge,
                    habits,
                    names: Names::load(daemon)?,
                })
            },
            move |page, result, cx| {
                page.loaded.finish(generation, result);
                cx.notify();
            },
        );
        if let Some(piece) = self.open.clone() {
            self.load_piece(piece, cx);
        }
        cx.notify();
    }

    fn search_for(&mut self, query: String, cx: &mut Context<Self>) {
        if query.is_empty() {
            self.found = None;
            cx.notify();
            return;
        }
        let mut waiting = Loaded::default();
        let generation = waiting.start();
        self.found = Some((query.clone(), waiting));
        let project = self.filter.selected().map(str::to_string);
        let asked = query.clone();
        self.ui.run(
            cx,
            move |daemon| {
                daemon
                    .search_knowledge(&asked, project.as_deref())
                    .map(|answer| parse_hits(&answer))
            },
            move |page, result, cx| {
                if let Some((current, found)) = &mut page.found
                    && *current == query
                {
                    found.finish(generation, result);
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Reads one piece in full: its text, the words it rests on, and its history.
    fn load_piece(&mut self, piece: Piece, cx: &mut Context<Self>) {
        let generation = self.piece.start();
        self.ui.run(
            cx,
            move |daemon| -> Result<PieceDetail, UiError> {
                let (id, kind) = match &piece {
                    Piece::Knowledge(id) => (id.clone(), "knowledge"),
                    Piece::Habit(id) => (id.clone(), "habit"),
                };
                let full = daemon.read_one(&id, Some(kind))?;
                let history = match kind {
                    "knowledge" => list(
                        &daemon.manage("knowledge.history", json!({ "id": id }))?,
                        "versions",
                    )
                    .iter()
                    .map(|v| Version {
                        revision: v.get("revision").and_then(Value::as_u64).unwrap_or(0),
                        title: text(v, "title").to_string(),
                        why: text(v, "why").to_string(),
                        by: text(v, "by").to_string(),
                        at: text(v, "at").to_string(),
                    })
                    .collect(),
                    _ => Vec::new(),
                };
                Ok(PieceDetail {
                    id,
                    title: text(&full, "title").to_string(),
                    body: match text(&full, "body") {
                        "" => text(&full, "content").to_string(),
                        body => body.to_string(),
                    },
                    evidence: list(&full, "evidence")
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect(),
                    history,
                })
            },
            move |page, result, cx| {
                page.piece.finish(generation, result);
                cx.notify();
            },
        );
    }

    fn open_piece(&mut self, piece: Piece, cx: &mut Context<Self>) {
        self.open = Some(piece.clone());
        self.piece = Loaded::default();
        self.load_piece(piece, cx);
        cx.notify();
    }

    fn close_piece(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let tabs = div()
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(
                tab(
                    "tab-knowledge",
                    l.s("memory.tab_knowledge"),
                    self.tab == Tab::Knowledge,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    page.tab = Tab::Knowledge;
                    cx.notify();
                })),
            )
            .child(
                tab(
                    "tab-habits",
                    l.s("memory.tab_habits"),
                    self.tab == Tab::Habits,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    page.tab = Tab::Habits;
                    cx.notify();
                })),
            );
        // The search box keeps its place on both tabs so nothing moves when switching;
        // it only searches knowledge, so it is hidden (not removed) on the habits tab.
        let search = div()
            .w(px(240.0))
            .child(text_input(&self.search, ControlSize::Sm));
        let search = match self.tab {
            Tab::Habits => search.invisible(),
            Tab::Knowledge => search,
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(tabs)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(search)
                    .child(self.filter.render()),
            )
            .into_any_element()
    }
}

impl PageView for MemoryPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match (&self.dialog, &self.open) {
            (Some(_), _) => self.dialog_view(cx),
            (None, Some(Piece::Knowledge(_))) => self.knowledge_drawer(cx),
            (None, Some(Piece::Habit(_))) => self.habit_drawer(cx),
            (None, None) => None,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }
}

impl Render for MemoryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        if let Some(data) = &self.loaded.data {
            let projects = data.names.projects.clone();
            self.filter.sync(
                &projects,
                window,
                cx,
                |page, cx| {
                    page.found = None;
                    page.reload(cx)
                },
                |page| &mut page.filter,
            );
        }
        let add = button(
            "memory-add",
            ButtonKind::Primary,
            l.s("memory.add"),
            ControlSize::Md,
        )
        .on_click(cx.listener(|page, _, window, cx| page.start_add(window, cx)));
        let header = page_header(
            l.s("nav.memory"),
            Some(header_right(
                self.loaded.pending,
                Some(add.into_any_element()),
            )),
        );
        let content = match (&self.loaded.data, self.tab) {
            (Some(data), Tab::Knowledge) => self.knowledge_list(data, cx),
            (Some(data), Tab::Habits) => self.habit_list(data, cx),
            (None, _) => body(
                &self.loaded,
                l,
                l.s("memory.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        page("memory-scroll", header, Some(self.toolbar(cx)), content)
    }
}
