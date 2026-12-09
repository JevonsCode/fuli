//! What the window shows while the background service does not answer: one calm line,
//! what it means, and 重试. Nothing else, so nothing half-loaded is on screen.

use fuli_ui_kit::{
    ButtonKind, ControlSize, LoadingSize, Locale, button, colors, icon, icons, loading_mark,
    typography,
};
use gpui_kit::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, StatefulInteractiveElement as _,
    Styled, Window, div, px,
};

pub fn view(
    l: Locale,
    retrying: bool,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .child(icon(icons::OFFLINE, 32.0, colors::muted()))
        .child(
            div()
                .text_size(typography::page_title_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(colors::ink())
                .child(l.s("offline.title")),
        )
        .child(
            div()
                .text_size(typography::body_size())
                .text_color(colors::muted())
                .child(l.s("offline.detail")),
        )
        .child(
            div()
                .pt(px(4.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                // The slot keeps its width so the button never moves when the mark shows.
                .child(
                    div()
                        .size(px(16.0))
                        .children(retrying.then(|| loading_mark("retrying", LoadingSize::Inline))),
                )
                .child(
                    button(
                        "offline-retry",
                        ButtonKind::Primary,
                        l.s("common.retry"),
                        ControlSize::Md,
                    )
                    .on_click(retry),
                )
                .child(div().size(px(16.0))),
        )
        .into_any_element()
}
