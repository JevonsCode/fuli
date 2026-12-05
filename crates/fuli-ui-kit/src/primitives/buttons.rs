//! Buttons on the `ControlSize` scale, all capsules. Every button keeps its size when
//! its label is pressed or hovered, so nothing beside it moves.

use gpui_kit::{
    Div, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement, Rgba,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled, div, px,
};

use crate::brand::icon;
use crate::motion::{hover_fill, hover_text};
use crate::tokens::{ControlSize, colors, layout, typography};

/// What a button is for, which decides its colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one main action of a page or a dialog: ink.
    Primary,
    /// A plain action: a capsule of glass.
    Secondary,
    /// A quiet action inside a row: text only.
    Ghost,
    /// Erasing: crimson. Only for what cannot be undone.
    Danger,
}

struct Look {
    bg: Rgba,
    fg: Rgba,
    border: Option<Rgba>,
    hover: Rgba,
    pressed: Rgba,
}

fn look(kind: ButtonKind) -> Look {
    match kind {
        ButtonKind::Primary => Look {
            bg: colors::ink(),
            fg: colors::surface(),
            border: None,
            hover: colors::ink_hover(),
            pressed: colors::ink(),
        },
        ButtonKind::Secondary => Look {
            bg: colors::card(),
            fg: colors::ink(),
            border: Some(colors::border()),
            hover: colors::surface(),
            pressed: colors::subtle(),
        },
        ButtonKind::Ghost => Look {
            bg: colors::clear(),
            fg: colors::muted(),
            border: None,
            hover: colors::hover(),
            pressed: colors::pressed(),
        },
        ButtonKind::Danger => Look {
            bg: colors::danger_bg(),
            fg: colors::danger(),
            border: Some(colors::danger_border()),
            hover: colors::danger_border(),
            pressed: colors::danger_border(),
        },
    }
}

/// Shared frame: fixed height, centred content, pointer, a press nudge, and no text
/// selection on click (the mouse-down is taken so a double click never selects).
fn frame(id: ElementId, size: ControlSize, look: &Look) -> Stateful<Div> {
    let mut el = div()
        .id(id)
        .h(size.height())
        .flex_shrink_0()
        .rounded(layout::radius_pill())
        .bg(look.bg)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .cursor_pointer()
        .relative()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .active(|style| style.pt(px(1.0)));
    if let Some(border) = look.border {
        el = el.border_1().border_color(border);
    }
    el.child(hover_fill("hover", layout::radius_pill(), look.hover).pressed(look.pressed))
}

/// A text button.
pub fn button(
    id: impl Into<ElementId>,
    kind: ButtonKind,
    label: impl Into<SharedString>,
    size: ControlSize,
) -> Stateful<Div> {
    let look = look(kind);
    let text = div()
        .text_size(size.font_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .whitespace_nowrap()
        .child(label.into());
    let text = match kind {
        // A quiet button darkens its label on hover, in step with its fill.
        ButtonKind::Ghost => hover_text("hover", look.fg, colors::ink(), text).into_any_element(),
        _ => text.text_color(look.fg).into_any_element(),
    };
    frame(id.into(), size, &look)
        .px(size.padding_x())
        .child(text)
}

/// A round icon-only button for icons everyone reads (close, refresh).
pub fn icon_button(id: impl Into<ElementId>, icon_name: &str, size: ControlSize) -> Stateful<Div> {
    let look = look(ButtonKind::Ghost);
    frame(id.into(), size, &look).w(size.height()).child(icon(
        icon_name,
        size.icon_size(),
        colors::muted(),
    ))
}
