//! 项目 / Projects: every project with its folders and bots. A row opens the project to
//! rename it, change its folders, put it away or erase it; 新建项目 makes one.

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
use crate::pages::frame::{body, header_right};
use crate::ui::{Loaded, Ui};

mod dialogs;
mod drawer;

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub about: String,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub id: String,
    pub kind: String,
    pub place: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectBot {
    pub name: String,
    pub duty: String,
    pub lead: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectDetail {
    pub row: ProjectRow,
    pub folders: Vec<Folder>,
    pub bots: Vec<ProjectBot>,
}

fn parse_row(p: &Value) -> ProjectRow {
    ProjectRow {
        id: text(p, "id").to_string(),
        name: text(p, "name").to_string(),
        about: text(p, "about").to_string(),
        archived: flag(p, "archived"),
    }
}

pub fn parse_detail(p: &Value) -> ProjectDetail {
    ProjectDetail {
        row: parse_row(p),
        folders: list(p, "dirs")
            .iter()
            .map(|d| Folder {
                id: text(d, "id").to_string(),
                kind: text(d, "kind").to_string(),
                place: text(d, "where").to_string(),
            })
            .collect(),
        bots: list(p, "bots")
            .iter()
            .map(|b| ProjectBot {
                name: text(b, "name").to_string(),
                duty: text(b, "duty").to_string(),
                lead: text(b, "role") == "lead",
            })
            .collect(),
    }
}

/// What is open over the list.
pub enum Dialog {
    Create {
        name: Entity<InputState>,
        about: Entity<InputState>,
        folder: Entity<InputState>,
        bot: Entity<InputState>,
    },
    Delete {
        id: String,
        name: String,
    },
}

/// The fields of the open project, built once its details are read.
pub struct DrawerFields {
    built_for: u64,
    name: Entity<InlineEdit>,
    about: Entity<InlineEdit>,
    new_folder: Entity<InputState>,
}

pub struct ProjectsPage {
    ui: Ui,
    loaded: Loaded<Vec<ProjectRow>>,
    open: Option<String>,
    detail: Loaded<ProjectDetail>,
    /// Rises with every detail read, so the fields are rebuilt from fresh values.
    detail_version: u64,
    fields: Option<DrawerFields>,
    dialog: Option<Dialog>,
}

impl ProjectsPage {
    pub fn new(ui: Ui, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            ui,
            loaded: Loaded::default(),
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
        self.ui.run(
            cx,
            |daemon| -> Result<Vec<ProjectRow>, UiError> {
                let answer = daemon.manage("project.list", json!({ "archived": true }))?;
                Ok(list(&answer, "projects").iter().map(parse_row).collect())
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
                daemon
                    .manage("project.get", json!({ "project": id }))
                    .map(|p| parse_detail(&p))
            },
            move |page, result, cx| {
                // The person may have opened another project meanwhile.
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

    fn open_project(&mut self, id: String, cx: &mut Context<Self>) {
        self.open = Some(id);
        self.detail = Loaded::default();
        self.fields = None;
        self.load_detail(cx);
        cx.notify();
    }

    fn row(&self, p: &ProjectRow, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let id = p.id.clone();
        let about = match p.about.is_empty() {
            true => l.s("projects.no_about").to_string(),
            false => p.about.clone(),
        };
        let element = row_card(SharedString::from(format!("project-{}", p.id)))
            .on_click(cx.listener(move |page, _, _, cx| page.open_project(id.clone(), cx)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(p.name.clone()))
                    .child(row_meta(about)),
            );
        stagger(
            SharedString::from(format!("project-in-{}", p.id)),
            index,
            element.into_any_element(),
        )
    }

    fn list(&self, rows: &[ProjectRow], cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        if rows.is_empty() {
            return empty_line(l.s("projects.empty")).into_any_element();
        }
        let (active, put_away): (Vec<&ProjectRow>, Vec<&ProjectRow>) =
            rows.iter().partition(|p| !p.archived);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(active.iter().enumerate().map(|(i, p)| self.row(p, i, cx)))
            .children((!put_away.is_empty()).then(|| {
                div()
                    .pt(px(12.0))
                    .child(group_label(l.s("projects.put_away")))
            }))
            .children(
                put_away
                    .iter()
                    .enumerate()
                    .map(|(i, p)| self.row(p, active.len() + i, cx)),
            )
            .into_any_element()
    }
}

impl PageView for ProjectsPage {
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

impl Render for ProjectsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let l = self.ui.l;
        let create = button(
            "project-new",
            ButtonKind::Primary,
            l.s("projects.new"),
            ControlSize::Md,
        )
        .on_click(cx.listener(|page, _, window, cx| page.start_create(window, cx)));
        let header = page_header(
            l.s("nav.projects"),
            Some(header_right(
                self.loaded.pending,
                Some(create.into_any_element()),
            )),
        );
        let content = match &self.loaded.data {
            Some(rows) => self.list(rows, cx),
            None => body(
                &self.loaded,
                l,
                l.s("projects.loading"),
                cx.listener(|page, _, _, cx| page.reload(cx)),
                |_| div().into_any_element(),
            ),
        };
        page("projects-scroll", header, None, content)
    }
}
