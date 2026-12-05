//! Motion: restrained but present. Entrances for pages, cards, drawers and toasts, and
//! hover fades on controls. Built on GPUI's springs and timed animations, which only
//! change opacity, offset and colour (cheap to paint) and honour the system's
//! reduce-motion setting. Nothing here blocks input.

use std::time::Duration;

use gpui_kit::base::motion::Easing;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, Entity, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, SpringAnimation, SpringConfig, Stateful,
    StatefulInteractiveElement as _, Styled, Window, div, px, relative,
};

use crate::tokens::{colors, layout};

/// Spring presets.
pub struct FuliSpring;

impl FuliSpring {
    /// Toggles, buttons and hover fades (~210 ms to settle).
    pub fn snappy() -> SpringConfig {
        SpringConfig::new(430.0, 32.0, 1.0)
    }

    /// Pages, dialogs and drawers coming in.
    pub fn surface_enter() -> SpringConfig {
        SpringConfig::new(280.0, 29.0, 1.0)
    }

    /// Toasts: a little livelier.
    pub fn sheet_float() -> SpringConfig {
        SpringConfig::new(330.0, 27.0, 1.0)
    }
}

/// Fast-out, long-tail ease (`cubic-bezier(0.22, 1, 0.36, 1)`).
pub fn ease_out(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    Easing::cubic_bezier(0.22, 1.0, 0.36, 1.0)
        .map(|e| e.sample(clamped))
        .unwrap_or_else(|_| 1.0 - (1.0 - clamped).powi(4))
}

fn entrance(
    id: ElementId,
    config: SpringConfig,
    from_x: f32,
    from_y: f32,
    fill_height: bool,
    child: AnyElement,
) -> AnyElement {
    let spring = SpringAnimation::new(config).to(1.0_f32).from(0.0_f32);
    let base = match fill_height {
        true => div().h_full().flex().flex_col(),
        false => div(),
    };
    base.with_spring(id, spring, move |el, p| {
        el.opacity(p.clamp(0.0, 1.0))
            .ml(px(from_x * (1.0 - p)))
            .mt(px(from_y * (1.0 - p)))
            .child(child)
    })
    .into_any_element()
}

/// Slides and fades `child` in from an offset.
pub fn spring_entrance(
    id: impl Into<ElementId>,
    from_x: f32,
    from_y: f32,
    child: AnyElement,
) -> AnyElement {
    entrance(
        id.into(),
        FuliSpring::surface_enter(),
        from_x,
        from_y,
        false,
        child,
    )
}

/// [`spring_entrance`] for a panel that fills its parent's height (so a scroll area
/// inside keeps a bounded height).
pub fn spring_entrance_fill(
    id: impl Into<ElementId>,
    from_x: f32,
    from_y: f32,
    child: AnyElement,
) -> AnyElement {
    entrance(
        id.into(),
        FuliSpring::surface_enter(),
        from_x,
        from_y,
        true,
        child,
    )
}

/// The livelier entrance for toasts.
pub fn sheet_entrance(id: impl Into<ElementId>, from_y: f32, child: AnyElement) -> AnyElement {
    entrance(
        id.into(),
        FuliSpring::sheet_float(),
        0.0,
        from_y,
        false,
        child,
    )
}

/// A page coming in. Key `id` by the page so switching pages plays it again.
pub fn view_transition(id: impl Into<ElementId>, child: AnyElement) -> AnyElement {
    let spring = SpringAnimation::new(FuliSpring::surface_enter())
        .to(1.0_f32)
        .from(0.0_f32);
    div()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .with_spring(id.into(), spring, move |el, p| {
            el.opacity((p * 1.15).clamp(0.0, 1.0))
                .mt(px(6.0 * (1.0 - p).max(-0.2)))
                .child(child)
        })
        .into_any_element()
}

/// Rows of a list coming in one after another. Capped at five steps so long lists are
/// as quick as short ones.
pub fn stagger(id: impl Into<ElementId>, index: usize, child: AnyElement) -> AnyElement {
    let step = index.min(5) as f32;
    let total_ms = 220 + (step as u64) * 36;
    let delay_ratio = (step * 0.11).min(0.45);
    div()
        .w_full()
        .min_w(px(0.0))
        .child(child)
        .with_animation(
            id.into(),
            Animation::new(Duration::from_millis(total_ms)),
            move |el, raw_t| {
                let local = match raw_t <= delay_ratio {
                    true => 0.0,
                    false => ((raw_t - delay_ratio) / (1.0 - delay_ratio)).clamp(0.0, 1.0),
                };
                let eased = ease_out(local);
                el.opacity(eased).mt(px(6.0 * (1.0 - eased)))
            },
        )
        .into_any_element()
}

/// The dim layer behind a dialog or drawer fading in (180 ms).
pub fn backdrop_fade<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    target_bg: impl Into<Hsla>,
    child: E,
) -> AnyElement {
    let base: Hsla = target_bg.into();
    child
        .with_animation(
            id.into(),
            Animation::new(Duration::from_millis(180)),
            move |el, t| el.bg(faded(base, ease_out(t))),
        )
        .into_any_element()
}

/// A thin bar along the bottom of a toast that runs out while it is shown.
pub fn countdown_bar(
    id: impl Into<ElementId>,
    duration: Duration,
    color: impl Into<Hsla>,
) -> AnyElement {
    let fill: Hsla = color.into();
    div()
        .w_full()
        .h(px(2.0))
        .rounded(layout::radius_pill())
        .bg(colors::border())
        .overflow_hidden()
        .child(div().h_full().bg(fill).with_animation(
            id.into(),
            Animation::new(duration),
            |el, t| el.w(relative((1.0 - t).clamp(0.0, 1.0))),
        ))
        .into_any_element()
}

/// Hover with a transition instead of an instant colour swap. `build` receives the
/// element and the hover progress `0.0..=1.0`.
fn hover_transition(
    id: impl Into<ElementId>,
    build: impl Fn(Stateful<gpui_kit::Div>, f32) -> Stateful<gpui_kit::Div> + 'static,
) -> HoverTransition {
    HoverTransition {
        id: id.into(),
        build: Box::new(build),
    }
}

type HoverBuild = Box<dyn Fn(Stateful<gpui_kit::Div>, f32) -> Stateful<gpui_kit::Div>>;

#[derive(IntoElement)]
struct HoverTransition {
    id: ElementId,
    build: HoverBuild,
}

/// Hover flag shared by every hover helper rendered with the same `key` under the same
/// parent, so a [`hover_fill`] and a [`hover_text`] move together.
fn hover_flag(key: &ElementId, window: &mut Window, cx: &mut App) -> Entity<bool> {
    window.use_keyed_state((key.clone(), "hover-t"), cx, |_, _| false)
}

fn hover_spring(hovered: bool) -> SpringAnimation<f32> {
    SpringAnimation::new(FuliSpring::snappy()).to(if hovered { 1.0_f32 } else { 0.0 })
}

impl RenderOnce for HoverTransition {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = hover_flag(&self.id, window, cx);
        let hovered = *state.read(cx);
        let build = self.build;
        div()
            .id(self.id.clone())
            .on_hover(move |h, _, cx| {
                state.update(cx, |s, cx| {
                    if *s != *h {
                        *s = *h;
                        cx.notify();
                    }
                })
            })
            .with_spring((self.id, "hover-s"), hover_spring(hovered), move |el, p| {
                build(el, p.clamp(0.0, 1.0))
            })
    }
}

/// Hover fill for a control. Make the control `.relative()` and add this as its first
/// child: it fades `bg` in on hover and the children added after it paint on top.
/// `.border(c)` also fades a 1px border; `.pressed(c)` is the fill while pressed.
pub fn hover_fill(key: impl Into<ElementId>, radius: Pixels, bg: impl Into<Hsla>) -> HoverFill {
    HoverFill {
        key: key.into(),
        radius,
        bg: bg.into(),
        border: None,
        pressed: None,
    }
}

#[derive(IntoElement)]
pub struct HoverFill {
    key: ElementId,
    radius: Pixels,
    bg: Hsla,
    border: Option<Hsla>,
    pressed: Option<Hsla>,
}

impl HoverFill {
    pub fn border(mut self, color: impl Into<Hsla>) -> Self {
        self.border = Some(color.into());
        self
    }

    pub fn pressed(mut self, color: impl Into<Hsla>) -> Self {
        self.pressed = Some(color.into());
        self
    }
}

impl RenderOnce for HoverFill {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let HoverFill {
            key,
            radius,
            bg,
            border,
            pressed,
        } = self;
        hover_transition(key, move |el, h| {
            let el = el.absolute().rounded(radius).bg(faded(bg, h));
            // Absolute children sit inside the border, so a bordered layer reaches 1px
            // out to recolour the control's own border.
            let el = match border {
                Some(b) => el
                    .top(px(-1.0))
                    .left(px(-1.0))
                    .right(px(-1.0))
                    .bottom(px(-1.0))
                    .border_1()
                    .border_color(faded(b, h)),
                None => el.inset_0(),
            };
            match pressed {
                Some(p) => el.active(move |s| s.bg(p)),
                None => el,
            }
        })
    }
}

/// Text colour that follows a sibling [`hover_fill`] with the same `key`.
pub fn hover_text(
    key: impl Into<ElementId>,
    from: impl Into<Hsla>,
    to: impl Into<Hsla>,
    child: impl IntoElement,
) -> HoverText {
    HoverText {
        key: key.into(),
        from: from.into(),
        to: to.into(),
        child: child.into_any_element(),
    }
}

#[derive(IntoElement)]
pub struct HoverText {
    key: ElementId,
    from: Hsla,
    to: Hsla,
    child: AnyElement,
}

impl RenderOnce for HoverText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered = *hover_flag(&self.key, window, cx).read(cx);
        let (from, to, child) = (self.from, self.to, self.child);
        div().with_spring(
            (self.key, "hover-text"),
            hover_spring(hovered),
            move |el, p| {
                el.text_color(mix_hsla(from, to, p.clamp(0.0, 1.0)))
                    .child(child)
            },
        )
    }
}

/// `color` on its way in: clear at `t = 0`, exactly itself at `t = 1`. A see-through
/// colour arrives at its own alpha, so a wash fades in as a wash.
pub fn faded(color: Hsla, t: f32) -> Hsla {
    color.opacity(t)
}

/// Linear blend of two colours in RGB space, alpha included (`t = 0` gives `a`).
pub fn mix_hsla(a: impl Into<Hsla>, b: impl Into<Hsla>, t: f32) -> Hsla {
    let (a, b) = (a.into().to_rgb(), b.into().to_rgb());
    let t = t.clamp(0.0, 1.0);
    let l = |x: f32, y: f32| x + (y - x) * t;
    gpui_kit::Rgba {
        r: l(a.r, b.r),
        g: l(a.g, b.g),
        b: l(a.b, b.b),
        a: l(a.a, b.a),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::rgb;

    #[test]
    fn springs_settle_and_the_ease_runs_from_zero_to_one() {
        for cfg in [
            FuliSpring::snappy(),
            FuliSpring::surface_enter(),
            FuliSpring::sheet_float(),
        ] {
            assert!(cfg.stiffness > 100.0);
            assert!(cfg.damping > 10.0);
            assert!(cfg.mass > 0.0);
        }
        assert!(ease_out(0.0) <= 0.01);
        assert!(ease_out(0.5) > 0.75);
        assert!((ease_out(1.0) - 1.0).abs() < 0.01);
        assert!((ease_out(7.0) - 1.0).abs() < 0.01, "clamped past the end");
    }

    #[test]
    fn colours_mix_from_one_end_to_the_other() {
        let a: Hsla = rgb(0x000000).into();
        let b: Hsla = rgb(0xffffff).into();
        assert_eq!(mix_hsla(a, b, 0.0).to_rgb().r, 0.0);
        assert!((mix_hsla(a, b, 1.0).to_rgb().r - 1.0).abs() < 1e-4);
        assert!((mix_hsla(a, b, 0.5).to_rgb().g - 0.5).abs() < 1e-3);
        let clear = Hsla::from(rgb(0x000000)).opacity(0.0);
        assert!((mix_hsla(clear, b, 0.5).a - 0.5).abs() < 1e-3);
    }

    #[test]
    fn a_see_through_colour_fades_in_to_its_own_alpha() {
        let wash = Hsla::from(rgb(0x17171a)).opacity(0.08);
        assert_eq!(faded(wash, 0.0).a, 0.0);
        assert!((faded(wash, 0.5).a - 0.04).abs() < 1e-6);
        assert!((faded(wash, 1.0).a - 0.08).abs() < 1e-6, "not its square");
        let solid: Hsla = rgb(0xffffff).into();
        assert_eq!(faded(solid, 1.0).a, 1.0);
    }

    #[test]
    fn hover_border_and_pressed_are_opt_in() {
        let plain = hover_fill("hover", px(8.0), rgb(0xededec));
        assert!(plain.border.is_none() && plain.pressed.is_none());
        let full = hover_fill("hover", px(8.0), rgb(0xededec))
            .border(rgb(0x17171a))
            .pressed(rgb(0xe4e1d8));
        assert_eq!(full.border, Some(Hsla::from(rgb(0x17171a))));
        assert_eq!(full.pressed, Some(Hsla::from(rgb(0xe4e1d8))));
    }
}
