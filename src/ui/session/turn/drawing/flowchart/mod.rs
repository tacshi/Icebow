//! Flowcharts written in Mermaid's syntax (```` ```mermaid ````): read, laid out and turned into a
//! picture of shapes and words, so a chart an agent writes shows as a chart.

use crate::i18n::tr_args_string;

mod lay;
mod layers;
mod read;

/// The way a chart's links run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Flow {
    #[default]
    Down,
    Up,
    Right,
    Left,
}

impl Flow {
    fn named(name: &str) -> Option<Flow> {
        Some(match name.to_ascii_uppercase().as_str() {
            "TB" | "TD" | "V" => Flow::Down,
            "BT" | "^" => Flow::Up,
            "LR" | ">" => Flow::Right,
            "RL" | "<" => Flow::Left,
            _ => return None,
        })
    }

    fn vertical(self) -> bool {
        matches!(self, Flow::Down | Flow::Up)
    }
}

/// A node's outline, by Mermaid's brackets: `[ ]` a box, `( )` round, `{ }` a diamond, ...
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Box,
    Round,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    DoubleCircle,
    Diamond,
    Hexagon,
    Lean,
    LeanBack,
    Trapezoid,
    TrapezoidBack,
    Flag,
}

/// How a link is drawn: `-->`, `-.->`, `==>`, or not at all (`~~~`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stroke {
    Solid,
    Dotted,
    Thick,
    Hidden,
}

/// What ends a link: `>`, `o`, `x`, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tip {
    None,
    Arrow,
    Circle,
    Cross,
}

/// A flowchart as read: its nodes, links and subgraphs.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Chart {
    title: Option<String>,
    flow: Flow,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq)]
struct Node {
    id: String,
    label: String,
    shape: Shape,
    group: Option<usize>,
}

/// A subgraph, inside `parent` (else the chart).
#[derive(Debug, Clone, PartialEq)]
struct Group {
    id: String,
    title: String,
    flow: Option<Flow>,
    parent: Option<usize>,
}

/// What a link starts or ends at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum End {
    Node(usize),
    Group(usize),
}

#[derive(Debug, Clone, PartialEq)]
struct Edge {
    from: End,
    to: End,
    label: String,
    stroke: Stroke,
    /// At its start, at its end.
    tips: [Tip; 2],
    /// How many ranks it spans at least (`-->` 1, `--->` 2).
    length: u32,
}

impl Chart {
    /// The chart `source` writes, or `None` when it is not a flowchart.
    pub(super) fn read(source: &str) -> Option<Chart> {
        read::read(source)
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.groups.is_empty()
    }

    /// The chart in a sentence, for screen readers: what links to what.
    pub(super) fn spoken(&self) -> String {
        let name = |end: End| {
            let words = match end {
                End::Node(at) => &self.nodes[at].label,
                End::Group(at) => &self.groups[at].title,
            };
            words.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let links: Vec<String> = self
            .edges
            .iter()
            .filter(|edge| edge.stroke != Stroke::Hidden)
            .map(|edge| format!("{} to {}", name(edge.from), name(edge.to)))
            .collect();
        let said = if links.is_empty() {
            (0..self.nodes.len()).map(|at| name(End::Node(at))).collect::<Vec<_>>().join(", ")
        } else {
            links.join(", ")
        };
        match &self.title {
            Some(title) => {
                tr_args_string("app.drawing_flowchart.flowchart_title_said", &[("title", &title), ("said", &said)])
            }
            None => tr_args_string("app.drawing_flowchart.flowchart_said", &[("said", &said)]),
        }
    }

    /// The chart laid out with words set in `types`.
    pub(super) fn drawn(&self, types: &Types<'_>) -> Picture {
        lay::lay(self, types)
    }
}

/// How words are set: the width of a line of them, and a line's height.
pub(super) struct Type<'a> {
    pub(super) width: &'a dyn Fn(&str) -> f32,
    pub(super) line: f32,
}

/// The words of nodes, and those of links and subgraphs' titles.
pub(super) struct Types<'a> {
    pub(super) node: Type<'a>,
    pub(super) label: Type<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Point {
    pub(super) x: f32,
    pub(super) y: f32,
}

impl Point {
    fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    fn plus(self, other: Point) -> Point {
        Point::new(self.x + other.x, self.y + other.y)
    }

    fn minus(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }

    fn times(self, by: f32) -> Point {
        Point::new(self.x * by, self.y * by)
    }

    /// The same way, one long (straight down when it has no length).
    fn unit(self) -> Point {
        let long = self.x.hypot(self.y);
        if long > f32::EPSILON { self.times(1.0 / long) } else { Point::new(0.0, 1.0) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Size {
    pub(super) w: f32,
    pub(super) h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn around(center: Point, size: Size) -> Rect {
        Rect { x: center.x - size.w / 2.0, y: center.y - size.h / 2.0, w: size.w, h: size.h }
    }

    fn center(self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }
}

/// A chart as a picture: what to draw, in order, in a box of `size`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picture {
    pub(super) size: Size,
    pub(super) marks: Vec<Mark>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Mark {
    /// An outline, filled with `fill` and edged by `pen`.
    Shape { path: Vec<Step>, fill: Option<Ink>, pen: Option<Pen> },
    /// Lines of words, centered on `at`.
    Words { lines: Vec<String>, at: Point, text: Text },
}

/// A step of an outline: from where the last one ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Move(Point),
    Line(Point),
    Curve(Point, Point, Point),
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pen {
    pub(super) ink: Ink,
    pub(super) width: f32,
    /// Dash and gap, when it is not a solid line.
    pub(super) dashes: Option<[f32; 2]>,
}

/// What a color is for; the theme says which it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ink {
    /// Inside a node.
    Node,
    /// A node's edge.
    Rim,
    /// Links and their tips.
    Line,
    /// Behind a link's words, over the link.
    Chip,
    /// A subgraph's edge.
    Group,
}

/// Which words they are, and so how they are set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Text {
    Node,
    Label,
    Title,
}
