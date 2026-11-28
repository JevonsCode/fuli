//! Cyberpunk easter-egg components: the everyday FULI components pushed into a surreal
//! neon world. They are meant for hidden moments (an easter egg, a celebration), never
//! for ordinary pages, which stay on the calm ink-and-gold system.
//!
//! - [`cyber_glitch_text`]: a heading whose colour channels split and jitter in short bursts.
//! - [`cyber_neon_button`]: a hairline neon button that flickers like a failing tube.
//! - [`cyber_holo_card`]: a dark panel with corner brackets and a sweeping scanline.
//! - [`cyber_orb`]: the Living Orb as a melting neon wireframe, the surreal twin of
//!   [`crate::fuli_concierge_orb`].
//!
//! All motion is drawn with `canvas` + `Animation::repeat_synced`, like the orb.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, ClickEvent, ElementId, Hsla,
    InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled, Window, canvas, div, point, px,
};

use crate::tokens::{layout, typography};

/// Neon palette. Gold is FULI's own accent, so the egg still reads as FULI.
pub mod palette {
    use gpui_kit::{Hsla, rgb};
    pub fn void() -> Hsla {
        rgb(0x07060b).into()
    }
    pub fn panel() -> Hsla {
        rgb(0x100e1a).into()
    }
    pub fn cyan() -> Hsla {
        rgb(0x00f0ff).into()
    }
    pub fn magenta() -> Hsla {
        rgb(0xff2bd6).into()
    }
    pub fn acid() -> Hsla {
        rgb(0xc6ff00).into()
    }
    pub fn gold() -> Hsla {
        rgb(0xe5a93c).into()
    }
}

fn glow(color: Hsla, alpha: f32, blur: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        inset: false,
        color: color.opacity(alpha),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
    }]
}

/// Deterministic hash noise in `0..1`, so a glitch frame looks the same on every repaint.
fn noise(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9e37_79b9) ^ 0x85eb_ca6b;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2c1b_3c6d);
    x ^= x >> 12;
    (x & 0xffff) as f32 / 65535.0
}

/// Glitch strength for phase `t` of one cycle: quiet most of the time, two short bursts.
pub fn glitch_strength(t: f32) -> f32 {
    let burst = |c: f32, w: f32| (1.0 - ((t - c).abs() / w)).max(0.0);
    burst(0.12, 0.03).max(burst(0.71, 0.05))
}

/// A heading whose cyan and magenta channels split away from the white text in bursts.
pub fn cyber_glitch_text(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    size: f32,
) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .relative()
        .with_animation(
            id.into(),
            Animation::new(Duration::from_millis(2600)).repeat_synced(),
            move |el, t| {
                let g = glitch_strength(t);
                let frame = (t * 60.0) as u32;
                let jx = (noise(frame) - 0.5) * 6.0 * g;
                let jy = (noise(frame + 7) - 0.5) * 2.0 * g;
                let layer = |color: Hsla, dx: f32, dy: f32| {
                    div()
                        .absolute()
                        .top(px(dy))
                        .left(px(dx))
                        .text_size(px(size))
                        .font_weight(typography::WEIGHT_STRONG)
                        .text_color(color.opacity(0.85))
                        .child(text.clone())
                };
                el.child(layer(palette::cyan(), -1.5 - 3.0 * g + jx, jy))
                    .child(layer(palette::magenta(), 1.5 + 3.0 * g - jx, -jy))
                    .child(
                        div()
                            .relative()
                            .text_size(px(size))
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(gpui_kit::white())
                            .opacity(1.0 - 0.35 * g)
                            .child(text.clone()),
                    )
            },
        )
        .into_any_element()
}

/// Tube flicker for phase `t`: mostly steady, with a stutter near the end of the cycle.
pub fn flicker(t: f32) -> f32 {
    if (0.86..0.88).contains(&t) || (0.905..0.915).contains(&t) {
        0.25
    } else {
        0.9 + 0.1 * (t * TAU * 3.0).sin()
    }
}

/// Hairline neon button. Same height as `ControlSize::Md` so it can sit in a `control_group`.
pub fn cyber_neon_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let label: SharedString = label.into();
    div()
        .id(id.clone())
        .h(crate::tokens::ControlSize::Md.height())
        .px(px(16.0))
        .flex()
        .items_center()
        .rounded(px(2.0))
        .border_1()
        .border_color(color)
        .bg(palette::void())
        .text_size(typography::control_size())
        .font_weight(typography::WEIGHT_MEDIUM)
        .text_color(color)
        .cursor_pointer()
        .hover(move |s| s.bg(color.opacity(0.14)))
        .on_click(on_click)
        .child(label)
        .with_animation(
            ElementId::from((id, "flicker")),
            Animation::new(Duration::from_millis(3400)).repeat_synced(),
            move |el, t| {
                let f = flicker(t);
                el.opacity(0.55 + 0.45 * f)
                    .shadow(glow(color, 0.55 * f, 14.0))
            },
        )
        .into_any_element()
}

/// Dark panel with neon corner brackets and a scanline sweeping top to bottom.
pub fn cyber_holo_card(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    body: AnyElement,
) -> AnyElement {
    let title: SharedString = title.into();
    let content = div()
        .relative()
        .p(px(18.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_size(typography::meta_size())
                .font_weight(typography::WEIGHT_STRONG)
                .text_color(palette::cyan())
                .child(format!("// {title}")),
        )
        .child(body);
    div()
        .relative()
        .rounded(layout::radius_control())
        .bg(palette::panel())
        .border_1()
        .border_color(palette::magenta().opacity(0.35))
        .shadow(glow(palette::magenta(), 0.25, 24.0))
        .overflow_hidden()
        .child(content)
        .child(div().absolute().inset_0().with_animation(
            id.into(),
            Animation::new(Duration::from_millis(3200)).repeat_synced(),
            |el, t| {
                el.child(
                    canvas(move |_, _, _| t, paint_holo_overlay)
                        .absolute()
                        .size_full(),
                )
            },
        ))
        .into_any_element()
}

fn stroke(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    if points.len() < 2 || color.a <= 0.005 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    b.move_to(points[0]);
    for p in &points[1..] {
        b.line_to(*p);
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn paint_holo_overlay(
    bounds: gpui_kit::Bounds<Pixels>,
    t: f32,
    window: &mut Window,
    _cx: &mut App,
) {
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    // Corner brackets.
    let arm = 12.0_f32.min(w / 4.0).min(h / 4.0);
    let c = palette::cyan();
    for (cx, cy, sx, sy) in [
        (x0 + 1.0, y0 + 1.0, 1.0, 1.0),
        (x0 + w - 1.0, y0 + 1.0, -1.0, 1.0),
        (x0 + 1.0, y0 + h - 1.0, 1.0, -1.0),
        (x0 + w - 1.0, y0 + h - 1.0, -1.0, -1.0),
    ] {
        stroke(
            &[
                point(px(cx), px(cy + sy * arm)),
                point(px(cx), px(cy)),
                point(px(cx + sx * arm), px(cy)),
            ],
            1.5,
            c,
            window,
        );
    }
    // Sweeping scanline with a fading tail.
    let y = y0 + h * t;
    for i in 0..6 {
        let yy = y - i as f32 * 2.0;
        if yy < y0 {
            break;
        }
        let a = 0.45 * (1.0 - i as f32 / 6.0);
        stroke(
            &[point(px(x0), px(yy)), point(px(x0 + w), px(yy))],
            1.0,
            c.opacity(a),
            window,
        );
    }
}

/// The Living Orb as a melting neon wireframe sphere with chromatic halos.
pub fn cyber_orb(id: impl Into<ElementId>, size_px: f32) -> AnyElement {
    let dim = size_px.max(32.0);
    div()
        .size(px(dim))
        .flex_shrink_0()
        .with_animation(
            id.into(),
            Animation::new(Duration::from_millis(6000)).repeat_synced(),
            move |el, t| {
                el.child(
                    canvas(
                        move |_, _, _| t,
                        move |b, t, window, _| paint_cyber_orb(b, t, window),
                    )
                    .size(px(dim)),
                )
            },
        )
        .into_any_element()
}

/// Project a point on the unit sphere (rotated by `yaw`, tilted by `tilt`) to the canvas.
/// Points below the equator droop downward ("melt") by `melt`.
pub fn project(lat: f32, lon: f32, yaw: f32, tilt: f32, melt: f32) -> (f32, f32, f32) {
    let (x, y, z) = (
        lat.cos() * (lon + yaw).cos(),
        lat.sin(),
        lat.cos() * (lon + yaw).sin(),
    );
    let (y2, z2) = (
        y * tilt.cos() - z * tilt.sin(),
        y * tilt.sin() + z * tilt.cos(),
    );
    let droop = if y2 < 0.0 {
        -y2 * melt * (1.0 + 0.4 * (lon * 3.0).sin())
    } else {
        0.0
    };
    (x, -y2 + droop, z2)
}

fn paint_cyber_orb(bounds: gpui_kit::Bounds<Pixels>, t: f32, window: &mut Window) {
    let w = f32::from(bounds.size.width);
    let cx = f32::from(bounds.origin.x) + w * 0.5;
    let cy = f32::from(bounds.origin.y) + w * 0.44;
    let r = w * 0.34;
    let yaw = t * TAU;
    let tilt = 0.42 + 0.08 * (t * TAU * 2.0).sin();
    let melt = 0.22 + 0.12 * (t * TAU).sin().abs();
    let g = glitch_strength(t);
    let frame = (t * 60.0) as u32;

    // Chromatic passes: magenta and cyan offset, then the main gold-tinted pass.
    let passes = [
        (palette::magenta(), 1.6 + 4.0 * g, 0.45),
        (palette::cyan(), -1.6 - 4.0 * g, 0.55),
    ];
    for (color, dx, alpha) in passes {
        draw_wire(
            cx + dx,
            cy,
            r,
            yaw,
            tilt,
            melt,
            color.opacity(alpha),
            1.0,
            window,
            g,
            frame,
        );
    }
    draw_wire(
        cx,
        cy,
        r,
        yaw,
        tilt,
        melt,
        palette::gold().opacity(0.9),
        1.2,
        window,
        g,
        frame,
    );

    // Halo rings pulsing outward.
    for k in 0..2 {
        let p = (t * 2.0 + k as f32 * 0.5).fract();
        let rr = r * (1.05 + 0.35 * p);
        let ring: Vec<_> = (0..=48)
            .map(|i| {
                let a = i as f32 / 48.0 * TAU;
                point(
                    px(cx + rr * a.cos()),
                    px(cy + rr * 0.32 * a.sin() + r * 0.15),
                )
            })
            .collect();
        stroke(&ring, 1.0, palette::cyan().opacity(0.5 * (1.0 - p)), window);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wire(
    cx: f32,
    cy: f32,
    r: f32,
    yaw: f32,
    tilt: f32,
    melt: f32,
    color: Hsla,
    width: f32,
    window: &mut Window,
    glitch: f32,
    frame: u32,
) {
    // During a glitch burst one horizontal band of the sphere slides sideways.
    let band = noise(frame) * 2.0 - 1.0;
    let shift = (noise(frame + 3) - 0.5) * r * 0.5 * glitch;
    let to_screen = |(x, y, z): (f32, f32, f32)| -> (Point<Pixels>, f32) {
        let dx = if (y - band).abs() < 0.12 { shift } else { 0.0 };
        (point(px(cx + x * r + dx), px(cy + y * r)), z)
    };
    // Back-facing segments are dimmer, which gives the wireframe depth.
    let mut run = |pts: Vec<(Point<Pixels>, f32)>| {
        for seg in pts.windows(2) {
            let depth = (seg[0].1 + seg[1].1) * 0.5;
            let a = if depth < 0.0 { 0.28 } else { 1.0 };
            stroke(
                &[seg[0].0, seg[1].0],
                width,
                color.opacity(color.a * a),
                window,
            );
        }
    };
    for i in 1..6 {
        let lat = -PI / 2.0 + i as f32 * PI / 6.0;
        run((0..=40)
            .map(|j| to_screen(project(lat, j as f32 / 40.0 * TAU, yaw, tilt, melt)))
            .collect());
    }
    for i in 0..8 {
        let lon = i as f32 / 8.0 * TAU;
        run((0..=24)
            .map(|j| {
                let lat = -PI / 2.0 + j as f32 / 24.0 * PI;
                to_screen(project(lat, lon, yaw, tilt, melt))
            })
            .collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glitch_is_quiet_most_of_the_cycle() {
        let quiet = (0..1000)
            .filter(|i| glitch_strength(*i as f32 / 1000.0) == 0.0)
            .count();
        assert!(
            quiet > 800,
            "glitch should be calm >80% of the time, got {quiet}"
        );
        assert!(glitch_strength(0.12) > 0.99);
        assert!(glitch_strength(0.71) > 0.99);
    }

    #[test]
    fn flicker_stays_in_range() {
        for i in 0..1000 {
            let f = flicker(i as f32 / 1000.0);
            assert!((0.0..=1.0).contains(&f));
        }
    }

    #[test]
    fn noise_is_deterministic_and_bounded() {
        for s in 0..500 {
            let n = noise(s);
            assert_eq!(n, noise(s));
            assert!((0.0..=1.0).contains(&n));
        }
    }

    #[test]
    fn only_lower_hemisphere_melts() {
        let top = project(PI / 3.0, 0.0, 0.0, 0.0, 0.5);
        let top_dry = project(PI / 3.0, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(top, top_dry);
        let bottom = project(-PI / 3.0, 0.0, 0.0, 0.0, 0.5);
        let bottom_dry = project(-PI / 3.0, 0.0, 0.0, 0.0, 0.0);
        assert!(
            bottom.1 > bottom_dry.1,
            "lower half should droop down the screen"
        );
    }
}
