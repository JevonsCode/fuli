//! Mermaid diagrams in chat replies, drawn natively (no WebView, no JS).
//!
//! [`render_markdown_with_diagrams`] splits a reply into Markdown text (rendered with the
//! usual `TextView`) and ```` ```mermaid ```` blocks, which become [`MermaidBlock`]s:
//! a picture with a "查看源码" toggle and a copy button. A block this module cannot draw
//! falls back to the plain code block with a small "暂不支持这种图" note.
//!
//! - [`parse`]: Mermaid text → model (flowchart, sequence, state, pie).
//! - [`layout`]: model → boxes and curves in pixels.
//! - this file: painting with GPUI paths + label divs, in FULI tokens.

pub mod layout;
pub mod parse;

use std::f32::consts::{FRAC_PI_2, TAU};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui_kit::base::text::TextView;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, Pixels, Point, RenderOnce, Rgba, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt, Window, canvas, div, point, px, rgb, rgba,
};

use crate::primitives::{copy_icon_button, ghost_button};
use crate::tokens::{ControlSize, colors, layout as radius, typography};
use layout::{
    FONT, FlowLayout, LINE_H, PieLayout, Pt, Rect, SeqLayout, layout_flow, layout_pie,
    layout_sequence,
};
use parse::{Diagram, Head, LineStyle, SeqHead, Shape, Unsupported};

// ---------------------------------------------------------------- markdown split

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Markdown(String),
    /// Text inside a closed ```` ```mermaid ```` fence.
    Mermaid(String),
}

/// Split Markdown into text and mermaid blocks. Only top-level, closed fences count:
/// a mermaid fence inside another fence, or one still streaming in, stays text.
pub fn split_markdown(md: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut text = String::new();
    let lines: Vec<&str> = md.split_inclusive('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some((ch, len, info)) = fence_open(line) {
            let close = (i + 1..lines.len()).find(|&k| fence_close(lines[k], ch, len));
            let is_mermaid = info.split_whitespace().next() == Some("mermaid");
            match close {
                Some(end) if is_mermaid => {
                    if !text.trim().is_empty() {
                        out.push(Segment::Markdown(std::mem::take(&mut text)));
                    }
                    text.clear();
                    out.push(Segment::Mermaid(
                        lines[i + 1..end].concat().trim_end().to_string(),
                    ));
                    i = end + 1;
                    continue;
                }
                Some(end) => {
                    for l in &lines[i..=end] {
                        text.push_str(l);
                    }
                    i = end + 1;
                    continue;
                }
                None => {
                    for l in &lines[i..] {
                        text.push_str(l);
                    }
                    break;
                }
            }
        }
        text.push_str(line);
        i += 1;
    }
    if !text.trim().is_empty() {
        out.push(Segment::Markdown(text));
    }
    out
}

/// (fence char, run length, info string) for an opening fence (≤ 3 spaces indent).
fn fence_open(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let t = &line[indent..];
    let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = t.chars().take_while(|c| *c == ch).count();
    if len < 3 {
        return None;
    }
    let info = t[len..].trim();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, len, info))
}

fn fence_close(line: &str, ch: char, len: usize) -> bool {
    let t = line.trim();
    let run = t.chars().take_while(|c| *c == ch).count();
    run >= len && run == t.chars().count()
}

/// A reply as Markdown text plus native diagrams. `configure` is applied to every
/// `TextView` (selection, code-block copy, link clicks), exactly as for a plain reply.
/// Without mermaid blocks this is the same single `TextView` as before.
pub fn render_markdown_with_diagrams(
    id: impl Into<SharedString>,
    markdown: &str,
    configure: impl Fn(TextView) -> TextView + 'static,
) -> AnyElement {
    let id: SharedString = id.into();
    let segments = split_markdown(markdown);
    if !segments.iter().any(|s| matches!(s, Segment::Mermaid(_))) {
        return configure(TextView::markdown(id, markdown.to_string())).into_any_element();
    }
    let configure: Rc<dyn Fn(TextView) -> TextView> = Rc::new(configure);
    let mut col = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(10.0));
    for (i, seg) in segments.into_iter().enumerate() {
        col = match seg {
            Segment::Markdown(t) => col.child(configure(TextView::markdown(
                SharedString::from(format!("{id}-t{i}")),
                t,
            ))),
            Segment::Mermaid(src) => col.child(MermaidBlock {
                id: SharedString::from(format!("{id}-d{i}")),
                source: src.into(),
                configure: Some(configure.clone()),
            }),
        };
    }
    col.into_any_element()
}

// ---------------------------------------------------------------- block

enum Built {
    Flow(FlowLayout),
    Sequence(SeqLayout),
    Pie(PieLayout),
}

struct Prepared {
    kind: &'static str,
    title: Option<String>,
    built: Built,
}

/// Parse + lay out; never panics (a layout bug becomes "unsupported").
pub fn prepare(source: &str) -> Result<(&'static str, f32, f32), Unsupported> {
    prepare_inner(source).map(|p| {
        let (w, h) = match &p.built {
            Built::Flow(l) => (l.width, l.height),
            Built::Sequence(l) => (l.width, l.height),
            Built::Pie(l) => (l.width, l.height),
        };
        (p.kind, w, h)
    })
}

fn prepare_inner(source: &str) -> Result<Prepared, Unsupported> {
    let diagram = parse::parse(source)?;
    let kind = diagram.kind_label();
    let run = std::panic::catch_unwind(|| match diagram {
        Diagram::Flow(f) => (None, Built::Flow(layout_flow(&f))),
        Diagram::Sequence(s) => (s.title.clone(), Built::Sequence(layout_sequence(&s))),
        Diagram::Pie(p) => (p.title.clone(), Built::Pie(layout_pie(&p))),
    });
    let (title, built) = run.map_err(|_| Unsupported("排版出错".into()))?;
    let ok = match &built {
        Built::Flow(l) => l.width.is_finite() && l.height.is_finite(),
        Built::Sequence(l) => l.width.is_finite() && l.height.is_finite(),
        Built::Pie(l) => l.width.is_finite() && l.height.is_finite(),
    };
    if !ok {
        return Err(Unsupported("排版出错".into()));
    }
    Ok(Prepared { kind, title, built })
}

#[derive(Default)]
struct BlockState {
    show_source: bool,
    copied: bool,
    cache: Option<(u64, Rc<Result<Prepared, Unsupported>>)>,
}

type Configure = Rc<dyn Fn(TextView) -> TextView>;

/// One mermaid block: the drawn diagram with "查看源码" and copy, or the code + a note.
#[derive(IntoElement)]
pub struct MermaidBlock {
    id: SharedString,
    source: SharedString,
    configure: Option<Configure>,
}

impl MermaidBlock {
    pub fn new(id: impl Into<SharedString>, source: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            configure: None,
        }
    }
}

fn source_hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn fenced(source: &str) -> String {
    format!("```mermaid\n{source}\n```")
}

impl RenderOnce for MermaidBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let state =
            window.use_keyed_state(ElementId::Name(format!("{id}-state").into()), cx, |_, _| {
                BlockState::default()
            });
        let hash = source_hash(&self.source);
        let prepared = {
            let cached = state
                .read(cx)
                .cache
                .as_ref()
                .filter(|(h, _)| *h == hash)
                .map(|(_, p)| p.clone());
            match cached {
                Some(p) => p,
                None => {
                    let p = Rc::new(prepare_inner(&self.source));
                    state.update(cx, |s, _| s.cache = Some((hash, p.clone())));
                    p
                }
            }
        };
        let (show_source, copied) = {
            let s = state.read(cx);
            (s.show_source, s.copied)
        };
        let configure = self.configure.clone();
        let code_view = |suffix: &str| {
            let tv = TextView::markdown(
                SharedString::from(format!("{id}-{suffix}")),
                fenced(&self.source),
            );
            match &configure {
                Some(f) => f(tv),
                None => tv,
            }
        };

        let prepared = match prepared.as_ref() {
            Ok(p) => p,
            Err(_) => {
                return div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-unsupported")))
                            .text_size(typography::meta_size())
                            .text_color(colors::muted())
                            .child("暂不支持这种图，下面是原文")
                            .test_support(),
                    )
                    .child(code_view("fallback"))
                    .into_any_element();
            }
        };

        let source = self.source.clone();
        let toggle_state = state.clone();
        let copy_state = state.clone();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(typography::meta_size())
                            .font_weight(typography::WEIGHT_MEDIUM)
                            .text_color(colors::muted())
                            .child(prepared.kind),
                    )
                    .children(prepared.title.clone().map(|t| {
                        div()
                            .text_size(typography::control_size())
                            .font_weight(typography::WEIGHT_STRONG)
                            .text_color(colors::ink())
                            .truncate()
                            .child(t)
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        ghost_button(
                            SharedString::from(format!("{id}-toggle")),
                            if show_source {
                                "看图"
                            } else {
                                "查看源码"
                            },
                            ControlSize::Sm,
                        )
                        .on_click(move |_, _, cx| {
                            toggle_state.update(cx, |s, cx| {
                                s.show_source = !s.show_source;
                                cx.notify();
                            })
                        })
                        .test_support(),
                    )
                    .child(
                        copy_icon_button(
                            SharedString::from(format!("{id}-copy")),
                            copied,
                            ControlSize::Sm,
                        )
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(source.to_string()));
                            copy_state.update(cx, |s, cx| {
                                s.copied = true;
                                cx.notify();
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(1500))
                                        .await;
                                    let _ = this.update(cx, |s: &mut BlockState, cx| {
                                        s.copied = false;
                                        cx.notify();
                                    });
                                })
                                .detach();
                            })
                        }),
                    ),
            );

        let body: AnyElement = if show_source {
            div()
                .id(SharedString::from(format!("{id}-source")))
                .w_full()
                .child(TextView::markdown(
                    SharedString::from(format!("{id}-src")),
                    fenced(&self.source),
                ))
                .test_support()
                .into_any_element()
        } else {
            let picture = match &prepared.built {
                Built::Flow(l) => flow_picture(&id, l),
                Built::Sequence(l) => sequence_picture(&id, l),
                Built::Pie(l) => pie_picture(&id, l),
            };
            div()
                .id(SharedString::from(format!("{id}-scroll")))
                .w_full()
                .overflow_x_scroll()
                .child(picture)
                .into_any_element()
        };

        div()
            .id(SharedString::from(format!("{id}-block")))
            .w_full()
            .min_w(px(0.0))
            .p(px(12.0))
            .rounded(radius::radius_control())
            .border_1()
            .border_color(colors::border())
            .bg(colors::surface())
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(header)
            .child(body)
            .test_support()
            .into_any_element()
    }
}

// ---------------------------------------------------------------- painting helpers

fn rgba_hex(hex: u32) -> Rgba {
    rgba(hex)
}

fn edge_color() -> Rgba {
    rgb(0x8a8a90)
}

fn p(o: Point<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    point(o.x + px(x), o.y + px(y))
}

fn rounded_rect(pb: &mut PathBuilder, o: Point<Pixels>, r: Rect, rad: f32) {
    let rad = rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let arc = |pb: &mut PathBuilder, x: f32, y: f32| {
        pb.arc_to(point(px(rad), px(rad)), px(0.0), false, true, p(o, x, y));
    };
    pb.move_to(p(o, r.x + rad, r.y));
    pb.line_to(p(o, r.right() - rad, r.y));
    arc(pb, r.right(), r.y + rad);
    pb.line_to(p(o, r.right(), r.bottom() - rad));
    arc(pb, r.right() - rad, r.bottom());
    pb.line_to(p(o, r.x + rad, r.bottom()));
    arc(pb, r.x, r.bottom() - rad);
    pb.line_to(p(o, r.x, r.y + rad));
    arc(pb, r.x + rad, r.y);
    pb.close();
}

fn polygon(pb: &mut PathBuilder, o: Point<Pixels>, pts: &[Pt]) {
    let Some((first, rest)) = pts.split_first() else {
        return;
    };
    pb.move_to(p(o, first.0, first.1));
    for q in rest {
        pb.line_to(p(o, q.0, q.1));
    }
    pb.close();
}

fn ellipse(pb: &mut PathBuilder, o: Point<Pixels>, cx: f32, cy: f32, rx: f32, ry: f32) {
    let r = point(px(rx), px(ry));
    pb.move_to(p(o, cx + rx, cy));
    pb.arc_to(r, px(0.0), false, true, p(o, cx - rx, cy));
    pb.arc_to(r, px(0.0), false, true, p(o, cx + rx, cy));
    pb.close();
}

/// Fill then outline the same outline.
fn paint_shape(
    window: &mut Window,
    fill: Option<Rgba>,
    stroke: Option<(Rgba, f32)>,
    build: impl Fn(&mut PathBuilder),
) {
    if let Some(color) = fill {
        let mut pb = PathBuilder::fill();
        build(&mut pb);
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }
    if let Some((color, w)) = stroke {
        let mut pb = PathBuilder::stroke(px(w));
        build(&mut pb);
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }
}

fn norm(dx: f32, dy: f32) -> Pt {
    let l = (dx * dx + dy * dy).sqrt();
    if l < 0.001 {
        (0.0, 1.0)
    } else {
        (dx / l, dy / l)
    }
}

/// Arrow/cross/circle marker with its tip at `tip`, pointing along `d`.
fn paint_marker(
    window: &mut Window,
    o: Point<Pixels>,
    tip: Pt,
    d: Pt,
    head: Head,
    color: Rgba,
    scale: f32,
) {
    let (len, half) = (8.0 * scale, 4.5 * scale);
    let nrm = (-d.1, d.0);
    match head {
        Head::None => {}
        Head::Arrow => {
            let base = (tip.0 - d.0 * len, tip.1 - d.1 * len);
            let pts = [
                tip,
                (base.0 + nrm.0 * half, base.1 + nrm.1 * half),
                (base.0 - nrm.0 * half, base.1 - nrm.1 * half),
            ];
            paint_shape(window, Some(color), None, |pb| polygon(pb, o, &pts));
        }
        Head::Circle => {
            let c = (tip.0 - d.0 * 4.0, tip.1 - d.1 * 4.0);
            paint_shape(window, Some(colors::surface()), Some((color, 1.3)), |pb| {
                ellipse(pb, o, c.0, c.1, 4.0, 4.0)
            });
        }
        Head::Cross => {
            let c = (tip.0 - d.0 * 5.0, tip.1 - d.1 * 5.0);
            let s = 4.0;
            for (a, b) in [((1.0, 1.0), (-1.0, -1.0)), ((1.0, -1.0), (-1.0, 1.0))] {
                let mut pb = PathBuilder::stroke(px(1.6));
                pb.move_to(p(
                    o,
                    c.0 + (d.0 * a.0 + nrm.0 * a.1) * s,
                    c.1 + (d.1 * a.0 + nrm.1 * a.1) * s,
                ));
                pb.line_to(p(
                    o,
                    c.0 + (d.0 * b.0 + nrm.0 * b.1) * s,
                    c.1 + (d.1 * b.0 + nrm.1 * b.1) * s,
                ));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
    }
}

fn label_lines(text: &str) -> Div {
    div().flex().flex_col().items_center().children(
        text.split('\n')
            .map(|l| div().text_center().child(l.to_string())),
    )
}

/// Text placed over the canvas at `r`.
fn label_at(
    id: Option<SharedString>,
    r: Rect,
    text: &str,
    color: Rgba,
    size: Pixels,
) -> AnyElement {
    let el = div()
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
        .flex()
        .items_center()
        .justify_center()
        .text_size(size)
        .line_height(px(LINE_H))
        .text_color(color)
        .child(label_lines(text));
    match id {
        Some(id) => el.id(id).test_support().into_any_element(),
        None => el.into_any_element(),
    }
}

fn picture_frame(w: f32, h: f32) -> Div {
    div().relative().flex_shrink_0().w(px(w)).h(px(h))
}

// ---------------------------------------------------------------- flowchart

fn node_fill(shape: Shape) -> Rgba {
    match shape {
        Shape::Diamond => colors::subtle(),
        Shape::StartDot | Shape::EndDot | Shape::Bar => colors::ink(),
        _ => colors::surface(),
    }
}

const CLUSTER_FILLS: [u32; 2] = [0xf7f7f4ff, 0xefefeaff];

fn paint_node(window: &mut Window, o: Point<Pixels>, shape: Shape, r: Rect) {
    let stroke = Some((colors::control_border(), 1.2));
    let fill = Some(node_fill(shape));
    match shape {
        Shape::Rect | Shape::Subroutine => {
            paint_shape(window, fill, stroke, |pb| rounded_rect(pb, o, r, 4.0));
            if shape == Shape::Subroutine {
                for x in [r.x + 7.0, r.right() - 7.0] {
                    let mut pb = PathBuilder::stroke(px(1.0));
                    pb.move_to(p(o, x, r.y));
                    pb.line_to(p(o, x, r.bottom()));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, colors::control_border());
                    }
                }
            }
        }
        Shape::Round => paint_shape(window, fill, stroke, |pb| rounded_rect(pb, o, r, 10.0)),
        Shape::Stadium => paint_shape(window, fill, stroke, |pb| rounded_rect(pb, o, r, r.h / 2.0)),
        Shape::Circle => paint_shape(window, fill, stroke, |pb| {
            ellipse(pb, o, r.cx(), r.cy(), r.w / 2.0, r.h / 2.0)
        }),
        Shape::Diamond => {
            let pts = [
                (r.cx(), r.y),
                (r.right(), r.cy()),
                (r.cx(), r.bottom()),
                (r.x, r.cy()),
            ];
            paint_shape(window, fill, stroke, |pb| polygon(pb, o, &pts));
        }
        Shape::Hexagon => {
            let k = (r.h / 2.0).min(r.w / 4.0);
            let pts = [
                (r.x + k, r.y),
                (r.right() - k, r.y),
                (r.right(), r.cy()),
                (r.right() - k, r.bottom()),
                (r.x + k, r.bottom()),
                (r.x, r.cy()),
            ];
            paint_shape(window, fill, stroke, |pb| polygon(pb, o, &pts));
        }
        Shape::Asym => {
            let k = 12.0;
            let pts = [
                (r.x, r.y),
                (r.right(), r.y),
                (r.right(), r.bottom()),
                (r.x, r.bottom()),
                (r.x + k, r.cy()),
            ];
            paint_shape(window, fill, stroke, |pb| polygon(pb, o, &pts));
        }
        Shape::Cylinder => {
            let ry = 6.0;
            let body = Rect::new(r.x, r.y + ry, r.w, r.h - ry * 2.0);
            paint_shape(window, fill, stroke, |pb| {
                ellipse(pb, o, r.cx(), r.bottom() - ry, r.w / 2.0, ry)
            });
            paint_shape(window, fill, None, |pb| rounded_rect(pb, o, body, 0.0));
            for x in [r.x, r.right()] {
                let mut pb = PathBuilder::stroke(px(1.2));
                pb.move_to(p(o, x, r.y + ry));
                pb.line_to(p(o, x, r.bottom() - ry));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, colors::control_border());
                }
            }
            paint_shape(window, fill, stroke, |pb| {
                ellipse(pb, o, r.cx(), r.y + ry, r.w / 2.0, ry)
            });
        }
        Shape::StartDot => paint_shape(window, fill, None, |pb| {
            ellipse(pb, o, r.cx(), r.cy(), r.w / 2.0, r.h / 2.0)
        }),
        Shape::EndDot => {
            paint_shape(
                window,
                Some(colors::surface()),
                Some((colors::ink(), 1.4)),
                |pb| ellipse(pb, o, r.cx(), r.cy(), r.w / 2.0, r.h / 2.0),
            );
            paint_shape(window, fill, None, |pb| {
                ellipse(pb, o, r.cx(), r.cy(), r.w / 2.0 - 4.0, r.h / 2.0 - 4.0)
            });
        }
        Shape::Bar => paint_shape(window, fill, None, |pb| rounded_rect(pb, o, r, 2.0)),
    }
}

fn paint_flow(window: &mut Window, o: Point<Pixels>, l: &FlowLayout) {
    for c in &l.clusters {
        let fill = rgba_hex(CLUSTER_FILLS[c.depth % 2]);
        paint_shape(window, Some(fill), Some((colors::border(), 1.0)), |pb| {
            rounded_rect(pb, o, c.rect, 8.0)
        });
    }
    for e in &l.edges {
        let (color, width) = match e.style {
            LineStyle::Thick => (colors::ink(), 2.4),
            _ => (edge_color(), 1.3),
        };
        let [mut p0, c1, c2, mut p3] = e.curve;
        let d_end = if (p3.0 - c2.0).abs() + (p3.1 - c2.1).abs() > 0.5 {
            norm(p3.0 - c2.0, p3.1 - c2.1)
        } else {
            norm(p3.0 - p0.0, p3.1 - p0.1)
        };
        let d_start = if (p0.0 - c1.0).abs() + (p0.1 - c1.1).abs() > 0.5 {
            norm(p0.0 - c1.0, p0.1 - c1.1)
        } else {
            norm(p0.0 - p3.0, p0.1 - p3.1)
        };
        let tip_end = p3;
        let tip_start = p0;
        let scale = if e.style == LineStyle::Thick {
            1.25
        } else {
            1.0
        };
        if e.head != Head::None {
            p3 = (p3.0 - d_end.0 * 6.0 * scale, p3.1 - d_end.1 * 6.0 * scale);
        }
        if e.tail != Head::None {
            p0 = (
                p0.0 - d_start.0 * 6.0 * scale,
                p0.1 - d_start.1 * 6.0 * scale,
            );
        }
        let mut pb = PathBuilder::stroke(px(width));
        if e.style == LineStyle::Dotted {
            pb = pb.dash_array(&[px(4.0), px(3.0)]);
        }
        pb.move_to(p(o, p0.0, p0.1));
        pb.cubic_bezier_to(p(o, p3.0, p3.1), p(o, c1.0, c1.1), p(o, c2.0, c2.1));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        paint_marker(window, o, tip_end, d_end, e.head, color, scale);
        paint_marker(window, o, tip_start, d_start, e.tail, color, scale);
    }
    for n in &l.nodes {
        paint_node(window, o, n.shape, n.rect);
    }
}

fn flow_picture(id: &SharedString, l: &FlowLayout) -> AnyElement {
    let shared = Rc::new(l.clone());
    let paint_data = shared.clone();
    let mut frame = picture_frame(l.width, l.height).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_flow(window, bounds.origin, &paint_data),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    );
    for c in &l.clusters {
        if !c.title.is_empty() {
            let r = Rect::new(c.rect.x + 10.0, c.rect.y + 4.0, c.rect.w - 20.0, 20.0);
            frame = frame.child(
                div()
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .text_size(typography::meta_size())
                    .font_weight(typography::WEIGHT_MEDIUM)
                    .text_color(colors::muted())
                    .truncate()
                    .child(c.title.clone()),
            );
        }
    }
    for e in &l.edges {
        if let Some(r) = e.label_rect {
            frame = frame.child(
                div()
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .rounded(px(4.0))
                    .bg(colors::surface())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(typography::meta_size())
                    .line_height(px(LINE_H))
                    .text_color(colors::muted())
                    .child(label_lines(&e.label)),
            );
        }
    }
    for n in &l.nodes {
        if n.label.is_empty() {
            continue;
        }
        frame = frame.child(label_at(
            Some(SharedString::from(format!("{id}-node-{}", n.index))),
            n.text,
            &n.label,
            colors::ink(),
            px(FONT),
        ));
    }
    frame.into_any_element()
}

// ---------------------------------------------------------------- sequence

fn paint_sequence(window: &mut Window, o: Point<Pixels>, l: &SeqLayout) {
    for b in &l.blocks {
        paint_shape(window, None, Some((colors::control_border(), 1.0)), |pb| {
            rounded_rect(pb, o, b.rect, 6.0)
        });
        let tab = Rect::new(b.rect.x, b.rect.y, layout::text_width(&b.kind) + 16.0, 22.0);
        paint_shape(
            window,
            Some(colors::subtle()),
            Some((colors::control_border(), 1.0)),
            |pb| rounded_rect(pb, o, tab, 6.0),
        );
        for (y, _) in &b.sections {
            let mut pb = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(3.0)]);
            pb.move_to(p(o, b.rect.x, *y));
            pb.line_to(p(o, b.rect.right(), *y));
            if let Ok(path) = pb.build() {
                window.paint_path(path, colors::control_border());
            }
        }
    }
    for (x, top, bottom) in &l.lifelines {
        let mut pb = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(4.0)]);
        pb.move_to(p(o, *x, *top));
        pb.line_to(p(o, *x, *bottom));
        if let Ok(path) = pb.build() {
            window.paint_path(path, colors::control_border());
        }
    }
    for h in &l.heads {
        paint_shape(
            window,
            Some(colors::surface()),
            Some((colors::control_border(), 1.2)),
            |pb| rounded_rect(pb, o, h.rect, 6.0),
        );
        if h.actor {
            // Small person glyph above the name.
            let (cx, top) = (h.rect.cx(), h.rect.y + 6.0);
            paint_shape(window, None, Some((colors::muted(), 1.2)), |pb| {
                ellipse(pb, o, cx, top + 4.0, 3.5, 3.5)
            });
            let mut pb = PathBuilder::stroke(px(1.2));
            pb.move_to(p(o, cx - 6.0, top + 16.0));
            pb.arc_to(
                point(px(6.0), px(6.0)),
                px(0.0),
                false,
                true,
                p(o, cx + 6.0, top + 16.0),
            );
            if let Ok(path) = pb.build() {
                window.paint_path(path, colors::muted());
            }
        }
    }
    for n in &l.notes {
        paint_shape(
            window,
            Some(rgb(0xf4eee4)),
            Some((rgba(0xa8824a55), 1.0)),
            |pb| rounded_rect(pb, o, n.rect, 4.0),
        );
    }
    for m in &l.messages {
        let color = colors::ink();
        let mut pb = PathBuilder::stroke(px(1.3));
        if m.dashed {
            pb = pb.dash_array(&[px(4.0), px(3.0)]);
        }
        let head = match m.head {
            SeqHead::Arrow => Head::Arrow,
            SeqHead::Cross => Head::Cross,
            SeqHead::Open => Head::None,
            SeqHead::Async => Head::Arrow,
        };
        let (tip, d) = if m.self_loop {
            let (x, y) = (m.from_x, m.y);
            let end_y = y + 20.0;
            pb.move_to(p(o, x, y));
            pb.line_to(p(o, x + 36.0, y));
            pb.line_to(p(o, x + 36.0, end_y));
            pb.line_to(p(o, x + if head == Head::None { 0.0 } else { 6.0 }, end_y));
            ((x, end_y), (-1.0, 0.0))
        } else {
            let d = if m.to_x > m.from_x { 1.0 } else { -1.0 };
            let end = if head == Head::None {
                m.to_x
            } else {
                m.to_x - d * 6.0
            };
            pb.move_to(p(o, m.from_x, m.y));
            pb.line_to(p(o, end, m.y));
            ((m.to_x, m.y), (d, 0.0))
        };
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        if m.head == SeqHead::Async {
            // Open half arrow.
            let mut pb = PathBuilder::stroke(px(1.3));
            pb.move_to(p(o, tip.0, tip.1));
            pb.line_to(p(o, tip.0 - d.0 * 8.0, tip.1 - 4.5));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        } else {
            paint_marker(window, o, tip, d, head, color, 1.0);
        }
        if m.number.is_some() {
            let r = number_rect(m);
            paint_shape(window, Some(colors::ink()), None, |pb| {
                ellipse(pb, o, r.cx(), r.cy(), 9.0, 9.0)
            });
        }
    }
}

fn number_rect(m: &layout::SeqMessage) -> Rect {
    Rect::new(
        m.text_rect.x,
        m.text_rect.y + (m.text_rect.h - 18.0).max(0.0) / 2.0 - 1.0,
        18.0,
        18.0,
    )
}

fn sequence_picture(id: &SharedString, l: &SeqLayout) -> AnyElement {
    let data = Rc::new(l.clone());
    let paint_data = data.clone();
    let mut frame = picture_frame(l.width, l.height).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_sequence(window, bounds.origin, &paint_data),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    );
    for b in &l.blocks {
        let tab_w = layout::text_width(&b.kind) + 16.0;
        frame = frame
            .child(label_at(
                None,
                Rect::new(b.rect.x, b.rect.y + 2.0, tab_w, 18.0),
                &b.kind,
                colors::ink(),
                typography::meta_size(),
            ))
            .child(
                div()
                    .absolute()
                    .left(px(b.rect.x + tab_w + 8.0))
                    .top(px(b.rect.y + 2.0))
                    .h(px(18.0))
                    .text_size(typography::meta_size())
                    .line_height(px(18.0))
                    .text_color(colors::muted())
                    .child(if b.label.is_empty() {
                        String::new()
                    } else {
                        format!("[{}]", b.label)
                    }),
            );
        for (y, label) in &b.sections {
            frame = frame.child(
                div()
                    .absolute()
                    .left(px(b.rect.x + 8.0))
                    .top(px(y + 3.0))
                    .h(px(18.0))
                    .text_size(typography::meta_size())
                    .line_height(px(18.0))
                    .text_color(colors::muted())
                    .child(format!("[{label}]")),
            );
        }
    }
    for (i, h) in l.heads.iter().enumerate() {
        let mut r = h.rect;
        if h.actor {
            r.y += 18.0;
            r.h -= 18.0;
        }
        frame = frame.child(label_at(
            Some(format!("{id}-who-{i}").into()),
            r,
            &h.label,
            colors::ink(),
            px(FONT),
        ));
    }
    for n in &l.notes {
        frame = frame.child(label_at(
            None,
            n.rect,
            &n.text,
            colors::ink(),
            typography::meta_size(),
        ));
    }
    for (i, m) in l.messages.iter().enumerate() {
        let mut r = m.text_rect;
        if let Some(num) = m.number {
            let nr = number_rect(m);
            frame = frame.child(
                div()
                    .absolute()
                    .left(px(nr.x))
                    .top(px(nr.y))
                    .w(px(nr.w))
                    .h(px(nr.h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .text_color(colors::surface())
                    .child(num.to_string()),
            );
            r.x += 22.0;
            r.w -= 22.0;
        }
        if !m.text.is_empty() {
            frame = frame.child(label_at(
                Some(format!("{id}-msg-{i}").into()),
                r,
                &m.text,
                colors::ink(),
                typography::meta_size(),
            ));
        }
    }
    frame.into_any_element()
}

// ---------------------------------------------------------------- pie

/// Muted, distinguishable slice colors (FULI's parchment/ink family).
const PIE_COLORS: [u32; 8] = [
    0xa8824a, 0x4f7a6b, 0x5c6b85, 0xb07a5f, 0x7d6a9a, 0x4d8593, 0x8f8f6a, 0x9a5b6e,
];

fn paint_pie(window: &mut Window, o: Point<Pixels>, l: &PieLayout) {
    let (cx, cy) = l.center;
    let r = l.radius;
    let at = |a: f32| {
        (
            cx + r * (a - FRAC_PI_2).cos(),
            cy + r * (a - FRAC_PI_2).sin(),
        )
    };
    for (i, s) in l.slices.iter().enumerate() {
        if s.end - s.start <= 0.0001 {
            continue;
        }
        let color = rgb(PIE_COLORS[i % PIE_COLORS.len()]);
        if s.end - s.start >= TAU - 0.0001 {
            paint_shape(window, Some(color), None, |pb| ellipse(pb, o, cx, cy, r, r));
            continue;
        }
        let a0 = at(s.start);
        let a1 = at(s.end);
        let large = s.end - s.start > std::f32::consts::PI;
        paint_shape(window, Some(color), Some((colors::surface(), 1.5)), |pb| {
            pb.move_to(p(o, cx, cy));
            pb.line_to(p(o, a0.0, a0.1));
            pb.arc_to(point(px(r), px(r)), px(0.0), large, true, p(o, a1.0, a1.1));
            pb.close();
        });
    }
    for (i, row) in l.legend.iter().enumerate() {
        let sw = Rect::new(row.x, row.cy() - 5.0, 10.0, 10.0);
        paint_shape(
            window,
            Some(rgb(PIE_COLORS[i % PIE_COLORS.len()])),
            None,
            |pb| rounded_rect(pb, o, sw, 2.0),
        );
    }
}

fn pie_picture(id: &SharedString, l: &PieLayout) -> AnyElement {
    let data = Rc::new(l.clone());
    let mut frame = picture_frame(l.width, l.height).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| paint_pie(window, bounds.origin, &data),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    );
    for (i, (row, s)) in l.legend.iter().zip(&l.slices).enumerate() {
        let pct = format!("{:.1}%", s.share * 100.0);
        frame = frame.child(
            div()
                .id(SharedString::from(format!("{id}-slice-{i}")))
                .absolute()
                .left(px(row.x + 18.0))
                .top(px(row.y))
                .w(px(row.w - 18.0))
                .h(px(row.h))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(typography::meta_size())
                .child(div().text_color(colors::ink()).child(s.label.clone()))
                .child(div().text_color(colors::muted()).child(pct))
                .test_support(),
        );
    }
    frame.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_text_and_closed_mermaid_fences() {
        let md = "先看图：\n\n```mermaid\ngraph TD\nA-->B\n```\n\n再看代码：\n\n```rust\nfn main() {}\n```\n";
        let segs = split_markdown(md);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], Segment::Markdown("先看图：\n\n".into()));
        assert_eq!(segs[1], Segment::Mermaid("graph TD\nA-->B".into()));
        assert!(matches!(&segs[2], Segment::Markdown(t) if t.contains("```rust")));
    }

    #[test]
    fn nested_unclosed_and_tilde_fences() {
        // A mermaid example inside a 4-backtick block stays text.
        let nested = "````md\n```mermaid\ngraph TD\nA-->B\n```\n````\n";
        assert_eq!(
            split_markdown(nested),
            vec![Segment::Markdown(nested.into())]
        );
        // Still streaming: no closing fence yet.
        let open = "说明\n```mermaid\ngraph TD\nA-->";
        assert_eq!(split_markdown(open), vec![Segment::Markdown(open.into())]);
        let tilde = "~~~mermaid\npie\n\"a\": 1\n~~~";
        assert_eq!(
            split_markdown(tilde),
            vec![Segment::Mermaid("pie\n\"a\": 1".into())]
        );
        assert_eq!(
            split_markdown("纯文本"),
            vec![Segment::Markdown("纯文本".into())]
        );
    }

    #[test]
    fn prepare_reports_kind_and_size_or_unsupported() {
        let (kind, w, h) = prepare("graph LR\nA-->B").unwrap();
        assert_eq!(kind, "流程图");
        assert!(w > 0.0 && h > 0.0);
        assert_eq!(prepare("sequenceDiagram\nA->>B: hi").unwrap().0, "时序图");
        assert_eq!(prepare("stateDiagram-v2\n[*] --> A").unwrap().0, "状态图");
        assert_eq!(prepare("pie\n\"x\": 2").unwrap().0, "饼图");
        assert!(prepare("gantt\n title x").is_err());
    }
}
