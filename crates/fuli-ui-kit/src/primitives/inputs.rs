//! Things the person types into or switches: one-line and multi-line text, a labelled
//! form field, a row of controls sharing one height, the on/off switch, text tabs and
//! a quiet checkbox.

use gpui_kit::{
    AnimationExt as _, AnyElement, App, Div, ElementId, Entity, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, SpringAnimation, Stateful,
    StatefulInteractiveElement as _, Styled, Window,
    component::{
        checkbox::Checkbox,
        input::{Input, Textarea},
    },
    div, px,
};

/// The state behind a field. The page that owns a field makes it and reads it.
pub use gpui_kit::component::input::{InputEvent, InputState, TextareaState};

use crate::motion::{FuliSpring, hover_fill, hover_text, mix_hsla};
use crate::tokens::{ControlSize, colors, elevation, layout, typography};

/// A one-line text field on the `ControlSize` scale. Accepts typed and pasted text in
/// any language through the system input method.
pub fn text_input(state: &Entity<InputState>, size: ControlSize) -> Input {
    let input = Input::new(state)
        .bordered(true)
        .focus_bordered(true)
        .cleanable(false);
    // Through `Styled`, so a single-line field gets exactly the control height and
    // lines up with the buttons beside it.
    Styled::h(input, size.height())
}

/// A text area for longer text (a piece of knowledge, a bot's duty).
pub fn text_area(state: &Entity<TextareaState>, height_px: f32) -> Textarea {
    Textarea::new(state).h(px(height_px))
}

/// Controls that belong on one row (a field and its buttons). Every slot gets the same
/// height and centre line; `grow` marks the slot that takes the leftover width.
pub fn control_row(size: ControlSize, grow: Option<usize>, children: Vec<AnyElement>) -> Div {
    let mut row = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(size.height());
    for (i, child) in children.into_iter().enumerate() {
        let slot = div().h(size.height()).flex().items_center();
        let slot = match grow == Some(i) {
            true => slot.flex_1().min_w(px(0.0)),
            false => slot.flex_shrink_0(),
        };
        row = row.child(slot.child(child));
    }
    row
}

/// A label above its control, with an optional short hint under it.
pub fn form_field(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(typography::body_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink())
                .child(label.into()),
        )
        .child(control)
        .children(hint.map(|h| {
            div()
                .text_size(typography::group_size())
                .text_color(colors::muted())
                .child(h)
        }))
}

/// An on/off switch whose knob glides. `on_change` gets the new value.
pub fn switch(
    id: impl Into<ElementId>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let spring = SpringAnimation::new(FuliSpring::snappy()).to(if checked { 1.0_f32 } else { 0.0 });
    let track = div()
        .size_full()
        .rounded(layout::radius_pill())
        .flex()
        .items_center()
        .with_spring(
            ElementId::NamedChild(id.clone().into(), "knob".into()),
            spring,
            |el, p| {
                el.bg(mix_hsla(colors::control_border(), colors::ink(), p))
                    .pl(px(3.0 + 16.0 * p.clamp(-0.1, 1.1)))
                    .child(
                        div()
                            .size(px(16.0))
                            .rounded(layout::radius_pill())
                            .bg(colors::surface())
                            .shadow(elevation::lift()),
                    )
            },
        );
    div()
        .id(id)
        .w(px(38.0))
        .h(px(22.0))
        .flex_shrink_0()
        .rounded(layout::radius_pill())
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| on_change(&!checked, window, cx))
        .child(track)
}

/// A text tab. The chosen one changes only its text colour and weight: no box, no bar.
pub fn tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let (from, weight) = match active {
        true => (colors::ink(), typography::WEIGHT_STRONG),
        false => (colors::muted(), typography::WEIGHT_MEDIUM),
    };
    div()
        .id(id.into())
        .h(ControlSize::Sm.height())
        .px(px(4.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .cursor_pointer()
        .relative()
        .text_size(typography::row_size())
        .font_weight(weight)
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(hover_fill(
            "hover",
            layout::radius_control(),
            colors::clear(),
        ))
        .child(hover_text("hover", from, colors::ink(), label.into()))
}

/// A quiet checkbox with its label, for options that stay out of the way.
pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Checkbox {
    Checkbox::new(id)
        .label(label.into())
        .checked(checked)
        .on_change(on_change)
}
