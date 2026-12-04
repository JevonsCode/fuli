//! The habits tab: hard rules set apart at the top in a crimson frame, then habits, each
//! with its switch; and the drawer that shows one in full.

use std::rc::Rc;

use chrono::Utc;
use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, Tone, badge, button, colors, drawer, empty_line, field,
    group_label, row_card, row_meta, row_title, switch, text_block,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, StatefulInteractiveElement as _,
    Styled, div, px,
};
use serde_json::json;

use super::model::{HabitRow, reach};
use super::{Dialog, MemoryData, MemoryPage, Piece};
use crate::pages::frame::{body, close_button};
use crate::pages::nods::sentence::clip;
use crate::ui::Undo;
use crate::when::ago;

impl MemoryPage {
    fn switch_habit(&mut self, habit: HabitRow, on: bool, cx: &mut Context<Self>) {
        let l = self.ui.l;
        let what = clip(&habit.content, 40);
        let said = |on: bool| match on {
            true => l.f("memory.habit_on", &[("what", &what)]),
            false => l.f("memory.habit_off", &[("what", &what)]),
        };
        let action = |on: bool| match on {
            true => "habit.enable",
            false => "habit.disable",
        };
        let undo = Undo {
            action: action(!on),
            args: json!({ "id": habit.id }),
            said: said(!on),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            action(on),
            json!({ "id": habit.id }),
            said(on),
            Some(undo),
        );
    }

    fn habit_row(&self, h: &HabitRow, data: &MemoryData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let id = h.id.clone();
        let flip = h.clone();
        let meta = [
            reach(&h.scope, &h.scope_id, &data.names, l),
            ago(&h.updated_at, Utc::now(), l),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let row = row_card(SharedString::from(format!("habit-{}", h.id)));
        let row = match h.hard_rule {
            true => row.border_color(colors::danger_border()),
            false => row,
        };
        row.opacity(if h.on { 1.0 } else { 0.6 })
            .on_click(
                cx.listener(move |page, _, _, cx| page.open_piece(Piece::Habit(id.clone()), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(h.content.clone()))
                    .child(row_meta(meta)),
            )
            .children(
                h.hard_rule
                    .then(|| badge(l.s("memory.hard_rule"), Tone::Danger)),
            )
            .child(switch(
                SharedString::from(format!("habit-switch-{}", h.id)),
                h.on,
                cx.listener(move |page, on: &bool, _, cx| page.switch_habit(flip.clone(), *on, cx)),
            ))
            .into_any_element()
    }

    pub(super) fn habit_list(&self, data: &MemoryData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        if data.habits.is_empty() {
            return empty_line(l.s("memory.no_habits")).into_any_element();
        }
        let (rules, habits): (Vec<&HabitRow>, Vec<&HabitRow>) =
            data.habits.iter().partition(|h| h.hard_rule);
        let part = |label: &'static str, rows: Vec<&HabitRow>, cx: &mut Context<Self>| {
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(group_label(label))
                    .children(rows.into_iter().map(|h| self.habit_row(h, data, cx)))
            })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .children(part(l.s("memory.rules"), rules, cx))
            .children(part(l.s("memory.habits"), habits, cx))
            .into_any_element()
    }

    pub(super) fn habit_drawer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Piece::Habit(id)) = self.open.clone() else {
            return None;
        };
        let l = self.ui.l;
        let data = self.loaded.data.as_ref()?;
        let habit = data.habits.iter().find(|h| h.id == id)?.clone();
        let place = reach(&habit.scope, &habit.scope_id, &data.names, l);
        let detail = self.piece.data.clone().filter(|d| d.id == id);
        let content = match detail {
            Some(d) => div()
                .flex()
                .flex_col()
                .gap(px(16.0))
                .child(text_block(d.body))
                .child(field(l.s("memory.applies"), place.clone()))
                .into_any_element(),
            None => body(
                &self.piece,
                l,
                l.s("memory.loading_one"),
                cx.listener(|page, _, _, cx| {
                    if let Some(piece) = page.open.clone() {
                        page.load_piece(piece, cx);
                    }
                }),
                |_| div().into_any_element(),
            ),
        };
        let (forget_id, forget_title) = (habit.id.clone(), clip(&habit.content, 40));
        let flip = habit.clone();
        let footer =
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    button(
                        "habit-forget",
                        ButtonKind::Danger,
                        l.s("memory.forget"),
                        ControlSize::Md,
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.dialog = Some(Dialog::Forget {
                            kind: "habit",
                            id: forget_id.clone(),
                            title: forget_title.clone(),
                        });
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "habit-flip",
                        ButtonKind::Secondary,
                        match habit.on {
                            true => l.s("memory.switch_off"),
                            false => l.s("memory.switch_on"),
                        },
                        ControlSize::Md,
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.switch_habit(flip.clone(), !flip.on, cx)
                    })),
                );
        let close = cx.listener(|page, _, _, cx| page.close_piece(cx));
        let entity = cx.entity();
        let title = match habit.hard_rule {
            true => l.s("memory.hard_rule"),
            false => l.s("memory.habit"),
        };
        Some(drawer(
            "habit-drawer",
            DrawerParts {
                title: title.into(),
                subtitle: Some(place.into()),
                close: close_button(close),
                body: content,
                footer: Some(footer.into_any_element()),
            },
            Rc::new(move |_, cx| entity.update(cx, |page, cx| page.close_piece(cx))),
        ))
    }
}
