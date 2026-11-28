//! Drag-and-drop arrangement pieces: the chip that follows the pointer, the
//! insertion line between rows, and the spring highlight of a drop target.

use gpui_kit::AnimationExt as _;
use gpui_kit::{
    AnyElement, BoxShadow, Div, ElementId, Hsla, IntoElement, ParentElement, Pixels,
    SpringAnimation, Stateful, Styled, div, hsla, point, px,
};

use crate::layout_kit::{AvatarPresence, AvatarSize, fuli_avatar};
use crate::motion::{FuliSpring, mix_hsla};
use crate::tokens::{colors, layout, typography};

/// Small floating chip shown under the pointer while a Bot or an item is dragged.
/// `avatar_name` draws the Bot avatar; `None` draws a document icon instead.
pub fn drag_chip(label: impl Into<String>, avatar_name: Option<&str>) -> Div {
    let label: String = label.into();
    let lead = match avatar_name {
        Some(name) => fuli_avatar("drag-chip-av", name, AvatarSize::Sm, AvatarPresence::None),
        None => crate::fuli_icon("file-text", 14.0, colors::muted()).into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .max_w(px(240.0))
        .pl(px(4.0))
        .pr(px(12.0))
        .py(px(4.0))
        .rounded(layout::radius_pill())
        .bg(colors::surface())
        .border_1()
        .border_color(colors::control_border())
        .shadow(vec![BoxShadow {
            inset: false,
            color: hsla(0.0, 0.0, 0.09, 0.16),
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(18.0),
            spread_radius: px(0.0),
        }])
        .text_size(typography::control_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .text_color(colors::ink())
        .child(lead)
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
}

/// 2px insertion line with a dot at its start, drawn in the gap where a dragged row
/// will land. The caller positions it (`absolute` + `top`/`bottom`).
pub fn drop_line() -> Div {
    div()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .h(px(2.0))
        .rounded(px(1.0))
        .bg(colors::ink())
        .child(
            div()
                .absolute()
                .left(px(-3.0))
                .top(px(-3.0))
                .size(px(8.0))
                .rounded(layout::radius_pill())
                .border_2()
                .border_color(colors::ink())
                .bg(colors::surface()),
        )
}

/// Springs a row into its "drop here" look while `active`: the border turns ink, the
/// fill deepens and the row grows by a few pixels on each side. `rest_bg` /
/// `rest_border` / `pad_x` are the row's own resting values. Apply after all of the
/// row's handlers (the result is no longer a `Stateful<Div>`).
pub fn drop_target(
    id: impl Into<ElementId>,
    row: Stateful<Div>,
    active: bool,
    rest_bg: impl Into<Hsla>,
    rest_border: impl Into<Hsla>,
    pad_x: Pixels,
) -> AnyElement {
    let (rest_bg, rest_border) = (rest_bg.into(), rest_border.into());
    let spring = SpringAnimation::new(FuliSpring::snappy()).to(if active { 1.0_f32 } else { 0.0 });
    row.with_spring(id, spring, move |el, p| {
        let p = p.clamp(0.0, 1.0);
        let grow = 4.0 * p;
        el.w_auto()
            .mx(px(-grow))
            .px(pad_x + px(grow))
            .bg(mix_hsla(rest_bg, colors::hover(), p))
            .border_color(mix_hsla(rest_border, colors::ink(), p))
    })
    .into_any_element()
}
