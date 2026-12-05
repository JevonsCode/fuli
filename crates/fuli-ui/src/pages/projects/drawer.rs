//! The open project: its name and about (edited in place), its folders, its bots, and
//! the two ways out (put it away, erase it).

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, InlineEdit, InputState, Tone, badge, button, colors,
    control_row, divider, drawer, field, group_label, icon_button, icons, row_meta, text_input,
    typography,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::json;

use super::{Dialog, DrawerFields, Folder, ProjectDetail, ProjectsPage};
use crate::pages::frame::{body, close_button};
use crate::ui::Undo;

impl ProjectsPage {
    fn build_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = &self.detail.data else {
            return;
        };
        if self
            .fields
            .as_ref()
            .is_some_and(|f| f.built_for == self.detail_version)
        {
            return;
        }
        let l = self.ui.l;
        let weak = cx.entity().downgrade();
        let (rename, reabout) = (weak.clone(), weak);
        let name = cx.new(|cx| {
            InlineEdit::new(
                "project-name",
                detail.row.name.clone(),
                l.s("projects.name_hint"),
                window,
                cx,
            )
            .on_commit(move |value, _, cx| {
                let _ = rename.update(cx, |page, cx| page.rename(value, cx));
            })
        });
        let about = cx.new(|cx| {
            InlineEdit::new(
                "project-about",
                detail.row.about.clone(),
                l.s("projects.about_hint"),
                window,
                cx,
            )
            .on_commit(move |value, _, cx| {
                let _ = reabout.update(cx, |page, cx| page.set_about(value, cx));
            })
        });
        let new_folder = match self.fields.take() {
            Some(old) => old.new_folder,
            None => {
                cx.new(|cx| InputState::new(window, cx).placeholder(l.s("projects.folder_hint")))
            }
        };
        self.fields = Some(DrawerFields {
            built_for: self.detail_version,
            name,
            about,
            new_folder,
        });
    }

    fn opened(&self) -> Option<&ProjectDetail> {
        self.detail
            .data
            .as_ref()
            .filter(|d| Some(&d.row.id) == self.open.as_ref())
    }

    fn rename(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        if name.is_empty() {
            return;
        }
        let (id, old) = (d.row.id.clone(), d.row.name.clone());
        let undo = Undo {
            action: "project.update",
            args: json!({ "project": id, "name": old }),
            said: l.f("projects.renamed", &[("name", &old)]),
        };
        let said = l.f("projects.renamed", &[("name", &name)]);
        let ui = self.ui.clone();
        ui.change(
            cx,
            "project.update",
            json!({ "project": id, "name": name }),
            said,
            Some(undo),
        );
    }

    fn set_about(&mut self, about: String, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let (id, old, name) = (d.row.id.clone(), d.row.about.clone(), d.row.name.clone());
        let said = l.f("projects.about_saved", &[("name", &name)]);
        let undo = Undo {
            action: "project.update",
            args: json!({ "project": id, "about": old }),
            said: said.clone(),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            "project.update",
            json!({ "project": id, "about": about }),
            said,
            Some(undo),
        );
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(d), Some(fields)) = (self.opened(), &self.fields) else {
            return;
        };
        let place = fields.new_folder.read(cx).value().trim().to_string();
        if place.is_empty() {
            return;
        }
        let id = d.row.id.clone();
        fields
            .new_folder
            .update(cx, |input, cx| input.set_value("", window, cx));
        let said = self.ui.l.f("projects.folder_added", &[("place", &place)]);
        let ui = self.ui.clone();
        ui.change(
            cx,
            "project.add_dir",
            json!({ "project": id, "dir": place }),
            said,
            None,
        );
    }

    fn remove_folder(&mut self, folder: Folder, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let back = match folder.kind.as_str() {
            "git_remote" => json!({ "project": d.row.id, "git_remote": folder.place }),
            _ => json!({ "project": d.row.id, "dir": folder.place }),
        };
        let undo = Undo {
            action: "project.add_dir",
            args: back,
            said: l.f("projects.folder_added", &[("place", &folder.place)]),
        };
        let said = l.f("projects.folder_removed", &[("place", &folder.place)]);
        let ui = self.ui.clone();
        ui.change(
            cx,
            "project.remove_dir",
            json!({ "dir_id": folder.id }),
            said,
            Some(undo),
        );
    }

    fn put_away(&mut self, archived: bool, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let (id, name) = (d.row.id.clone(), d.row.name.clone());
        let said = |away: bool| match away {
            true => l.f("projects.put_away_done", &[("name", &name)]),
            false => l.f("projects.brought_back", &[("name", &name)]),
        };
        let undo = Undo {
            action: "project.archive",
            args: json!({ "project": id, "archived": !archived }),
            said: said(!archived),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            "project.archive",
            json!({ "project": id, "archived": archived }),
            said(archived),
            Some(undo),
        );
    }

    fn folder_row(&self, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let gone = folder.clone();
        div()
            .h(ControlSize::Sm.height())
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(typography::body_size())
                    .text_color(colors::ink())
                    .child(folder.place.clone()),
            )
            .children(
                (folder.kind == "git_remote")
                    .then(|| badge(l.s("projects.repository"), Tone::Neutral)),
            )
            .child(
                icon_button(
                    SharedString::from(format!("folder-off-{}", folder.id)),
                    icons::CLOSE,
                    ControlSize::Sm,
                )
                .on_click(cx.listener(move |page, _, _, cx| page.remove_folder(gone.clone(), cx))),
            )
            .into_any_element()
    }

    fn detail_body(&self, d: &ProjectDetail, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let Some(fields) = &self.fields else {
            return div().into_any_element();
        };
        let add = button(
            "folder-add",
            ButtonKind::Secondary,
            l.s("projects.add_folder"),
            ControlSize::Sm,
        )
        .on_click(cx.listener(|page, _, window, cx| page.add_folder(window, cx)));
        let bots = d.bots.iter().map(|b| {
            div()
                .min_h(px(30.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(typography::body_size())
                        .font_weight(typography::WEIGHT_MEDIUM)
                        .text_color(colors::ink())
                        .child(b.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(row_meta(b.duty.clone())),
                )
                .children(b.lead.then(|| badge(l.s("projects.lead"), Tone::Gold)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(field(l.s("projects.name"), fields.name.clone()))
            .child(field(l.s("projects.about"), fields.about.clone()))
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(group_label(l.s("projects.folders")))
                    .children(d.folders.iter().map(|f| self.folder_row(f, cx)))
                    .children(
                        d.folders
                            .is_empty()
                            .then(|| row_meta(l.s("projects.no_folders"))),
                    )
                    .child(div().pt(px(6.0)).child(control_row(
                        ControlSize::Sm,
                        Some(0),
                        vec![
                            text_input(&fields.new_folder, ControlSize::Sm).into_any_element(),
                            add.into_any_element(),
                        ],
                    ))),
            )
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(group_label(l.s("projects.bots")))
                    .children(bots)
                    .children(d.bots.is_empty().then(|| row_meta(l.s("projects.no_bots")))),
            )
            .into_any_element()
    }

    pub(super) fn drawer_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.open.clone()?;
        self.build_fields(window, cx);
        let l = self.ui.l;
        let listed = self
            .loaded
            .data
            .as_ref()
            .and_then(|rows| rows.iter().find(|p| p.id == open))
            .cloned();
        let title = self
            .opened()
            .map(|d| d.row.name.clone())
            .or_else(|| listed.as_ref().map(|p| p.name.clone()))
            .unwrap_or_default();
        let archived = self
            .opened()
            .map(|d| d.row.archived)
            .or(listed.map(|p| p.archived))
            .unwrap_or(false);
        let content = match self.opened().cloned() {
            Some(d) => self.detail_body(&d, cx),
            None => body(
                &self.detail,
                l,
                l.s("projects.loading_one"),
                cx.listener(|page, _, _, cx| page.load_detail(cx)),
                |_| div().into_any_element(),
            ),
        };
        let (delete_id, delete_name) = (open.clone(), title.clone());
        let footer = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(
                button(
                    "project-delete",
                    ButtonKind::Danger,
                    l.s("projects.delete"),
                    ControlSize::Md,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.dialog = Some(Dialog::Delete {
                        id: delete_id.clone(),
                        name: delete_name.clone(),
                    });
                    cx.notify();
                })),
            )
            .child(
                button(
                    "project-away",
                    ButtonKind::Secondary,
                    match archived {
                        true => l.s("projects.bring_back"),
                        false => l.s("projects.put_away_action"),
                    },
                    ControlSize::Md,
                )
                .on_click(cx.listener(move |page, _, _, cx| page.put_away(!archived, cx))),
            );
        let close = cx.listener(|page, _, _, cx| {
            page.open = None;
            cx.notify();
        });
        let entity = cx.entity();
        Some(drawer(
            "project-drawer",
            DrawerParts {
                title: title.into(),
                subtitle: archived.then(|| SharedString::from(l.s("projects.put_away"))),
                close: close_button(close),
                body: content,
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
