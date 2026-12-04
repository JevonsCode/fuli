//! The knowledge tab: the list (or what a search found), and the drawer that shows one
//! piece in full with the person's own words and its earlier versions.

use std::rc::Rc;

use chrono::Utc;
use fuli_ui_kit::{
    ButtonKind, ControlSize, DrawerParts, LoadingSize, Tone, badge, button, colors, divider,
    drawer, empty_line, group_label, loading_row, quote, row_card, row_meta, row_title, text_block,
    typography,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, StatefulInteractiveElement as _,
    Styled, div, px,
};
use serde_json::json;

use super::model::{KnowledgeRow, reach};
use super::{Dialog, MemoryData, MemoryPage, Piece, PieceDetail};
use crate::pages::frame::{body, close_button};
use crate::ui::Undo;
use crate::when::ago;

impl MemoryPage {
    fn knowledge_row(
        &self,
        k: &KnowledgeRow,
        data: &MemoryData,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let l = self.ui.l;
        let id = k.id.clone();
        let place = reach("project", &k.project_id, &data.names, l);
        let when = ago(&k.updated_at, Utc::now(), l);
        let meta = [place, when]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let mark = match (k.retired(), k.needs_review) {
            (true, _) => Some(badge(l.s("memory.retired"), Tone::Neutral)),
            (false, true) => Some(badge(l.s("memory.needs_review"), Tone::Warning)),
            _ => None,
        };
        row_card(SharedString::from(format!("knowledge-{}", k.id)))
            .opacity(if k.retired() { 0.7 } else { 1.0 })
            .on_click(
                cx.listener(move |page, _, _, cx| {
                    page.open_piece(Piece::Knowledge(id.clone()), cx)
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(row_title(k.title.clone()))
                    .child(row_meta(match k.body.is_empty() {
                        true => meta.clone(),
                        false => k.body.clone(),
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.0))
                    .child(div().h(px(20.0)).children(mark))
                    .child(
                        div()
                            .h(px(16.0))
                            .text_size(typography::group_size())
                            .text_color(colors::muted())
                            .child(meta),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn knowledge_list(&self, data: &MemoryData, cx: &mut Context<Self>) -> AnyElement {
        let l = self.ui.l;
        let rows: Vec<KnowledgeRow> = match &self.found {
            Some((_, found)) if found.pending && found.data.is_none() => {
                return loading_row(
                    "memory-searching",
                    LoadingSize::Compact,
                    l.s("memory.searching"),
                );
            }
            Some((query, found)) => match (&found.data, &found.error) {
                (_, Some(err)) => return empty_line(err.plain(l)).into_any_element(),
                (Some(hits), None) if hits.is_empty() => {
                    return empty_line(l.f("memory.nothing_found", &[("query", query)]))
                        .into_any_element();
                }
                (Some(hits), None) => hits.clone(),
                (None, None) => Vec::new(),
            },
            None => data.knowledge.clone(),
        };
        if rows.is_empty() {
            return empty_line(l.s("memory.no_knowledge")).into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(rows.iter().map(|k| self.knowledge_row(k, data, cx)))
            .into_any_element()
    }

    /// The list row of the open piece, when it is listed.
    fn listed_knowledge(&self, id: &str) -> Option<KnowledgeRow> {
        let data = self.loaded.data.as_ref()?;
        data.knowledge
            .iter()
            .find(|k| k.id == id)
            .cloned()
            .or_else(|| {
                self.found
                    .as_ref()
                    .and_then(|(_, f)| f.data.as_ref())
                    .and_then(|hits| hits.iter().find(|k| k.id == id).cloned())
            })
    }

    fn set_retired(&mut self, id: String, title: String, retire: bool, cx: &mut Context<Self>) {
        let l = self.ui.l;
        let said = |retire: bool| match retire {
            true => l.f("memory.retired_done", &[("title", &title)]),
            false => l.f("memory.restored_done", &[("title", &title)]),
        };
        let action = |retire: bool| match retire {
            true => "knowledge.retire",
            false => "knowledge.restore",
        };
        let undo = Undo {
            action: action(!retire),
            args: json!({ "id": id }),
            said: said(!retire),
        };
        let ui = self.ui.clone();
        ui.change(
            cx,
            action(retire),
            json!({ "id": id }),
            said(retire),
            Some(undo),
        );
    }

    fn piece_body(&self, d: &PieceDetail) -> AnyElement {
        let l = self.ui.l;
        let history = d.history.iter().filter(|v| v.revision > 0).map(|v| {
            let mut line = vec![l.f("memory.version", &[("n", &v.revision)])];
            let when = ago(&v.at, Utc::now(), l);
            if !when.is_empty() {
                line.push(when);
            }
            if !v.why.is_empty() {
                line.push(v.why.clone());
            }
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(typography::body_size())
                        .text_color(colors::ink())
                        .child(v.title.clone()),
                )
                .child(row_meta(line.join(" · ")))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(text_block(d.body.clone()))
            .children((!d.evidence.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(group_label(l.s("nods.your_words")))
                    .children(d.evidence.iter().map(|q| quote(q.clone())))
            }))
            .children((d.history.len() > 1).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(divider())
                    .child(group_label(l.s("memory.history")))
                    .children(history)
            }))
            .into_any_element()
    }

    pub(super) fn knowledge_drawer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Piece::Knowledge(id)) = self.open.clone() else {
            return None;
        };
        let l = self.ui.l;
        let listed = self.listed_knowledge(&id);
        let detail = self.piece.data.clone().filter(|d| d.id == id);
        let title = detail
            .as_ref()
            .map(|d| d.title.clone())
            .or_else(|| listed.as_ref().map(|k| k.title.clone()))
            .unwrap_or_default();
        let retired = listed.as_ref().is_some_and(KnowledgeRow::retired);
        let subtitle = listed.as_ref().and_then(|k| {
            let names = &self.loaded.data.as_ref()?.names;
            Some(SharedString::from(reach(
                "project",
                &k.project_id,
                names,
                l,
            )))
        });
        let content = match &detail {
            Some(d) => self.piece_body(d),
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
        let (forget_id, forget_title) = (id.clone(), title.clone());
        let (retire_id, retire_title) = (id.clone(), title.clone());
        let edit = detail.clone();
        let footer = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .child(
                button(
                    "knowledge-forget",
                    ButtonKind::Danger,
                    l.s("memory.forget"),
                    ControlSize::Md,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.dialog = Some(Dialog::Forget {
                        kind: "knowledge",
                        id: forget_id.clone(),
                        title: forget_title.clone(),
                    });
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        button(
                            "knowledge-retire",
                            ButtonKind::Secondary,
                            match retired {
                                true => l.s("memory.restore"),
                                false => l.s("memory.retire"),
                            },
                            ControlSize::Md,
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.set_retired(retire_id.clone(), retire_title.clone(), !retired, cx)
                        })),
                    )
                    .children(edit.map(|d| {
                        button(
                            "knowledge-edit",
                            ButtonKind::Primary,
                            l.s("memory.edit"),
                            ControlSize::Md,
                        )
                        .on_click(
                            cx.listener(move |page, _, window, cx| page.start_edit(&d, window, cx)),
                        )
                    })),
            );
        let close = cx.listener(|page, _, _, cx| page.close_piece(cx));
        let entity = cx.entity();
        Some(drawer(
            "knowledge-drawer",
            DrawerParts {
                title: title.into(),
                subtitle,
                close: close_button(close),
                body: content,
                footer: Some(footer.into_any_element()),
            },
            Rc::new(move |_, cx| entity.update(cx, |page, cx| page.close_piece(cx))),
        ))
    }
}
