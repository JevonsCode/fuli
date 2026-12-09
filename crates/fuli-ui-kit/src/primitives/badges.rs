//! Small read-outs: tone badges and the clickable number tiles at the top of a page.

use gpui_kit::{
    Div, ElementId, InteractiveElement, MouseButton, ParentElement, Rgba, SharedString, Stateful,
    Styled, div, px,
};

use crate::motion::hover_fill;
use crate::tokens::{colors, elevation, layout, typography};

/// What a badge says about its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Success,
    Warning,
    Danger,
    Gold,
}

impl Tone {
    /// Background and text colour.
    pub fn colors(self) -> (Rgba, Rgba) {
        match self {
            Self::Neutral => (colors::subtle(), colors::muted()),
            Self::Success => (colors::success_bg(), colors::success()),
            Self::Warning => (colors::warning_bg(), colors::warning()),
            Self::Danger => (colors::danger_bg(), colors::danger()),
            Self::Gold => (colors::gold_soft(), colors::gold()),
        }
    }
}

/// A pill with a short word ("红线", "暂停").
pub fn badge(label: impl Into<SharedString>, tone: Tone) -> Div {
    let (bg, fg) = tone.colors();
    div()
        .flex_shrink_0()
        .h(px(20.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .bg(bg)
        .text_color(fg)
        .rounded(layout::radius_pill())
        .text_size(typography::group_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .whitespace_nowrap()
        .child(label.into())
}

/// A number with what it counts, clickable (each tile leads to its page). `strong`
/// colours the number gold when it asks for the person's attention.
pub fn stat_tile(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    strong: bool,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_1()
        .min_w(px(0.0))
        .h(px(68.0))
        .px(px(16.0))
        .bg(colors::card())
        .border_1()
        .border_color(colors::glass_border())
        .rounded(layout::radius_card())
        .shadow(elevation::card())
        .hover(|s| s.shadow(elevation::lift()))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .cursor_pointer()
        .relative()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(hover_fill(
            "hover",
            layout::radius_card(),
            colors::surface(),
        ))
        .child(
            div()
                .text_size(typography::page_title_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(if strong {
                    colors::gold()
                } else {
                    colors::ink()
                })
                .child(value.into()),
        )
        .child(
            div()
                .text_size(typography::group_size())
                .text_color(colors::muted())
                .truncate()
                .child(label.into()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tone_keeps_text_apart_from_its_background() {
        for tone in [
            Tone::Neutral,
            Tone::Success,
            Tone::Warning,
            Tone::Danger,
            Tone::Gold,
        ] {
            let (bg, fg) = tone.colors();
            // As seen over a white card.
            let light = |c: Rgba| (c.r + c.g + c.b) / 3.0 * c.a + (1.0 - c.a);
            assert!(light(bg) > light(fg), "{tone:?}");
        }
    }
}
