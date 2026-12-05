//! The two dialogs of the projects page: making a project, and the one question asked
//! before a project is erased (naming what goes and what stays).

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DialogParts, InputState, button, colors, dialog, form_field,
    text_input, typography,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Map, Value, json};

use super::{Dialog, ProjectsPage};
use crate::daemon::UiError;

impl ProjectsPage {
    pub(super) fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let l = self.ui.l;
        let mut field =
            |hint: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let name = field(l.s("projects.name_hint"));
        let about = field(l.s("projects.about_hint"));
        let folder = field(l.s("projects.folder_hint"));
        let bot = field(l.s("projects.lead_hint"));
        name.update(cx, |input, cx| input.focus(window, cx));
        self.dialog = Some(Dialog::Create {
            name,
            about,
            folder,
            bot,
        });
        cx.notify();
    }

    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Create {
            name,
            about,
            folder,
            bot,
        }) = &self.dialog
        else {
            return;
        };
        let l = self.ui.l;
        let read = |field: &gpui_kit::Entity<InputState>| field.read(cx).value().trim().to_string();
        let given = [
            ("name", read(name)),
            ("about", read(about)),
            ("dir", read(folder)),
            ("bot", read(bot)),
        ];
        let project_name = given[0].1.clone();
        if project_name.is_empty() {
            self.ui
                .failed(cx, &UiError::new("invalid", l.s("projects.need_name")));
            return;
        }
        let args: Map<String, Value> = given
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(key, value)| (key.to_string(), json!(value)))
            .collect();
        self.dialog = None;
        let said = l.f("projects.created", &[("name", &project_name)]);
        let ui = self.ui.clone();
        ui.change(cx, "project.create", Value::Object(args), said, None);
    }

    fn erase(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Delete { id, name }) = &self.dialog else {
            return;
        };
        let said = self.ui.l.f("projects.deleted", &[("name", name)]);
        let args = json!({ "project": id });
        self.dialog = None;
        self.open = None;
        let ui = self.ui.clone();
        ui.change(cx, "project.delete", args, said, None);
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
        let dismiss = Rc::new(move |_: &mut Window, cx: &mut gpui_kit::App| {
            entity.update(cx, |page, cx| page.close_dialog(cx))
        });
        let parts = match self.dialog.as_ref()? {
            Dialog::Create {
                name,
                about,
                folder,
                bot,
            } => DialogParts {
                title: l.s("projects.new").into(),
                erases: false,
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(form_field(
                        l.s("projects.name"),
                        None,
                        text_input(name, ControlSize::Md),
                    ))
                    .child(form_field(
                        l.s("projects.about"),
                        None,
                        text_input(about, ControlSize::Md),
                    ))
                    .child(form_field(
                        l.s("projects.folder"),
                        Some(SharedString::from(l.s("projects.folder_about"))),
                        text_input(folder, ControlSize::Md),
                    ))
                    .child(form_field(
                        l.s("projects.lead"),
                        Some(SharedString::from(l.s("projects.lead_about"))),
                        text_input(bot, ControlSize::Md),
                    ))
                    .into_any_element(),
                footer: div()
                    .flex()
                    .gap(px(8.0))
                    .child(cancel)
                    .child(
                        button(
                            "project-create",
                            ButtonKind::Primary,
                            l.s("projects.create"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.create(cx))),
                    )
                    .into_any_element(),
            },
            Dialog::Delete { name, .. } => DialogParts {
                title: l.f("projects.delete_title", &[("name", name)]).into(),
                erases: true,
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::ink())
                            .child(l.s("projects.delete_erases")),
                    )
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::muted())
                            .child(l.s("projects.delete_keeps")),
                    )
                    .into_any_element(),
                footer: div()
                    .flex()
                    .gap(px(8.0))
                    .child(cancel)
                    .child(
                        button(
                            "project-erase",
                            ButtonKind::Danger,
                            l.s("projects.delete"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.erase(cx))),
                    )
                    .into_any_element(),
            },
        };
        Some(dialog("project-dialog", parts, dismiss))
    }
}
