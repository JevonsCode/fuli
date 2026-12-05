//! The left navigation: one item per page.

use gpui_kit::{
    Div, ElementId, InteractiveElement, MouseButton, ParentElement, SharedString, Stateful, Styled,
    div, px,
};

use crate::brand::icon;
use crate::motion::{hover_fill, hover_text};
use crate::tokens::{colors, elevation, layout, typography};

/// A navigation item. The current page lifts as a piece of glass with ink text; the
/// others lie flat on the window. No side bar. `count`, when given, sits in a badge laid
/// over the right end, so the label never moves when it appears.
pub fn nav_item(
    id: impl Into<ElementId>,
    icon_name: &str,
    label: impl Into<SharedString>,
    active: bool,
    count: Option<usize>,
) -> Stateful<Div> {
    let (color, weight) = match active {
        true => (colors::ink(), typography::WEIGHT_STRONG),
        false => (colors::secondary(), typography::WEIGHT_REGULAR),
    };
    let item = div()
        .id(id.into())
        .w_full()
        .h(px(36.0))
        .px(px(10.0))
        .rounded(layout::radius_control())
        .flex()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .relative()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
    let item = match active {
        true => item.bg(colors::card()).shadow(elevation::lift()),
        false => item,
    };
    let mut item = item
        .child(hover_fill(
            "hover",
            layout::radius_control(),
            colors::hover(),
        ))
        .child(icon(icon_name, 16.0, color))
        .child(hover_text(
            "hover",
            color,
            colors::ink(),
            div()
                .text_size(typography::body_size())
                .font_weight(weight)
                .child(label.into()),
        ));
    if let Some(n) = count.filter(|n| *n > 0) {
        item = item.child(
            div()
                .absolute()
                .right(px(8.0))
                .top(px(9.0))
                .h(px(18.0))
                .min_w(px(18.0))
                .px(px(5.0))
                .rounded(layout::radius_pill())
                .bg(colors::gold_soft())
                .text_color(colors::gold())
                .text_size(typography::group_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .flex()
                .items_center()
                .justify_center()
                .child(SharedString::from(match n > 99 {
                    true => "99+".to_string(),
                    false => n.to_string(),
                })),
        );
    }
    item
}
