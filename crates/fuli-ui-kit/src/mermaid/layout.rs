//! Diagram model → positioned boxes, lines and labels (pixels, origin top-left). No GPUI.
//!
//! Flowcharts use a small layered layout: cycles are broken, every node gets a rank
//! (longest path), ranks are ordered by barycenter sweeps, then placed so no two boxes in
//! a rank touch. Subgraphs are laid out first and then treated as one big box by their
//! parent, so their frames never overlap each other or outside nodes.

use std::collections::HashMap;

use super::parse::{
    Dir, EndRef, FlowEdge, Flowchart, Head, LineStyle, NotePos, Pie, SeqHead, SeqItem, Sequence,
    Shape,
};

pub const FONT: f32 = 13.0;
pub const LINE_H: f32 = 18.0;
const NODE_MAX_TEXT: f32 = 220.0;
const EDGE_MAX_TEXT: f32 = 160.0;
const RANK_GAP: f32 = 46.0;
const ITEM_GAP: f32 = 30.0;
const CLUSTER_PAD: f32 = 14.0;
const CLUSTER_TITLE: f32 = 24.0;
const MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x - 0.01
            && o.y >= self.y - 0.01
            && o.right() <= self.right() + 0.01
            && o.bottom() <= self.bottom() + 0.01
    }
    fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
}

pub type Pt = (f32, f32);

// ---------------------------------------------------------------- text size

fn char_width(c: char) -> f32 {
    let u = c as u32;
    let wide = (0x1100..=0x115f).contains(&u)
        || (0x2e80..=0xa4cf).contains(&u)
        || (0xac00..=0xd7a3).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
        || (0xfe30..=0xfe4f).contains(&u)
        || (0xff00..=0xff60).contains(&u)
        || (0xffe0..=0xffe6).contains(&u)
        || u >= 0x1f300;
    if wide {
        1.0
    } else if c == ' ' {
        0.32
    } else if c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, 'm' | 'w' | '@' | '%') {
        0.66
    } else if c.is_ascii() {
        0.56
    } else {
        0.7
    }
}

/// Estimated single-line width at [`FONT`] (slightly generous so text never clips).
pub fn text_width(s: &str) -> f32 {
    s.chars().map(char_width).sum::<f32>() * FONT
}

/// (width, line count) of a label wrapped at `max_w`.
pub fn measure(label: &str, max_w: f32) -> (f32, usize) {
    if label.is_empty() {
        return (0.0, 0);
    }
    let mut w: f32 = 0.0;
    let mut lines = 0;
    for line in label.split('\n') {
        let lw = text_width(line);
        if lw > max_w {
            w = max_w;
            lines += (lw / max_w).ceil() as usize;
        } else {
            w = w.max(lw);
            lines += 1;
        }
    }
    (w.ceil(), lines.max(1))
}

// ---------------------------------------------------------------- flowchart

#[derive(Debug, Clone, PartialEq)]
pub struct NodeBox {
    pub index: usize,
    pub rect: Rect,
    pub shape: Shape,
    pub label: String,
    /// Where the label text goes (inside `rect`).
    pub text: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterBox {
    pub index: usize,
    pub rect: Rect,
    pub title: String,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeGeom {
    pub from: EndRef,
    pub to: EndRef,
    /// Cubic Bézier: start, control 1, control 2, end (on the target's border).
    pub curve: [Pt; 4],
    pub style: LineStyle,
    pub head: Head,
    pub tail: Head,
    pub label: String,
    pub label_rect: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowLayout {
    pub width: f32,
    pub height: f32,
    pub nodes: Vec<NodeBox>,
    pub clusters: Vec<ClusterBox>,
    pub edges: Vec<EdgeGeom>,
}

fn node_size(shape: Shape, label: &str, dir: Dir) -> (f32, f32, f32, f32) {
    let (tw, lines) = measure(label, NODE_MAX_TEXT);
    let th = lines as f32 * LINE_H;
    let (w, h) = match shape {
        Shape::StartDot => (16.0, 16.0),
        Shape::EndDot => (20.0, 20.0),
        Shape::Bar if dir.horizontal() => (8.0, 56.0),
        Shape::Bar => (56.0, 8.0),
        Shape::Diamond => ((tw * 1.8 + 30.0).max(64.0), (th * 2.2 + 16.0).max(48.0)),
        Shape::Circle => {
            let d = (tw * tw + th * th).sqrt() + 18.0;
            (d.max(44.0), d.max(44.0))
        }
        Shape::Hexagon => (tw + 52.0, (th + 18.0).max(36.0)),
        Shape::Stadium => (tw + 40.0, (th + 18.0).max(36.0)),
        Shape::Asym => (tw + 42.0, (th + 18.0).max(36.0)),
        Shape::Subroutine => (tw + 44.0, (th + 18.0).max(36.0)),
        Shape::Cylinder => (tw + 30.0, (th + 30.0).max(48.0)),
        Shape::Rect | Shape::Round => ((tw + 28.0).max(48.0), (th + 18.0).max(36.0)),
    };
    (w.ceil(), h.ceil(), tw, th)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Item {
    Node(usize),
    Cluster(usize),
}

/// Contents of one container, positions relative to its own top-left.
#[derive(Default)]
struct Sub {
    w: f32,
    h: f32,
    nodes: Vec<(usize, Rect)>,
    clusters: Vec<(usize, Rect)>,
}

struct FlowCtx<'a> {
    chart: &'a Flowchart,
    node_sizes: Vec<(f32, f32, f32, f32)>,
}

impl FlowCtx<'_> {
    fn parent_of(&self, item: Item) -> Option<usize> {
        match item {
            Item::Node(n) => self.chart.nodes[n].parent,
            Item::Cluster(c) => self.chart.clusters[c].parent,
        }
    }

    /// The child of `container` that holds `end`, if `end` lives inside `container`.
    fn item_in(&self, container: Option<usize>, end: EndRef) -> Option<Item> {
        let mut cur = match end {
            EndRef::Node(n) => Item::Node(n),
            EndRef::Cluster(c) => Item::Cluster(c),
        };
        if Some(cur) == container.map(Item::Cluster) {
            return None;
        }
        loop {
            let p = self.parent_of(cur);
            if p == container {
                return Some(cur);
            }
            cur = Item::Cluster(p?);
        }
    }

    fn dir_of(&self, container: Option<usize>) -> Dir {
        let mut c = container;
        while let Some(i) = c {
            if let Some(d) = self.chart.clusters[i].dir {
                return d;
            }
            c = self.chart.clusters[i].parent;
        }
        self.chart.dir
    }

    fn layout(&self, container: Option<usize>) -> Sub {
        let dir = self.dir_of(container);
        let mut items: Vec<Item> = Vec::new();
        for (i, n) in self.chart.nodes.iter().enumerate() {
            if n.parent == container {
                items.push(Item::Node(i));
            }
        }
        for (i, c) in self.chart.clusters.iter().enumerate() {
            if c.parent == container {
                items.push(Item::Cluster(i));
            }
        }
        let mut subs: HashMap<usize, Sub> = HashMap::new();
        let mut sizes = Vec::with_capacity(items.len());
        for it in &items {
            match *it {
                Item::Node(n) => {
                    let s = self.node_sizes[n];
                    sizes.push((s.0, s.1));
                }
                Item::Cluster(c) => {
                    let inner = self.layout(Some(c));
                    let title_w = text_width(&self.chart.clusters[c].title) + CLUSTER_PAD * 2.0;
                    let top = if self.chart.clusters[c].title.is_empty() {
                        CLUSTER_PAD
                    } else {
                        CLUSTER_TITLE + 4.0
                    };
                    let w = (inner.w + CLUSTER_PAD * 2.0).max(title_w).max(60.0);
                    let h = (inner.h + top + CLUSTER_PAD).max(40.0);
                    sizes.push((w, h));
                    subs.insert(c, inner);
                }
            }
        }
        let pos_of: HashMap<Item, usize> =
            items.iter().enumerate().map(|(i, it)| (*it, i)).collect();
        let mut edges = Vec::new();
        for e in &self.chart.edges {
            let (Some(a), Some(b)) = (
                self.item_in(container, e.from),
                self.item_in(container, e.to),
            ) else {
                continue;
            };
            if a == b {
                continue;
            }
            let (lw, lines) = measure(&e.label, EDGE_MAX_TEXT);
            let label_main = if e.label.is_empty() {
                0.0
            } else if dir.horizontal() {
                lw + 16.0
            } else {
                lines as f32 * LINE_H + 10.0
            };
            edges.push((pos_of[&a], pos_of[&b], label_main));
        }
        let (positions, w, h) = layered(&sizes, &edges, dir);
        let mut sub = Sub {
            w,
            h,
            ..Default::default()
        };
        for (k, it) in items.iter().enumerate() {
            let (x, y) = positions[k];
            let r = Rect::new(x, y, sizes[k].0, sizes[k].1);
            match *it {
                Item::Node(n) => sub.nodes.push((n, r)),
                Item::Cluster(c) => {
                    let inner = subs.remove(&c).unwrap_or_default();
                    let top = if self.chart.clusters[c].title.is_empty() {
                        CLUSTER_PAD
                    } else {
                        CLUSTER_TITLE + 4.0
                    };
                    // Center the contents horizontally inside the frame.
                    let dx = x + (r.w - inner.w) / 2.0;
                    let dy = y + top;
                    sub.clusters.push((c, r));
                    sub.nodes.extend(
                        inner
                            .nodes
                            .into_iter()
                            .map(|(n, rr)| (n, rr.offset(dx, dy))),
                    );
                    sub.clusters.extend(
                        inner
                            .clusters
                            .into_iter()
                            .map(|(c, rr)| (c, rr.offset(dx, dy))),
                    );
                }
            }
        }
        sub
    }
}

/// Midpoint of the neighbors' centers.
fn mid_of(nb: &[usize], centers: &[f32]) -> Option<f32> {
    let lo = nb.iter().map(|&u| centers[u]).fold(f32::INFINITY, f32::min);
    let hi = nb
        .iter()
        .map(|&u| centers[u])
        .fold(f32::NEG_INFINITY, f32::max);
    lo.is_finite().then_some((lo + hi) / 2.0)
}

/// Layered placement of `sizes` boxes. Returns top-left positions and total size.
fn layered(sizes: &[(f32, f32)], edges: &[(usize, usize, f32)], dir: Dir) -> (Vec<Pt>, f32, f32) {
    let n = sizes.len();
    if n == 0 {
        return (Vec::new(), 0.0, 0.0);
    }
    let horizontal = dir.horizontal();
    let main = |k: usize| if horizontal { sizes[k].0 } else { sizes[k].1 };
    let cross = |k: usize| if horizontal { sizes[k].1 } else { sizes[k].0 };

    // 1. Break cycles: DFS in input order, edges back to the stack are reversed.
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b, _) in edges {
        out[a].push(b);
    }
    let mut state = vec![0u8; n]; // 0 new, 1 on stack, 2 done
    let mut back: std::collections::HashSet<(usize, usize)> = Default::default();
    for s in 0..n {
        if state[s] != 0 {
            continue;
        }
        let mut stack = vec![(s, 0usize)];
        state[s] = 1;
        while let Some(&mut (v, ref mut i)) = stack.last_mut() {
            if *i < out[v].len() {
                let w = out[v][*i];
                *i += 1;
                match state[w] {
                    0 => {
                        state[w] = 1;
                        stack.push((w, 0));
                    }
                    1 => {
                        back.insert((v, w));
                    }
                    _ => {}
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
    let dag: Vec<(usize, usize, f32)> = edges
        .iter()
        .map(|&(a, b, l)| {
            if back.contains(&(a, b)) {
                (b, a, l)
            } else {
                (a, b, l)
            }
        })
        .collect();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b, _) in &dag {
        succs[a].push(b);
        preds[b].push(a);
    }

    // 2. Longest-path ranks (Kahn order).
    let mut indeg: Vec<usize> = preds.iter().map(Vec::len).collect();
    let mut queue: std::collections::VecDeque<usize> = (0..n).filter(|&v| indeg[v] == 0).collect();
    let mut rank = vec![0usize; n];
    while let Some(v) = queue.pop_front() {
        for &w in &succs[v] {
            rank[w] = rank[w].max(rank[v] + 1);
            indeg[w] -= 1;
            if indeg[w] == 0 {
                queue.push_back(w);
            }
        }
    }
    let ranks = rank.iter().max().copied().unwrap_or(0) + 1;
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); ranks];
    for v in 0..n {
        layers[rank[v]].push(v);
    }

    // 3. Order within ranks: barycenter sweeps.
    let mut order = vec![0f32; n];
    let renumber = |layers: &Vec<Vec<usize>>, order: &mut Vec<f32>| {
        for l in layers {
            for (i, &v) in l.iter().enumerate() {
                order[v] = i as f32;
            }
        }
    };
    renumber(&layers, &mut order);
    for sweep in 0..8 {
        let down = sweep % 2 == 0;
        let range: Vec<usize> = if down {
            (1..ranks).collect()
        } else {
            (0..ranks.saturating_sub(1)).rev().collect()
        };
        for r in range {
            let mut keyed: Vec<(f32, usize)> = layers[r]
                .iter()
                .map(|&v| {
                    let nb = if down { &preds[v] } else { &succs[v] };
                    let bc = if nb.is_empty() {
                        order[v]
                    } else {
                        nb.iter().map(|&u| order[u]).sum::<f32>() / nb.len() as f32
                    };
                    (bc, v)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            layers[r] = keyed.into_iter().map(|(_, v)| v).collect();
            for (i, &v) in layers[r].iter().enumerate() {
                order[v] = i as f32;
            }
        }
    }

    // 4. Main-axis bands; gaps grow to fit edge labels.
    let band: Vec<f32> = layers
        .iter()
        .map(|l| l.iter().map(|&v| main(v)).fold(0.0, f32::max))
        .collect();
    let mut gap = vec![RANK_GAP; ranks];
    for &(a, b, l) in &dag {
        for g in gap.iter_mut().take(rank[b]).skip(rank[a]) {
            *g = g.max(RANK_GAP + l);
        }
    }
    let mut band_start = vec![0f32; ranks];
    for r in 1..ranks {
        band_start[r] = band_start[r - 1] + band[r - 1] + gap[r - 1];
    }
    let total_main = band_start[ranks - 1] + band[ranks - 1];

    // Cross-axis: pack each rank in order, nudged toward its neighbors' centers.
    let mut cpos = vec![0f32; n]; // cross center
    let place = |l: &[usize], desired: &dyn Fn(usize) -> Option<f32>, cpos: &mut Vec<f32>| {
        let mut prev_right = f32::NEG_INFINITY;
        // Span of wanted centers vs span of placed centers (items that want something).
        let (mut d_lo, mut d_hi, mut a_lo, mut a_hi) = (
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
        );
        for &v in l {
            let half = cross(v) / 2.0;
            let want = desired(v).unwrap_or(if prev_right.is_finite() {
                prev_right + ITEM_GAP + half
            } else {
                half
            });
            let lo = if prev_right.is_finite() {
                prev_right + ITEM_GAP + half
            } else {
                f32::NEG_INFINITY
            };
            let c = want.max(lo);
            if let Some(d) = desired(v) {
                d_lo = d_lo.min(d);
                d_hi = d_hi.max(d);
                a_lo = a_lo.min(c);
                a_hi = a_hi.max(c);
            }
            cpos[v] = c;
            prev_right = c + half;
        }
        if d_lo.is_finite() {
            let s = (d_lo + d_hi) / 2.0 - (a_lo + a_hi) / 2.0;
            for &v in l {
                cpos[v] += s;
            }
        }
    };
    place(&layers[0], &|_| None, &mut cpos);
    for layer in layers.iter().take(ranks).skip(1) {
        let snapshot = cpos.clone();
        let preds_ref = &preds;
        place(
            layer,
            &|v| {
                let p = &preds_ref[v];
                mid_of(p, &snapshot)
            },
            &mut cpos,
        );
    }
    // Upward pass for ranks of roots, so a lone start sits over its children.
    for r in (0..ranks.saturating_sub(1)).rev() {
        if layers[r].iter().all(|&v| preds[v].is_empty()) {
            let snapshot = cpos.clone();
            let succs_ref = &succs;
            place(
                &layers[r],
                &|v| {
                    let s = &succs_ref[v];
                    mid_of(s, &snapshot)
                },
                &mut cpos,
            );
        }
    }
    let min_cross = (0..n)
        .map(|v| cpos[v] - cross(v) / 2.0)
        .fold(f32::INFINITY, f32::min);
    let total_cross = (0..n)
        .map(|v| cpos[v] + cross(v) / 2.0 - min_cross)
        .fold(0.0, f32::max);

    let mut positions = vec![(0.0, 0.0); n];
    for v in 0..n {
        let r = rank[v];
        let mut m = band_start[r] + (band[r] - main(v)) / 2.0;
        if matches!(dir, Dir::BottomUp | Dir::RightLeft) {
            m = total_main - m - main(v);
        }
        let c = cpos[v] - cross(v) / 2.0 - min_cross;
        positions[v] = if horizontal { (m, c) } else { (c, m) };
    }
    if horizontal {
        (positions, total_main, total_cross)
    } else {
        (positions, total_cross, total_main)
    }
}

fn bezier_mid(c: &[Pt; 4]) -> Pt {
    (
        (c[0].0 + 3.0 * c[1].0 + 3.0 * c[2].0 + c[3].0) / 8.0,
        (c[0].1 + 3.0 * c[1].1 + 3.0 * c[2].1 + c[3].1) / 8.0,
    )
}

fn connect(a: Rect, b: Rect, dir: Dir) -> [Pt; 4] {
    let vertical_first = !dir.horizontal();
    let below = b.y >= a.bottom() - 1.0;
    let above = b.bottom() <= a.y + 1.0;
    let right = b.x >= a.right() - 1.0;
    let left = b.right() <= a.x + 1.0;
    let v = |p0: Pt, p3: Pt| {
        let d = (p3.1 - p0.1) / 2.0;
        [p0, (p0.0, p0.1 + d), (p3.0, p3.1 - d), p3]
    };
    let h = |p0: Pt, p3: Pt| {
        let d = (p3.0 - p0.0) / 2.0;
        [p0, (p0.0 + d, p0.1), (p3.0 - d, p3.1), p3]
    };
    if vertical_first || !(left || right) {
        if below {
            return v((a.cx(), a.bottom()), (b.cx(), b.y));
        }
        if above {
            return v((a.cx(), a.y), (b.cx(), b.bottom()));
        }
    }
    if right {
        return h((a.right(), a.cy()), (b.x, b.cy()));
    }
    if left {
        return h((a.x, a.cy()), (b.right(), b.cy()));
    }
    if below {
        return v((a.cx(), a.bottom()), (b.cx(), b.y));
    }
    if above {
        return v((a.cx(), a.y), (b.cx(), b.bottom()));
    }
    // Overlapping boxes (an edge into its own subgraph): straight center line.
    let p0 = (a.cx(), a.cy());
    let p3 = (b.cx(), b.cy());
    [p0, p0, p3, p3]
}

fn bezier_at(c: &[Pt; 4], t: f32) -> Pt {
    let u = 1.0 - t;
    let (a, b, cc, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * c[0].0 + b * c[1].0 + cc * c[2].0 + d * c[3].0,
        a * c[0].1 + b * c[1].1 + cc * c[2].1 + d * c[3].1,
    )
}

/// Boxes (other than the endpoints) the curve runs through.
fn blockers(c: &[Pt; 4], nodes: &[Rect], from: EndRef, to: EndRef) -> Vec<Rect> {
    nodes
        .iter()
        .enumerate()
        .filter(|(i, _)| EndRef::Node(*i) != from && EndRef::Node(*i) != to)
        .map(|(_, r)| Rect::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0))
        .filter(|r| {
            (1..24).any(|k| {
                let (x, y) = bezier_at(c, k as f32 / 24.0);
                x > r.x && x < r.right() && y > r.y && y < r.bottom()
            })
        })
        .collect()
}

/// Long or backward edges that would cut through boxes bow out to the side instead.
fn detour(c: [Pt; 4], dir: Dir, nodes: &[Rect], from: EndRef, to: EndRef) -> [Pt; 4] {
    let mut cur = c;
    for _ in 0..4 {
        let hit = blockers(&cur, nodes, from, to);
        if hit.is_empty() {
            return cur;
        }
        if dir.horizontal() {
            // Push below the lowest blocker: peak of the curve ≈ ends/8 + 0.75 * control.
            let target = hit.iter().map(Rect::bottom).fold(f32::MIN, f32::max) + 16.0;
            let ctrl = (target - (cur[0].1 + cur[3].1) / 8.0) / 0.75;
            let ctrl = ctrl.max(cur[1].1.max(cur[2].1));
            cur = [cur[0], (cur[1].0, ctrl), (cur[2].0, ctrl), cur[3]];
        } else {
            let target = hit.iter().map(Rect::right).fold(f32::MIN, f32::max) + 16.0;
            let ctrl = (target - (cur[0].0 + cur[3].0) / 8.0) / 0.75;
            let ctrl = ctrl.max(cur[1].0.max(cur[2].0));
            cur = [cur[0], (ctrl, cur[1].1), (ctrl, cur[2].1), cur[3]];
        }
    }
    cur
}

fn curve_bounds(c: &[Pt; 4]) -> (f32, f32) {
    (0..=16)
        .map(|k| bezier_at(c, k as f32 / 16.0))
        .fold((0.0, 0.0), |acc, p| (acc.0.max(p.0), acc.1.max(p.1)))
}

pub fn layout_flow(chart: &Flowchart) -> FlowLayout {
    let ctx = FlowCtx {
        chart,
        node_sizes: chart
            .nodes
            .iter()
            .map(|n| {
                let mut container = n.parent;
                let dir = loop {
                    match container {
                        Some(c) => match chart.clusters[c].dir {
                            Some(d) => break d,
                            None => container = chart.clusters[c].parent,
                        },
                        None => break chart.dir,
                    }
                };
                node_size(n.shape, &n.label, dir)
            })
            .collect(),
    };
    let root = ctx.layout(None);
    let mut node_rect = vec![Rect::default(); chart.nodes.len()];
    for (n, r) in &root.nodes {
        node_rect[*n] = r.offset(MARGIN, MARGIN);
    }
    let mut cluster_rect = vec![Rect::default(); chart.clusters.len()];
    for (c, r) in &root.clusters {
        cluster_rect[*c] = r.offset(MARGIN, MARGIN);
    }
    let rect_of = |e: EndRef| match e {
        EndRef::Node(n) => node_rect[n],
        EndRef::Cluster(c) => cluster_rect[c],
    };
    let depth = |mut c: usize| {
        let mut d = 0;
        while let Some(p) = chart.clusters[c].parent {
            d += 1;
            c = p;
        }
        d
    };
    let mut width = root.w + MARGIN * 2.0;
    let mut height = root.h + MARGIN * 2.0;
    // Several edges between the same two boxes (A→B and B→A) bow apart so their lines
    // and labels stay readable.
    let pair = |e: &FlowEdge| {
        if e.from <= e.to {
            (e.from, e.to)
        } else {
            (e.to, e.from)
        }
    };
    let mut siblings: HashMap<(EndRef, EndRef), Vec<usize>> = HashMap::new();
    for (i, e) in chart.edges.iter().enumerate() {
        siblings.entry(pair(e)).or_default().push(i);
    }
    let mut edges = Vec::new();
    for (ei, e) in chart.edges.iter().enumerate() {
        let FlowEdge {
            from,
            to,
            label,
            style,
            head,
            tail,
        } = e.clone();
        let group = &siblings[&pair(e)];
        let bow = if group.len() > 1 && from != to {
            let k = group.iter().position(|&g| g == ei).unwrap_or(0) as f32;
            (k - (group.len() - 1) as f32 / 2.0) * 72.0
        } else {
            0.0
        };
        let (a, b) = (rect_of(from), rect_of(to));
        let curve = if from == to {
            let (x, y) = (a.right(), a.cy());
            [
                (x, y - 6.0),
                (x + 34.0, y - 26.0),
                (x + 34.0, y + 26.0),
                (x, y + 6.0),
            ]
        } else {
            // Lowest common container decides the flow direction.
            let mut cont = match from {
                EndRef::Node(n) => chart.nodes[n].parent,
                EndRef::Cluster(c) => chart.clusters[c].parent,
            };
            while let Some(c) = cont {
                if ctx.item_in(Some(c), to).is_some() {
                    break;
                }
                cont = chart.clusters[c].parent;
            }
            let dir = ctx.dir_of(cont);
            let mut c = connect(a, b, dir);
            if bow != 0.0 {
                for p in &mut c[1..3] {
                    if dir.horizontal() {
                        p.1 += bow;
                    } else {
                        p.0 += bow;
                    }
                }
            }
            detour(c, dir, &node_rect, from, to)
        };
        let label_rect = (!label.is_empty()).then(|| {
            let (lw, lines) = measure(&label, EDGE_MAX_TEXT);
            let (w, h) = (lw + 10.0, lines as f32 * LINE_H + 4.0);
            let (mx, my) = if from == to {
                (a.right() + 38.0 + w / 2.0, a.cy())
            } else {
                bezier_mid(&curve)
            };
            Rect::new(mx - w / 2.0, my - h / 2.0, w, h)
        });
        let (cw, ch) = curve_bounds(&curve);
        width = width.max(cw + MARGIN);
        height = height.max(ch + MARGIN);
        if let Some(r) = label_rect {
            width = width.max(r.right() + MARGIN);
            height = height.max(r.bottom() + MARGIN);
        }
        edges.push(EdgeGeom {
            from,
            to,
            curve,
            style,
            head,
            tail,
            label,
            label_rect,
        });
    }
    let nodes = chart
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let r = node_rect[i];
            let (_, _, tw, th) = ctx.node_sizes[i];
            let tw = (tw + 6.0).min(r.w);
            NodeBox {
                index: i,
                rect: r,
                shape: n.shape,
                label: n.label.clone(),
                text: Rect::new(r.cx() - tw / 2.0, r.cy() - th / 2.0, tw, th),
            }
        })
        .collect();
    let mut clusters: Vec<ClusterBox> = chart
        .clusters
        .iter()
        .enumerate()
        .map(|(i, c)| ClusterBox {
            index: i,
            rect: cluster_rect[i],
            title: c.title.clone(),
            depth: depth(i),
        })
        .collect();
    clusters.sort_by_key(|c| c.depth);
    FlowLayout {
        width: width.ceil(),
        height: height.ceil(),
        nodes,
        clusters,
        edges,
    }
}

// ---------------------------------------------------------------- sequence

#[derive(Debug, Clone, PartialEq)]
pub struct SeqHeadBox {
    pub rect: Rect,
    pub label: String,
    pub actor: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqMessage {
    pub from_x: f32,
    pub to_x: f32,
    pub y: f32,
    pub self_loop: bool,
    pub dashed: bool,
    pub head: SeqHead,
    pub text: String,
    pub text_rect: Rect,
    pub number: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqNote {
    pub rect: Rect,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqBlock {
    pub rect: Rect,
    pub kind: String,
    pub label: String,
    /// `else`/`and` dividers: (y, label).
    pub sections: Vec<(f32, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqLayout {
    pub width: f32,
    pub height: f32,
    pub heads: Vec<SeqHeadBox>,
    /// (x, top, bottom)
    pub lifelines: Vec<(f32, f32, f32)>,
    pub messages: Vec<SeqMessage>,
    pub notes: Vec<SeqNote>,
    pub blocks: Vec<SeqBlock>,
}

const SEQ_TEXT: f32 = 260.0;
const SELF_W: f32 = 36.0;

struct Frame {
    top: f32,
    kind: String,
    label: String,
    sections: Vec<(f32, String)>,
    min_x: f32,
    max_x: f32,
    nested: usize,
}

pub fn layout_sequence(seq: &Sequence) -> SeqLayout {
    let n = seq.participants.len();
    let mut head_w = Vec::with_capacity(n);
    let mut head_lines = 1;
    for p in &seq.participants {
        let (w, l) = measure(&p.label, 180.0);
        head_w.push((w + 28.0).max(88.0));
        head_lines = head_lines.max(l);
    }
    let head_h = head_lines as f32 * LINE_H
        + 18.0
        + if seq.participants.iter().any(|p| p.actor) {
            18.0
        } else {
            0.0
        };
    let num_w = if seq.autonumber { 24.0 } else { 0.0 };
    let mut gaps: Vec<f32> = (0..n.saturating_sub(1))
        .map(|i| (head_w[i] + head_w[i + 1]) / 2.0 + 30.0)
        .collect();
    let mut right_extra: f32 = 0.0;
    for it in &seq.items {
        if let SeqItem::Message { from, to, text, .. } = it {
            let (tw, _) = measure(text, SEQ_TEXT);
            if from == to {
                let need = tw + SELF_W + 30.0;
                if *from + 1 < n {
                    gaps[*from] = gaps[*from].max(need + head_w[*from + 1] / 2.0 - 20.0);
                } else {
                    right_extra = right_extra.max(need);
                }
            } else {
                let (lo, hi) = ((*from).min(*to), (*from).max(*to));
                let need = tw + 36.0 + num_w;
                let have: f32 = gaps[lo..hi].iter().sum();
                if have < need {
                    let add = (need - have) / (hi - lo) as f32;
                    for g in &mut gaps[lo..hi] {
                        *g += add;
                    }
                }
            }
        }
    }
    let mut cx = vec![head_w[0] / 2.0; n];
    for i in 1..n {
        cx[i] = cx[i - 1] + gaps[i - 1];
    }
    let heads: Vec<SeqHeadBox> = seq
        .participants
        .iter()
        .enumerate()
        .map(|(i, p)| SeqHeadBox {
            rect: Rect::new(cx[i] - head_w[i] / 2.0, 0.0, head_w[i], head_h),
            label: p.label.clone(),
            actor: p.actor,
        })
        .collect();
    let mut min_x: f32 = 0.0;
    let mut max_x = cx[n - 1] + head_w[n - 1] / 2.0 + right_extra;
    let mut y = head_h + 22.0;
    let mut messages = Vec::new();
    let mut notes = Vec::new();
    let mut blocks = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut number = 0;
    let widen = |frames: &mut Vec<Frame>, lo: f32, hi: f32| {
        for f in frames.iter_mut() {
            f.min_x = f.min_x.min(lo);
            f.max_x = f.max_x.max(hi);
        }
    };
    for it in &seq.items {
        match it {
            SeqItem::Message {
                from,
                to,
                text,
                dashed,
                head,
            } => {
                number += 1;
                let (tw, lines) = measure(text, SEQ_TEXT);
                let th = lines as f32 * LINE_H;
                let (x1, x2) = (cx[*from], cx[*to]);
                let self_loop = from == to;
                let text_rect = if self_loop {
                    Rect::new(x1 + SELF_W + 8.0, y, tw + 4.0, th)
                } else {
                    let w = tw + 4.0 + num_w;
                    Rect::new((x1 + x2) / 2.0 - w / 2.0, y, w, th)
                };
                let line_y = y + th + if text.is_empty() { 2.0 } else { 6.0 };
                let (lo, hi) = if self_loop {
                    (x1, text_rect.right())
                } else {
                    (x1.min(x2), x1.max(x2))
                };
                widen(&mut frames, lo, hi);
                max_x = max_x.max(hi);
                messages.push(SeqMessage {
                    from_x: x1,
                    to_x: x2,
                    y: line_y,
                    self_loop,
                    dashed: *dashed,
                    head: *head,
                    text: text.clone(),
                    text_rect,
                    number: seq.autonumber.then_some(number),
                });
                y = line_y + if self_loop { 20.0 + 16.0 } else { 18.0 };
            }
            SeqItem::Note { pos, a, b, text } => {
                let (tw, lines) = measure(text, 220.0);
                let w = tw + 20.0;
                let h = lines as f32 * LINE_H + 14.0;
                let rect = match (pos, b) {
                    (NotePos::Left, _) => Rect::new(cx[*a] - 12.0 - w, y, w, h),
                    (NotePos::Right, _) => Rect::new(cx[*a] + 12.0, y, w, h),
                    (NotePos::Over, Some(b)) => {
                        let (lo, hi) = (cx[*a].min(cx[*b]) - 30.0, cx[*a].max(cx[*b]) + 30.0);
                        let w = w.max(hi - lo);
                        Rect::new((lo + hi) / 2.0 - w / 2.0, y, w, h)
                    }
                    (NotePos::Over, None) => {
                        let w = w.max(90.0);
                        Rect::new(cx[*a] - w / 2.0, y, w, h)
                    }
                };
                widen(&mut frames, rect.x, rect.right());
                min_x = min_x.min(rect.x);
                max_x = max_x.max(rect.right());
                notes.push(SeqNote {
                    rect,
                    text: text.clone(),
                });
                y += h + 14.0;
            }
            SeqItem::BlockStart { kind, label } => {
                frames.push(Frame {
                    top: y,
                    kind: kind.clone(),
                    label: label.clone(),
                    sections: Vec::new(),
                    min_x: f32::INFINITY,
                    max_x: f32::NEG_INFINITY,
                    nested: 0,
                });
                y += 30.0;
            }
            SeqItem::BlockSection { label, kind } => {
                if let Some(f) = frames.last_mut() {
                    let text = if label.is_empty() {
                        kind.clone()
                    } else {
                        label.clone()
                    };
                    f.sections.push((y, text));
                }
                y += 28.0;
            }
            SeqItem::BlockEnd => {
                let Some(f) = frames.pop() else { continue };
                let pad = 16.0 + 10.0 * f.nested as f32;
                let (lo, hi) = if f.min_x.is_finite() {
                    (f.min_x, f.max_x)
                } else {
                    (cx[0], cx[n - 1])
                };
                let tab_w = text_width(&f.kind) + text_width(&f.label) + 40.0;
                let w = (hi - lo + pad * 2.0).max(tab_w);
                let rect = Rect::new(lo - pad, f.top, w, y + 6.0 - f.top);
                min_x = min_x.min(rect.x);
                max_x = max_x.max(rect.right());
                if let Some(parent) = frames.last_mut() {
                    parent.nested = parent.nested.max(f.nested + 1);
                    parent.min_x = parent.min_x.min(rect.x);
                    parent.max_x = parent.max_x.max(rect.right());
                }
                blocks.push(SeqBlock {
                    rect,
                    kind: f.kind,
                    label: f.label,
                    sections: f.sections,
                });
                y += 16.0;
            }
        }
    }
    let bottom = y + 4.0;
    let dx = MARGIN - min_x.min(0.0);
    let mut out = SeqLayout {
        width: (max_x + dx + MARGIN).ceil(),
        height: (bottom + MARGIN).ceil(),
        lifelines: cx.iter().map(|&x| (x + dx, head_h, bottom)).collect(),
        heads,
        messages,
        notes,
        blocks,
    };
    for h in &mut out.heads {
        h.rect = h.rect.offset(dx, MARGIN);
    }
    for l in &mut out.lifelines {
        l.1 += MARGIN;
        l.2 += MARGIN;
    }
    for m in &mut out.messages {
        m.from_x += dx;
        m.to_x += dx;
        m.y += MARGIN;
        m.text_rect = m.text_rect.offset(dx, MARGIN);
    }
    for note in &mut out.notes {
        note.rect = note.rect.offset(dx, MARGIN);
    }
    for b in &mut out.blocks {
        b.rect = b.rect.offset(dx, MARGIN);
        for s in &mut b.sections {
            s.0 += MARGIN;
        }
    }
    out
}

// ---------------------------------------------------------------- pie

#[derive(Debug, Clone, PartialEq)]
pub struct PieSlice {
    pub label: String,
    pub value: f64,
    pub share: f64,
    /// Radians, clockwise from 12 o'clock.
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PieLayout {
    pub width: f32,
    pub height: f32,
    pub center: Pt,
    pub radius: f32,
    pub slices: Vec<PieSlice>,
    /// One row per slice: (swatch + text area).
    pub legend: Vec<Rect>,
}

pub fn layout_pie(pie: &Pie) -> PieLayout {
    let total: f64 = pie.slices.iter().map(|s| s.1).sum();
    let radius = 90.0;
    let mut a = 0.0f32;
    let slices = pie
        .slices
        .iter()
        .map(|(label, v)| {
            let share = if total > 0.0 { v / total } else { 0.0 };
            let start = a;
            a += (share as f32) * std::f32::consts::TAU;
            PieSlice {
                label: label.clone(),
                value: *v,
                share,
                start,
                end: a,
            }
        })
        .collect::<Vec<_>>();
    let lx = MARGIN + radius * 2.0 + 28.0;
    let row = 24.0;
    let legend_w = pie
        .slices
        .iter()
        .map(|(l, v)| {
            text_width(&format!(
                "{l}  100.0%{}",
                if pie.show_data {
                    format!(" ({v})")
                } else {
                    String::new()
                }
            )) + 26.0
        })
        .fold(0.0, f32::max);
    let rows_h = row * pie.slices.len() as f32;
    let height = (radius * 2.0).max(rows_h) + MARGIN * 2.0;
    let top = (height - rows_h) / 2.0;
    let legend = (0..pie.slices.len())
        .map(|i| Rect::new(lx, top + i as f32 * row, legend_w, row))
        .collect();
    PieLayout {
        width: (lx + legend_w + MARGIN).ceil(),
        height: height.ceil(),
        center: (MARGIN + radius, height / 2.0),
        radius,
        slices,
        legend,
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::{Diagram, parse};
    use super::*;

    fn flow(src: &str) -> (Flowchart, FlowLayout) {
        let Diagram::Flow(f) = parse(src).unwrap() else {
            panic!()
        };
        let l = layout_flow(&f);
        (f, l)
    }

    fn assert_no_overlaps(l: &FlowLayout) {
        for (i, a) in l.nodes.iter().enumerate() {
            assert!(a.rect.w > 0.0 && a.rect.h > 0.0);
            assert!(a.rect.x >= 0.0 && a.rect.y >= 0.0);
            assert!(
                a.rect.right() <= l.width + 0.5 && a.rect.bottom() <= l.height + 0.5,
                "{a:?} outside {}x{}",
                l.width,
                l.height
            );
            for b in &l.nodes[i + 1..] {
                assert!(!a.rect.overlaps(&b.rect), "{a:?} overlaps {b:?}");
            }
        }
    }

    /// The edge starts and ends on the borders of the boxes it connects.
    fn assert_edges_connect(l: &FlowLayout) {
        let rect = |e: EndRef| match e {
            EndRef::Node(n) => l.nodes.iter().find(|b| b.index == n).unwrap().rect,
            EndRef::Cluster(c) => l.clusters.iter().find(|b| b.index == c).unwrap().rect,
        };
        let on_border = |r: Rect, p: Pt| {
            let inside = p.0 >= r.x - 0.6
                && p.0 <= r.right() + 0.6
                && p.1 >= r.y - 0.6
                && p.1 <= r.bottom() + 0.6;
            let edge = (p.0 - r.x).abs() < 0.6
                || (p.0 - r.right()).abs() < 0.6
                || (p.1 - r.y).abs() < 0.6
                || (p.1 - r.bottom()).abs() < 0.6;
            inside && edge
        };
        for e in &l.edges {
            assert!(
                on_border(rect(e.from), e.curve[0]),
                "edge start off its source: {e:?}"
            );
            assert!(
                on_border(rect(e.to), e.curve[3]),
                "edge end off its target: {e:?}"
            );
        }
    }

    #[test]
    fn top_down_chain_flows_downwards() {
        let (_, l) = flow("graph TD\nA[开始] --> B[第二步] --> C[结束]");
        assert_no_overlaps(&l);
        assert_edges_connect(&l);
        let y: Vec<f32> = l.nodes.iter().map(|n| n.rect.y).collect();
        assert!(y[0] < y[1] && y[1] < y[2]);
        // Single chain lines up on one axis.
        assert!((l.nodes[0].rect.cx() - l.nodes[2].rect.cx()).abs() < 1.0);
    }

    #[test]
    fn left_right_and_reversed_directions() {
        let (_, lr) = flow("graph LR\nA --> B --> C");
        assert!(lr.nodes[0].rect.x < lr.nodes[1].rect.x && lr.nodes[1].rect.x < lr.nodes[2].rect.x);
        assert_edges_connect(&lr);
        let (_, rl) = flow("graph RL\nA --> B");
        assert!(rl.nodes[0].rect.x > rl.nodes[1].rect.x);
        let (_, bt) = flow("graph BT\nA --> B");
        assert!(bt.nodes[0].rect.y > bt.nodes[1].rect.y);
        assert_edges_connect(&bt);
    }

    #[test]
    fn branching_graph_with_cycle_and_labels() {
        let (_, l) = flow(
            "flowchart TD\n A[收到问题] --> B{要查资料吗?}\n B -->|要| C[搜索知识库]\n B -->|不要| D[直接回答]\n C --> E[整理答案]\n D --> E\n E --> F((完成))\n E -.->|不满意| A\n F --> F",
        );
        assert_no_overlaps(&l);
        assert_edges_connect(&l);
        for e in &l.edges {
            if let Some(r) = e.label_rect {
                assert!(r.right() <= l.width + 0.5 && r.bottom() <= l.height + 0.5);
                for n in &l.nodes {
                    if e.from != e.to {
                        assert!(
                            !r.overlaps(&n.rect),
                            "label {:?} sits on node {:?}",
                            e.label,
                            n.label
                        );
                    }
                }
            }
        }
        let c = &l.nodes[2].rect;
        let d = &l.nodes[3].rect;
        assert!((c.y - d.y).abs() < 1.0, "siblings share a rank");
    }

    #[test]
    fn subgraphs_contain_their_nodes_and_do_not_overlap() {
        let (f, l) = flow(
            "graph LR\n subgraph UI[桌面窗口]\n  W[聊天] --> M[图表]\n end\n subgraph D[后台]\n  direction TB\n  S[检索] --> E[向量]\n  S --> K[关键词]\n end\n X[外部] --> W\n M --> S\n D --> Z[(数据库)]",
        );
        assert_no_overlaps(&l);
        assert_edges_connect(&l);
        let cr = |id: &str| {
            l.clusters
                .iter()
                .find(|c| f.clusters[c.index].id == id)
                .unwrap()
                .rect
        };
        let nr = |id: &str| {
            l.nodes
                .iter()
                .find(|n| f.nodes[n.index].id == id)
                .unwrap()
                .rect
        };
        for (c, n) in [("UI", "W"), ("UI", "M"), ("D", "S"), ("D", "E"), ("D", "K")] {
            assert!(cr(c).contains(&nr(n)), "{n} outside {c}");
        }
        assert!(!cr("UI").overlaps(&cr("D")));
        for n in ["X", "Z"] {
            assert!(!cr("UI").overlaps(&nr(n)) && !cr("D").overlaps(&nr(n)));
        }
        // `direction TB` inside the LR chart stacks S above E/K.
        assert!(nr("S").bottom() <= nr("E").y);
    }

    #[test]
    fn wide_graph_rank_never_overlaps() {
        let mut src = String::from("graph TD\nroot[根]\n");
        for i in 0..12 {
            src.push_str(&format!("root --> n{i}[第 {i} 个比较长的节点名字]\n"));
        }
        let (_, l) = flow(&src);
        assert_no_overlaps(&l);
        assert_edges_connect(&l);
        let root = l.nodes[0].rect;
        let kids: Vec<f32> = l.nodes[1..].iter().map(|n| n.rect.cx()).collect();
        let mid = (kids.iter().cloned().fold(f32::INFINITY, f32::min)
            + kids.iter().cloned().fold(f32::NEG_INFINITY, f32::max))
            / 2.0;
        assert!((root.cx() - mid).abs() < 2.0, "root centered over children");
    }

    #[test]
    fn state_layout() {
        let (_, l) = flow(
            "stateDiagram-v2\n [*] --> 草稿\n 草稿 --> 审核 : 提交\n state 审核 {\n  [*] --> 等待\n  等待 --> 通过\n }\n 审核 --> [*]",
        );
        assert_no_overlaps(&l);
        assert_edges_connect(&l);
    }

    #[test]
    fn edges_both_ways_between_two_boxes_keep_labels_apart() {
        let (_, l) = flow("stateDiagram-v2\n 草稿 --> 审核中 : 提交\n 审核中 --> 草稿 : 退回");
        assert_edges_connect(&l);
        let a = l.edges[0].label_rect.unwrap();
        let b = l.edges[1].label_rect.unwrap();
        assert!(!a.overlaps(&b), "{a:?} vs {b:?}");
        assert_ne!(l.edges[0].curve[1], l.edges[1].curve[2]);
    }

    #[test]
    fn sequence_layout_orders_rows_and_frames_blocks() {
        let Diagram::Sequence(s) = parse(
            "sequenceDiagram\n participant U as 用户\n participant A as 助手\n participant D as 数据库\n U->>A: 一个很长很长很长的问题，需要多留些空间\n loop 每条资料\n  A->>D: 查\n  D-->>A: 结果\n  A->>A: 自己想想\n end\n Note left of U: 等待\n alt 有\n  A-->>U: 答案\n else 没有\n  A--xU: 抱歉\n end",
        )
        .unwrap() else {
            panic!()
        };
        let l = layout_sequence(&s);
        for w in l.heads.windows(2) {
            assert!(w[0].rect.right() < w[1].rect.x, "heads overlap");
        }
        for w in l.messages.windows(2) {
            assert!(w[0].y < w[1].y, "messages go down the page");
        }
        let long = &l.messages[0];
        assert!(long.text_rect.width_fits(long.from_x, long.to_x));
        assert!(l.notes[0].rect.x >= 0.0, "left note shifted into view");
        assert_eq!(l.blocks.len(), 2);
        let lp = &l.blocks[0];
        for m in &l.messages[1..4] {
            assert!(m.y > lp.rect.y && m.y < lp.rect.bottom());
        }
        assert_eq!(l.blocks[1].sections.len(), 1);
        for x in l.messages.iter().map(|m| m.text_rect.right()) {
            assert!(x <= l.width);
        }
        for (x, top, bottom) in &l.lifelines {
            assert!(*x > 0.0 && top < bottom && *bottom <= l.height);
        }
    }

    impl Rect {
        fn width_fits(&self, a: f32, b: f32) -> bool {
            self.x >= a.min(b) - 0.5 && self.right() <= a.max(b) + 0.5
        }
    }

    #[test]
    fn pie_angles_cover_the_circle() {
        let Diagram::Pie(p) = parse("pie\n\"a\": 1\n\"b\": 3").unwrap() else {
            panic!()
        };
        let l = layout_pie(&p);
        assert!((l.slices[0].share - 0.25).abs() < 1e-9);
        assert!((l.slices[1].end - std::f32::consts::TAU).abs() < 1e-4);
        assert!(l.legend.iter().all(|r| r.right() <= l.width));
    }

    #[test]
    fn text_width_is_wider_for_cjk() {
        assert!(text_width("中文") > text_width("ab"));
        assert_eq!(measure("", 100.0), (0.0, 0));
        assert_eq!(measure("一\n二", 100.0).1, 2);
        assert!(measure(&"字".repeat(40), 100.0).1 >= 5);
    }
}
