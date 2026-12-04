//! Pieces every page repeats: the loading row on a first load, the plain failure line
//! with 重试, the reserved slot that shows a refresh is running, and the close button of
//! a drawer.

use fuli_ui_kit::{
    ButtonKind, ControlSize, LoadingSize, Locale, button, colors, icon_button, icons, loading_mark,
    loading_row, typography,
};
use gpui_kit::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};

use crate::ui::Loaded;

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The page body for a load: the loading row while nothing is there yet, a plain
/// sentence with 重试 when the first load failed, else the content (kept while a
/// refresh runs).
pub fn body<T>(
    loaded: &Loaded<T>,
    l: Locale,
    loading_label: impl Into<SharedString>,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    content: impl FnOnce(&T) -> AnyElement,
) -> AnyElement {
    match (&loaded.data, &loaded.error) {
        (Some(data), _) => content(data),
        (None, Some(err)) => div()
            .py(px(24.0))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(typography::body_size())
                    .text_color(colors::ink())
                    .child(err.plain(l)),
            )
            .child(
                button(
                    "retry-load",
                    ButtonKind::Secondary,
                    l.s("common.retry"),
                    ControlSize::Sm,
                )
                .on_click(retry),
            )
            .into_any_element(),
        (None, None) => div()
            .py(px(24.0))
            .child(loading_row(
                "page-loading",
                LoadingSize::Compact,
                loading_label,
            ))
            .into_any_element(),
    }
}

/// The right side of a page header: a fixed slot that shows the small loading mark
/// while a refresh runs (so nothing moves when it appears), then the page's action.
pub fn header_right(pending: bool, action: Option<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .size(px(16.0))
                .flex_shrink_0()
                .children(pending.then(|| loading_mark("refreshing", LoadingSize::Inline))),
        )
        .children(action)
        .into_any_element()
}

/// The ✕ of a drawer.
pub fn close_button(on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    let on_click: OnClick = Box::new(on_click);
    icon_button("drawer-close", icons::CLOSE, ControlSize::Sm)
        .on_click(on_click)
        .into_any_element()
}

/// The first line of a card: its name (14/600) and at most one action on the right,
/// on a fixed height so the rows under it never move when the action appears.
pub fn card_heading(title: impl Into<SharedString>, action: Option<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .h(ControlSize::Sm.height())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_size(typography::row_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(colors::ink())
                .child(title.into()),
        )
        .children(action)
        .into_any_element()
}
