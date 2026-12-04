//! Pieces of the concierge chat: a searchable dropdown that floats over the page, the detected
//! "交给谁" chip with its spring swap, the "正在干活" indicator, focus framing for one thread,
//! attachment chips and the floating "引用" action for selected text.
//!
//! Everything that opens over the page (dropdown, quote action) is painted in a deferred layer,
//! so opening it never moves the content under it.

use std::f32::consts::PI;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popup;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, ElementId, Entity, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, SharedString, SpringAnimation, SpringConfig,
    StatefulInteractiveElement as _, Styled, Window, anchored, deferred, div, img, point,
    prelude::FluentBuilder as _, px,
};

use crate::brand::fuli_icon;
use crate::motion::{FuliSpring, hover_fill};
use crate::tokens::{ControlSize, colors, layout, typography};

/// A lively spring with a little overshoot, for things that "pop" (chips, markers).
pub fn playful_spring() -> SpringConfig {
    SpringConfig::new(520.0, 19.0, 1.0)
}

// ---------------------------------------------------------------------------
// Searchable dropdown
// ---------------------------------------------------------------------------

/// One row of a [`search_picker`]. Rows show in the order given (callers pass recent first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    /// Shown but not pickable (e.g. a client that isn't installed).
    pub disabled: bool,
}

impl PickerItem {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            disabled: false,
        }
    }

    pub fn detail(mut self, d: impl Into<String>) -> Self {
        let d = d.into();
        self.detail = (!d.trim().is_empty()).then_some(d);
        self
    }

    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

/// Indexes of the rows matching `query` (case-insensitive, every word must appear in the label
/// or detail), in the original order, at most `limit` of them.
pub fn filter_picker_items(items: &[PickerItem], query: &str, limit: usize) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            let hay = format!(
                "{} {}",
                it.label.to_lowercase(),
                it.detail.as_deref().unwrap_or("").to_lowercase()
            );
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .take(limit)
        .collect()
}

pub type PickHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A trigger plus, when `open`, a floating card with a search box and the filtered rows.
/// Type to filter; click a row to pick it; click outside to close.
#[allow(clippy::too_many_arguments)]
pub fn search_picker(
    id: impl Into<ElementId>,
    trigger: AnyElement,
    open: bool,
    query: &Entity<InputState>,
    items: &[PickerItem],
    selected: Option<&str>,
    empty_text: impl Into<SharedString>,
    on_pick: PickHandler,
    on_dismiss: DismissHandler,
    cx: &App,
) -> AnyElement {
    let id: ElementId = id.into();
    let popup = Popup::new((id.clone(), "popup"), trigger)
        .anchor(Anchor::BottomLeft)
        .offset(px(6.0));
    if !open {
        return popup.into_any_element();
    }

    let q = query.read(cx).value().to_string();
    let shown = filter_picker_items(items, &q, 60);
    let mut list = div().flex().flex_col().gap(px(2.0));
    if shown.is_empty() {
        list = list.child(
            div()
                .px(px(10.0))
                .py(px(8.0))
                .text_size(typography::meta_size())
                .text_color(colors::muted())
                .child(empty_text.into()),
        );
    }
    for idx in shown {
        let it = &items[idx];
        let is_sel = selected == Some(it.id.as_str());
        let pick = on_pick.clone();
        let pid = it.id.clone();
        let mut row = div()
            .id((id.clone(), SharedString::from(format!("row-{}", it.id))))
            .relative()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(layout::radius_control())
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .text_color(if it.disabled {
                                colors::muted()
                            } else {
                                colors::ink()
                            })
                            .font_weight(if is_sel {
                                typography::WEIGHT_STRONG
                            } else {
                                typography::WEIGHT_MEDIUM
                            })
                            .truncate()
                            .child(it.label.clone()),
                    )
                    .children(it.detail.clone().map(|d| {
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .truncate()
                            .child(d)
                    })),
            );
        if is_sel {
            row = row.child(fuli_icon("check", 14.0, colors::gold()));
        }
        if !it.disabled {
            row = row
                .cursor_pointer()
                .child(hover_fill(
                    "hover",
                    layout::radius_control(),
                    colors::hover(),
                ))
                .on_click(move |_, window, cx| pick(&pid, window, cx));
        }
        list = list.child(row);
    }

    let dismiss = on_dismiss.clone();
    let card = div()
        .id((id.clone(), "card"))
        .w(px(300.0))
        .p(px(8.0))
        .rounded(layout::radius_card())
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .shadow(vec![gpui_kit::BoxShadow {
            inset: false,
            color: colors::ink().opacity(0.12).into(),
            offset: point(px(0.0), px(8.0)),
            blur_radius: px(24.0),
            spread_radius: px(0.0),
        }])
        .flex()
        .flex_col()
        .gap(px(6.0))
        .on_mouse_down_out(move |_, window, cx| dismiss(window, cx))
        .child(
            div()
                .h(ControlSize::Sm.height())
                .px(px(8.0))
                .rounded(layout::radius_control())
                .bg(colors::subtle())
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(fuli_icon("search", 13.0, colors::muted()))
                .child(div().flex_1().child(Input::new(query).appearance(false))),
        )
        .child(
            div()
                .id((id.clone(), "scroll"))
                .max_h(px(280.0))
                .overflow_y_scroll()
                .child(list),
        );
    let spring = SpringAnimation::new(FuliSpring::snappy())
        .to(1.0_f32)
        .from(0.0_f32);
    let body = div().with_spring((id.clone(), "pop"), spring, move |el, p| {
        el.opacity(p.clamp(0.0, 1.0))
            .relative()
            .top(px(-6.0 * (1.0 - p)))
            .child(card)
    });
    popup.content(body).into_any_element()
}

/// A compact pill trigger: "复利 (Fuli) ▾".
pub fn picker_chip(
    id: impl Into<ElementId>,
    icon: &str,
    label: impl Into<SharedString>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id.into())
        .relative()
        .flex_shrink_0()
        .h(px(24.0))
        .px(px(8.0))
        .rounded(layout::radius_pill())
        .border_1()
        .border_color(colors::border())
        .bg(colors::surface())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(hover_fill("hover", layout::radius_pill(), colors::hover()))
        .child(fuli_icon(icon, 12.0, colors::muted()))
        .child(
            div()
                .max_w(px(220.0))
                .truncate()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink())
                .child(label.into()),
        )
        .child(fuli_icon("chevron-down", 11.0, colors::muted()))
}

// ---------------------------------------------------------------------------
// Detected project chip: springs in, swaps with a slide-out / pop-in
// ---------------------------------------------------------------------------

/// The detected-project chip. Key `epoch` by each change of detection: the new chip pops in
/// with an overshooting spring while `previous` (if any) slides out to the left and fades,
/// drawn on top of the same spot so the row never jumps.
pub fn detected_chip_swap(
    id: impl Into<ElementId>,
    epoch: u64,
    current: AnyElement,
    previous: Option<AnyElement>,
) -> AnyElement {
    let id: ElementId = id.into();
    let pop = SpringAnimation::new(playful_spring())
        .to(1.0_f32)
        .from(0.0_f32);
    let incoming = div().with_spring(
        (id.clone(), SharedString::from(format!("in-{epoch}"))),
        pop,
        |el, p| {
            el.opacity(p.clamp(0.0, 1.0))
                .relative()
                .top(px(10.0 * (1.0 - p)))
                .child(current)
        },
    );
    let mut wrap = div().relative().flex().items_center().child(incoming);
    if let Some(prev) = previous {
        wrap = wrap.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .child(prev)
                .with_animation(
                    (id.clone(), SharedString::from(format!("out-{epoch}"))),
                    Animation::new(Duration::from_millis(220)),
                    |el, t| {
                        let e = crate::motion::apple_ease_out(t);
                        el.opacity(1.0 - e).left(px(-18.0 * e))
                    },
                ),
        );
    }
    wrap.into_any_element()
}

/// Wraps the "交给谁" marker of a just-sent turn so it arrives from the composer below
/// (a long spring flight with a small overshoot) instead of simply appearing.
pub fn fly_in_from_composer(id: impl Into<ElementId>, child: AnyElement) -> AnyElement {
    let spring = SpringAnimation::new(SpringConfig::new(300.0, 21.0, 1.0))
        .to(1.0_f32)
        .from(0.0_f32);
    div()
        .with_spring(id.into(), spring, move |el, p| {
            el.opacity((p * 1.4).clamp(0.0, 1.0))
                .relative()
                .top(px(140.0 * (1.0 - p)))
                .left(px(-24.0 * (1.0 - p)))
                .child(child)
        })
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Working indicator
// ---------------------------------------------------------------------------

/// "正在干活 · · ·" with three dots hopping in turn and a soft shimmer on the label.
pub fn working_indicator(id: impl Into<ElementId>, label: impl Into<SharedString>) -> AnyElement {
    let id: ElementId = id.into();
    let mut dots = div().flex().items_end().gap(px(3.0)).h(px(12.0));
    for i in 0..3 {
        let phase = i as f32 / 3.0;
        dots = dots.child(
            div()
                .size(px(5.0))
                .rounded(layout::radius_pill())
                .bg(colors::gold())
                .with_animation(
                    (id.clone(), SharedString::from(format!("dot-{i}"))),
                    Animation::new(Duration::from_millis(900)).repeat_synced(),
                    move |el, t| {
                        let local = (t - phase).rem_euclid(1.0);
                        let hop = if local < 0.5 {
                            (local * 2.0 * PI).sin().max(0.0)
                        } else {
                            0.0
                        };
                        el.mb(px(5.0 * hop)).opacity(0.45 + 0.55 * hop)
                    },
                ),
        );
    }
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .child(label.into())
                .with_animation(
                    (id.clone(), "shimmer"),
                    Animation::new(Duration::from_millis(1800)).repeat_synced(),
                    |el, t| {
                        let wave = 0.5 - 0.5 * (t * 2.0 * PI).cos();
                        el.text_color(crate::motion::mix_hsla(
                            colors::ink(),
                            colors::gold(),
                            wave * 0.7,
                        ))
                    },
                ),
        )
        .child(dots)
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Focus on one thread
// ---------------------------------------------------------------------------

/// How a turn shows while one thread is in focus: the focused thread gets a soft ring, the rest
/// fade back. GPUI has no blur filter for arbitrary elements, so "blurred" is approximated by
/// lowering opacity; the change is animated so focusing feels like a camera pull.
pub fn focus_frame(
    id: impl Into<ElementId>,
    focused: bool,
    dimmed: bool,
    child: AnyElement,
) -> AnyElement {
    let target = if dimmed { 0.0_f32 } else { 1.0 };
    let spring = SpringAnimation::new(FuliSpring::surface_enter()).to(target);
    let frame = div()
        .rounded(layout::radius_card())
        .p(px(8.0))
        .border_1()
        .border_color(if focused {
            colors::gold().opacity(0.55)
        } else {
            colors::border().opacity(0.0)
        })
        .when_focused_bg(focused);
    frame
        .with_spring(id.into(), spring, |el, p| {
            el.opacity(0.32 + 0.68 * p.clamp(0.0, 1.0))
        })
        .child(child)
        .into_any_element()
}

trait FocusBg: Sized {
    fn when_focused_bg(self, on: bool) -> Self;
}
impl FocusBg for gpui_kit::Div {
    fn when_focused_bg(self, on: bool) -> Self {
        if on {
            self.bg(colors::gold_soft().opacity(0.35))
        } else {
            self
        }
    }
}

// ---------------------------------------------------------------------------
// Attachments
// ---------------------------------------------------------------------------

/// True for files shown as a thumbnail.
pub fn is_image_path(path: &str) -> bool {
    let l = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|e| l.ends_with(e))
}

/// A composer chip for one attached file: thumbnail for images, file icon otherwise.
pub fn attachment_chip(
    id: impl Into<ElementId>,
    path: &str,
    on_remove: Option<DismissHandler>,
) -> AnyElement {
    let id: ElementId = id.into();
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .to_string();
    let thumb = if is_image_path(path) {
        img(PathBuf::from(path))
            .size(px(28.0))
            .rounded(px(5.0))
            .flex_shrink_0()
            .into_any_element()
    } else {
        div()
            .size(px(28.0))
            .rounded(px(5.0))
            .bg(colors::subtle())
            .flex()
            .items_center()
            .justify_center()
            .child(fuli_icon("file", 14.0, colors::muted()))
            .into_any_element()
    };
    let mut chip = div()
        .id(id.clone())
        .flex_shrink_0()
        .h(px(36.0))
        .pl(px(4.0))
        .pr(px(6.0))
        .rounded(layout::radius_control())
        .border_1()
        .border_color(colors::border())
        .bg(colors::surface())
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(thumb)
        .child(
            div()
                .max_w(px(160.0))
                .truncate()
                .text_size(typography::meta_size())
                .text_color(colors::ink())
                .child(name),
        );
    if let Some(remove) = on_remove {
        chip = chip.child(
            div()
                .id((id, "remove"))
                .cursor_pointer()
                .child(fuli_icon("x", 12.0, colors::muted()))
                .on_click(move |_, window, cx| remove(window, cx)),
        );
    }
    chip.into_any_element()
}

// ---------------------------------------------------------------------------
// Quote selected text
// ---------------------------------------------------------------------------

/// The small floating "引用" action shown just above where a text selection ended
/// (window coordinates). Painted in the deferred layer, so nothing moves under it.
pub fn selection_quote_action(
    id: impl Into<ElementId>,
    at: Point<Pixels>,
    label: impl Into<SharedString>,
    on_click: DismissHandler,
) -> AnyElement {
    let id: ElementId = id.into();
    let button = div()
        .id(id.clone())
        .relative()
        .h(px(28.0))
        .px(px(10.0))
        .rounded(layout::radius_pill())
        .bg(colors::ink())
        .text_color(colors::surface())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(6.0))
        .shadow(vec![gpui_kit::BoxShadow {
            inset: false,
            color: colors::ink().opacity(0.22).into(),
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
        }])
        .child(fuli_icon("quote", 12.0, colors::surface()))
        .child(
            div()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .child(label.into()),
        )
        // Keep the press from reaching the page (which would clear the selection first).
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_click(move |_, window, cx| on_click(window, cx));
    let spring = SpringAnimation::new(playful_spring())
        .to(1.0_f32)
        .from(0.0_f32);
    deferred(
        anchored()
            .position(point(at.x - px(30.0), at.y - px(40.0)))
            .snap_to_window()
            .child(
                div()
                    .occlude()
                    .with_spring((id, "pop"), spring, move |el, p| {
                        el.opacity(p.clamp(0.0, 1.0))
                            .relative()
                            .top(px(6.0 * (1.0 - p)))
                            .child(button)
                    }),
            ),
    )
    .with_priority(2)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_filter_matches_every_word_and_keeps_recent_first_order() {
        let items = vec![
            PickerItem::new("b", "shop-web").detail("最近 · Codex"),
            PickerItem::new("a", "复利 (Fuli)").detail("Rust 桌面"),
            PickerItem::new("c", "fuli-site"),
        ];
        assert_eq!(filter_picker_items(&items, "", 10), vec![0, 1, 2]);
        assert_eq!(filter_picker_items(&items, "FULI", 10), vec![1, 2]);
        assert_eq!(filter_picker_items(&items, "fuli rust", 10), vec![1]);
        assert_eq!(
            filter_picker_items(&items, "codex", 10),
            vec![0],
            "detail counts"
        );
        assert!(filter_picker_items(&items, "nothing", 10).is_empty());
        assert_eq!(filter_picker_items(&items, "", 2).len(), 2);
    }
}

// ---------------------------------------------------------------------------
// Clients: badge, chip, the "换到另一个客户端接着做" marker
// ---------------------------------------------------------------------------

/// Two-letter mark for a client ("CC", "CX", …); the same everywhere a client is named.
pub fn client_monogram(client: &str) -> &'static str {
    match client {
        "claude-code" | "claude" => "CC",
        "codex" => "CX",
        "opencode" => "OC",
        "cursor" | "cursor-agent" => "CU",
        "kiro" | "kiro-cli" => "KI",
        "pi" => "PI",
        _ => "AI",
    }
}

/// A small rounded mark for a client. `dim` greys it out (not installed).
pub fn client_badge(client: &str, size_px: f32, dim: bool) -> AnyElement {
    // "自动" isn't a client: it shows the concierge's sparkle instead of a monogram.
    if client == "auto" {
        return div()
            .flex_shrink_0()
            .size(px(size_px))
            .rounded(px((size_px * 0.28).round()))
            .bg(colors::gold().opacity(0.16))
            .flex()
            .items_center()
            .justify_center()
            .child(fuli_icon(
                "sparkles",
                (size_px * 0.62).round(),
                colors::gold(),
            ))
            .into_any_element();
    }
    div()
        .flex_shrink_0()
        .size(px(size_px))
        .rounded(px((size_px * 0.28).round()))
        .bg(if dim { colors::subtle() } else { colors::ink() })
        .text_color(if dim {
            colors::muted()
        } else {
            colors::surface()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size_px * 0.42).round()))
        .font_weight(typography::WEIGHT_STRONG)
        .child(client_monogram(client))
        .into_any_element()
}

/// "[CC] Claude Code ▾": the client the next message goes to; click to switch.
pub fn client_chip(
    id: impl Into<ElementId>,
    client: &str,
    label: impl Into<SharedString>,
    height_px: f32,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id.into())
        .relative()
        .flex_shrink_0()
        .h(px(height_px))
        .pl(px(4.0))
        .pr(px(8.0))
        .rounded(layout::radius_pill())
        .border_1()
        .border_color(colors::border())
        .bg(colors::surface())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(hover_fill("hover", layout::radius_pill(), colors::hover()))
        .child(client_badge(client, (height_px - 8.0).max(14.0), false))
        .child(
            div()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink())
                .whitespace_nowrap()
                .child(label.into()),
        )
        .child(fuli_icon("chevrons-up-down", 11.0, colors::muted()))
}

/// The line between two turns of one thread when it moves to another client:
/// `[CC] ──▶ [CX]  从 Claude Code 换到 Codex 接着做`. The new badge pops in and the beam
/// sweeps across when `animate` (the switch just happened).
pub fn client_switch_marker(
    id: impl Into<ElementId>,
    from: &str,
    to: &str,
    label: impl Into<SharedString>,
    animate: bool,
) -> AnyElement {
    let id: ElementId = id.into();
    let beam = div()
        .relative()
        .w(px(36.0))
        .h(px(2.0))
        .rounded(layout::radius_pill())
        .bg(colors::border())
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h(px(2.0))
                .rounded(layout::radius_pill())
                .bg(colors::gold())
                .with_animation(
                    (id.clone(), "beam"),
                    Animation::new(Duration::from_millis(if animate { 700 } else { 1 })),
                    |el, t| el.w(px(36.0 * crate::motion::apple_ease_out(t))),
                ),
        );
    let to_badge = if animate {
        let pop = SpringAnimation::new(playful_spring())
            .to(1.0_f32)
            .from(0.0_f32);
        let badge = client_badge(to, 18.0, false);
        div()
            .with_spring((id.clone(), "to"), pop, move |el, p| {
                el.opacity(p.clamp(0.0, 1.0))
                    .relative()
                    .top(px(6.0 * (1.0 - p)))
                    .child(badge)
            })
            .into_any_element()
    } else {
        client_badge(to, 18.0, false)
    };
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .py(px(2.0))
        .child(div().flex_1().h(px(1.0)).bg(colors::border()))
        .child(client_badge(from, 18.0, true))
        .child(beam)
        .child(to_badge)
        .child(
            div()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink())
                .child(label.into()),
        )
        .child(div().flex_1().h(px(1.0)).bg(colors::border()))
        .into_any_element()
}

/// A bell with a soft ring that breathes: the run is waiting for the person.
pub fn attention_cue(id: impl Into<ElementId>) -> AnyElement {
    let id: ElementId = id.into();
    div()
        .relative()
        .size(px(22.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size(px(22.0))
                .rounded(layout::radius_pill())
                .bg(colors::warning())
                .with_animation(
                    (id.clone(), "ring"),
                    Animation::new(Duration::from_millis(1600)).repeat_synced(),
                    |el, t| {
                        let wave = 0.5 - 0.5 * (t * 2.0 * PI).cos();
                        el.opacity(0.12 + 0.22 * wave)
                    },
                ),
        )
        .child(fuli_icon("bell-ring", 13.0, colors::warning()))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Composer (T3 Code's composer: one card, the text on top, controls in its footer)
// ---------------------------------------------------------------------------

/// Readable width of the conversation column and the composer under it (T3 Code: 46rem).
pub const CHAT_COLUMN_MAX_W: f32 = 736.0;

/// The composer card. Rows above the text (quote, attachments), the text, then the footer:
/// attach on the left, the other controls right-aligned against the send disc.
pub fn composer_frame(
    focused: bool,
    top: Vec<AnyElement>,
    input: AnyElement,
    attach: AnyElement,
    controls: Vec<AnyElement>,
    send: AnyElement,
) -> gpui_kit::Div {
    let mut right = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(2.0));
    for c in controls {
        right = right.child(c);
    }
    let mut text = div()
        .px(px(14.0))
        .pt(px(12.0))
        .pb(px(6.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    for t in top {
        text = text.child(t);
    }
    div()
        .w_full()
        .min_w(px(0.0))
        .rounded(px(16.0))
        .border_1()
        .border_color(if focused {
            colors::ink().opacity(0.18)
        } else {
            colors::ink().opacity(0.08)
        })
        .bg(colors::surface())
        .shadow(vec![gpui_kit::BoxShadow {
            inset: false,
            color: colors::ink().opacity(0.05).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
        }])
        .flex()
        .flex_col()
        .child(text.child(div().min_h(px(40.0)).child(input)))
        .child(
            div()
                .flex()
                .items_center()
                .px(px(8.0))
                .pb(px(8.0))
                .child(div().mr(px(8.0)).child(attach))
                .child(right)
                .child(div().ml(px(6.0)).child(send)),
        )
}

/// The quiet row under the composer card (T3's context strip): where the message goes.
pub fn composer_context_strip(children: Vec<AnyElement>) -> gpui_kit::Div {
    let mut row = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .px(px(8.0))
        .pt(px(6.0));
    for c in children {
        row = row.child(c);
    }
    row
}

/// A composer control: optional glyph, label, optional caret; borderless, filled on hover.
pub fn toolbar_pill(
    id: impl Into<ElementId>,
    leading: Option<AnyElement>,
    label: impl Into<SharedString>,
    caret: bool,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id.into())
        .relative()
        .flex_shrink_0()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(layout::radius_control())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(hover_fill(
            "hover",
            layout::radius_control(),
            colors::hover(),
        ))
        .children(leading)
        .child(
            div()
                .max_w(px(220.0))
                .truncate()
                .text_size(typography::control_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::ink().opacity(0.8))
                .child(label.into()),
        )
        .children(caret.then(|| fuli_icon("chevron-down", 12.0, colors::muted())))
}

/// An icon-only composer control (attach), the same 28px as [`toolbar_pill`].
pub fn toolbar_icon(id: impl Into<ElementId>, icon: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id.into())
        .relative()
        .flex_shrink_0()
        .size(px(28.0))
        .rounded(layout::radius_control())
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .child(hover_fill(
            "hover",
            layout::radius_control(),
            colors::hover(),
        ))
        .child(fuli_icon(icon, 16.0, colors::muted()))
}

/// The round send button in the footer's corner; dim until there is something to send.
pub fn send_disc(id: impl Into<ElementId>, enabled: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let disc = div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(32.0))
        .rounded(layout::radius_pill())
        .flex()
        .items_center()
        .justify_center();
    if enabled {
        disc.bg(colors::ink())
            .cursor_pointer()
            .shadow(vec![gpui_kit::BoxShadow {
                inset: false,
                color: colors::ink().opacity(0.24).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
            }])
            .hover(|s| s.opacity(0.88))
            .child(fuli_icon("arrow-up", 16.0, colors::surface()))
    } else {
        disc.bg(colors::ink().opacity(0.12))
            .child(fuli_icon("arrow-up", 16.0, colors::muted()))
    }
}
// ---------------------------------------------------------------------------
// Client + model picker (Paseo's two-pane model browser, with clients as the rail)
// ---------------------------------------------------------------------------

/// One model a client can run. An empty `id` means "whatever the client is set to".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeModel {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
}

/// A rail row: a client (or "自动"), whether it can run here, and its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeClient {
    pub id: String,
    pub label: String,
    /// Shown under the name and greyed out when the client can't run (not installed).
    pub unavailable: Option<String>,
    pub models: Vec<RuntimeModel>,
}

pub type RuntimePickHandler = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;
pub type RuntimeRailHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Matches of `query` across every client's models, as (client index, model index), in order.
pub fn filter_runtime(clients: &[RuntimeClient], query: &str) -> Vec<(usize, usize)> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    let mut out = Vec::new();
    for (ci, c) in clients.iter().enumerate() {
        if c.unavailable.is_some() {
            continue;
        }
        for (mi, m) in c.models.iter().enumerate() {
            let hay = format!(
                "{} {} {}",
                c.label.to_lowercase(),
                m.label.to_lowercase(),
                m.detail.as_deref().unwrap_or("").to_lowercase()
            );
            if words.iter().all(|w| hay.contains(w.as_str())) {
                out.push((ci, mi));
            }
        }
    }
    out
}

/// The client + model picker. Empty search: clients on the left, the highlighted client's
/// models on the right (hovering a client shows its models). Typing searches every model of
/// every client at once, grouped by client. Picking a model picks its client too.
#[allow(clippy::too_many_arguments)]
pub fn runtime_picker(
    id: impl Into<ElementId>,
    trigger: AnyElement,
    anchor: Anchor,
    open: bool,
    query: &Entity<InputState>,
    clients: &[RuntimeClient],
    rail: &str,
    selected: (&str, &str),
    labels: (SharedString, SharedString),
    on_rail: RuntimeRailHandler,
    on_pick: RuntimePickHandler,
    on_dismiss: DismissHandler,
    cx: &App,
) -> AnyElement {
    let id: ElementId = id.into();
    let popup = Popup::new((id.clone(), "popup"), trigger)
        .anchor(anchor)
        .offset(px(8.0));
    if !open {
        return popup.into_any_element();
    }
    let (empty_text, unavailable_hint) = labels;
    let q = query.read(cx).value().to_string();

    let model_row = |key: String, client: &RuntimeClient, m: &RuntimeModel, show_client: bool| {
        let is_sel = selected.0 == client.id && selected.1 == m.id;
        let pick = on_pick.clone();
        let (cid, mid) = (client.id.clone(), m.id.clone());
        let label = if show_client {
            format!("{} · {}", client.label, m.label)
        } else {
            m.label.clone()
        };
        let mut row = div()
            .id((id.clone(), SharedString::from(key)))
            .relative()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(layout::radius_control())
            .flex()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .child(hover_fill(
                "hover",
                layout::radius_control(),
                colors::hover(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(typography::control_size())
                            .font_weight(if is_sel {
                                typography::WEIGHT_STRONG
                            } else {
                                typography::WEIGHT_MEDIUM
                            })
                            .text_color(colors::ink())
                            .truncate()
                            .child(label),
                    )
                    .children(m.detail.clone().map(|d| {
                        div()
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .truncate()
                            .child(d)
                    })),
            )
            .on_click(move |_, window, cx| pick(&cid, &mid, window, cx));
        if is_sel {
            row = row.child(fuli_icon("check", 14.0, colors::gold()));
        }
        row
    };

    let searching = !q.trim().is_empty();
    let active = clients.iter().position(|c| c.id == rail).unwrap_or(0);

    // Left: a 44px rail of client badges; a gold bar marks the one shown on the right.
    let mut rail_col = div().relative().flex().flex_col().gap(px(4.0)).p(px(4.0));
    for (ci, c) in clients.iter().enumerate() {
        let is_active = ci == active && !searching;
        let hover_rail = on_rail.clone();
        let click_rail = on_rail.clone();
        let (hid, cid) = (c.id.clone(), c.id.clone());
        let mut btn = div()
            .id((id.clone(), SharedString::from(format!("rail-{}", c.id))))
            .relative()
            .size(px(36.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .when(is_active, |el| el.bg(colors::ink().opacity(0.08)))
            .child(client_badge(&c.id, 22.0, c.unavailable.is_some()))
            .when(is_active, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(-4.0))
                        .top(px(8.0))
                        .w(px(3.0))
                        .h(px(20.0))
                        .rounded(layout::radius_pill())
                        .bg(colors::gold()),
                )
            });
        if c.unavailable.is_none() {
            btn = btn
                .cursor_pointer()
                .hover(|s| s.bg(colors::ink().opacity(0.06)))
                .on_hover(move |h, window, cx| {
                    if *h {
                        hover_rail(&hid, window, cx);
                    }
                })
                .on_click(move |_, window, cx| click_rail(&cid, window, cx));
        } else {
            btn = btn.opacity(0.5);
        }
        rail_col = rail_col.child(btn);
    }

    let mut list = div().flex().flex_col().gap(px(2.0));
    if searching {
        let hits = filter_runtime(clients, &q);
        if hits.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(empty_text),
            );
        }
        for (ci, mi) in hits {
            let c = &clients[ci];
            list = list.child(model_row(
                format!("s-{}-{mi}", c.id),
                c,
                &c.models[mi],
                true,
            ));
        }
    } else if let Some(c) = clients.get(active) {
        list = list.child(
            div()
                .px(px(10.0))
                .pt(px(4.0))
                .pb(px(2.0))
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_MEDIUM)
                .text_color(colors::muted())
                .child(c.label.clone()),
        );
        if let Some(u) = &c.unavailable {
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .text_size(typography::meta_size())
                    .text_color(colors::muted())
                    .child(format!("{u} · {unavailable_hint}")),
            );
        } else {
            for (mi, m) in c.models.iter().enumerate() {
                list = list.child(model_row(format!("m-{}-{mi}", c.id), c, m, false));
            }
        }
    }

    let panel = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .bg(colors::subtle().opacity(0.6))
        .border_l_1()
        .border_color(colors::border())
        .child(
            div()
                .h(px(40.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .border_b_1()
                .border_color(colors::border())
                .child(fuli_icon("search", 14.0, colors::muted()))
                .child(div().flex_1().child(Input::new(query).appearance(false))),
        )
        .child(
            div()
                .id((id.clone(), "model-scroll"))
                .flex_1()
                .min_h(px(0.0))
                .p(px(6.0))
                .overflow_y_scroll()
                .child(list),
        );

    let dismiss = on_dismiss.clone();
    let card = div()
        .id((id.clone(), "card"))
        .w(px(360.0))
        .h(px(320.0))
        .rounded(px(12.0))
        .overflow_hidden()
        .bg(colors::surface())
        .border_1()
        .border_color(colors::border())
        .shadow(vec![gpui_kit::BoxShadow {
            inset: false,
            color: colors::ink().opacity(0.14).into(),
            offset: point(px(0.0), px(10.0)),
            blur_radius: px(28.0),
            spread_radius: px(0.0),
        }])
        .flex()
        .on_mouse_down_out(move |_, window, cx| dismiss(window, cx))
        .child(
            div()
                .id((id.clone(), "rail-scroll"))
                .w(px(44.0))
                .flex_shrink_0()
                .bg(colors::subtle().opacity(0.3))
                .overflow_y_scroll()
                .child(rail_col),
        )
        .child(panel);
    let spring = SpringAnimation::new(FuliSpring::snappy())
        .to(1.0_f32)
        .from(0.0_f32);
    // A popup hung by its bottom corner opens upward.
    let up = matches!(
        anchor,
        Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight
    );
    let body = div().with_spring((id.clone(), "pop"), spring, move |el, p| {
        let dy = 6.0 * (1.0 - p);
        el.opacity(p.clamp(0.0, 1.0))
            .relative()
            .top(px(if up { dy } else { -dy }))
            .child(card)
    });
    popup.content(body).into_any_element()
}

#[cfg(test)]
mod runtime_picker_tests {
    use super::*;

    fn c(id: &str, models: &[&str], unavailable: bool) -> RuntimeClient {
        RuntimeClient {
            id: id.into(),
            label: id.into(),
            unavailable: unavailable.then(|| "未装".into()),
            models: models
                .iter()
                .map(|m| RuntimeModel {
                    id: m.to_string(),
                    label: m.to_string(),
                    detail: None,
                })
                .collect(),
        }
    }

    #[test]
    fn search_finds_models_across_clients_and_skips_unavailable_ones() {
        let clients = [
            c("claude", &["opus", "sonnet"], false),
            c("codex", &["auto"], false),
            c("cursor", &["sonnet"], true),
        ];
        assert_eq!(filter_runtime(&clients, "sonnet"), vec![(0, 1)]);
        // The client's own name matches all of its models.
        assert_eq!(filter_runtime(&clients, "codex"), vec![(1, 0)]);
        assert!(filter_runtime(&clients, "gemini").is_empty());
    }
}
