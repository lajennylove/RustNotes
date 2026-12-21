//! JSON Canvas (`.canvas`, spec at jsoncanvas.org, MIT): the model and
//! byte-exact edits. Moving or resizing a node rewrites only that node's
//! numbers; everything else in the file keeps its bytes, whatever the
//! formatting (Obsidian writes one node per line, tab-indented).

use serde_json::Value;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Text {
        text: String,
    },
    File {
        file: String,
        /// `#Heading` or `#^block`, as stored.
        subpath: Option<String>,
    },
    Link {
        url: String,
    },
    Group {
        label: Option<String>,
    },
    /// A type this version does not know; drawn as an empty box.
    Other {
        kind: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: Option<Color>,
}

impl Node {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x <= self.x + self.width && y <= self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    fn parse(s: Option<&str>) -> Option<Self> {
        match s? {
            "top" => Some(Side::Top),
            "right" => Some(Side::Right),
            "bottom" => Some(Side::Bottom),
            "left" => Some(Side::Left),
            _ => None,
        }
    }

    /// Unit vector pointing out of the node.
    pub fn normal(self) -> (f64, f64) {
        match self {
            Side::Top => (0.0, -1.0),
            Side::Right => (1.0, 0.0),
            Side::Bottom => (0.0, 1.0),
            Side::Left => (-1.0, 0.0),
        }
    }
}

/// A preset (`"1"` red, `"2"` orange, `"3"` yellow, `"4"` green, `"5"`
/// cyan, `"6"` purple) or a `#rrggbb` colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Preset(u8),
    Rgb(u32),
}

impl Color {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix('#') {
            let hex = match hex.len() {
                3 => hex.chars().flat_map(|c| [c, c]).collect(),
                6 => hex.to_string(),
                _ => return None,
            };
            return u32::from_str_radix(&hex, 16).ok().map(Color::Rgb);
        }
        match s.parse::<u8>() {
            Ok(n @ 1..=6) => Some(Color::Preset(n)),
            _ => None,
        }
    }

    /// The colour as `0xrrggbb`.
    pub fn rgb(self) -> u32 {
        match self {
            Color::Rgb(c) => c,
            Color::Preset(1) => 0xe5484d,
            Color::Preset(2) => 0xf2994a,
            Color::Preset(3) => 0xe2c044,
            Color::Preset(4) => 0x46a758,
            Color::Preset(5) => 0x3eb5c4,
            Color::Preset(_) => 0x8e6bd8,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub id: String,
    pub from: String,
    pub from_side: Option<Side>,
    pub from_arrow: bool,
    pub to: String,
    pub to_side: Option<Side>,
    pub to_arrow: bool,
    pub color: Option<Color>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Canvas {
    /// In file order, which is also drawing order (later on top).
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Byte ranges of each node's numbers, by node id.
    spans: HashMap<String, NodeSpans>,
}

#[derive(Debug, Clone, Default)]
struct NodeSpans {
    x: Option<Range<usize>>,
    y: Option<Range<usize>>,
    width: Option<Range<usize>>,
    height: Option<Range<usize>>,
}

/// Geometry to write for one node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Canvas {
    /// Parses a canvas file. An empty file is an empty canvas.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let doc: Value =
            serde_json::from_str(text).map_err(|e| format!("not a valid canvas file: {e}"))?;
        let s = |v: &Value, k: &str| v[k].as_str().map(str::to_string);
        let num = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
        let color = |v: &Value| v["color"].as_str().and_then(Color::parse);
        let nodes = doc["nodes"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|n| {
                        let kind = match n["type"].as_str()? {
                            "text" => NodeKind::Text {
                                text: s(n, "text").unwrap_or_default(),
                            },
                            "file" => NodeKind::File {
                                file: s(n, "file").unwrap_or_default(),
                                subpath: s(n, "subpath").filter(|p| !p.is_empty()),
                            },
                            "link" => NodeKind::Link {
                                url: s(n, "url").unwrap_or_default(),
                            },
                            "group" => NodeKind::Group {
                                label: s(n, "label").filter(|l| !l.is_empty()),
                            },
                            other => NodeKind::Other {
                                kind: other.to_string(),
                            },
                        };
                        Some(Node {
                            id: s(n, "id")?,
                            kind,
                            x: num(n, "x"),
                            y: num(n, "y"),
                            width: num(n, "width"),
                            height: num(n, "height"),
                            color: color(n),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let edges = doc["edges"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|e| {
                        Some(Edge {
                            id: s(e, "id")?,
                            from: s(e, "fromNode")?,
                            from_side: Side::parse(e["fromSide"].as_str()),
                            from_arrow: e["fromEnd"].as_str() == Some("arrow"),
                            to: s(e, "toNode")?,
                            to_side: Side::parse(e["toSide"].as_str()),
                            to_arrow: e["toEnd"].as_str() != Some("none"),
                            color: color(e),
                            label: s(e, "label").filter(|l| !l.is_empty()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            nodes,
            edges,
            spans: node_spans(text),
        })
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// The topmost node at a canvas point (groups only when nothing else is
    /// there, so cards inside a group stay reachable).
    pub fn node_at(&self, x: f64, y: f64) -> Option<&Node> {
        let mut hits = self.nodes.iter().rev().filter(|n| n.contains(x, y));
        let first = hits.next()?;
        if matches!(first.kind, NodeKind::Group { .. }) {
            let mut rest = self.nodes.iter().rev().filter(|n| n.contains(x, y));
            return rest
                .find(|n| !matches!(n.kind, NodeKind::Group { .. }))
                .or(Some(first));
        }
        Some(first)
    }

    /// The nodes that move with `id`: the node, and for a group every node
    /// wholly inside it (as in Obsidian).
    pub fn moving_with(&self, id: &str) -> Vec<String> {
        let Some(node) = self.node(id) else {
            return Vec::new();
        };
        let mut out = vec![node.id.clone()];
        if matches!(node.kind, NodeKind::Group { .. }) {
            for n in &self.nodes {
                let inside = n.x >= node.x
                    && n.y >= node.y
                    && n.x + n.width <= node.x + node.width
                    && n.y + n.height <= node.y + node.height;
                if n.id != node.id && inside {
                    out.push(n.id.clone());
                }
            }
        }
        out
    }

    /// The bounding box of all nodes: (min x, min y, max x, max y).
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        self.nodes.iter().fold(None, |acc, n| {
            let b = (n.x, n.y, n.x + n.width, n.y + n.height);
            Some(match acc {
                None => b,
                Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
            })
        })
    }

    /// `text` (the file this canvas was parsed from) with new geometry for
    /// some nodes. Only the changed numbers are rewritten, as integers.
    /// `None` if a node's numbers could not be found in the text.
    pub fn with_geometry(&self, text: &str, changes: &[(String, Geometry)]) -> Option<String> {
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for (id, g) in changes {
            let spans = self.spans.get(id)?;
            let old = self.node(id)?;
            for (span, new, before) in [
                (&spans.x, g.x, old.x),
                (&spans.y, g.y, old.y),
                (&spans.width, g.width, old.width),
                (&spans.height, g.height, old.height),
            ] {
                if new == before {
                    continue;
                }
                edits.push((span.clone()?, format!("{}", new.round() as i64)));
            }
        }
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        let mut out = text.to_string();
        for (range, value) in edits {
            out.replace_range(range, &value);
        }
        Some(out)
    }
}

/// Where an edge meets a node: the middle of `side`, or of the side facing
/// `toward` when the edge names none.
pub fn anchor(node: &Node, side: Option<Side>, toward: (f64, f64)) -> ((f64, f64), Side) {
    let side = side.unwrap_or_else(|| {
        let (cx, cy) = node.center();
        let (dx, dy) = (toward.0 - cx, toward.1 - cy);
        // Compare against the box's proportions so wide cards prefer sides.
        if dx.abs() * node.height >= dy.abs() * node.width {
            if dx >= 0.0 { Side::Right } else { Side::Left }
        } else if dy >= 0.0 {
            Side::Bottom
        } else {
            Side::Top
        }
    });
    let (cx, cy) = node.center();
    let point = match side {
        Side::Top => (cx, node.y),
        Side::Right => (node.x + node.width, cy),
        Side::Bottom => (cx, node.y + node.height),
        Side::Left => (node.x, cy),
    };
    (point, side)
}

/// Byte ranges of `x`, `y`, `width` and `height` in each object of the
/// top-level `nodes` array.
fn node_spans(text: &str) -> HashMap<String, NodeSpans> {
    let mut out = HashMap::new();
    let mut p = Scanner {
        b: text.as_bytes(),
        i: 0,
    };
    p.ws();
    if !p.eat(b'{') {
        return out;
    }
    loop {
        p.ws();
        let Some(key) = p.string() else { break };
        p.ws();
        if !p.eat(b':') {
            break;
        }
        p.ws();
        if key == "nodes" && p.peek() == Some(b'[') {
            p.i += 1;
            loop {
                p.ws();
                if p.eat(b']') {
                    break;
                }
                if p.peek() == Some(b'{') {
                    p.i += 1;
                    let mut id = None;
                    let mut spans = NodeSpans::default();
                    loop {
                        p.ws();
                        if p.eat(b'}') {
                            break;
                        }
                        let Some(k) = p.string() else { return out };
                        p.ws();
                        if !p.eat(b':') {
                            return out;
                        }
                        p.ws();
                        let start = p.i;
                        if k == "id" {
                            id = p.string();
                        } else if !p.skip_value() {
                            return out;
                        }
                        let range = Some(start..p.i);
                        match k.as_str() {
                            "x" => spans.x = range,
                            "y" => spans.y = range,
                            "width" => spans.width = range,
                            "height" => spans.height = range,
                            _ => {}
                        }
                        p.ws();
                        p.eat(b',');
                    }
                    if let Some(id) = id {
                        out.insert(id, spans);
                    }
                } else if !p.skip_value() {
                    return out;
                }
                p.ws();
                p.eat(b',');
            }
        } else if !p.skip_value() {
            break;
        }
        p.ws();
        if !p.eat(b',') {
            break;
        }
    }
    out
}

struct Scanner<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    /// A JSON string, unescaped.
    fn string(&mut self) -> Option<String> {
        let start = self.i;
        if !self.eat(b'"') {
            return None;
        }
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                b'\\' => self.i += 1,
                b'"' => {
                    let raw = std::str::from_utf8(self.b.get(start..self.i)?).ok()?;
                    return serde_json::from_str(raw).ok();
                }
                _ => {}
            }
        }
        None
    }

    fn skip_value(&mut self) -> bool {
        match self.peek() {
            Some(b'"') => self.string().is_some(),
            Some(open @ (b'{' | b'[')) => {
                let close = if open == b'{' { b'}' } else { b']' };
                self.i += 1;
                loop {
                    self.ws();
                    if self.eat(close) {
                        return true;
                    }
                    if open == b'{' {
                        if self.string().is_none() {
                            return false;
                        }
                        self.ws();
                        if !self.eat(b':') {
                            return false;
                        }
                        self.ws();
                    }
                    if !self.skip_value() {
                        return false;
                    }
                    self.ws();
                    self.eat(b',');
                }
            }
            Some(_) => {
                let start = self.i;
                while matches!(self.peek(), Some(c) if !matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
                {
                    self.i += 1;
                }
                self.i > start
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The layout Obsidian writes: tabs, one node or edge per line.
    const SAMPLE: &str = "{\n\t\"nodes\":[\n\t\t{\"id\":\"g\",\"type\":\"group\",\"x\":-20,\"y\":-60,\"width\":700,\"height\":400,\"label\":\"Plan\",\"color\":\"4\"},\n\t\t{\"id\":\"a\",\"type\":\"text\",\"text\":\"# Hi \\\"there\\\"\\n{x:1}\",\"x\":0,\"y\":0,\"width\":250,\"height\":60},\n\t\t{\"id\":\"b\",\"type\":\"file\",\"file\":\"Notes/B.md\",\"subpath\":\"#Part\",\"x\":400,\"y\":100.5,\"width\":250,\"height\":200,\"color\":\"#ff8800\"},\n\t\t{\"id\":\"c\",\"type\":\"link\",\"url\":\"https://example.com\",\"x\":900,\"y\":0,\"width\":300,\"height\":200}\n\t],\n\t\"edges\":[\n\t\t{\"id\":\"e\",\"fromNode\":\"a\",\"fromSide\":\"right\",\"toNode\":\"b\",\"toSide\":\"left\",\"label\":\"next\"},\n\t\t{\"id\":\"f\",\"fromNode\":\"b\",\"toNode\":\"c\",\"fromEnd\":\"arrow\",\"toEnd\":\"none\",\"color\":\"1\"}\n\t]\n}";

    #[test]
    fn reads_nodes_and_edges() {
        let c = Canvas::parse(SAMPLE).unwrap();
        assert_eq!(c.nodes.len(), 4);
        assert_eq!(
            c.nodes[1].kind,
            NodeKind::Text {
                text: "# Hi \"there\"\n{x:1}".into()
            }
        );
        assert_eq!(c.nodes[0].color, Some(Color::Preset(4)));
        assert_eq!(c.nodes[2].color, Some(Color::Rgb(0xff8800)));
        assert_eq!(
            c.nodes[2].kind,
            NodeKind::File {
                file: "Notes/B.md".into(),
                subpath: Some("#Part".into())
            }
        );
        let e = &c.edges[0];
        assert_eq!(
            (e.from_side, e.to_side, e.from_arrow, e.to_arrow),
            (Some(Side::Right), Some(Side::Left), false, true)
        );
        assert_eq!(e.label.as_deref(), Some("next"));
        let f = &c.edges[1];
        assert_eq!(
            (f.from_arrow, f.to_arrow, f.color),
            (true, false, Some(Color::Preset(1)))
        );
        assert_eq!(c.bounds(), Some((-20.0, -60.0, 1200.0, 340.0)));
        assert!(Canvas::parse("").unwrap().nodes.is_empty());
        assert!(Canvas::parse("{oops").is_err());
    }

    #[test]
    fn moves_rewrite_only_the_numbers() {
        let c = Canvas::parse(SAMPLE).unwrap();
        let g = |x, y, width, height| Geometry {
            x,
            y,
            width,
            height,
        };
        let out = c
            .with_geometry(SAMPLE, &[("a".into(), g(10.0, -5.0, 250.0, 60.0))])
            .unwrap();
        assert_eq!(
            out,
            SAMPLE.replace(
                "\"x\":0,\"y\":0,\"width\":250,\"height\":60",
                "\"x\":10,\"y\":-5,\"width\":250,\"height\":60"
            )
        );
        // An unchanged fractional value is kept as written.
        let out = c
            .with_geometry(SAMPLE, &[("b".into(), g(410.0, 100.5, 250.0, 200.0))])
            .unwrap();
        assert!(out.contains("\"x\":410,\"y\":100.5,"));
        assert_eq!(out, SAMPLE.replace("\"x\":400,", "\"x\":410,"));
        assert!(
            c.with_geometry(SAMPLE, &[("zz".into(), g(0.0, 0.0, 1.0, 1.0))])
                .is_none()
        );
    }

    #[test]
    fn groups_move_their_contents_and_hits_prefer_cards() {
        let c = Canvas::parse(SAMPLE).unwrap();
        assert_eq!(c.moving_with("g"), ["g", "a", "b"]);
        assert_eq!(c.moving_with("a"), ["a"]);
        assert_eq!(c.node_at(10.0, 10.0).map(|n| n.id.as_str()), Some("a"));
        assert_eq!(c.node_at(300.0, 300.0).map(|n| n.id.as_str()), Some("g"));
        assert_eq!(c.node_at(5000.0, 0.0), None);
    }

    #[test]
    fn anchors_face_the_other_node() {
        let c = Canvas::parse(SAMPLE).unwrap();
        let a = c.node("a").unwrap();
        assert_eq!(
            anchor(a, None, (1000.0, 30.0)),
            ((250.0, 30.0), Side::Right)
        );
        assert_eq!(anchor(a, None, (125.0, -500.0)), ((125.0, 0.0), Side::Top));
        assert_eq!(
            anchor(a, Some(Side::Bottom), (1000.0, 30.0)).0,
            (125.0, 60.0)
        );
    }
}
