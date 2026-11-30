//! Boxes and links placed in ranks, the way Sugiyama's method does it: links that close a loop
//! turned around, boxes ranked so links are short, bends and labels put in the ranks links pass,
//! each rank ordered so few links cross, and each placed so links run as straight as they can.
//!
//! Every link spans two ranks at least: the rank between two ranks of boxes holds the links'
//! labels, so they take room of their own as boxes do.

use super::{Flow, Point, Size};

/// Between boxes side by side in a rank.
const BOX_GAP: f32 = 28.0;
/// Between links passing side by side.
const LINE_GAP: f32 = 12.0;
/// Between a rank of boxes and the next, the label rank between them when it is empty.
const RANK_GAP: f32 = 44.0;
const ORDER_ROUNDS: usize = 12;
/// How hard a vertex without neighbors holds its place.
const LEAST_PULL: f32 = 0.1;
const PLACE_ROUNDS: usize = 8;

pub(super) struct Graph {
    pub(super) boxes: Vec<Size>,
    pub(super) links: Vec<Link>,
    pub(super) flow: Flow,
}

pub(super) struct Link {
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) length: u32,
    pub(super) label: Option<Size>,
}

/// Where the boxes went, in a box of `size` from its top left.
pub(super) struct Placed {
    pub(super) size: Size,
    pub(super) centers: Vec<Point>,
    pub(super) routes: Vec<Route>,
}

/// The points a link passes on its way from its start to its end, and where its label is.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Route {
    pub(super) through: Vec<Point>,
    pub(super) label: Option<Point>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Box,
    Bend,
    Label,
}

/// A box, or a point a link passes, with its size across its rank and along the flow.
struct Vertex {
    kind: Kind,
    rank: usize,
    across: f32,
    along: f32,
    /// On a link turned back against the flow.
    back: bool,
    /// The link it is on, when that passes a rank of boxes.
    run: Option<usize>,
}

impl Vertex {
    fn on_a_line(&self) -> bool {
        self.kind != Kind::Box
    }
}

pub(super) fn place(graph: &Graph) -> Placed {
    let vertical = graph.flow.vertical();
    let turned = |size: Size| if vertical { (size.w, size.h) } else { (size.h, size.w) };
    let laid: Vec<usize> = (0..graph.links.len()).filter(|&at| graph.links[at].from != graph.links[at].to).collect();
    let backward = turned_back(graph.boxes.len(), &laid, &graph.links);
    let forward = |at: usize| {
        let link = &graph.links[at];
        if backward[at] { (link.to, link.from) } else { (link.from, link.to) }
    };
    let spans: Vec<(usize, usize, i32)> = laid
        .iter()
        .map(|&at| {
            let (from, to) = forward(at);
            (from, to, 2 * graph.links[at].length.max(1) as i32)
        })
        .collect();
    let ranks = ranked(graph.boxes.len(), &spans);

    let mut vertices: Vec<Vertex> = graph
        .boxes
        .iter()
        .zip(&ranks)
        .map(|(&size, &rank)| {
            let (across, along) = turned(size);
            Vertex { kind: Kind::Box, rank, across, along, back: false, run: None }
        })
        .collect();
    let mut chains = vec![Vec::new(); graph.links.len()];
    for &at in &laid {
        let (from, to) = forward(at);
        let (top, bottom) = (ranks[from], ranks[to]);
        let mut middle = top + (bottom - top) / 2;
        if middle % 2 == 0 {
            middle -= 1;
        }
        let mut chain = vec![from];
        for rank in top + 1..bottom {
            let label = graph.links[at].label.filter(|_| rank == middle);
            let (across, along) = label.map(turned).unwrap_or((0.0, 0.0));
            let kind = if label.is_some() { Kind::Label } else { Kind::Bend };
            chain.push(vertices.len());
            let run = (bottom - top > 2).then_some(at);
            vertices.push(Vertex { kind, rank, across, along, back: backward[at], run });
        }
        chain.push(to);
        chains[at] = chain;
    }

    let count = vertices.iter().map(|vertex| vertex.rank + 1).max().unwrap_or(0);
    let mut below = vec![Vec::new(); vertices.len()];
    let mut above = vec![Vec::new(); vertices.len()];
    for chain in &chains {
        for pair in chain.windows(2) {
            below[pair[0]].push(pair[1]);
            above[pair[1]].push(pair[0]);
        }
    }
    let order = ordered(&vertices, count, &above, &below);
    let across = settled(&vertices, &order, &chains, [&above, &below]);
    let (along, length) = stacked(&vertices, &order);
    let width = vertices.iter().zip(&across).map(|(vertex, x)| x + vertex.across / 2.0).fold(0.0, f32::max);

    let at = |vertex: usize| {
        let (a, l) = (across[vertex], along[vertex]);
        match graph.flow {
            Flow::Down => Point::new(a, l),
            Flow::Up => Point::new(a, length - l),
            Flow::Right => Point::new(l, a),
            Flow::Left => Point::new(length - l, a),
        }
    };
    let routes = (0..graph.links.len())
        .map(|link| {
            let chain = &chains[link];
            let mut inner: Vec<usize> = chain.iter().copied().skip(1).take(chain.len().saturating_sub(2)).collect();
            if backward[link] {
                inner.reverse();
            }
            let label = inner.iter().find(|&&vertex| vertices[vertex].kind == Kind::Label).map(|&vertex| at(vertex));
            Route { through: inner.into_iter().map(at).collect(), label }
        })
        .collect();
    let size = if vertical { Size { w: width, h: length } } else { Size { w: length, h: width } };
    Placed { size, centers: (0..graph.boxes.len()).map(at).collect(), routes }
}

/// Which links (of those `laid`) turn back against the flow: those that close a loop, found by a
/// walk from the boxes in the order they came.
fn turned_back(boxes: usize, laid: &[usize], links: &[Link]) -> Vec<bool> {
    let mut out = vec![Vec::new(); boxes];
    for &at in laid {
        out[links[at].from].push(at);
    }
    let mut state = vec![Walk::New; boxes];
    let mut backward = vec![false; links.len()];
    for start in 0..boxes {
        if state[start] != Walk::New {
            continue;
        }
        state[start] = Walk::Open;
        let mut path = vec![(start, 0)];
        while let Some(top) = path.last_mut() {
            let (from, next) = *top;
            top.1 += 1;
            match out[from].get(next) {
                Some(&link) => {
                    let to = links[link].to;
                    match state[to] {
                        Walk::New => {
                            state[to] = Walk::Open;
                            path.push((to, 0));
                        }
                        Walk::Open => backward[link] = true,
                        Walk::Done => {}
                    }
                }
                None => {
                    state[from] = Walk::Done;
                    path.pop();
                }
            }
        }
    }
    backward
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walk {
    New,
    Open,
    Done,
}

/// Each box's rank: below every box that links to it by the link's length at least, and then
/// moved, as far as its links let it, to where its links are shortest.
fn ranked(boxes: usize, spans: &[(usize, usize, i32)]) -> Vec<usize> {
    let mut into = vec![Vec::new(); boxes];
    let mut out = vec![Vec::new(); boxes];
    for &(from, to, length) in spans {
        out[from].push((to, length));
        into[to].push((from, length));
    }
    let mut waiting: Vec<usize> = into.iter().map(Vec::len).collect();
    let mut sorted: Vec<usize> = (0..boxes).filter(|&at| waiting[at] == 0).collect();
    let mut next = 0;
    while next < sorted.len() {
        let from = sorted[next];
        next += 1;
        for &(to, _) in &out[from] {
            waiting[to] -= 1;
            if waiting[to] == 0 {
                sorted.push(to);
            }
        }
    }
    let mut rank = vec![0_i32; boxes];
    for &at in &sorted {
        rank[at] = into[at].iter().map(|&(from, length)| rank[from] + length).max().unwrap_or(0);
    }
    for _ in 0..boxes.min(16) {
        let mut moved = false;
        for &at in sorted.iter().rev() {
            let lowest = into[at].iter().map(|&(from, length)| rank[from] + length).max();
            let highest = out[at].iter().map(|&(to, length)| rank[to] - length).min();
            let wanted = match into[at].len().cmp(&out[at].len()) {
                std::cmp::Ordering::Greater => lowest,
                std::cmp::Ordering::Less => highest,
                std::cmp::Ordering::Equal => None,
            };
            if let Some(wanted) = wanted.filter(|&wanted| wanted != rank[at]) {
                rank[at] = wanted;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let least = rank.iter().copied().min().unwrap_or(0);
    rank.into_iter().map(|rank| (rank - least) as usize).collect()
}

/// The vertices of each rank in order: first as a walk from the boxes finds them, then sorted by
/// where their neighbors are, rank by rank down and up, keeping the order with fewest crossings.
fn ordered(vertices: &[Vertex], count: usize, above: &[Vec<usize>], below: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut order = vec![Vec::new(); count];
    let mut seen = vec![false; vertices.len()];
    for start in 0..vertices.len() {
        let mut stack = vec![start];
        while let Some(at) = stack.pop() {
            if seen[at] {
                continue;
            }
            seen[at] = true;
            order[vertices[at].rank].push(at);
            stack.extend(below[at].iter().rev());
        }
    }
    let mut spot = vec![0.0_f32; vertices.len()];
    let mark = |order: &[Vec<usize>], spot: &mut [f32]| {
        for rank in order {
            for (at, &vertex) in rank.iter().enumerate() {
                spot[vertex] = at as f32;
            }
        }
    };
    mark(&order, &mut spot);
    let mut best = order.clone();
    let mut fewest = crossings(&order, below, &spot);
    for round in 0..ORDER_ROUNDS {
        if fewest == 0 {
            break;
        }
        let down = round % 2 == 0;
        let ranks: Vec<usize> = if down { (1..count).collect() } else { (0..count.saturating_sub(1)).rev().collect() };
        for rank in ranks {
            let near = if down { above } else { below };
            let key = |vertex: usize| {
                let around = &near[vertex];
                if around.is_empty() {
                    spot[vertex]
                } else {
                    around.iter().map(|&other| spot[other]).sum::<f32>() / around.len() as f32
                }
            };
            let mut keyed: Vec<(f32, usize)> = order[rank].iter().map(|&vertex| (key(vertex), vertex)).collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            order[rank] = keyed.into_iter().map(|(_, vertex)| vertex).collect();
            for (at, &vertex) in order[rank].iter().enumerate() {
                spot[vertex] = at as f32;
            }
        }
        swapped(&mut order, &mut spot, above, below);
        let now = crossings(&order, below, &spot);
        if now < fewest {
            fewest = now;
            best = order.clone();
        }
    }
    best
}

/// Neighbors in a rank swapped wherever that makes fewer links cross.
fn swapped(order: &mut [Vec<usize>], spot: &mut [f32], above: &[Vec<usize>], below: &[Vec<usize>]) {
    let crossed = |spot: &[f32], left: usize, right: usize| {
        [above, below]
            .iter()
            .map(|near| {
                near[left].iter().map(|&a| near[right].iter().filter(|&&b| spot[a] > spot[b]).count()).sum::<usize>()
            })
            .sum::<usize>()
    };
    for _ in 0..4 {
        let mut better = false;
        for rank in order.iter_mut() {
            for at in 1..rank.len() {
                let (left, right) = (rank[at - 1], rank[at]);
                if crossed(spot, right, left) < crossed(spot, left, right) {
                    rank.swap(at - 1, at);
                    spot[left] = at as f32;
                    spot[right] = (at - 1) as f32;
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
}

fn crossings(order: &[Vec<usize>], below: &[Vec<usize>], spot: &[f32]) -> usize {
    let mut count = 0;
    for rank in order {
        let pairs: Vec<(f32, f32)> =
            rank.iter().flat_map(|&from| below[from].iter().map(move |&to| (spot[from], spot[to]))).collect();
        for (at, a) in pairs.iter().enumerate() {
            count += pairs[at + 1..].iter().filter(|b| (a.0 - b.0) * (a.1 - b.1) < 0.0).count();
        }
    }
    count
}

/// Where each vertex is across its rank: packed in order, then moved toward the middle of its
/// neighbors, ranks down then up, in the order kept, as close as their gaps let them. Links
/// between bends pull hardest, so long links run straight; but a box follows its short links
/// before a long one, and links turned back pull least, so they go around what they link rather
/// than pull it out of line.
fn settled(vertices: &[Vertex], order: &[Vec<usize>], chains: &[Vec<usize>], near: [&[Vec<usize>]; 2]) -> Vec<f32> {
    let [above, below] = near;
    let gap = |a: &Vertex, b: &Vertex| {
        let between = match (a.on_a_line(), b.on_a_line()) {
            (false, false) => BOX_GAP,
            (true, true) => LINE_GAP,
            _ => (BOX_GAP + LINE_GAP) / 2.0,
        };
        (a.across + b.across) / 2.0 + between
    };
    let pull = |a: usize, b: usize| {
        let (a, b) = (&vertices[a], &vertices[b]);
        let pull = match (a.on_a_line(), b.on_a_line()) {
            (true, true) => 8.0,
            (false, false) => 1.0,
            _ if a.run.is_some() || b.run.is_some() => 1.0,
            _ => 2.0,
        };
        let boxed = a.kind == Kind::Box || b.kind == Kind::Box;
        if (a.back || b.back) && boxed { pull / 8.0 } else { pull }
    };
    let mut across = vec![0.0_f32; vertices.len()];
    for rank in order {
        for pair in rank.windows(2) {
            across[pair[1]] = across[pair[0]] + gap(&vertices[pair[0]], &vertices[pair[1]]);
        }
    }
    let count = order.len();
    for round in 0..PLACE_ROUNDS {
        let ranks: Vec<usize> = if round % 2 == 0 { (0..count).collect() } else { (0..count).rev().collect() };
        let both = round >= PLACE_ROUNDS / 2;
        for rank in ranks {
            let wanted: Vec<(f32, f32)> = order[rank]
                .iter()
                .map(|&vertex| {
                    let pulled: Vec<(f32, f32)> = match (vertices[vertex].run, both, round % 2 == 0) {
                        // A link past ranks of boxes runs as one straight line, near its ends.
                        (Some(run), ..) => {
                            let chain = &chains[run];
                            let ends = [chain[0], chain[chain.len() - 1]].map(|end| (across[end], 0.5));
                            chain[1..chain.len() - 1].iter().map(|&bend| (across[bend], 1.0)).chain(ends).collect()
                        }
                        (None, true, _) => above[vertex]
                            .iter()
                            .chain(&below[vertex])
                            .map(|&other| (across[other], pull(vertex, other)))
                            .collect(),
                        (None, false, true) => {
                            above[vertex].iter().map(|&other| (across[other], pull(vertex, other))).collect()
                        }
                        (None, false, false) => {
                            below[vertex].iter().map(|&other| (across[other], pull(vertex, other))).collect()
                        }
                    };
                    let held = match &vertices[vertex] {
                        Vertex { back: true, .. } => 1.0 / 32.0,
                        Vertex { run: Some(_), .. } => 1.0 / 16.0,
                        _ => 1.0,
                    };
                    let weight = held * pulled.iter().map(|pull| pull.1).sum::<f32>().max(LEAST_PULL);
                    (middle(pulled).unwrap_or(across[vertex]), weight)
                })
                .collect();
            let gaps: Vec<f32> =
                order[rank].windows(2).map(|pair| gap(&vertices[pair[0]], &vertices[pair[1]])).collect();
            for (vertex, x) in order[rank].iter().zip(nearest(&wanted, &gaps)) {
                across[*vertex] = x;
            }
        }
    }
    let left = vertices.iter().zip(&across).map(|(vertex, x)| x - vertex.across / 2.0).fold(f32::INFINITY, f32::min);
    if left.is_finite() {
        for x in &mut across {
            *x -= left;
        }
    }
    across
}

/// The weighted median of `pulls` (where, how hard): where as much pulls on either side, or
/// halfway between the two in the middle when they split it evenly.
fn middle(mut pulls: Vec<(f32, f32)>) -> Option<f32> {
    pulls.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = pulls.iter().map(|pull| pull.1).sum::<f32>() / 2.0;
    let mut sum = 0.0;
    for (at, &(place, weight)) in pulls.iter().enumerate() {
        sum += weight;
        if (sum - half).abs() < 1e-3 {
            return Some(pulls.get(at + 1).map_or(place, |next| (place + next.0) / 2.0));
        }
        if sum > half {
            return Some(place);
        }
    }
    None
}

/// The places closest to `wanted` (where, how hard: in the weighted least squares) that keep each
/// next one `gaps` further on. With every place less its share of the gaps before it, those are
/// the places in order closest to the wanted ones, which pooling neighbors out of order finds; a
/// place wanted less gives way more.
pub(super) fn nearest(wanted: &[(f32, f32)], gaps: &[f32]) -> Vec<f32> {
    let mut before = vec![0.0_f32; wanted.len()];
    for at in 1..wanted.len() {
        before[at] = before[at - 1] + gaps[at - 1];
    }
    // Each pool: its weighted sum, its weight, how many places it holds.
    let mut pools: Vec<(f32, f32, usize)> = Vec::new();
    for (at, &(want, weight)) in wanted.iter().enumerate() {
        pools.push(((want - before[at]) * weight, weight, 1));
        while let [.., (earlier, earlier_weight, earlier_count), (sum, weight, count)] = pools[..] {
            if earlier / earlier_weight <= sum / weight {
                break;
            }
            pools.pop();
            let last = pools.len() - 1;
            pools[last] = (earlier + sum, earlier_weight + weight, earlier_count + count);
        }
    }
    let mut places = Vec::with_capacity(wanted.len());
    for (sum, weight, count) in pools {
        for _ in 0..count {
            places.push(sum / weight + before[places.len()]);
        }
    }
    places
}

/// Where each vertex is along the flow: on its rank's middle line, ranks as thick as what they
/// hold and a gap apart for each rank between them.
fn stacked(vertices: &[Vertex], order: &[Vec<usize>]) -> (Vec<f32>, f32) {
    let mut along = vec![0.0_f32; vertices.len()];
    let mut last: Option<(usize, f32, f32)> = None;
    for (rank, held) in order.iter().enumerate() {
        if held.is_empty() {
            continue;
        }
        let thick = held.iter().map(|&vertex| vertices[vertex].along).fold(0.0, f32::max);
        let middle = match last {
            None => thick / 2.0,
            Some((before, middle, before_thick)) => {
                middle + before_thick / 2.0 + (rank - before) as f32 * RANK_GAP / 2.0 + thick / 2.0
            }
        };
        for &vertex in held {
            along[vertex] = middle;
        }
        last = Some((rank, middle, thick));
    }
    (along, last.map_or(0.0, |(_, middle, thick)| middle + thick / 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Size {
        Size { w: 60.0, h: 30.0 }
    }

    fn link(from: usize, to: usize) -> Link {
        Link { from, to, length: 1, label: None }
    }

    fn graph(boxes: usize, links: Vec<Link>, flow: Flow) -> Graph {
        Graph { boxes: vec![square(); boxes], links, flow }
    }

    #[test]
    fn a_chain_goes_down_in_ranks_one_under_another() {
        let placed = place(&graph(3, vec![link(0, 1), link(1, 2)], Flow::Down));
        let [a, b, c] = [0, 1, 2].map(|at| placed.centers[at]);
        assert!(a.y < b.y && b.y < c.y);
        assert_eq!((a.x, b.x), (b.x, c.x), "straight down");
        assert_eq!(b.y - a.y, 30.0 + RANK_GAP);
        assert_eq!(placed.size, Size { w: 60.0, h: 3.0 * 30.0 + 2.0 * RANK_GAP });
    }

    #[test]
    fn a_chart_to_the_right_runs_across_and_one_upward_runs_up() {
        let right = place(&graph(2, vec![link(0, 1)], Flow::Right));
        assert!(right.centers[0].x < right.centers[1].x);
        assert_eq!(right.centers[0].y, right.centers[1].y);
        let up = place(&graph(2, vec![link(0, 1)], Flow::Up));
        assert!(up.centers[0].y > up.centers[1].y);
    }

    #[test]
    fn children_sit_side_by_side_under_their_parent_in_the_order_they_came() {
        let placed = place(&graph(3, vec![link(0, 1), link(0, 2)], Flow::Down));
        let [parent, first, second] = [0, 1, 2].map(|at| placed.centers[at]);
        assert_eq!(first.y, second.y);
        assert!(first.x < second.x);
        assert!(second.x - first.x >= 60.0 + BOX_GAP - 0.01, "a gap apart");
        assert!((parent.x - (first.x + second.x) / 2.0).abs() < 1.0, "the parent over the middle");
    }

    #[test]
    fn a_loop_turns_one_link_back_and_still_ranks_every_box() {
        let placed = place(&graph(3, vec![link(0, 1), link(1, 2), link(2, 0)], Flow::Down));
        let [a, b, c] = [0, 1, 2].map(|at| placed.centers[at]);
        assert!(a.y < b.y && b.y < c.y);
        let back = &placed.routes[2].through;
        assert!(back.first().unwrap().y > back.last().unwrap().y, "the link back runs from the bottom up");
    }

    #[test]
    fn a_source_sits_just_above_what_it_links_to() {
        // 0 → 1 → 2 → 3, and 4 → 3: 4 belongs next to 2, not at the top.
        let placed = place(&graph(5, vec![link(0, 1), link(1, 2), link(2, 3), link(4, 3)], Flow::Down));
        assert_eq!(placed.centers[4].y, placed.centers[2].y);
    }

    #[test]
    fn a_label_takes_room_between_the_ranks_on_its_link() {
        let label = Size { w: 80.0, h: 20.0 };
        let labelled = Graph {
            boxes: vec![square(); 2],
            links: vec![Link { from: 0, to: 1, length: 1, label: Some(label) }],
            flow: Flow::Down,
        };
        let placed = place(&labelled);
        let at = placed.routes[0].label.expect("placed");
        assert_eq!(placed.centers[1].y - placed.centers[0].y, 30.0 + RANK_GAP + 20.0);
        assert_eq!(at.y, (placed.centers[0].y + placed.centers[1].y) / 2.0);
        assert_eq!(placed.size.w, 80.0, "as wide as the label");
    }

    #[test]
    fn crossing_links_are_untangled() {
        // 0 → 3 and 1 → 2, in that order, cross unless the bottom rank is turned around.
        let placed = place(&graph(4, vec![link(0, 3), link(1, 2)], Flow::Down));
        let [a, b, c, d] = [0, 1, 2, 3].map(|at| placed.centers[at]);
        assert_eq!((a.x < b.x), (d.x < c.x));
    }

    #[test]
    fn a_longer_link_skips_ranks() {
        let long = Graph {
            boxes: vec![square(); 2],
            links: vec![Link { from: 0, to: 1, length: 2, label: None }],
            flow: Flow::Down,
        };
        let placed = place(&long);
        assert_eq!(placed.centers[1].y - placed.centers[0].y, 30.0 + 2.0 * RANK_GAP);
        assert_eq!(placed.routes[0].through.len(), 3);
    }

    #[test]
    fn the_middle_of_pulls_is_where_the_weight_splits() {
        assert_eq!(middle(Vec::new()), None);
        assert_eq!(middle(vec![(10.0, 1.0)]), Some(10.0));
        assert_eq!(middle(vec![(30.0, 1.0), (10.0, 1.0)]), Some(20.0), "two alike: between them");
        assert_eq!(middle(vec![(0.0, 1.0), (10.0, 8.0), (100.0, 1.0)]), Some(10.0));
        assert_eq!(middle(vec![(0.0, 2.0), (50.0, 0.25)]), Some(0.0), "a link turned back hardly pulls");
    }

    #[test]
    fn a_link_turned_back_leaves_its_ends_in_line() {
        // 0 → 1 → 2 → 3 with 3 → 1 back: 1, 2 and 3 stay one under another.
        let placed = place(&graph(4, vec![link(0, 1), link(1, 2), link(2, 3), link(3, 1)], Flow::Down));
        let xs = [0, 1, 2, 3].map(|at| placed.centers[at].x);
        assert!(xs.iter().all(|&x| (x - xs[0]).abs() < 2.0), "{xs:?}");
    }

    #[test]
    fn a_box_follows_its_short_links_before_one_that_passes_ranks() {
        // 0 → 1 → 2, and 0 → 2 past 1: the three stay one under another.
        let placed = place(&graph(3, vec![link(0, 1), link(1, 2), link(0, 2)], Flow::Down));
        let xs = [0, 1, 2].map(|at| placed.centers[at].x);
        assert!(xs.iter().all(|&x| (x - xs[0]).abs() < 2.0), "{xs:?}");
    }

    #[test]
    fn places_keep_their_gaps_and_come_as_near_as_they_can() {
        assert_eq!(nearest(&[(0.0, 1.0), (0.0, 1.0)], &[10.0]), vec![-5.0, 5.0]);
        assert_eq!(nearest(&[(0.0, 1.0), (50.0, 1.0)], &[10.0]), vec![0.0, 50.0]);
        assert_eq!(nearest(&[(10.0, 1.0), (0.0, 1.0), (30.0, 1.0)], &[10.0, 10.0]), vec![0.0, 10.0, 30.0]);
        assert_eq!(nearest(&[(0.0, 3.0), (0.0, 1.0)], &[8.0]), vec![-2.0, 6.0], "the one wanted less gives way more");
    }
}
