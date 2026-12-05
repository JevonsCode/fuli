//! Page frame: every page has one headline with at most one main action on its right,
//! then its content using the full width. The window frame puts a fixed navigation on
//! the bare glass of the window and the page on a sheet of glass floating beside it.

use gpui_kit::{AnyElement, Div, IntoElement, ParentElement, SharedString, Styled, div, px};

use crate::primitives::surfaces::scroll_area;
use crate::tokens::{ControlSize, colors, elevation, layout, typography};

/// The headline row. Its height is the control height whether or not an action is
/// given, so content under it never moves when the action appears.
pub fn page_header(title: impl Into<SharedString>, action: Option<AnyElement>) -> Div {
    div()
        .w_full()
        .h(ControlSize::Md.height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_size(typography::page_title_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(colors::ink())
                .truncate()
                .child(title.into()),
        )
        .children(action)
}

/// A page: the headline fixed at the top, the body scrolling under it. `toolbar` is an
/// optional fixed row between them (tabs, filters).
pub fn page(
    scroll_id: impl Into<SharedString>,
    header: Div,
    toolbar: Option<AnyElement>,
    body: AnyElement,
) -> Div {
    let scroll_id: SharedString = scroll_id.into();
    div()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .child(
            div()
                .flex_shrink_0()
                .px(layout::page_pad())
                .pt(px(16.0))
                .pb(px(12.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(header)
                .children(toolbar),
        )
        .child(scroll_area(
            scroll_id,
            div()
                .w_full()
                .px(layout::page_pad())
                .pb(px(32.0))
                .flex()
                .flex_col()
                .gap(layout::gap_group())
                .child(body)
                .into_any_element(),
        ))
}

/// The window body: fixed navigation on the left, the current page filling the rest.
pub fn sidebar_layout(sidebar: impl IntoElement, content: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex()
        .child(
            div()
                .w(layout::sidebar_width())
                .h_full()
                .flex_shrink_0()
                .px(px(10.0))
                .pt(px(4.0))
                .pb(px(12.0))
                .flex()
                .flex_col()
                .child(sidebar),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .pr(layout::frame_gap())
                .pb(layout::frame_gap())
                .child(
                    div()
                        .size_full()
                        .bg(colors::sheet())
                        .border_1()
                        .border_color(colors::glass_border())
                        .rounded(layout::radius_sheet())
                        .shadow(elevation::card())
                        .overflow_hidden()
                        .relative()
                        .child(content),
                ),
        )
}
