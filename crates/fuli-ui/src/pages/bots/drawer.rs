//! The open bot: name and duty edited in place, the language it answers in, the
//! projects it works on, what it may do, its own notes, and retiring or erasing it.

use std::rc::Rc;

use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, InlineEdit, Tone, badge, button, colors, divider, drawer,
    field, group_label, labelled_row, row_meta, switch, tab, typography,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use serde_json::{Value, json};

use super::{BotDetail, BotsPage, Dialog, DrawerFields};
use crate::pages::frame::{body, close_button};
use crate::pages::nods::sentence::clip;
use crate::ui::Undo;

/// The languages a bot can answer in; empty follows the conversation.
const LANGUAGES: [&str; 3] = ["zh", "en", ""];

impl BotsPage {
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
        let (rename, reduty, reown) = (weak.clone(), weak.clone(), weak);
        let name = cx.new(|cx| {
            InlineEdit::new(
                "bot-name",
                detail.row.name.clone(),
                l.s("bots.name_hint"),
                window,
                cx,
            )
            .on_commit(move |value, _, cx| {
                let _ = rename.update(cx, |page, cx| page.update_field("name", value, cx));
            })
        });
        let duty = cx.new(|cx| {
            InlineEdit::new(
                "bot-duty",
                detail.row.duty.clone(),
                l.s("bots.duty_hint"),
                window,
                cx,
            )
            .on_commit(move |value, _, cx| {
                let _ = reduty.update(cx, |page, cx| page.update_field("duty", value, cx));
            })
        });
        let owns = cx.new(|cx| {
            InlineEdit::new(
                "bot-owns",
                detail.owns.join(l.s("bots.owns_between")),
                l.s("bots.owns_hint"),
                window,
                cx,
            )
            .on_commit(move |value, _, cx| {
                let _ = reown.update(cx, |page, cx| page.update_field("owns", value, cx));
            })
        });
        self.fields = Some(DrawerFields {
            built_for: self.detail_version,
            name,
            duty,
            owns,
        });
    }

    fn opened(&self) -> Option<&BotDetail> {
        self.detail
            .data
            .as_ref()
            .filter(|d| Some(&d.row.id) == self.open.as_ref())
    }

    /// One `bot.update` field, with 撤销 putting the old value back.
    fn update_field(&mut self, field: &'static str, value: String, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let old: Value = match field {
            "name" => json!(d.row.name),
            "duty" => json!(d.row.duty),
            "reply_lang" => json!(d.row.reply_lang),
            "read_only" => json!(d.read_only),
            "owns" => json!(d.owns),
            _ => json!(d.can_manage),
        };
        if field == "name" && value.is_empty() {
            return;
        }
        let new: Value = match field {
            "read_only" | "can_manage" => json!(value == "true"),
            // The service splits the text into things; an empty text clears them.
            "owns" if value.trim().is_empty() => json!([]),
            _ => json!(value),
        };
        let name = match field {
            "name" => value.clone(),
            _ => d.row.name.clone(),
        };
        let said = |name: &str| match field {
            "name" => l.f("bots.renamed", &[("name", &name)]),
            _ => l.f("bots.saved", &[("name", &name)]),
        };
        let id = d.row.id.clone();
        let undo = Undo {
            action: "bot.update",
            args: with(&id, field, old),
            said: said(&d.row.name),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            "bot.update",
            with(&id, field, new),
            said(&name),
            Some(undo),
        );
    }

    fn membership(&mut self, project: (String, String), join: bool, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let (id, bot) = (d.row.id.clone(), d.row.name.clone());
        let (project_id, project_name) = project;
        let said = |join: bool| match join {
            true => l.f("bots.joined", &[("bot", &bot), ("project", &project_name)]),
            false => l.f("bots.left", &[("bot", &bot), ("project", &project_name)]),
        };
        let action = |join: bool| match join {
            true => "bot.join",
            false => "bot.leave",
        };
        let args = json!({ "bot": id, "project": project_id });
        let undo = Undo {
            action: action(!join),
            args: args.clone(),
            said: said(!join),
        };
        let ui = self.ui.clone();
        ui.change(cx, action(join), args, said(join), Some(undo));
    }

    fn retire(&mut self, archived: bool, cx: &mut Context<Self>) {
        let Some(d) = self.opened() else { return };
        let l = self.ui.l;
        let (id, name) = (d.row.id.clone(), d.row.name.clone());
        let said = |away: bool| match away {
            true => l.f("bots.retired_done", &[("name", &name)]),
            false => l.f("bots.back_done", &[("name", &name)]),
        };
        let undo = Undo {
            action: "bot.archive",
            args: json!({ "bot": id, "archived": !archived }),
            said: said(!archived),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            "bot.archive",
            json!({ "bot": id, "archived": archived }),
            said(archived),
            Some(undo),
        );
    }

    fn language_tabs(&self, current: &str, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .children(LANGUAGES.iter().map(|lang| {
                let label = match *lang {
                    "zh" => l.s("bots.lang_zh"),
                    "en" => l.s("bots.lang_en"),
                    _ => l.s("bots.lang_follow"),
                };
                let value = lang.to_string();
                tab(
                    SharedString::from(format!("lang-{lang}")),
                    label,
                    current == *lang,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.update_field("reply_lang", value.clone(), cx)
                }))
            }))
            .into_any_element()
    }

    fn projects_part(&self, d: &BotDetail, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let all = self
            .loaded
            .data
            .as_ref()
            .map(|data| data.names.projects.clone())
            .unwrap_or_default();
        let joined =
            d.projects.iter().map(|p| {
                let leave = (p.id.clone(), p.name.clone());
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
                            .child(p.name.clone()),
                    )
                    .children(p.lead.then(|| badge(l.s("projects.lead"), Tone::Gold)))
                    .child(
                        button(
                            SharedString::from(format!("leave-{}", p.id)),
                            ButtonKind::Ghost,
                            l.s("bots.leave"),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.membership(leave.clone(), false, cx)
                        })),
                    )
            });
        let others: Vec<(String, String)> = all
            .into_iter()
            .filter(|(id, _)| !d.projects.iter().any(|p| &p.id == id))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(group_label(l.s("bots.projects")))
            .children(joined)
            .children(
                d.projects
                    .is_empty()
                    .then(|| row_meta(l.s("bots.no_projects"))),
            )
            .children((!others.is_empty()).then(|| {
                div()
                    .pt(px(6.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(others.into_iter().map(|(id, name)| {
                        let join = (id.clone(), name.clone());
                        button(
                            SharedString::from(format!("join-{id}")),
                            ButtonKind::Secondary,
                            l.f("bots.join", &[("project", &name)]),
                            ControlSize::Sm,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.membership(join.clone(), true, cx)
                        }))
                    }))
            }))
            .into_any_element()
    }

    fn detail_body(&self, d: &BotDetail, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let Some(fields) = &self.fields else {
            return div().into_any_element();
        };
        let toggles = [
            (
                "read_only",
                l.s("bots.read_only"),
                l.s("bots.read_only_about"),
                d.read_only,
            ),
            (
                "can_manage",
                l.s("bots.can_manage"),
                l.s("bots.can_manage_about"),
                d.can_manage,
            ),
        ];
        let notes = d.notes.iter().map(|n| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(typography::body_size())
                        .font_weight(typography::WEIGHT_MEDIUM)
                        .text_color(colors::ink())
                        .child(n.title.clone()),
                )
                .child(row_meta(clip(&n.body, 90)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(field(l.s("bots.name"), fields.name.clone()))
            .child(field(l.s("bots.duty"), fields.duty.clone()))
            .child(field(l.s("bots.owns"), fields.owns.clone()))
            .child(field(
                l.s("bots.language"),
                self.language_tabs(&d.row.reply_lang, cx),
            ))
            .child(divider())
            .child(self.projects_part(d, cx))
            .child(divider())
            .children(toggles.into_iter().map(|(key, name, about, on)| {
                labelled_row(
                    name,
                    about,
                    switch(
                        SharedString::from(format!("bot-{key}")),
                        on,
                        cx.listener(move |page, on: &bool, _, cx| {
                            page.update_field(key, on.to_string(), cx)
                        }),
                    ),
                )
            }))
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(group_label(l.s("bots.notes")))
                    .children(notes)
                    .children(d.notes.is_empty().then(|| row_meta(l.s("bots.no_notes")))),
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
            .and_then(|data| data.bots.iter().find(|b| b.id == open))
            .cloned();
        let row = self.opened().map(|d| d.row.clone()).or(listed)?;
        let content = match self.opened().cloned() {
            Some(d) => self.detail_body(&d, cx),
            None => body(
                &self.detail,
                l,
                l.s("bots.loading_one"),
                cx.listener(|page, _, _, cx| page.load_detail(cx)),
                |_| div().into_any_element(),
            ),
        };
        let (delete_id, delete_name) = (row.id.clone(), row.name.clone());
        let archived = row.archived;
        let footer = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(
                button(
                    "bot-delete",
                    ButtonKind::Danger,
                    l.s("bots.delete"),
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
                    "bot-retire",
                    ButtonKind::Secondary,
                    match archived {
                        true => l.s("bots.bring_back"),
                        false => l.s("bots.retire"),
                    },
                    ControlSize::Md,
                )
                .on_click(cx.listener(move |page, _, _, cx| page.retire(!archived, cx))),
            );
        let close = cx.listener(|page, _, _, cx| {
            page.open = None;
            cx.notify();
        });
        let entity = cx.entity();
        Some(drawer(
            "bot-drawer",
            DrawerParts {
                title: row.name.clone().into(),
                subtitle: archived.then(|| SharedString::from(l.s("bots.retired"))),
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

/// `bot.update` arguments that change one field.
fn with(bot: &str, field: &str, value: Value) -> Value {
    let mut args = json!({ "bot": bot });
    args[field] = value;
    args
}
