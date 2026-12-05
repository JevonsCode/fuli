//! The dialogs of the memory page: correcting a piece of knowledge, adding knowledge or
//! a habit by hand, and the one question asked before something is erased for good.

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DialogParts, InputState, TextareaState, button, colors, dialog,
    form_field, tab, text_area, text_input, typography,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::json;

use super::{AddKind, Dialog, MemoryPage, PieceDetail};
use crate::daemon::UiError;
use crate::pages::PageView;
use crate::pages::nods::sentence::clip;

impl MemoryPage {
    pub(super) fn start_edit(
        &mut self,
        d: &PieceDetail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = cx.new(|cx| InputState::new(window, cx).default_value(d.title.clone()));
        let body = cx.new(|cx| TextareaState::new(window, cx).default_value(d.body.clone()));
        self.dialog = Some(Dialog::Edit {
            id: d.id.clone(),
            title,
            body,
        });
        cx.notify();
    }

    pub(super) fn start_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let l = self.ui.l;
        let title = cx.new(|cx| InputState::new(window, cx).placeholder(l.s("memory.title_hint")));
        let body = cx.new(|cx| TextareaState::new(window, cx).placeholder(l.s("memory.body_hint")));
        title.update(cx, |input, cx| input.focus(window, cx));
        self.dialog = Some(Dialog::Add {
            kind: AddKind::Knowledge,
            title,
            body,
            project: self.filter.selected().map(str::to_string),
        });
        cx.notify();
    }

    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Edit { id, title, body }) = &self.dialog else {
            return;
        };
        let l = self.ui.l;
        let new_title = title.read(cx).value().trim().to_string();
        let new_body = body.read(cx).value().trim().to_string();
        if new_title.is_empty() || new_body.is_empty() {
            self.ui
                .failed(cx, &UiError::new("invalid", l.s("memory.need_text")));
            return;
        }
        let args = json!({ "id": id, "title": new_title, "body": new_body });
        self.dialog = None;
        let said = l.f("memory.edited", &[("title", &clip(&new_title, 40))]);
        let ui = self.ui.clone();
        ui.change(cx, "knowledge.edit", args, said, None);
    }

    fn save_add(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Add {
            kind,
            title,
            body,
            project,
        }) = &self.dialog
        else {
            return;
        };
        let l = self.ui.l;
        let text = body.read(cx).value().trim().to_string();
        let title = match kind {
            AddKind::Knowledge => title.read(cx).value().trim().to_string(),
            // A habit is its sentence; its title is only a short handle for it.
            _ => clip(&text, 40),
        };
        if title.is_empty() || text.is_empty() {
            self.ui
                .failed(cx, &UiError::new("invalid", l.s("memory.need_text")));
            return;
        }
        let mut args = json!({ "title": title, "body": text });
        match kind {
            AddKind::Knowledge => args["kind"] = json!("knowledge"),
            AddKind::Habit | AddKind::HardRule => {
                args["kind"] = json!("habit");
                args["habit_class"] = json!(match kind {
                    AddKind::HardRule => "hard_rule",
                    _ => "preference",
                });
            }
        }
        match project {
            Some(project) => args["project"] = json!(project),
            None => args["scope"] = json!("global"),
        }
        let said = l.f("memory.added", &[("title", &clip(&title, 40))]);
        let ui = self.ui.clone();
        self.dialog = None;
        cx.notify();
        ui.run(
            cx,
            move |daemon| daemon.save(args),
            move |page, result, cx| {
                match result {
                    Ok(_) => page.ui.done(cx, said),
                    Err(err) => page.ui.failed(cx, &err),
                }
                page.reload(cx);
            },
        );
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Forget { kind, id, title }) = &self.dialog else {
            return;
        };
        let said = self.ui.l.f("memory.forgotten", &[("title", title)]);
        let args =
            json!({ "kind": kind, "id": id, "reason": "erased by the person in the window" });
        self.dialog = None;
        self.open = None;
        let ui = self.ui.clone();
        ui.change(cx, "memory.forget", args, said, None);
    }

    fn add_choices(
        &self,
        kind: AddKind,
        project: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.ui.l;
        let kinds = [
            (AddKind::Knowledge, l.s("memory.kind_knowledge")),
            (AddKind::Habit, l.s("memory.habit")),
            (AddKind::HardRule, l.s("memory.hard_rule")),
        ];
        let mut places: Vec<(Option<String>, String)> =
            vec![(None, l.s("memory.everywhere").into())];
        if let Some(data) = &self.loaded.data {
            places.extend(
                data.names
                    .projects
                    .iter()
                    .map(|(id, name)| (Some(id.clone()), name.clone())),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(form_field(
                l.s("memory.add_what"),
                None,
                div()
                    .flex()
                    .gap(px(12.0))
                    .children(kinds.into_iter().enumerate().map(|(i, (option, label))| {
                        tab(
                            SharedString::from(format!("add-kind-{i}")),
                            label,
                            option == kind,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            if let Some(Dialog::Add { kind, .. }) = &mut page.dialog {
                                *kind = option;
                            }
                            cx.notify();
                        }))
                    })),
            ))
            .child(form_field(
                l.s("memory.applies"),
                None,
                div().flex().flex_wrap().gap(px(12.0)).children(
                    places.into_iter().enumerate().map(|(i, (option, label))| {
                        let active = option.as_deref() == project;
                        tab(SharedString::from(format!("add-place-{i}")), label, active).on_click(
                            cx.listener(move |page, _, _, cx| {
                                if let Some(Dialog::Add { project, .. }) = &mut page.dialog {
                                    *project = option.clone();
                                }
                                cx.notify();
                            }),
                        )
                    }),
                ),
            ))
            .into_any_element()
    }

    pub(super) fn dialog_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.ui.l;
        let cancel = button(
            "dialog-cancel",
            ButtonKind::Ghost,
            l.s("common.cancel"),
            ControlSize::Md,
        )
        .on_click(cx.listener(|page, _, _, cx| page.close_dialog(cx)));
        let entity = cx.entity();
        let dismiss = Rc::new(move |_: &mut Window, cx: &mut App| {
            entity.update(cx, |page, cx| page.close_dialog(cx))
        });
        let footer = |confirm: AnyElement| {
            div()
                .flex()
                .gap(px(8.0))
                .child(cancel)
                .child(confirm)
                .into_any_element()
        };
        let parts = match self.dialog.as_ref()? {
            Dialog::Edit { title, body, .. } => DialogParts {
                title: l.s("memory.edit_title").into(),
                erases: false,
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(form_field(
                        l.s("memory.title"),
                        None,
                        text_input(title, ControlSize::Md),
                    ))
                    .child(form_field(l.s("memory.body"), None, text_area(body, 180.0)))
                    .into_any_element(),
                footer: footer(
                    button(
                        "edit-save",
                        ButtonKind::Primary,
                        l.s("memory.save"),
                        ControlSize::Md,
                    )
                    .on_click(cx.listener(|page, _, _, cx| page.save_edit(cx)))
                    .into_any_element(),
                ),
            },
            Dialog::Add {
                kind,
                title,
                body,
                project,
            } => {
                let (kind, project) = (*kind, project.clone());
                let title_field = (kind == AddKind::Knowledge).then(|| {
                    form_field(
                        l.s("memory.title"),
                        None,
                        text_input(title, ControlSize::Md),
                    )
                });
                let body_field = form_field(
                    match kind {
                        AddKind::Knowledge => l.s("memory.body"),
                        _ => l.s("memory.habit_text"),
                    },
                    None,
                    text_area(body, 120.0),
                );
                DialogParts {
                    title: l.s("memory.add").into(),
                    erases: false,
                    body: div()
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(self.add_choices(kind, project.as_deref(), cx))
                        .children(title_field)
                        .child(body_field)
                        .into_any_element(),
                    footer: footer(
                        button(
                            "add-save",
                            ButtonKind::Primary,
                            l.s("memory.keep"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.save_add(cx)))
                        .into_any_element(),
                    ),
                }
            }
            Dialog::Forget { title, .. } => DialogParts {
                title: l.f("memory.forget_title", &[("title", title)]).into(),
                erases: true,
                body: div()
                    .text_size(typography::body_size())
                    .text_color(colors::ink())
                    .child(l.s("memory.forget_body"))
                    .into_any_element(),
                footer: footer(
                    button(
                        "forget-yes",
                        ButtonKind::Danger,
                        l.s("memory.forget"),
                        ControlSize::Md,
                    )
                    .on_click(cx.listener(|page, _, _, cx| page.forget(cx)))
                    .into_any_element(),
                ),
            },
        };
        Some(dialog("memory-dialog", parts, dismiss))
    }
}
