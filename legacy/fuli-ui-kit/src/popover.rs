//! Anchored hover popover: tooltips and hover cards that grow out of their trigger.
//!
//! GPUI's built-in `.tooltip()` places the bubble at the mouse position and drops it
//! the instant the pointer leaves, so an arrow can't point at anything and nothing
//! can animate out. This popover instead:
//! - anchors to the trigger's measured bounds (`base::Popup`), below or above it;
//! - keeps the arrow on the trigger's center, even when the window edge pushes the
//!   bubble sideways or flips it to the other side;
//! - springs out from the trigger (offset + opacity + arrow growth) and springs back
//!   in when it closes, unmounting only after the exit settles (reduce-motion: instant).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popup;
use gpui_kit::{
    Anchor, AnimationExt as _, AnyElement, App, Context, ElementId, Hsla, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, RenderOnce, SpringAnimation,
    StatefulInteractiveElement as _, Styled, Task, Window, canvas, div, point, px,
};

use crate::motion::FuliSpring;

/// Which side of the trigger the popover prefers (it flips if there is no room).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopSide {
    Below,
    Above,
}

/// Arrow look: fill plus an optional 1px border colour drawn behind it.
#[derive(Debug, Clone, Copy)]
pub struct ArrowStyle {
    pub fill: Hsla,
    pub border: Option<Hsla>,
}

const ARROW_W: f32 = 12.0;
const ARROW_H: f32 = 6.0;
const GAP: f32 = 4.0;

#[derive(Default)]
struct Placed {
    /// Trigger center minus popover center, in px (non-zero when clamped by the window).
    dx: Cell<f32>,
    /// The popover ended up above the trigger.
    above: Cell<bool>,
}

struct HoverState {
    open: bool,
    ever_opened: bool,
    over_trigger: bool,
    over_content: bool,
    epoch: u64,
    task: Option<Task<()>>,
    placed: Rc<Placed>,
}

impl HoverState {
    fn new() -> Self {
        Self {
            open: false,
            ever_opened: false,
            over_trigger: false,
            over_content: false,
            epoch: 0,
            task: None,
            placed: Rc::new(Placed::default()),
        }
    }

    fn schedule(&mut self, open_delay: Duration, close_delay: Duration, cx: &mut Context<Self>) {
        self.epoch += 1;
        let epoch = self.epoch;
        let want = self.over_trigger || self.over_content;
        if want == self.open {
            self.task = None;
            return;
        }
        let delay = if want { open_delay } else { close_delay };
        self.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |s, cx| {
                if s.epoch == epoch {
                    s.open = s.over_trigger || s.over_content;
                    s.ever_opened |= s.open;
                    cx.notify();
                }
            });
        }));
    }
}

type ContentFn = Rc<dyn Fn() -> AnyElement>;

/// A trigger plus the popover it reveals on hover.
#[derive(IntoElement)]
pub struct AnchoredHover {
    id: ElementId,
    trigger: AnyElement,
    content: ContentFn,
    side: PopSide,
    open_delay: Duration,
    close_delay: Duration,
    hoverable: bool,
    arrow: Option<ArrowStyle>,
}

impl AnchoredHover {
    pub fn new(
        id: impl Into<ElementId>,
        trigger: impl IntoElement,
        content: impl Fn() -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            trigger: trigger.into_any_element(),
            content: Rc::new(content),
            side: PopSide::Below,
            open_delay: Duration::from_millis(280),
            close_delay: Duration::from_millis(80),
            hoverable: false,
            arrow: None,
        }
    }

    pub fn side(mut self, side: PopSide) -> Self {
        self.side = side;
        self
    }

    pub fn delays(mut self, open: Duration, close: Duration) -> Self {
        self.open_delay = open;
        self.close_delay = close;
        self
    }

    /// Keep it open while the pointer is inside it (cards with buttons).
    pub fn hoverable(mut self, on: bool) -> Self {
        self.hoverable = on;
        self
    }

    pub fn arrow(mut self, style: ArrowStyle) -> Self {
        self.arrow = Some(style);
        self
    }
}

fn arrow_shape(style: ArrowStyle, pointing_up: bool) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let tri = |inset: f32, color: Hsla, window: &mut Window| {
                let mut b = PathBuilder::fill();
                if pointing_up {
                    b.move_to(point(px(ox + inset), px(oy + h)));
                    b.line_to(point(px(ox + w / 2.0), px(oy + inset * 0.9)));
                    b.line_to(point(px(ox + w - inset), px(oy + h)));
                } else {
                    b.move_to(point(px(ox + inset), px(oy)));
                    b.line_to(point(px(ox + w / 2.0), px(oy + h - inset * 0.9)));
                    b.line_to(point(px(ox + w - inset), px(oy)));
                }
                b.close();
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
            };
            if let Some(border) = style.border {
                tri(0.0, border, window);
                tri(1.2, style.fill, window);
            } else {
                tri(0.0, style.fill, window);
            }
        },
    )
    .w(px(ARROW_W))
    .h(px(ARROW_H))
    .into_any_element()
}

impl RenderOnce for AnchoredHover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state =
            window.use_keyed_state((self.id.clone(), "hover"), cx, |_, _| HoverState::new());
        let (open, ever_opened, placed) = {
            let s = state.read(cx);
            (s.open, s.ever_opened, s.placed.clone())
        };
        let (open_delay, close_delay) = (self.open_delay, self.close_delay);

        let st = state.clone();
        let trigger = div()
            .id((self.id.clone(), "trigger"))
            .flex_none()
            .on_hover(move |hovered, _, cx| {
                st.update(cx, |s, cx| {
                    s.over_trigger = *hovered;
                    s.schedule(open_delay, close_delay, cx);
                });
            })
            .child(self.trigger);

        let anchor = match self.side {
            PopSide::Below => Anchor::TopCenter,
            PopSide::Above => Anchor::BottomCenter,
        };
        let placed_cb = placed.clone();
        let mut popup = Popup::new((self.id.clone(), "pop"), trigger)
            .anchor(anchor)
            .offset(px(GAP))
            .on_position(move |pos, trigger_bounds| {
                let pop_cx =
                    f32::from(pos.bounds.origin.x) + f32::from(pos.bounds.size.width) / 2.0;
                let trig_cx =
                    f32::from(trigger_bounds.origin.x) + f32::from(trigger_bounds.size.width) / 2.0;
                placed_cb.dx.set(trig_cx - pop_cx);
                placed_cb
                    .above
                    .set(f32::from(pos.bounds.origin.y) < f32::from(trigger_bounds.origin.y));
            });

        if ever_opened {
            let content = self.content.clone();
            let arrow = self.arrow;
            let hoverable = self.hoverable;
            let st = state.clone();
            let spring =
                SpringAnimation::new(FuliSpring::snappy()).to(if open { 1.0_f32 } else { 0.0 });
            let body = div()
                .id((self.id.clone(), "body"))
                .when_hoverable(hoverable, move |el| {
                    el.on_hover(move |hovered, _, cx| {
                        st.update(cx, |s, cx| {
                            s.over_content = *hovered;
                            s.schedule(open_delay, close_delay, cx);
                        });
                    })
                })
                .with_spring((self.id.clone(), "anim"), spring, move |el, p| {
                    let p = p.clamp(0.0, 1.0);
                    if !open && p < 0.02 {
                        return el;
                    }
                    let above = placed.above.get();
                    let dx = placed.dx.get();
                    // Grows out of the trigger: starts tucked toward it, slides away.
                    let travel = 6.0 * (1.0 - p);
                    let arrow_el = arrow.map(|a| {
                        div()
                            .flex()
                            .justify_center()
                            .ml(px(dx.max(0.0) * 2.0))
                            .mr(px((-dx).max(0.0) * 2.0))
                            .h(px(ARROW_H * p))
                            .overflow_hidden()
                            .child(arrow_shape(a, !above))
                    });
                    let col = div().flex().flex_col().opacity(p);
                    let col = if above {
                        col.mb(px(-travel))
                            .mt(px(travel))
                            .child(content())
                            .children(arrow_el)
                    } else {
                        col.mt(px(-travel))
                            .mb(px(travel))
                            .children(arrow_el)
                            .child(content())
                    };
                    el.child(col)
                });
            popup = popup.content(body);
        }
        popup
    }
}

/// Small helpers so the render closure stays readable.
trait WhenHoverable: Sized {
    fn when_hoverable(self, on: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if on { f(self) } else { self }
    }
}
impl<T> WhenHoverable for T {}
