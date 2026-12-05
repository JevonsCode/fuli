//! The two dialogs of the bots page: making a bot, and the one question asked before a
//! bot is erased.

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DialogParts, InputState, button, colors, dialog, form_field, tab,
    text_input, typography,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::json;

use super::{BotsPage, Dialog};
use crate::daemon::UiError;

impl BotsPage {
    pub(super) fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let l = self.ui.l;
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(l.s("bots.name_hint")));
        let duty = cx.new(|cx| InputState::new(window, cx).placeholder(l.s("bots.duty_hint")));
        name.update(cx, |input, cx| input.focus(window, cx));
        self.dialog = Some(Dialog::Create {
            name,
            duty,
            project: self.filter.selected().map(str::to_string),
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
            duty,
            project,
        }) = &self.dialog
        else {
            return;
        };
        let l = self.ui.l;
        let bot = name.read(cx).value().trim().to_string();
        if bot.is_empty() {
            self.ui
                .failed(cx, &UiError::new("invalid", l.s("bots.need_name")));
            return;
        }
        let mut args = json!({ "name": bot, "duty": duty.read(cx).value().trim() });
        if let Some(project) = project {
            args["project"] = json!(project);
        }
        self.dialog = None;
        let said = l.f("bots.created", &[("name", &bot)]);
        let ui = self.ui.clone();
        ui.change(cx, "bot.create", args, said, None);
    }

    fn erase(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Delete { id, name }) = &self.dialog else {
            return;
        };
        let said = self.ui.l.f("bots.deleted", &[("name", name)]);
        let args = json!({ "bot": id });
        self.dialog = None;
        self.open = None;
        let ui = self.ui.clone();
        ui.change(cx, "bot.delete", args, said, None);
    }

    fn project_choice(&self, picked: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let mut options: Vec<(Option<String>, String)> =
            vec![(None, l.s("bots.no_project").into())];
        if let Some(data) = &self.loaded.data {
            options.extend(
                data.names
                    .projects
                    .iter()
                    .map(|(id, name)| (Some(id.clone()), name.clone())),
            );
        }
        div()
            .flex()
            .flex_wrap()
            .gap(px(12.0))
            .children(options.into_iter().enumerate().map(|(i, (id, name))| {
                let active = id.as_deref() == picked;
                tab(
                    SharedString::from(format!("new-bot-project-{i}")),
                    name,
                    active,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    if let Some(Dialog::Create { project, .. }) = &mut page.dialog {
                        *project = id.clone();
                    }
                    cx.notify();
                }))
            }))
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
        let parts = match self.dialog.as_ref()? {
            Dialog::Create {
                name,
                duty,
                project,
            } => DialogParts {
                title: l.s("bots.new").into(),
                erases: false,
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(form_field(
                        l.s("bots.name"),
                        None,
                        text_input(name, ControlSize::Md),
                    ))
                    .child(form_field(
                        l.s("bots.duty"),
                        None,
                        text_input(duty, ControlSize::Md),
                    ))
                    .child(form_field(
                        l.s("bots.first_project"),
                        None,
                        self.project_choice(project.clone().as_deref(), cx),
                    ))
                    .into_any_element(),
                footer: div()
                    .flex()
                    .gap(px(8.0))
                    .child(cancel)
                    .child(
                        button(
                            "bot-create",
                            ButtonKind::Primary,
                            l.s("bots.create"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.create(cx))),
                    )
                    .into_any_element(),
            },
            Dialog::Delete { name, .. } => DialogParts {
                title: l.f("bots.delete_title", &[("name", name)]).into(),
                erases: true,
                body: div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::ink())
                            .child(l.s("bots.delete_erases")),
                    )
                    .child(
                        div()
                            .text_size(typography::body_size())
                            .text_color(colors::muted())
                            .child(l.s("bots.delete_keeps")),
                    )
                    .into_any_element(),
                footer: div()
                    .flex()
                    .gap(px(8.0))
                    .child(cancel)
                    .child(
                        button(
                            "bot-erase",
                            ButtonKind::Danger,
                            l.s("bots.delete"),
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(|page, _, _, cx| page.erase(cx))),
                    )
                    .into_any_element(),
            },
        };
        Some(dialog("bot-dialog", parts, dismiss))
    }
}
