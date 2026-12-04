//! Surfaces and lists: cards, rows, dividers, group labels, the one-line empty text,
//! labelled values, quoted words, and the scroll area.

use gpui_kit::{
    AnyElement, Div, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Stateful, Styled,
    component::scroll::{Scrollable, ScrollableElement as _},
    div, px,
};

use crate::motion::hover_fill;
use crate::tokens::{colors, elevation, layout, typography};

/// A white card with a hairline border and no decorative shadow.
pub fn card() -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .rounded(layout::radius_card())
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
}

/// A clickable row that lifts as a card on hover. Used for every list the person
/// opens something from (board rows, projects, bots, calls). Its height comes from its
/// content, which callers keep to fixed lines so rows in one list match.
pub fn row_card(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id.into())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(10.0))
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .rounded(layout::radius_control())
        .flex()
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .relative()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .hover(|s| s.shadow(elevation::lift()))
        .child(
            hover_fill("hover", layout::radius_control(), colors::subtle())
                .border(colors::control_border())
                .pressed(colors::hover()),
        )
}

/// The title line of a row: 14/500, one line, cut with an ellipsis.
pub fn row_title(text: impl Into<SharedString>) -> Div {
    div()
        .min_w(px(0.0))
        .text_size(typography::row_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .text_color(colors::ink())
        .truncate()
        .child(text.into())
}

/// The second line of a row: 12 muted, one line. Always rendered (empty or not) so
/// rows keep one height.
pub fn row_meta(text: impl Into<SharedString>) -> Div {
    div()
        .min_w(px(0.0))
        .h(px(18.0))
        .text_size(typography::group_size())
        .text_color(colors::muted())
        .truncate()
        .child(text.into())
}

/// A 1px rule between entries of a list that already sits in a card.
pub fn divider() -> Div {
    div().w_full().h(px(1.0)).bg(colors::border())
}

/// A small muted label above a group of rows.
pub fn group_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(typography::group_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .text_color(colors::muted())
        .child(text.into())
}

/// What an empty list says: one short friendly line, nothing more.
pub fn empty_line(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .py(px(24.0))
        .text_size(typography::body_size())
        .text_color(colors::muted())
        .child(text.into())
}

/// A label with its value under it, for detail views.
pub fn field(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(group_label(label))
        .child(
            div()
                .min_w(px(0.0))
                .text_size(typography::body_size())
                .text_color(colors::ink())
                .child(value),
        )
}

/// The person's own words, in quotation marks on a subtle inset (never a side bar).
pub fn quote(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(12.0))
        .py(px(8.0))
        .bg(colors::subtle())
        .rounded(layout::radius_control())
        .text_size(typography::body_size())
        .text_color(colors::ink())
        .child(SharedString::from(format!("“{}”", text.trim())))
}

/// One setting or option in a card: its name with one quiet line about it on the left,
/// its control on the right. Every row has the same minimum height and centre line,
/// whatever the control is.
pub fn labelled_row(
    label: impl Into<SharedString>,
    about: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    let about: SharedString = about.into();
    div()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(44.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(typography::row_size())
                        .font_weight(typography::WEIGHT_MEDIUM)
                        .text_color(colors::ink())
                        .truncate()
                        .child(label.into()),
                )
                .children((!about.is_empty()).then(|| {
                    div()
                        .text_size(typography::group_size())
                        .text_color(colors::muted())
                        .truncate()
                        .child(about)
                })),
        )
        .child(
            div()
                .flex_shrink_0()
                .max_w(px(320.0))
                .flex()
                .items_center()
                .justify_end()
                .child(control),
        )
}

/// Longer text (a body, a call's answer) wrapped in a quiet inset block.
pub fn text_block(text: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .p(px(12.0))
        .bg(colors::subtle())
        .border_1()
        .border_color(colors::border())
        .rounded(layout::radius_control())
        .text_size(typography::group_size())
        .text_color(colors::ink())
        .child(text.into())
}

/// A vertical scroll area that fills what is left of its column. Its scroll position is
/// keyed by `id`, so two lists never share one.
pub fn scroll_area(id: impl Into<ElementId>, content: AnyElement) -> Scrollable<Stateful<Div>> {
    let id = id.into();
    div()
        .id(id.clone())
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(content)
        .overflow_y_scrollbar()
        .id(id)
}
