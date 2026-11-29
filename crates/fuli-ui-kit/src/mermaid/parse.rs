//! Mermaid text → diagram model. Plain Rust, no GPUI, so it is unit-tested directly.
//!
//! Covered: `graph`/`flowchart` (TD/TB/BT/LR/RL, the common node shapes, `-->` `---`
//! `-.->` `==>` `--x` `--o` `<-->` with `|label|` or `-- label -->`, `&`, `subgraph`),
//! `sequenceDiagram` (participants/actors, `->>` `-->>` `->` `-->` `-x` `-)`, notes,
//! loop/alt/opt/par/critical/break/rect/box blocks, autonumber), `stateDiagram[-v2]`
//! (start/end, transitions with labels, composite states, choice/fork/join) and `pie`.
//! Styling statements (`classDef`, `style`, `click`, ...) are ignored. Anything else is
//! reported as unsupported so the caller can show the source instead of a wrong picture.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Diagram {
    Flow(Flowchart),
    Sequence(Sequence),
    Pie(Pie),
}

impl Diagram {
    /// Plain name shown above the picture.
    pub fn kind_label(&self) -> &'static str {
        match self {
            Diagram::Flow(f) if f.is_state => "状态图",
            Diagram::Flow(_) => "流程图",
            Diagram::Sequence(_) => "时序图",
            Diagram::Pie(_) => "饼图",
        }
    }
}

/// Why a block could not be drawn (kept short; shown only in tests and logs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub String);

type PResult<T> = Result<T, Unsupported>;

fn unsupported<T>(why: impl Into<String>) -> PResult<T> {
    Err(Unsupported(why.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    TopDown,
    BottomUp,
    LeftRight,
    RightLeft,
}

impl Dir {
    fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "TD" | "TB" => Dir::TopDown,
            "BT" => Dir::BottomUp,
            "LR" => Dir::LeftRight,
            "RL" => Dir::RightLeft,
            _ => return None,
        })
    }
    pub fn horizontal(self) -> bool {
        matches!(self, Dir::LeftRight | Dir::RightLeft)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Rect,
    Round,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    Diamond,
    Hexagon,
    Asym,
    /// State diagram `[*]` as a source.
    StartDot,
    /// State diagram `[*]` as a target.
    EndDot,
    /// State diagram fork/join.
    Bar,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: Shape,
    /// Innermost subgraph holding this node.
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    pub id: String,
    pub title: String,
    pub parent: Option<usize>,
    pub dir: Option<Dir>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EndRef {
    Node(usize),
    Cluster(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Solid,
    Dotted,
    Thick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    None,
    Arrow,
    Cross,
    Circle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowEdge {
    pub from: EndRef,
    pub to: EndRef,
    pub label: String,
    pub style: LineStyle,
    /// Marker at the target end.
    pub head: Head,
    /// Marker at the source end (`<-->`).
    pub tail: Head,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Flowchart {
    pub dir: Dir,
    pub nodes: Vec<FlowNode>,
    pub clusters: Vec<Cluster>,
    pub edges: Vec<FlowEdge>,
    /// Parsed from `stateDiagram`.
    pub is_state: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Participant {
    pub id: String,
    pub label: String,
    pub actor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqHead {
    /// `->>`
    Arrow,
    /// `->` (no head)
    Open,
    /// `-x`
    Cross,
    /// `-)`
    Async,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotePos {
    Left,
    Right,
    Over,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SeqItem {
    Message {
        from: usize,
        to: usize,
        text: String,
        dashed: bool,
        head: SeqHead,
    },
    Note {
        pos: NotePos,
        a: usize,
        b: Option<usize>,
        text: String,
    },
    /// `loop`, `alt`, `opt`, `par`, `critical`, `break`, `rect` (label may be empty).
    BlockStart {
        kind: String,
        label: String,
    },
    /// `else` / `and` / `option`.
    BlockSection {
        kind: String,
        label: String,
    },
    BlockEnd,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub title: Option<String>,
    pub participants: Vec<Participant>,
    pub items: Vec<SeqItem>,
    pub autonumber: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pie {
    pub title: Option<String>,
    pub show_data: bool,
    pub slices: Vec<(String, f64)>,
}

/// Parse one mermaid block (the text inside the fence).
pub fn parse(src: &str) -> PResult<Diagram> {
    let lines = content_lines(src);
    let Some((first, rest)) = lines.split_first() else {
        return unsupported("空的图");
    };
    let mut words = first.split_whitespace();
    let head = words.next().unwrap_or_default();
    match head {
        "graph" | "flowchart" | "flowchart-elk" => {
            let dir = match words.next() {
                None => Dir::TopDown,
                Some(d) => Dir::parse(d.trim_end_matches(';'))
                    .ok_or_else(|| Unsupported(format!("不认识的方向 {d}")))?,
            };
            parse_flow(dir, rest).map(Diagram::Flow)
        }
        "sequenceDiagram" => parse_sequence(rest).map(Diagram::Sequence),
        "stateDiagram" | "stateDiagram-v2" => parse_state(rest).map(Diagram::Flow),
        _ if head == "pie" || head.starts_with("pie") => parse_pie(first, rest).map(Diagram::Pie),
        other => unsupported(format!("暂不支持 {other}")),
    }
}

/// Lines without front matter, `%%` comments and blank lines.
fn content_lines(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = src.lines().peekable();
    // `---\n title: x\n---` front matter.
    if lines.peek().is_some_and(|l| l.trim() == "---") {
        lines.next();
        for l in lines.by_ref() {
            if l.trim() == "---" {
                break;
            }
        }
    }
    for l in lines {
        let t = l.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        out.push(t.to_string());
    }
    out
}

/// `<br>` → newline, strip quotes/backticks, decode the few entities people write.
pub fn clean_label(s: &str) -> String {
    let mut t = s.trim().to_string();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t = t[1..t.len() - 1].to_string();
    }
    if t.len() >= 2 && t.starts_with('`') && t.ends_with('`') {
        t = t[1..t.len() - 1].to_string();
    }
    for br in ["<br/>", "<br />", "<br>", "<BR>", "<BR/>", "\\n"] {
        t = t.replace(br, "\n");
    }
    t.replace("#quot;", "\"")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
}

fn starts_with_word(s: &str, word: &str) -> bool {
    s == word || (s.starts_with(word) && s[word.len()..].starts_with(|c: char| c.is_whitespace()))
}

// ---------------------------------------------------------------- flowchart

#[derive(Default)]
struct FlowBuilder {
    nodes: Vec<FlowNode>,
    index: HashMap<String, usize>,
    clusters: Vec<Cluster>,
    stack: Vec<usize>,
    /// Edges by endpoint name; resolved once all subgraph ids are known.
    edges: Vec<(String, String, String, LineStyle, Head, Head)>,
}

impl FlowBuilder {
    fn touch(&mut self, id: &str, shape: Option<(Shape, String)>) {
        let parent = self.stack.last().copied();
        let idx = match self.index.get(id) {
            Some(&i) => i,
            None => {
                self.nodes.push(FlowNode {
                    id: id.to_string(),
                    label: id.to_string(),
                    shape: Shape::Rect,
                    parent,
                });
                self.index.insert(id.to_string(), self.nodes.len() - 1);
                self.nodes.len() - 1
            }
        };
        // A node mentioned inside a subgraph moves into it (as mermaid does).
        if parent.is_some() && self.nodes[idx].parent.is_none() {
            self.nodes[idx].parent = parent;
        }
        if let Some((shape, label)) = shape {
            self.nodes[idx].shape = shape;
            self.nodes[idx].label = label;
        }
    }

    fn finish(self, dir: Dir, is_state: bool) -> PResult<Flowchart> {
        if !self.stack.is_empty() {
            return unsupported("subgraph 没有 end");
        }
        let cluster_of: HashMap<&str, usize> = self
            .clusters
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.as_str(), i))
            .collect();
        // Nodes whose name is really a subgraph are dropped; edges point at the box.
        let nodes: Vec<FlowNode> = self
            .nodes
            .into_iter()
            .filter(|n| !cluster_of.contains_key(n.id.as_str()))
            .collect();
        let node_of: HashMap<String, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        let resolve = |name: &str| -> PResult<EndRef> {
            if let Some(&c) = cluster_of.get(name) {
                return Ok(EndRef::Cluster(c));
            }
            node_of
                .get(name)
                .map(|&n| EndRef::Node(n))
                .ok_or_else(|| Unsupported(format!("找不到 {name}")))
        };
        let mut edges = Vec::new();
        for (a, b, label, style, head, tail) in &self.edges {
            edges.push(FlowEdge {
                from: resolve(a)?,
                to: resolve(b)?,
                label: label.clone(),
                style: *style,
                head: *head,
                tail: *tail,
            });
        }
        if nodes.is_empty() && self.clusters.is_empty() {
            return unsupported("图里没有内容");
        }
        Ok(Flowchart {
            dir,
            nodes,
            clusters: self.clusters,
            edges,
            is_state,
        })
    }
}

/// Split a line on `;` outside quotes and brackets.
fn split_statements(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            '[' | '(' | '{' if !quoted => depth += 1,
            ']' | ')' | '}' if !quoted => depth -= 1,
            ';' if !quoted && depth <= 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_flow(dir: Dir, lines: &[String]) -> PResult<Flowchart> {
    let mut b = FlowBuilder::default();
    for line in lines {
        for stmt in split_statements(line) {
            flow_statement(&mut b, &stmt)?;
        }
    }
    b.finish(dir, false)
}

fn flow_statement(b: &mut FlowBuilder, stmt: &str) -> PResult<()> {
    for ignored in [
        "classDef",
        "class",
        "style",
        "linkStyle",
        "click",
        "accTitle",
        "accDescr",
    ] {
        if starts_with_word(stmt, ignored) || stmt.starts_with(&format!("{ignored}:")) {
            return Ok(());
        }
    }
    if stmt == "end" {
        if b.stack.pop().is_none() {
            return unsupported("多余的 end");
        }
        return Ok(());
    }
    if starts_with_word(stmt, "direction") {
        let d = Dir::parse(stmt["direction".len()..].trim())
            .ok_or_else(|| Unsupported("不认识的方向".into()))?;
        if let Some(&c) = b.stack.last() {
            b.clusters[c].dir = Some(d);
        }
        return Ok(());
    }
    if starts_with_word(stmt, "subgraph") {
        let rest = stmt["subgraph".len()..].trim();
        let (id, title) = subgraph_header(rest, b.clusters.len());
        let parent = b.stack.last().copied();
        b.clusters.push(Cluster {
            id,
            title,
            parent,
            dir: None,
        });
        b.stack.push(b.clusters.len() - 1);
        return Ok(());
    }
    let chars: Vec<char> = stmt.chars().collect();
    let mut cur = Cursor { s: &chars, i: 0 };
    let mut sources = node_group(&mut cur, b)?;
    loop {
        cur.skip_ws();
        if cur.eof() {
            return Ok(());
        }
        let Some(edge) = parse_edge(&mut cur) else {
            return unsupported(format!("看不懂：{stmt}"));
        };
        let targets = node_group(&mut cur, b)?;
        for s in &sources {
            for t in &targets {
                b.edges.push((
                    s.clone(),
                    t.clone(),
                    edge.label.clone(),
                    edge.style,
                    edge.head,
                    edge.tail,
                ));
            }
        }
        sources = targets;
    }
}

fn subgraph_header(rest: &str, n: usize) -> (String, String) {
    if rest.is_empty() {
        return (format!("__subgraph_{n}"), String::new());
    }
    if rest.starts_with('"') {
        let t = clean_label(rest);
        return (t.clone(), t);
    }
    if let Some(open) = rest.find('[') {
        let id = rest[..open].trim().to_string();
        let title = clean_label(rest[open + 1..].trim_end().trim_end_matches(']'));
        return (id, title);
    }
    (rest.to_string(), clean_label(rest))
}

struct Cursor<'a> {
    s: &'a [char],
    i: usize,
}

impl Cursor<'_> {
    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }
    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.i += 1;
        }
    }
    fn starts_with(&self, pat: &str) -> bool {
        pat.chars().enumerate().all(|(k, c)| self.at(k) == Some(c))
    }
    fn find_from(&self, from: usize, pat: &str) -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (from..=self.s.len().saturating_sub(p.len())).find(|&k| self.s[k..k + p.len()] == p[..])
    }
    fn text(&self, a: usize, b: usize) -> String {
        self.s[a..b].iter().collect()
    }
}

fn is_id_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || (!c.is_ascii() && !c.is_whitespace())
}

fn node_id(cur: &mut Cursor) -> Option<String> {
    cur.skip_ws();
    let start = cur.i;
    while let Some(c) = cur.peek() {
        if is_id_char(c)
            || ((c == '-' || c == '.') && cur.at(1).is_some_and(|n| n.is_alphanumeric()))
        {
            cur.i += 1;
        } else {
            break;
        }
    }
    (cur.i > start).then(|| cur.text(start, cur.i))
}

const SHAPES: &[(&str, &str, Shape)] = &[
    ("(((", ")))", Shape::Circle),
    ("([", "])", Shape::Stadium),
    ("[[", "]]", Shape::Subroutine),
    ("[(", ")]", Shape::Cylinder),
    ("((", "))", Shape::Circle),
    ("{{", "}}", Shape::Hexagon),
    ("[/", "]", Shape::Rect),
    ("[\\", "]", Shape::Rect),
    ("[", "]", Shape::Rect),
    ("(", ")", Shape::Round),
    ("{", "}", Shape::Diamond),
    (">", "]", Shape::Asym),
];

fn node_shape(cur: &mut Cursor) -> PResult<Option<(Shape, String)>> {
    for (open, close, shape) in SHAPES {
        if !cur.starts_with(open) {
            continue;
        }
        let body_start = cur.i + open.chars().count();
        let end = if cur.s.get(body_start) == Some(&'"') {
            let q = cur
                .find_from(body_start + 1, "\"")
                .ok_or_else(|| Unsupported("引号没闭合".into()))?;
            cur.find_from(q + 1, close)
        } else {
            cur.find_from(body_start, close)
        }
        .ok_or_else(|| Unsupported(format!("{open} 没闭合")))?;
        let mut label = cur.text(body_start, end);
        if open.starts_with("[/") || open.starts_with("[\\") {
            label = label.trim_end_matches(['/', '\\']).to_string();
        }
        cur.i = end + close.chars().count();
        return Ok(Some((*shape, clean_label(&label))));
    }
    Ok(None)
}

fn node_group(cur: &mut Cursor, b: &mut FlowBuilder) -> PResult<Vec<String>> {
    let mut ids = Vec::new();
    loop {
        let Some(id) = node_id(cur) else {
            return unsupported("缺少节点");
        };
        if id == "end" || id == "subgraph" {
            return unsupported("节点不能叫 end");
        }
        let shape = node_shape(cur)?;
        // `:::className`
        if cur.starts_with(":::") {
            cur.i += 3;
            let _ = node_id(cur);
        }
        b.touch(&id, shape);
        ids.push(id);
        cur.skip_ws();
        if cur.peek() == Some('&') {
            cur.i += 1;
            continue;
        }
        return Ok(ids);
    }
}

struct EdgeSpec {
    label: String,
    style: LineStyle,
    head: Head,
    tail: Head,
}

fn line_run(cur: &mut Cursor) -> String {
    let start = cur.i;
    while cur.peek().is_some_and(|c| matches!(c, '-' | '=' | '.')) {
        cur.i += 1;
    }
    cur.text(start, cur.i)
}

fn head_mark(cur: &mut Cursor) -> Head {
    match cur.peek() {
        Some('>') => {
            cur.i += 1;
            Head::Arrow
        }
        Some(c @ ('x' | 'o')) if !cur.at(1).is_some_and(is_id_char) => {
            cur.i += 1;
            if c == 'x' { Head::Cross } else { Head::Circle }
        }
        _ => Head::None,
    }
}

fn style_of(run: &str) -> LineStyle {
    if run.contains('=') {
        LineStyle::Thick
    } else if run.contains('.') {
        LineStyle::Dotted
    } else {
        LineStyle::Solid
    }
}

fn parse_edge(cur: &mut Cursor) -> Option<EdgeSpec> {
    cur.skip_ws();
    let start = cur.i;
    let tail_mark = match cur.peek() {
        Some('<') => {
            cur.i += 1;
            Some(Head::Arrow)
        }
        Some(c @ ('x' | 'o')) if matches!(cur.at(1), Some('-' | '=')) => {
            cur.i += 1;
            Some(if c == 'x' { Head::Cross } else { Head::Circle })
        }
        _ => None,
    };
    let mut run = line_run(cur);
    if run.chars().count() < 2 {
        cur.i = start;
        return None;
    }
    let mut head = head_mark(cur);
    let mut label = String::new();
    // `-- text -->`, `-. text .->`, `== text ==>`
    if head == Head::None
        && matches!(run.as_str(), "--" | "-." | "==")
        && cur.peek().is_some_and(char::is_whitespace)
    {
        let mut k = cur.i;
        let closer = loop {
            if k >= cur.s.len() {
                break None;
            }
            if matches!(cur.s[k], '-' | '=' | '.')
                && cur.s[k - 1].is_whitespace()
                && matches!(cur.s.get(k + 1), Some('-' | '=' | '.' | '>'))
            {
                break Some(k);
            }
            k += 1;
        };
        if let Some(k) = closer {
            label = clean_label(&cur.text(cur.i, k));
            cur.i = k;
            let close_run = line_run(cur);
            run.push_str(&close_run);
            head = head_mark(cur);
        }
    }
    cur.skip_ws();
    if cur.peek() == Some('|') {
        let end = cur.find_from(cur.i + 1, "|")?;
        label = clean_label(&cur.text(cur.i + 1, end));
        cur.i = end + 1;
    }
    let tail = match tail_mark {
        Some(t) if head != Head::None => t,
        Some(t) => {
            // `<--` alone: an arrow pointing back at the source.
            head = Head::None;
            t
        }
        None => Head::None,
    };
    Some(EdgeSpec {
        label,
        style: style_of(&run),
        head,
        tail,
    })
}

// ---------------------------------------------------------------- state diagram

fn parse_state(lines: &[String]) -> PResult<Flowchart> {
    let mut b = FlowBuilder::default();
    let mut dir = Dir::TopDown;
    let mut descs: HashMap<String, Vec<String>> = HashMap::new();
    let scope_key = |b: &FlowBuilder| b.stack.last().map(|c| c.to_string()).unwrap_or_default();
    for raw in lines {
        let line = raw.as_str();
        if starts_with_word(line, "classDef")
            || starts_with_word(line, "class")
            || starts_with_word(line, "style")
            || line.starts_with("accTitle")
            || line.starts_with("accDescr")
        {
            continue;
        }
        if starts_with_word(line, "note") || line == "--" {
            return unsupported("状态图里的注释和并行区暂不支持");
        }
        if starts_with_word(line, "direction") {
            let d = Dir::parse(line["direction".len()..].trim())
                .ok_or_else(|| Unsupported("不认识的方向".into()))?;
            match b.stack.last() {
                Some(&c) => b.clusters[c].dir = Some(d),
                None => dir = d,
            }
            continue;
        }
        if line == "}" {
            if b.stack.pop().is_none() {
                return unsupported("多余的 }");
            }
            continue;
        }
        if starts_with_word(line, "state") {
            let rest = line["state".len()..].trim();
            if let Some(body) = rest.strip_suffix('{') {
                let id = body.trim().trim_matches('"').to_string();
                let (id, title) = match id.split_once(" as ") {
                    Some((t, i)) => (i.trim().to_string(), clean_label(t)),
                    None => (id.clone(), id),
                };
                let parent = b.stack.last().copied();
                b.clusters.push(Cluster {
                    id,
                    title,
                    parent,
                    dir: None,
                });
                b.stack.push(b.clusters.len() - 1);
            } else if let Some((name, kind)) = rest.split_once("<<") {
                let shape = match kind.trim_end_matches(">>").trim() {
                    "choice" => Shape::Diamond,
                    "fork" | "join" => Shape::Bar,
                    other => return unsupported(format!("不认识的状态 {other}")),
                };
                b.touch(name.trim(), Some((shape, String::new())));
            } else if rest.starts_with('"') {
                let Some((desc, id)) = rest.rsplit_once(" as ") else {
                    return unsupported("state 写法不对");
                };
                b.touch(id.trim(), Some((Shape::Round, clean_label(desc))));
            } else if let Some((id, desc)) = rest.split_once(" as ") {
                b.touch(desc.trim(), Some((Shape::Round, clean_label(id))));
            } else {
                b.touch(rest, Some((Shape::Round, rest.to_string())));
            }
            continue;
        }
        if let Some(arrow) = line.find("-->") {
            let from = line[..arrow].trim();
            let (to, label) = match line[arrow + 3..].split_once(':') {
                Some((t, l)) => (t.trim(), clean_label(l)),
                None => (line[arrow + 3..].trim(), String::new()),
            };
            if from.is_empty() || to.is_empty() {
                return unsupported("箭头两边要有状态");
            }
            let scope = scope_key(&b);
            let from = state_ref(&mut b, from, true, &scope)?;
            let to = state_ref(&mut b, to, false, &scope)?;
            b.edges
                .push((from, to, label, LineStyle::Solid, Head::Arrow, Head::None));
            continue;
        }
        if let Some((id, desc)) = line.split_once(':') {
            let id = id.trim();
            if id.is_empty() || id.contains(char::is_whitespace) {
                return unsupported(format!("看不懂：{line}"));
            }
            state_ref(&mut b, id, true, "")?;
            descs
                .entry(id.to_string())
                .or_default()
                .push(clean_label(desc));
            continue;
        }
        if !line.contains(char::is_whitespace) && !line.contains(['{', '}', '[', '(']) {
            state_ref(&mut b, line, true, "")?;
            continue;
        }
        return unsupported(format!("看不懂：{line}"));
    }
    for (id, lines) in descs {
        if let Some(&i) = b.index.get(&id) {
            b.nodes[i].label = lines.join("\n");
        }
    }
    b.finish(dir, true)
}

fn state_ref(b: &mut FlowBuilder, name: &str, as_source: bool, scope: &str) -> PResult<String> {
    let name = name.trim_end_matches(|c: char| c == ':' || c.is_whitespace());
    if name == "[*]" {
        let (id, shape) = if as_source {
            (format!("__start_{scope}"), Shape::StartDot)
        } else {
            (format!("__end_{scope}"), Shape::EndDot)
        };
        b.touch(&id, Some((shape, String::new())));
        return Ok(id);
    }
    if name.is_empty() || name.contains(char::is_whitespace) || name.contains(['[', '{', '(']) {
        return unsupported(format!("状态名看不懂：{name}"));
    }
    let known = b.index.contains_key(name);
    b.touch(name, None);
    if !known {
        let i = b.index[name];
        b.nodes[i].shape = Shape::Round;
    }
    Ok(name.to_string())
}

// ---------------------------------------------------------------- sequence diagram

const SEQ_ARROWS: &[(&str, bool, SeqHead)] = &[
    ("-->>", true, SeqHead::Arrow),
    ("->>", false, SeqHead::Arrow),
    ("--x", true, SeqHead::Cross),
    ("-x", false, SeqHead::Cross),
    ("--)", true, SeqHead::Async),
    ("-)", false, SeqHead::Async),
    ("-->", true, SeqHead::Open),
    ("->", false, SeqHead::Open),
];

fn seq_participant(seq: &mut Sequence, id: &str) -> PResult<usize> {
    let id = id.trim();
    if id.is_empty() {
        return unsupported("缺少参与者");
    }
    if let Some(i) = seq.participants.iter().position(|p| p.id == id) {
        return Ok(i);
    }
    seq.participants.push(Participant {
        id: id.to_string(),
        label: clean_label(id),
        actor: false,
    });
    Ok(seq.participants.len() - 1)
}

const BLOCK_START: &[&str] = &["loop", "alt", "opt", "par", "critical", "break", "rect"];
const BLOCK_SECTION: &[&str] = &["else", "and", "option"];

fn parse_sequence(lines: &[String]) -> PResult<Sequence> {
    let mut seq = Sequence {
        title: None,
        participants: Vec::new(),
        items: Vec::new(),
        autonumber: false,
    };
    // true = a drawn block, false = `box` (only groups participants).
    let mut open: Vec<bool> = Vec::new();
    let part = seq_participant;
    for raw in lines {
        let line = raw.as_str();
        let lower = line.to_ascii_lowercase();
        if line == "autonumber" || starts_with_word(line, "autonumber") {
            seq.autonumber = true;
            continue;
        }
        if starts_with_word(line, "title") || line.starts_with("title:") {
            seq.title = Some(clean_label(line[5..].trim_start_matches(':')));
            continue;
        }
        if line.starts_with("accTitle") || line.starts_with("accDescr") {
            continue;
        }
        let decl = ["participant", "actor", "create participant", "create actor"]
            .iter()
            .find(|w| starts_with_word(line, w));
        if let Some(w) = decl {
            let rest = line[w.len()..].trim();
            let (id, label) = match rest.split_once(" as ") {
                Some((id, label)) => (id.trim(), clean_label(label)),
                None => (rest, clean_label(rest)),
            };
            let id = id.trim_matches('"');
            let i = part(&mut seq, id)?;
            seq.participants[i].label = label;
            seq.participants[i].actor = w.ends_with("actor");
            continue;
        }
        if starts_with_word(line, "activate") || starts_with_word(line, "deactivate") {
            let id = line.split_whitespace().nth(1).unwrap_or_default();
            part(&mut seq, id)?;
            continue;
        }
        if starts_with_word(line, "destroy") {
            continue;
        }
        if starts_with_word(&lower, "note") {
            let rest = line[4..].trim();
            let lower_rest = rest.to_ascii_lowercase();
            let (pos, after) = if lower_rest.starts_with("left of") {
                (NotePos::Left, &rest[7..])
            } else if lower_rest.starts_with("right of") {
                (NotePos::Right, &rest[8..])
            } else if lower_rest.starts_with("over") {
                (NotePos::Over, &rest[4..])
            } else {
                return unsupported("注释位置看不懂");
            };
            let Some((who, text)) = after.split_once(':') else {
                return unsupported("注释缺少冒号");
            };
            let mut who = who.split(',');
            let a = part(&mut seq, who.next().unwrap_or_default())?;
            let b = match who.next() {
                Some(x) => Some(part(&mut seq, x)?),
                None => None,
            };
            seq.items.push(SeqItem::Note {
                pos,
                a,
                b,
                text: clean_label(text),
            });
            continue;
        }
        if line == "end" {
            match open.pop() {
                Some(true) => seq.items.push(SeqItem::BlockEnd),
                Some(false) => {}
                None => return unsupported("多余的 end"),
            }
            continue;
        }
        if starts_with_word(line, "box") || line == "box" {
            open.push(false);
            continue;
        }
        if let Some(kind) = BLOCK_START.iter().find(|k| starts_with_word(line, k)) {
            let label = if *kind == "rect" {
                String::new()
            } else {
                clean_label(&line[kind.len()..])
            };
            open.push(true);
            seq.items.push(SeqItem::BlockStart {
                kind: kind.to_string(),
                label,
            });
            continue;
        }
        if let Some(kind) = BLOCK_SECTION.iter().find(|k| starts_with_word(line, k)) {
            if open.last() != Some(&true) {
                return unsupported(format!("{kind} 不在块里"));
            }
            seq.items.push(SeqItem::BlockSection {
                kind: kind.to_string(),
                label: clean_label(&line[kind.len()..]),
            });
            continue;
        }
        // Message: `A->>B: text`
        let (head_part, text) = match line.split_once(':') {
            Some((h, t)) => (h, clean_label(t)),
            None => (line, String::new()),
        };
        let found = head_part.char_indices().find_map(|(i, _)| {
            SEQ_ARROWS
                .iter()
                .find(|(tok, _, _)| head_part[i..].starts_with(tok))
                .map(|a| (i, *a))
        });
        let Some((at, (tok, dashed, head))) = found else {
            return unsupported(format!("看不懂：{line}"));
        };
        let from = part(&mut seq, &head_part[..at])?;
        let to_name = head_part[at + tok.len()..].trim_start_matches(['+', '-']);
        let to = part(&mut seq, to_name)?;
        seq.items.push(SeqItem::Message {
            from,
            to,
            text,
            dashed,
            head,
        });
    }
    if !open.is_empty() {
        return unsupported("块没有 end");
    }
    if seq.participants.is_empty() {
        return unsupported("没有参与者");
    }
    Ok(seq)
}

// ---------------------------------------------------------------- pie

fn parse_pie(first: &str, rest: &[String]) -> PResult<Pie> {
    let mut pie = Pie {
        title: None,
        show_data: false,
        slices: Vec::new(),
    };
    let mut header = first["pie".len()..].trim();
    if starts_with_word(header, "showData") {
        pie.show_data = true;
        header = header["showData".len()..].trim();
    }
    if starts_with_word(header, "title") {
        pie.title = Some(clean_label(&header[5..]));
    } else if !header.is_empty() {
        return unsupported("pie 开头看不懂");
    }
    for line in rest {
        if starts_with_word(line, "title") {
            pie.title = Some(clean_label(&line[5..]));
            continue;
        }
        if line == "showData" {
            pie.show_data = true;
            continue;
        }
        if line.starts_with("accTitle") || line.starts_with("accDescr") {
            continue;
        }
        let Some((label, value)) = line.rsplit_once(':') else {
            return unsupported(format!("看不懂：{line}"));
        };
        let v: f64 = value
            .trim()
            .parse()
            .map_err(|_| Unsupported(format!("不是数字：{value}")))?;
        if !v.is_finite() || v < 0.0 {
            return unsupported("饼图的数不能是负数");
        }
        pie.slices.push((clean_label(label), v));
    }
    if pie.slices.iter().all(|(_, v)| *v <= 0.0) {
        return unsupported("饼图没有数据");
    }
    Ok(pie)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(src: &str) -> Flowchart {
        match parse(src).unwrap() {
            Diagram::Flow(f) => f,
            other => panic!("not a flowchart: {other:?}"),
        }
    }

    fn label(f: &Flowchart, r: EndRef) -> &str {
        match r {
            EndRef::Node(i) => &f.nodes[i].id,
            EndRef::Cluster(c) => &f.clusters[c].id,
        }
    }

    #[test]
    fn flowchart_shapes_and_edge_styles() {
        let f = flow(
            "graph LR\n  A[开始] --> B(处理)\n  B -.-> C{判断?}\n  C ==>|是| D((完成))\n  C ---|否| E([重试])\n  E --x A\n  F[[子程序]] <--> G[(库)]\n  H{{六边}} --o I>旗]",
        );
        assert_eq!(f.dir, Dir::LeftRight);
        let shape = |id: &str| f.nodes.iter().find(|n| n.id == id).unwrap().shape;
        assert_eq!(shape("A"), Shape::Rect);
        assert_eq!(shape("B"), Shape::Round);
        assert_eq!(shape("C"), Shape::Diamond);
        assert_eq!(shape("D"), Shape::Circle);
        assert_eq!(shape("E"), Shape::Stadium);
        assert_eq!(shape("F"), Shape::Subroutine);
        assert_eq!(shape("G"), Shape::Cylinder);
        assert_eq!(shape("H"), Shape::Hexagon);
        assert_eq!(shape("I"), Shape::Asym);
        assert_eq!(f.nodes[0].label, "开始");
        let e = &f.edges;
        assert_eq!(e.len(), 7);
        assert_eq!((e[0].style, e[0].head), (LineStyle::Solid, Head::Arrow));
        assert_eq!((e[1].style, e[1].head), (LineStyle::Dotted, Head::Arrow));
        assert_eq!((e[2].style, e[2].label.as_str()), (LineStyle::Thick, "是"));
        assert_eq!((e[3].head, e[3].label.as_str()), (Head::None, "否"));
        assert_eq!(e[4].head, Head::Cross);
        assert_eq!((e[5].head, e[5].tail), (Head::Arrow, Head::Arrow));
        assert_eq!(e[6].head, Head::Circle);
    }

    #[test]
    fn inline_labels_chains_and_ampersands() {
        let f =
            flow("flowchart TD\nA -- 发送 --> B --> C\nA -. 也许 .-> C\nA & B --> D;D == 重 ==> E");
        assert_eq!(f.dir, Dir::TopDown);
        let pairs: Vec<(String, String, String)> = f
            .edges
            .iter()
            .map(|e| {
                (
                    label(&f, e.from).into(),
                    label(&f, e.to).into(),
                    e.label.clone(),
                )
            })
            .collect();
        assert!(pairs.contains(&("A".into(), "B".into(), "发送".into())));
        assert!(pairs.contains(&("B".into(), "C".into(), "".into())));
        assert!(pairs.contains(&("A".into(), "C".into(), "也许".into())));
        assert!(pairs.contains(&("A".into(), "D".into(), "".into())));
        assert!(pairs.contains(&("B".into(), "D".into(), "".into())));
        let thick = f.edges.iter().find(|e| e.label == "重").unwrap();
        assert_eq!(thick.style, LineStyle::Thick);
        let dotted = f.edges.iter().find(|e| e.label == "也许").unwrap();
        assert_eq!(dotted.style, LineStyle::Dotted);
    }

    #[test]
    fn subgraphs_hold_nodes_and_can_be_edge_targets() {
        let f = flow(
            "graph TB\n  subgraph 前端[界面层]\n    direction LR\n    U[窗口] --> K[组件]\n  end\n  subgraph back\n    S[服务]\n  end\n  K --> S\n  back --> DB[(数据库)]\n  classDef hot fill:#f00\n  class S hot\n  style U fill:#fff",
        );
        assert_eq!(f.clusters.len(), 2);
        assert_eq!(f.clusters[0].title, "界面层");
        assert_eq!(f.clusters[0].dir, Some(Dir::LeftRight));
        let parent = |id: &str| f.nodes.iter().find(|n| n.id == id).unwrap().parent;
        assert_eq!(parent("U"), Some(0));
        assert_eq!(parent("S"), Some(1));
        assert_eq!(parent("DB"), None);
        assert!(f.nodes.iter().all(|n| n.id != "back"));
        assert!(f.edges.iter().any(|e| e.from == EndRef::Cluster(1)));
    }

    #[test]
    fn labels_clean_br_quotes() {
        let f = flow("graph TD\nA[\"第一行<br/>第二行\"] --> B[\"含 [括号] 的\"]");
        assert_eq!(f.nodes[0].label, "第一行\n第二行");
        assert_eq!(f.nodes[1].label, "含 [括号] 的");
    }

    #[test]
    fn sequence_messages_notes_and_blocks() {
        let src = "sequenceDiagram\n  autonumber\n  participant U as 用户\n  actor A as 助手\n  U->>A: 提问\n  A-->>U: 回答\n  Note over U,A: 一来一回\n  loop 每天\n    A->>+DB: 备份\n    DB-->>-A: 完成\n  end\n  alt 成功\n    A->>U: 好了\n  else 失败\n    A-xU: 出错\n  end\n  Note right of DB: 只读";
        let Diagram::Sequence(s) = parse(src).unwrap() else {
            panic!()
        };
        assert!(s.autonumber);
        assert_eq!(s.participants.len(), 3);
        assert_eq!(s.participants[0].label, "用户");
        assert!(s.participants[1].actor);
        assert_eq!(s.participants[2].id, "DB");
        let msgs: Vec<_> = s
            .items
            .iter()
            .filter_map(|i| match i {
                SeqItem::Message {
                    from,
                    to,
                    dashed,
                    head,
                    text,
                } => Some((*from, *to, *dashed, *head, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(msgs[0], (0, 1, false, SeqHead::Arrow, "提问".into()));
        assert_eq!(msgs[1], (1, 0, true, SeqHead::Arrow, "回答".into()));
        assert_eq!(msgs[2].1, 2);
        assert_eq!(msgs[5].3, SeqHead::Cross);
        let starts = s
            .items
            .iter()
            .filter(|i| matches!(i, SeqItem::BlockStart { .. }))
            .count();
        let ends = s
            .items
            .iter()
            .filter(|i| matches!(i, SeqItem::BlockEnd))
            .count();
        assert_eq!((starts, ends), (2, 2));
        assert!(s.items.iter().any(|i| matches!(
            i,
            SeqItem::Note {
                pos: NotePos::Over,
                b: Some(1),
                ..
            }
        )));
    }

    #[test]
    fn state_diagram_becomes_a_flowchart() {
        let src = "stateDiagram-v2\n  [*] --> 草稿\n  草稿 --> 审核 : 提交\n  state 审核 {\n    [*] --> 等待\n    等待 --> 通过\n  }\n  state check <<choice>>\n  审核 --> check\n  check --> [*]\n  草稿 : 还没发出去";
        let f = flow(src);
        assert!(f.is_state);
        assert_eq!(f.clusters.len(), 1);
        assert!(
            f.nodes
                .iter()
                .any(|n| n.shape == Shape::StartDot && n.parent.is_none())
        );
        assert!(
            f.nodes
                .iter()
                .any(|n| n.shape == Shape::StartDot && n.parent == Some(0))
        );
        assert!(f.nodes.iter().any(|n| n.shape == Shape::EndDot));
        assert_eq!(
            f.nodes.iter().find(|n| n.id == "check").unwrap().shape,
            Shape::Diamond
        );
        assert_eq!(
            f.nodes.iter().find(|n| n.id == "草稿").unwrap().label,
            "还没发出去"
        );
        assert!(
            f.edges
                .iter()
                .any(|e| e.label == "提交" && e.to == EndRef::Cluster(0))
        );
    }

    #[test]
    fn pie_slices() {
        let Diagram::Pie(p) =
            parse("pie showData title 时间花在哪\n \"写代码\" : 42\n \"开会\" : 18.5").unwrap()
        else {
            panic!()
        };
        assert!(p.show_data);
        assert_eq!(p.title.as_deref(), Some("时间花在哪"));
        assert_eq!(
            p.slices,
            vec![("写代码".into(), 42.0), ("开会".into(), 18.5)]
        );
    }

    #[test]
    fn unsupported_input_is_reported_not_guessed() {
        for src in [
            "",
            "gantt\n  title x",
            "classDiagram\n A <|-- B",
            "graph TD\n A --> ",
            "graph TD\n A[没闭合 --> B",
            "graph TD\n subgraph x\n A",
            "graph TD\n A@{ shape: rect } --> B",
            "sequenceDiagram\n loop x\n A->>B: y",
            "sequenceDiagram\n 这一行不是消息",
            "stateDiagram-v2\n note right of A: x",
            "pie\n \"a\" : -1",
            "pie\n \"a\" : 很多",
            "graph XY\n A-->B",
        ] {
            assert!(parse(src).is_err(), "should be unsupported: {src:?}");
        }
    }

    #[test]
    fn comments_front_matter_and_hyphenated_ids() {
        let f = flow("---\ntitle: 测试\n---\ngraph TD\n%% 注释\nstep-1 --> step-2\nA-->B");
        assert!(f.nodes.iter().any(|n| n.id == "step-1"));
        assert!(f.nodes.iter().any(|n| n.id == "step-2"));
        assert_eq!(f.edges.len(), 2);
    }
}
