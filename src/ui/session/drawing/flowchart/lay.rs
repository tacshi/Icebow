//! A chart laid out as a picture: each node as big as its words, each subgraph laid out inside
//! out (a box in the graph around it), each link a curve that leaves one side and meets another,
//! the links at a side spread along it in the order they come from.

use std::{
    collections::HashMap,
    f32::consts::{FRAC_PI_2, PI},
};

use super::{
    Chart, Edge, End, Flow, Ink, Mark, Pen, Picture, Point, Rect, Shape, Size, Step, Stroke, Text, Tip, Type, Types,
    layers::{self, Graph, Link, Route},
};

/// The widest a node's words run before they wrap.
const WRAP: f32 = 180.0;
const PAD_X: f32 = 14.0;
const PAD_Y: f32 = 9.0;
const LEAST_WIDE: f32 = 44.0;
/// Around what a subgraph holds.
const GROUP_PAD: f32 = 14.0;
/// Above and below a subgraph's title.
const TITLE_PAD: f32 = 8.0;
const MARGIN: f32 = 4.0;
/// Between links that meet a side of a node.
const PORT_GAP: f32 = 12.0;
/// How far a link's curve bulges from a node it starts and ends at.
const LOOP: f32 = 26.0;
const TIP: f32 = 8.0;
const LABEL_PAD: Size = Size { w: 6.0, h: 3.0 };
/// The inner bars of a subroutine, in from its sides.
const BAR: f32 = 7.0;
/// The height of a cylinder's lid.
const LID: f32 = 7.0;
/// Between a double circle's rings.
const RING: f32 = 4.0;
/// How far a quarter circle's control points are from its ends, of its radius.
const ROUND: f32 = 0.552_284_8;

pub(super) fn lay(chart: &Chart, types: &Types<'_>) -> Picture {
    let laying = Laying::new(chart, types);
    let mut built = laying.build(None);
    built.shift(Point::new(MARGIN, MARGIN));
    laying.picture(&built)
}

/// Words set in lines.
#[derive(Debug, Clone, Default)]
struct Words {
    lines: Vec<String>,
    size: Size,
}

fn set(text: &str, type_: &Type<'_>, most: f32) -> Words {
    let mut lines = Vec::new();
    for said in text.split('\n') {
        let mut line = String::new();
        for word in said.split_whitespace() {
            let longer = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if !line.is_empty() && (type_.width)(&longer) > most {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
            } else {
                line = longer;
            }
        }
        lines.push(line);
    }
    let w = lines.iter().map(|line| (type_.width)(line)).fold(0.0, f32::max);
    let h = lines.len() as f32 * type_.line;
    Words { lines, size: Size { w, h } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Item {
    Node(usize),
    Group(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    fn outward(self) -> Point {
        match self {
            Side::Top => Point::new(0.0, -1.0),
            Side::Bottom => Point::new(0.0, 1.0),
            Side::Left => Point::new(-1.0, 0.0),
            Side::Right => Point::new(1.0, 0.0),
        }
    }

    fn across_is_x(self) -> bool {
        matches!(self, Side::Top | Side::Bottom)
    }
}

/// A subgraph, or the chart, laid out: where what it holds went, from its top left.
#[derive(Debug, Default)]
struct Built {
    size: Size,
    nodes: Vec<(usize, Rect)>,
    groups: Vec<(usize, Rect)>,
    /// Each laid link's route, and whether it was laid in a flow up or down.
    routes: Vec<(usize, Route, bool)>,
}

impl Built {
    fn shift(&mut self, by: Point) {
        let moved = |rect: &mut Rect| {
            rect.x += by.x;
            rect.y += by.y;
        };
        self.nodes.iter_mut().for_each(|(_, rect)| moved(rect));
        self.groups.iter_mut().for_each(|(_, rect)| moved(rect));
        for (_, route, _) in &mut self.routes {
            route.through.iter_mut().for_each(|point| *point = point.plus(by));
            route.label = route.label.map(|point| point.plus(by));
        }
    }

    fn take(&mut self, inner: Built) {
        self.nodes.extend(inner.nodes);
        self.groups.extend(inner.groups);
        self.routes.extend(inner.routes);
    }
}

struct Laying<'a> {
    chart: &'a Chart,
    words: Vec<Words>,
    sizes: Vec<Size>,
    labels: Vec<Option<Words>>,
    titles: Vec<Words>,
    /// Each link's subgraph (or the chart), and what its ends are in there, when it is laid.
    levels: Vec<Option<(Option<usize>, Item, Item)>>,
}

impl<'a> Laying<'a> {
    fn new(chart: &'a Chart, types: &Types<'_>) -> Laying<'a> {
        let words: Vec<Words> = chart.nodes.iter().map(|node| set(&node.label, &types.node, WRAP)).collect();
        let sizes = chart.nodes.iter().zip(&words).map(|(node, words)| framed(node.shape, words.size)).collect();
        let labels = chart
            .edges
            .iter()
            .map(|edge| (!edge.label.is_empty()).then(|| set(&edge.label, &types.label, WRAP)))
            .collect();
        let titles = chart.groups.iter().map(|group| set(&group.title, &types.label, f32::INFINITY)).collect();
        let mut laying = Laying { chart, words, sizes, labels, titles, levels: Vec::new() };
        laying.levels = chart.edges.iter().map(|edge| laying.level_of(edge.from, edge.to)).collect();
        laying
    }

    /// The subgraphs `end` is in, innermost first, then the chart (`None`).
    fn containers(&self, end: End) -> Vec<Option<usize>> {
        let mut at = match end {
            End::Node(node) => self.chart.nodes[node].group,
            End::Group(group) => self.chart.groups[group].parent,
        };
        let mut all = vec![at];
        while let Some(group) = at {
            at = self.chart.groups[group].parent;
            all.push(at);
        }
        all
    }

    /// What `end` is in `level`, which holds it: itself, or the subgraph it is in.
    fn item_at(&self, end: End, level: Option<usize>) -> Item {
        let mut group = match end {
            End::Node(node) if self.chart.nodes[node].group == level => return Item::Node(node),
            End::Node(node) => self.chart.nodes[node].group,
            End::Group(group) => Some(group),
        };
        while let Some(at) = group {
            if self.chart.groups[at].parent == level {
                return Item::Group(at);
            }
            group = self.chart.groups[at].parent;
        }
        match end {
            End::Node(node) => Item::Node(node),
            End::Group(group) => Item::Group(group),
        }
    }

    fn level_of(&self, from: End, to: End) -> Option<(Option<usize>, Item, Item)> {
        let theirs = self.containers(to);
        let level = self.containers(from).into_iter().find(|level| theirs.contains(level))?;
        let (from, to) = (self.item_at(from, level), self.item_at(to, level));
        (from != to).then_some((level, from, to))
    }

    /// The flow inside `level`: a subgraph's own when no link crosses its edge, as Mermaid has it.
    fn flow(&self, level: Option<usize>) -> Flow {
        let Some(group) = level else { return self.chart.flow };
        let inside = |end: End| self.containers(end).contains(&Some(group));
        let crossed = self.chart.edges.iter().any(|edge| inside(edge.from) != inside(edge.to));
        match self.chart.groups[group].flow {
            Some(flow) if !crossed => flow,
            _ => self.flow(self.chart.groups[group].parent),
        }
    }

    fn build(&self, level: Option<usize>) -> Built {
        let chart = self.chart;
        let nodes = (0..chart.nodes.len()).filter(|&node| chart.nodes[node].group == level).map(Item::Node);
        let groups = (0..chart.groups.len()).filter(|&group| chart.groups[group].parent == level).map(Item::Group);
        let items: Vec<Item> = nodes.chain(groups).collect();
        let mut inner: HashMap<usize, Built> = items
            .iter()
            .filter_map(|item| match item {
                Item::Group(group) => Some((*group, self.build(Some(*group)))),
                Item::Node(_) => None,
            })
            .collect();
        let boxes: Vec<Size> = items
            .iter()
            .map(|item| match item {
                Item::Node(node) => self.sizes[*node],
                Item::Group(group) => self.boxed(*group, inner[group].size),
            })
            .collect();
        let spot = |item: Item| items.iter().position(|&other| other == item).unwrap_or_default();
        let laid: Vec<(usize, Link)> = chart
            .edges
            .iter()
            .enumerate()
            .filter_map(|(at, edge)| match self.levels[at] {
                Some((here, from, to)) if here == level => {
                    let label = self.labels[at].as_ref().map(|words| chip(words.size));
                    Some((at, Link { from: spot(from), to: spot(to), length: edge.length, label }))
                }
                _ => None,
            })
            .collect();
        let flow = self.flow(level);
        let (edges, links): (Vec<usize>, Vec<Link>) = laid.into_iter().unzip();
        let placed = layers::place(&Graph { boxes: boxes.clone(), links, flow });
        let mut built = Built { size: placed.size, ..Built::default() };
        for ((item, size), center) in items.iter().zip(&boxes).zip(&placed.centers) {
            let rect = Rect::around(*center, *size);
            match item {
                Item::Node(node) => built.nodes.push((*node, rect)),
                Item::Group(group) => {
                    let mut held = inner.remove(group).unwrap_or_default();
                    let top = self.title_room(*group);
                    held.shift(Point::new(rect.x + (rect.w - held.size.w) / 2.0, rect.y + top));
                    built.groups.push((*group, rect));
                    built.take(held);
                }
            }
        }
        built.routes.extend(edges.into_iter().zip(placed.routes).map(|(edge, route)| (edge, route, flow.vertical())));
        built
    }

    /// Above what a subgraph holds: its title, or a pad.
    fn title_room(&self, group: usize) -> f32 {
        let title = &self.titles[group];
        if self.chart.groups[group].title.is_empty() { GROUP_PAD } else { 2.0 * TITLE_PAD + title.size.h }
    }

    fn boxed(&self, group: usize, held: Size) -> Size {
        let title = self.titles[group].size;
        let w = held.w.max(title.w).max(LEAST_WIDE) + 2.0 * GROUP_PAD;
        Size { w, h: self.title_room(group) + held.h + GROUP_PAD }
    }

    fn picture(&self, built: &Built) -> Picture {
        let mut nodes = vec![Rect::default(); self.chart.nodes.len()];
        for &(node, rect) in &built.nodes {
            nodes[node] = rect;
        }
        let mut groups = vec![Rect::default(); self.chart.groups.len()];
        for &(group, rect) in &built.groups {
            groups[group] = rect;
        }
        let place = |end: End| match end {
            End::Node(node) => (nodes[node], Some(self.chart.nodes[node].shape)),
            End::Group(group) => (groups[group], None),
        };

        let mut marks = Vec::new();
        // Words on a chip of the card's color over the links: links' labels, and subgraphs'
        // titles, which a link leaving a subgraph may pass.
        let mut chips = Vec::new();
        for &(group, rect) in &built.groups {
            marks.push(Mark::Shape {
                path: rounded(rect, 10.0),
                fill: None,
                pen: Some(Pen { ink: Ink::Group, width: 1.0, dashes: Some([4.0, 3.0]) }),
            });
            let title = &self.titles[group];
            if !self.chart.groups[group].title.is_empty() {
                let at = Point::new(rect.x + GROUP_PAD + title.size.w / 2.0, rect.y + TITLE_PAD + title.size.h / 2.0);
                chips.push((title, at, Text::Title));
            }
        }

        let ends = Ends::spread(built, &self.chart.edges, &place);
        for (line, (at, route, vertical)) in built.routes.iter().enumerate() {
            let edge = &self.chart.edges[*at];
            if edge.stroke == Stroke::Hidden || route.through.is_empty() {
                continue;
            }
            let (start, start_side) = ends.at(line, 0);
            let (end, end_side) = ends.at(line, 1);
            let mut points = vec![start];
            points.extend(&route.through);
            points.push(end);
            let curves = curved(&points, start_side.outward(), end_side.outward().times(-1.0), *vertical);
            marks.extend(linked(start, curves, edge.stroke, edge.tips));
            if let (Some(words), Some(label_at)) = (&self.labels[*at], route.label) {
                chips.push((words, label_at, Text::Label));
            }
        }
        for (at, edge) in self.chart.edges.iter().enumerate() {
            if edge.from == edge.to && edge.stroke != Stroke::Hidden {
                let (rect, shape) = place(edge.from);
                let (start, curves, label_at) = looped(rect, shape, self.labels[at].as_ref().map(|words| words.size));
                marks.extend(linked(start, curves, edge.stroke, edge.tips));
                if let (Some(words), Some(label_at)) = (&self.labels[at], label_at) {
                    chips.push((words, label_at, Text::Label));
                }
            }
        }
        for (words, at, text) in chips {
            let size = chip(words.size);
            marks.push(Mark::Shape {
                path: rounded(Rect::around(at, size), size.h.min(12.0) / 2.0),
                fill: Some(Ink::Chip),
                pen: None,
            });
            marks.push(Mark::Words { lines: words.lines.clone(), at, text });
        }

        for &(node, rect) in &built.nodes {
            let shape = self.chart.nodes[node].shape;
            marks.extend(outlined(shape, rect));
            let words = &self.words[node];
            marks.push(Mark::Words { lines: words.lines.clone(), at: words_at(shape, rect), text: Text::Node });
        }
        framed_picture(marks)
    }
}

/// A link's start (`which` 0) or end (1) meeting a side, coming from `across` along it.
struct Meeting {
    line: usize,
    which: usize,
    across: f32,
}

/// Where the links meet the sides of what they link: each side's links spread along it, in the
/// order of where they come from, so they do not cross at it.
struct Ends {
    /// For each laid link, its start and its end: where, and on which side.
    at: Vec<[(Point, Side); 2]>,
}

impl Ends {
    fn spread(built: &Built, edges: &[Edge], place: &impl Fn(End) -> (Rect, Option<Shape>)) -> Ends {
        let mut at = vec![[(Point::default(), Side::Bottom); 2]; built.routes.len()];
        let mut sides: HashMap<(End, Side), Vec<Meeting>> = HashMap::new();
        for (line, (edge, route, vertical)) in built.routes.iter().enumerate() {
            let edge = &edges[*edge];
            if edge.stroke == Stroke::Hidden {
                continue;
            }
            let Some((first, last)) = route.through.first().zip(route.through.last()) else { continue };
            for (which, end, toward) in [(0, edge.from, *first), (1, edge.to, *last)] {
                let center = place(end).0.center();
                let side = match vertical {
                    true if toward.y >= center.y => Side::Bottom,
                    true => Side::Top,
                    false if toward.x >= center.x => Side::Right,
                    false => Side::Left,
                };
                let across = if side.across_is_x() { toward.x } else { toward.y };
                sides.entry((end, side)).or_default().push(Meeting { line, which, across });
            }
        }
        for ((end, side), mut meeting) in sides {
            meeting.sort_by(|a, b| a.across.total_cmp(&b.across));
            let (rect, shape) = place(end);
            let room = reach(shape, rect, side);
            let middle = if side.across_is_x() { rect.center().x } else { rect.center().y };
            let wanted: Vec<f32> = meeting.iter().map(|meets| meets.across - middle).collect();
            let outline = shape.map_or_else(|| corners(rect), |shape| outline(shape, rect));
            for (meets, offset) in meeting.into_iter().zip(ports(&wanted, room)) {
                at[meets.line][meets.which] = (hit(&outline, rect, side, offset), side);
            }
        }
        Ends { at }
    }

    fn at(&self, line: usize, which: usize) -> (Point, Side) {
        self.at[line][which]
    }
}

/// Where links meet a side, from its middle, each as near the place it comes from (`wanted`, in
/// order) as it can be, the gap between them kept and all within `room` of the middle: a link
/// between boxes that overlap runs straight.
fn ports(wanted: &[f32], room: f32) -> Vec<f32> {
    let count = wanted.len();
    let gap = if count > 1 { PORT_GAP.min(2.0 * room / (count - 1) as f32) } else { 0.0 };
    let wanted: Vec<(f32, f32)> = wanted.iter().map(|&want| (want.clamp(-room, room), 1.0)).collect();
    let mut offsets = layers::nearest(&wanted, &vec![gap; count.saturating_sub(1)]);
    for (spot, offset) in offsets.iter_mut().enumerate() {
        *offset = offset.max(-room + spot as f32 * gap);
    }
    for (spot, offset) in offsets.iter_mut().enumerate().rev() {
        *offset = offset.min(room - (count - 1 - spot) as f32 * gap);
    }
    offsets
}

/// How far from the middle of a side links may meet it.
fn reach(shape: Option<Shape>, rect: Rect, side: Side) -> f32 {
    let along_x = side.across_is_x();
    let half = if along_x { rect.w / 2.0 } else { rect.h / 2.0 };
    let reach = match shape {
        None | Some(Shape::Box | Shape::Round | Shape::Subroutine | Shape::Cylinder | Shape::Flag) => {
            half - if along_x { 8.0 } else { 6.0 }
        }
        Some(Shape::Stadium) if along_x => half - rect.h / 2.0,
        Some(Shape::Hexagon) if along_x => half - pointed(rect.h) - 6.0,
        Some(Shape::Lean | Shape::LeanBack | Shape::Trapezoid | Shape::TrapezoidBack) if along_x => {
            half - slant(rect.h) - 6.0
        }
        Some(_) => half * 0.4,
    };
    reach.max(0.0)
}

/// Where a line across `side`'s middle, `offset` from it, meets `outline` on that side.
fn hit(outline: &[Point], rect: Rect, side: Side, offset: f32) -> Point {
    let center = rect.center();
    let along_x = side.across_is_x();
    let at = if along_x { center.x + offset } else { center.y + offset };
    let mut met: Vec<f32> = Vec::new();
    for (at_a, a) in outline.iter().enumerate() {
        let b = outline[(at_a + 1) % outline.len()];
        let (a_across, b_across, a_along, b_along) = if along_x { (a.x, b.x, a.y, b.y) } else { (a.y, b.y, a.x, b.x) };
        if (a_across - at) * (b_across - at) > 0.0 || a_across == b_across {
            continue;
        }
        met.push(a_along + (at - a_across) / (b_across - a_across) * (b_along - a_along));
    }
    let far = match side {
        Side::Top | Side::Left => met.into_iter().reduce(f32::min),
        Side::Bottom | Side::Right => met.into_iter().reduce(f32::max),
    };
    let edge = match side {
        Side::Top => rect.y,
        Side::Bottom => rect.bottom(),
        Side::Left => rect.x,
        Side::Right => rect.right(),
    };
    let along = far.unwrap_or(edge);
    if along_x { Point::new(at, along) } else { Point::new(along, at) }
}

/// The smooth curve through `points`: it leaves the first going `first` and meets the last going
/// `last` (straight out of a side and into one), and passes the others as Catmull and Rom's
/// spline does, a straight line where they line up.
fn curved(points: &[Point], first: Point, last: Point, vertical: bool) -> Vec<[Point; 3]> {
    let count = points.len();
    let along = |a: Point, b: Point| (if vertical { b.y - a.y } else { b.x - a.x }).abs().max(16.0);
    let way = |at: usize| match at {
        0 => first.times(1.5 * along(points[0], points[1])),
        at if at == count - 1 => last.times(1.5 * along(points[at - 1], points[at])),
        at => points[at + 1].minus(points[at - 1]).times(0.5),
    };
    points
        .windows(2)
        .enumerate()
        .map(|(at, pair)| {
            [pair[0].plus(way(at).times(1.0 / 3.0)), pair[1].minus(way(at + 1).times(1.0 / 3.0)), pair[1]]
        })
        .collect()
}

/// A link from `start` along `curves`, drawn as `stroke` and ended by `tips`: the line stops short
/// of each tip, which is drawn to the end.
fn linked(start: Point, mut curves: Vec<[Point; 3]>, stroke: Stroke, tips: [Tip; 2]) -> Vec<Mark> {
    let mut start = start;
    let mut marks = Vec::new();
    if let Some(last) = curves.last_mut() {
        let end = last[2];
        let toward = end.minus(last[1]).unit();
        let short = shortened(tips[1]);
        last[1] = last[1].minus(toward.times(short));
        last[2] = end.minus(toward.times(short));
        marks.extend(tipped(tips[1], end, toward));
    }
    if let Some(first) = curves.first_mut() {
        let toward = start.minus(first[0]).unit();
        let short = shortened(tips[0]);
        first[0] = first[0].minus(toward.times(short));
        marks.extend(tipped(tips[0], start, toward));
        start = start.minus(toward.times(short));
    }
    let (width, dashes) = match stroke {
        Stroke::Thick => (2.6, None),
        Stroke::Dotted => (1.3, Some([3.0, 3.0])),
        Stroke::Solid | Stroke::Hidden => (1.3, None),
    };
    let mut path = vec![Step::Move(start)];
    path.extend(curves.into_iter().map(|[a, b, to]| Step::Curve(a, b, to)));
    let line = Mark::Shape { path, fill: None, pen: Some(Pen { ink: Ink::Line, width, dashes }) };
    std::iter::once(line).chain(marks).collect()
}

fn shortened(tip: Tip) -> f32 {
    match tip {
        Tip::Arrow | Tip::Circle => TIP,
        Tip::Cross | Tip::None => 0.0,
    }
}

/// Tip `tip` at `end`, which the link reaches going `toward`.
fn tipped(tip: Tip, end: Point, toward: Point) -> Option<Mark> {
    let side = Point::new(-toward.y, toward.x);
    Some(match tip {
        Tip::None => return None,
        Tip::Arrow => {
            let base = end.minus(toward.times(TIP));
            Mark::Shape {
                path: polygon(&[end, base.plus(side.times(4.5)), base.minus(side.times(4.5))]),
                fill: Some(Ink::Line),
                pen: None,
            }
        }
        Tip::Circle => {
            let radius = TIP / 2.0;
            Mark::Shape {
                path: oval(end.minus(toward.times(radius)), radius, radius),
                fill: Some(Ink::Chip),
                pen: Some(Pen { ink: Ink::Line, width: 1.3, dashes: None }),
            }
        }
        Tip::Cross => {
            let middle = end.minus(toward.times(5.0));
            let (a, b) = (toward.plus(side).times(3.5), toward.minus(side).times(3.5));
            Mark::Shape {
                path: vec![
                    Step::Move(middle.minus(a)),
                    Step::Line(middle.plus(a)),
                    Step::Move(middle.minus(b)),
                    Step::Line(middle.plus(b)),
                ],
                fill: None,
                pen: Some(Pen { ink: Ink::Line, width: 1.5, dashes: None }),
            }
        }
    })
}

/// A link from a node back to itself: out of its right side and in again lower down, and where
/// its label goes.
fn looped(rect: Rect, shape: Option<Shape>, label: Option<Size>) -> (Point, Vec<[Point; 3]>, Option<Point>) {
    let outline = shape.map_or_else(|| corners(rect), |shape| outline(shape, rect));
    let start = hit(&outline, rect, Side::Right, -rect.h * 0.2);
    let end = hit(&outline, rect, Side::Right, rect.h * 0.2);
    let far = rect.right() + LOOP;
    let curve = [Point::new(far, start.y - 6.0), Point::new(far, end.y + 6.0), end];
    let label = label.map(|size| Point::new(far + chip(size).w / 2.0, rect.center().y));
    (start, vec![curve], label)
}

/// The room a link's label takes.
fn chip(words: Size) -> Size {
    Size { w: words.w + 2.0 * LABEL_PAD.w, h: words.h + 2.0 * LABEL_PAD.h }
}

/// How big a node of `shape` is around words of `words`.
fn framed(shape: Shape, words: Size) -> Size {
    let (w, h) = (words.w, words.h);
    let tall = h + 2.0 * PAD_Y;
    let wide = |more: f32| (w + 2.0 * PAD_X + more).max(LEAST_WIDE);
    match shape {
        Shape::Box | Shape::Round => Size { w: wide(0.0), h: tall },
        Shape::Subroutine => Size { w: wide(2.0 * BAR), h: tall },
        Shape::Stadium => Size { w: wide(tall / 2.0), h: tall },
        Shape::Cylinder => Size { w: wide(0.0), h: tall + 2.0 * LID },
        Shape::Circle => {
            let across = w.hypot(h) + 2.0 * PAD_Y;
            Size { w: across, h: across }
        }
        Shape::DoubleCircle => {
            let across = w.hypot(h) + 2.0 * (PAD_Y + RING);
            Size { w: across, h: across }
        }
        Shape::Diamond => {
            // Half again as wide as the words (and their pad) and three times as tall, a diamond
            // has their corners on its edges.
            let (half_w, half_h) = (w / 2.0 + 6.0, h / 2.0 + 3.0);
            let tall = 6.0 * half_h;
            Size { w: (3.0 * half_w).max(tall), h: tall }
        }
        Shape::Hexagon => Size { w: wide(2.0 * pointed(tall)), h: tall },
        Shape::Lean | Shape::LeanBack | Shape::Trapezoid | Shape::TrapezoidBack => {
            Size { w: wide(2.0 * slant(tall)), h: tall }
        }
        Shape::Flag => Size { w: wide(notch(tall)), h: tall },
    }
}

/// How far a hexagon's points stick out.
fn pointed(tall: f32) -> f32 {
    tall * 0.3
}

/// How far a parallelogram or trapezoid leans.
fn slant(tall: f32) -> f32 {
    tall * 0.3
}

/// How deep a flag's notch is.
fn notch(tall: f32) -> f32 {
    tall * 0.3
}

fn words_at(shape: Shape, rect: Rect) -> Point {
    let center = rect.center();
    match shape {
        Shape::Cylinder => center.plus(Point::new(0.0, LID / 2.0)),
        Shape::Flag => center.plus(Point::new(notch(rect.h) / 2.0, 0.0)),
        _ => center,
    }
}

/// A node's outline as corners (curves as many), for where links meet it.
fn outline(shape: Shape, rect: Rect) -> Vec<Point> {
    let Rect { x, y, w, h } = rect;
    let (right, bottom) = (rect.right(), rect.bottom());
    let center = rect.center();
    let ellipse = |center: Point, rx: f32, ry: f32, from: f32, to: f32| {
        (0..=12).map(move |at| {
            let angle = from + (to - from) * at as f32 / 12.0;
            Point::new(center.x + rx * angle.cos(), center.y + ry * angle.sin())
        })
    };
    match shape {
        Shape::Circle | Shape::DoubleCircle => ellipse(center, w / 2.0, h / 2.0, 0.0, 2.0 * PI).collect(),
        Shape::Stadium => {
            let radius = h / 2.0;
            ellipse(Point::new(right - radius, center.y), radius, radius, -FRAC_PI_2, FRAC_PI_2)
                .chain(ellipse(Point::new(x + radius, center.y), radius, radius, FRAC_PI_2, 3.0 * FRAC_PI_2))
                .collect()
        }
        Shape::Diamond => vec![
            Point::new(center.x, y),
            Point::new(right, center.y),
            Point::new(center.x, bottom),
            Point::new(x, center.y),
        ],
        Shape::Hexagon => {
            let point = pointed(h);
            vec![
                Point::new(x + point, y),
                Point::new(right - point, y),
                Point::new(right, center.y),
                Point::new(right - point, bottom),
                Point::new(x + point, bottom),
                Point::new(x, center.y),
            ]
        }
        Shape::Lean => {
            let lean = slant(h);
            vec![Point::new(x + lean, y), Point::new(right, y), Point::new(right - lean, bottom), Point::new(x, bottom)]
        }
        Shape::LeanBack => {
            let lean = slant(h);
            vec![Point::new(x, y), Point::new(right - lean, y), Point::new(right, bottom), Point::new(x + lean, bottom)]
        }
        Shape::Trapezoid => {
            let lean = slant(h);
            vec![Point::new(x + lean, y), Point::new(right - lean, y), Point::new(right, bottom), Point::new(x, bottom)]
        }
        Shape::TrapezoidBack => {
            let lean = slant(h);
            vec![Point::new(x, y), Point::new(right, y), Point::new(right - lean, bottom), Point::new(x + lean, bottom)]
        }
        Shape::Flag => vec![
            Point::new(x, y),
            Point::new(right, y),
            Point::new(right, bottom),
            Point::new(x, bottom),
            Point::new(x + notch(h), center.y),
        ],
        Shape::Box | Shape::Round | Shape::Subroutine | Shape::Cylinder => corners(rect),
    }
}

fn corners(rect: Rect) -> Vec<Point> {
    let (right, bottom) = (rect.right(), rect.bottom());
    vec![Point::new(rect.x, rect.y), Point::new(right, rect.y), Point::new(right, bottom), Point::new(rect.x, bottom)]
}

/// A node drawn: its outline filled and edged, and what marks its shape inside it.
fn outlined(shape: Shape, rect: Rect) -> Vec<Mark> {
    let filled = |path: Vec<Step>| Mark::Shape { path, fill: Some(Ink::Node), pen: Some(rim()) };
    let lines = |path: Vec<Step>| Mark::Shape { path, fill: None, pen: Some(rim()) };
    let Rect { x, y, w, h } = rect;
    let (right, bottom, center) = (rect.right(), rect.bottom(), rect.center());
    match shape {
        Shape::Box => vec![filled(rounded(rect, 5.0))],
        Shape::Round => vec![filled(rounded(rect, (h / 2.0).min(12.0)))],
        Shape::Stadium => vec![filled(rounded(rect, h / 2.0))],
        Shape::Subroutine => vec![
            filled(rounded(rect, 3.0)),
            lines(vec![
                Step::Move(Point::new(x + BAR, y)),
                Step::Line(Point::new(x + BAR, bottom)),
                Step::Move(Point::new(right - BAR, y)),
                Step::Line(Point::new(right - BAR, bottom)),
            ]),
        ],
        Shape::Cylinder => {
            let (rx, ry) = (w / 2.0, LID);
            let top = Point::new(center.x, y + ry);
            let base = Point::new(center.x, bottom - ry);
            let mut body = vec![Step::Move(Point::new(x, top.y)), Step::Line(Point::new(x, base.y))];
            body.extend(half_oval(base, rx, ry, true));
            body.push(Step::Line(Point::new(right, top.y)));
            body.extend(half_oval(top, rx, ry, false));
            body.push(Step::Close);
            let mut lid = vec![Step::Move(Point::new(x, top.y))];
            lid.extend(half_oval(top, rx, ry, true));
            vec![filled(body), lines(lid)]
        }
        Shape::Circle => vec![filled(oval(center, w / 2.0, h / 2.0))],
        Shape::DoubleCircle => {
            vec![filled(oval(center, w / 2.0, h / 2.0)), lines(oval(center, w / 2.0 - RING, h / 2.0 - RING))]
        }
        _ => vec![filled(polygon(&outline(shape, rect)))],
    }
}

fn rim() -> Pen {
    Pen { ink: Ink::Rim, width: 1.0, dashes: None }
}

fn polygon(corners: &[Point]) -> Vec<Step> {
    let mut path: Vec<Step> = corners
        .iter()
        .enumerate()
        .map(|(at, &point)| if at == 0 { Step::Move(point) } else { Step::Line(point) })
        .collect();
    path.push(Step::Close);
    path
}

/// A rectangle with corners rounded by `radius`.
fn rounded(rect: Rect, radius: f32) -> Vec<Step> {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0);
    let k = r * (1.0 - ROUND);
    let (x, y, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    let p = Point::new;
    vec![
        Step::Move(p(x + r, y)),
        Step::Line(p(right - r, y)),
        Step::Curve(p(right - k, y), p(right, y + k), p(right, y + r)),
        Step::Line(p(right, bottom - r)),
        Step::Curve(p(right, bottom - k), p(right - k, bottom), p(right - r, bottom)),
        Step::Line(p(x + r, bottom)),
        Step::Curve(p(x + k, bottom), p(x, bottom - k), p(x, bottom - r)),
        Step::Line(p(x, y + r)),
        Step::Curve(p(x, y + k), p(x + k, y), p(x + r, y)),
        Step::Close,
    ]
}

/// An ellipse, from its right end over the top and back under the bottom.
fn oval(center: Point, rx: f32, ry: f32) -> Vec<Step> {
    let mut path = vec![Step::Move(Point::new(center.x + rx, center.y))];
    path.extend(half_oval(center, rx, ry, false));
    path.extend(half_oval(center, rx, ry, true));
    path.push(Step::Close);
    path
}

/// Half an ellipse's outline as two quarters: from its left end under the bottom to its right
/// end, or (not `left_to_right`) from its right end over the top to its left end.
fn half_oval(center: Point, rx: f32, ry: f32, left_to_right: bool) -> [Step; 2] {
    let (kx, ky) = (rx * ROUND, ry * ROUND);
    let (c, p) = (center, Point::new);
    if left_to_right {
        [
            Step::Curve(p(c.x - rx, c.y + ky), p(c.x - kx, c.y + ry), p(c.x, c.y + ry)),
            Step::Curve(p(c.x + kx, c.y + ry), p(c.x + rx, c.y + ky), p(c.x + rx, c.y)),
        ]
    } else {
        [
            Step::Curve(p(c.x + rx, c.y - ky), p(c.x + kx, c.y - ry), p(c.x, c.y - ry)),
            Step::Curve(p(c.x - kx, c.y - ry), p(c.x - rx, c.y - ky), p(c.x - rx, c.y)),
        ]
    }
}

/// The picture of `marks`, moved to keep a margin, as big as what they draw.
fn framed_picture(mut marks: Vec<Mark>) -> Picture {
    let least = points(&marks)
        .fold(Point::new(MARGIN, MARGIN), |least, point| Point::new(least.x.min(point.x), least.y.min(point.y)));
    let by = Point::new(MARGIN - least.x, MARGIN - least.y);
    if by != Point::default() {
        for mark in &mut marks {
            match mark {
                Mark::Shape { path, .. } => path.iter_mut().for_each(|step| match step {
                    Step::Move(a) | Step::Line(a) => *a = a.plus(by),
                    Step::Curve(a, b, c) => [a, b, c].into_iter().for_each(|point| *point = point.plus(by)),
                    Step::Close => {}
                }),
                Mark::Words { at, .. } => *at = at.plus(by),
            }
        }
    }
    let most =
        points(&marks).fold(Point::default(), |most, point| Point::new(most.x.max(point.x), most.y.max(point.y)));
    Picture { size: Size { w: most.x + MARGIN, h: most.y + MARGIN }, marks }
}

/// The points of the shapes of `marks` (a curve's control points too: it is inside them).
fn points(marks: &[Mark]) -> impl Iterator<Item = Point> + '_ {
    marks
        .iter()
        .filter_map(|mark| match mark {
            Mark::Shape { path, .. } => Some(path),
            Mark::Words { .. } => None,
        })
        .flatten()
        .flat_map(|step| match *step {
            Step::Move(a) | Step::Line(a) => vec![a],
            Step::Curve(a, b, c) => vec![a, b, c],
            Step::Close => Vec::new(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_meets_a_side_where_it_comes_from_as_far_as_the_side_reaches() {
        assert_eq!(ports(&[5.0], 30.0), [5.0], "straight on");
        assert_eq!(ports(&[80.0], 30.0), [30.0], "kept on the side");
        assert_eq!(ports(&[0.0, 0.0], 30.0), [-6.0, 6.0], "a gap between");
        assert_eq!(ports(&[-90.0, -80.0, 50.0], 30.0), [-30.0, -18.0, 30.0]);
        assert_eq!(ports(&[0.0, 0.0, 0.0], 6.0), [-6.0, 0.0, 6.0], "closer where the side is short");
    }
}
