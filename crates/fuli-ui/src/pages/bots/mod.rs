//! Bot: every bot, or one project's. A row opens the bot: its duty, language, projects,
//! notes and the two switches (只读, 可以管理 FULI). 新建 Bot makes one.

use fuli_ui_kit::{
    ButtonKind, ControlSize, InlineEdit, InputState, button, empty_line, group_label, page,
    page_header, row_card, row_meta, row_title, stagger,
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Value, json};

use crate::daemon::{UiError, flag, list, text};
use crate::pages::PageView;
use crate::pages::choice_filter::ChoiceFilter;
use crate::pages::frame::{body, header_right};
use crate::pages::names::Names;
use crate::ui::{Loaded, Ui};

mod dialogs;
mod drawer;

#[derive(Debug, Clone, PartialEq)]
pub struct BotRow {
    pub id: String,
    pub name: String,
    pub duty: String,
    pub reply_lang: String,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotProject {
    pub id: String,
    pub name: String,
    pub lead: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotDetail {
    pub row: BotRow,
    pub read_only: bool,
    pub can_manage: bool,
    /// Things only this bot handles; other bots are told to ask it.
    pub owns: Vec<String>,
    pub projects: Vec<BotProject>,
    pub notes: Vec<Note>,
}

fn parse_row(b: &Value) -> BotRow {
    BotRow {
        id: text(b, "id").to_string(),
        name: text(b, "name").to_string(),
        duty: text(b, "duty").to_string(),
        reply_lang: text(b, "reply_lang").to_string(),
        archived: flag(b, "archived"),
    }
}

pub fn parse_detail(bot: &Value, notes: &Value) -> BotDetail {
    BotDetail {
        row: parse_row(bot),
        read_only: flag(bot, "read_only"),
        can_manage: flag(bot, "can_manage"),
        owns: list(bot, "owns")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        projects: list(bot, "projects")
            .iter()
            .map(|p| BotProject {
                id: text(p, "id").to_string(),
                name: text(p, "name").to_string(),
                lead: text(p, "role") == "lead",
            })
            .collect(),
        notes: list(notes, "notes")
            .iter()
            .map(|n| Note {
                title: text(n, "title").to_string(),
                body: text(n, "body").to_string(),
            })
            .collect(),
    }
}

pub struct BotsData {
    bots: Vec<BotRow>,
    names: Names,
}

pub enum Dialog {
    Create {
        name: Entity<InputState>,
        duty: Entity<InputState>,
        /// The project it joins, if any.
        project: Option<String>,
    },
    Delete {
        id: String,
        name: String,
    },
}

pub struct DrawerFields {
    built_for: u64,
    name: Entity<InlineEdit>,
    duty: Entity<InlineEdit>,
    owns: Entity<InlineEdit>,
}

pub struct BotsPage {
    ui: Ui,
    loaded: Loaded<BotsData>,
    filter: ChoiceFilter,
    open: Option<String>,
    detail: Loaded<BotDetail>,
    detail_version: u64,
    fields: Option<DrawerFields>,
    dialog: Option<Dialog>,
}

impl BotsPage {
    pub fn new(ui: Ui, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let l = ui.l;
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
            filter: ChoiceFilter::new(l.s("filter.all_projects"), 200.0),
            open: None,
            detail: Loaded::default(),
            detail_version: 0,
            fields: None,
            dialog: None,
        };
        page.reload(cx);
        page
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let generation = self.loaded.start();
        let args = match self.filter.selected() {
            Some(project) => json!({ "project": project, "archived": true }),
            None => json!({ "all": true, "archived": true }),
        };
        self.ui.run(
            cx,
            move |daemon| -> Result<BotsData, UiError> {
                let answer = daemon.manage("bot.list", args)?;
                Ok(BotsData {
                    bots: list(&answer, "bots").iter().map(parse_row).collect(),
                    names: Names::load(daemon)?,
                })
            },
            move |page, result, cx| {
                page.loaded.finish(generation, result);
                cx.notify();
            },
        );
        if self.open.is_some() {
            self.load_detail(cx);
        }
        cx.notify();
    }

    fn load_detail(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.open.clone() else {
            return;
        };
        let generation = self.detail.start();
        self.ui.run(
            cx,
            move |daemon| {
                let bot = daemon.manage("bot.get", json!({ "bot": id }))?;
                let notes = daemon.manage("note.list", json!({ "bot": id }))?;
                Ok(parse_detail(&bot, &notes))
            },
            move |page, result, cx| {
                let still_open = result
                    .as_ref()
                    .map_or(true, |d| Some(&d.row.id) == page.open.as_ref());
                if still_open {
                    page.detail.finish(generation, result);
                    page.detail_version += 1;
                }
                cx.notify();
            },
        );
    }

    fn open_bot(&mut self, id: String, cx: &mut Context<Self>) {
        self.open = Some(id);
        self.detail = Loaded::default();
        self.fields = None;
        self.load_detail(cx);
        cx.notify();
    }

    fn row(&self, b: &BotRow, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let id = b.id.clone();
        let duty = match b.duty.is_empty() {
            true => l.s("bots.no_duty").to_string(),
            false => b.duty.clone(),
        };
        let element = row_card(SharedString::from(format!("bot-{}", b.id)))
            .on_click(cx.listener(move |page, _, _, cx| page.open_bot(id.clone(), cx)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(b.name.clone()))
                    .child(row_meta(duty)),
            );
        stagger(
            SharedString::from(format!("bot-in-{}", b.id)),
            index,
            element.into_any_element(),
        )
    }

    fn list(&self, data: &BotsData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        if data.bots.is_empty() {
            return empty_line(l.s("bots.empty")).into_any_element();
        }
        let (working, retired): (Vec<&BotRow>, Vec<&BotRow>) =
            data.bots.iter().partition(|b| !b.archived);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(working.iter().enumerate().map(|(i, b)| self.row(b, i, cx)))
            .children(
                (!retired.is_empty())
                    .then(|| div().pt(px(12.0)).child(group_label(l.s("bots.retired")))),
            )
            .children(
                retired
                    .iter()
                    .enumerate()
                    .map(|(i, b)| self.row(b, working.len() + i, cx)),
            )
            .into_any_element()
    }
}

impl PageView for BotsPage {
    #[cfg(test)]
    fn ready(&self) -> bool {
        self.loaded.data.is_some() && self.loaded.error.is_none()
    }

    fn overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.dialog.is_some() {
            true => self.dialog_view(cx),
            false => self.drawer_view(window, cx),
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }
}

impl Render for BotsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        if let Some(data) = &self.loaded.data {
            let projects = data.names.projects.clone();
            self.filter.sync(
                &projects,
                window,
                cx,
                |page, cx| page.reload(cx),
                |page| &mut page.filter,
            );
        }
        let create = button(
            "bot-new",
            ButtonKind::Primary,
            l.s("bots.new"),
            ControlSize::Md,
        )
        .on_click(cx.listener(|page, _, window, cx| page.start_create(window, cx)));
        let header = page_header(
            l.s("nav.bots"),
            Some(header_right(
                self.loaded.pending,
                Some(create.into_any_element()),
            )),
        );
        let content = match &self.loaded.data {
            Some(data) => self.list(data, cx),
            None => body(
                &self.loaded,
                l,
                l.s("bots.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        let toolbar = div().flex().child(self.filter.render()).into_any_element();
        page("bots-scroll", header, Some(toolbar), content)
    }
}
