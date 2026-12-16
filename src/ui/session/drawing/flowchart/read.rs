//! Mermaid's flowchart syntax read into a [`Chart`]: nodes and their shapes, links and their
//! words, subgraphs. A statement it cannot read (a style, a class, a line still being written) is
//! passed over, so a chart that is still arriving shows what it has so far.

use std::collections::HashMap;

use super::{Chart, Edge, End, Flow, Group, Node, Shape, Stroke, Tip};

/// The chart `source` writes, or `None` when it is not a flowchart (`flowchart` or `graph` first).
pub(super) fn read(source: &str) -> Option<Chart> {
    let (title, body) = front_matter(source);
    let mut statements = statements(body).into_iter();
    let mut header = statements.next()?.split_whitespace();
    if !matches!(header.next()?, "flowchart" | "graph" | "flowchart-elk") {
        return None;
    }
    let flow = header.next().and_then(Flow::named).unwrap_or(Flow::Down);
    let mut reader = Reader { title, flow, ..Reader::default() };
    for statement in statements {
        reader.statement(statement);
    }
    Some(reader.chart())
}

/// The title in YAML front matter (`---` lines around `title: ...`), and what follows it.
fn front_matter(source: &str) -> (Option<String>, &str) {
    let Some(rest) = source.trim_start().strip_prefix("---") else { return (None, source) };
    let Some((first, rest)) = rest.split_once('\n') else { return (None, source) };
    if !first.trim().is_empty() {
        return (None, source);
    }
    let mut title = None;
    let mut read = 0;
    for line in rest.split_inclusive('\n') {
        read += line.len();
        if line.trim() == "---" {
            return (title, &rest[read..]);
        }
        if let Some(said) = line.strip_prefix("title:") {
            title = Some(words(said));
        }
    }
    (None, source)
}

/// The statements of `body`: its lines, and the parts of a line between `;`s, without comments.
fn statements(body: &str) -> Vec<&str> {
    let mut all = Vec::new();
    for line in body.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let (mut depth, mut quoted, mut piped, mut start) = (0_u32, false, false, 0);
        for (at, letter) in line.char_indices() {
            match letter {
                '"' => quoted = !quoted,
                _ if quoted => {}
                '[' | '(' | '{' => depth += 1,
                ']' | ')' | '}' => depth = depth.saturating_sub(1),
                '|' if depth == 0 => piped = !piped,
                ';' if depth == 0 && !piped => {
                    all.push(line[start..at].trim());
                    start = at + 1;
                }
                _ => {}
            }
        }
        all.push(line[start..].trim());
    }
    all.retain(|statement| !statement.is_empty());
    all
}

#[derive(Debug, Default)]
struct Reader {
    title: Option<String>,
    flow: Flow,
    nodes: Vec<Node>,
    named: HashMap<String, usize>,
    links: Vec<Linked>,
    groups: Vec<Group>,
    open: Vec<usize>,
}

/// A node as a statement names it, with its shape and words when it gives them.
struct Named {
    id: String,
    form: Option<(Shape, String)>,
}

/// What a statement says: the nodes it names, and the links it makes between them.
struct Said {
    named: Vec<Named>,
    links: Vec<Linked>,
}

/// A link between two nodes, by their ids.
#[derive(Debug)]
struct Linked {
    from: String,
    to: String,
    line: Line,
}

/// A link as written between two nodes.
#[derive(Debug, Clone)]
struct Line {
    stroke: Stroke,
    tips: [Tip; 2],
    length: u32,
    label: String,
}

impl Reader {
    fn statement(&mut self, statement: &str) {
        let word = statement.split(|letter: char| letter.is_whitespace() || letter == ':').next().unwrap_or("");
        let rest = statement[word.len()..].trim();
        match word {
            "subgraph" => self.open_group(rest),
            "end" if rest.is_empty() => {
                self.open.pop();
            }
            "direction" => {
                let flow = Flow::named(rest);
                match self.open.last() {
                    Some(&group) => self.groups[group].flow = flow,
                    None => self.flow = flow.unwrap_or(self.flow),
                }
            }
            "classDef" | "class" | "style" | "linkStyle" | "click" | "accTitle" | "accDescr" => {}
            _ => {
                if let Some(said) = chain(statement) {
                    for node in said.named {
                        self.name(node);
                    }
                    self.links.extend(said.links);
                }
            }
        }
    }

    fn open_group(&mut self, rest: &str) {
        let (id, title) = subgraph(rest).unwrap_or_else(|| (format!("subgraph {}", self.groups.len()), String::new()));
        self.groups.push(Group { id, title, flow: None, parent: self.open.last().copied() });
        self.open.push(self.groups.len() - 1);
    }

    /// Node `named` noted: new ones in the order they come, in the subgraph that first names them;
    /// what a later statement says of one's shape and words in place of what an earlier said.
    fn name(&mut self, named: Named) {
        let group = self.open.last().copied();
        let at = *self.named.entry(named.id.clone()).or_insert_with(|| {
            self.nodes.push(Node { id: named.id.clone(), label: named.id.clone(), shape: Shape::Box, group: None });
            self.nodes.len() - 1
        });
        let node = &mut self.nodes[at];
        if node.group.is_none() {
            node.group = group;
        }
        if let Some((shape, label)) = named.form {
            node.shape = shape;
            node.label = label;
        }
    }

    /// The chart read: a name that is a subgraph's is that subgraph, not a node.
    fn chart(self) -> Chart {
        let groups: HashMap<&str, usize> =
            self.groups.iter().enumerate().map(|(at, group)| (group.id.as_str(), at)).collect();
        let mut kept = vec![None; self.nodes.len()];
        let mut nodes = Vec::new();
        for (at, node) in self.nodes.into_iter().enumerate() {
            if !groups.contains_key(node.id.as_str()) {
                kept[at] = Some(nodes.len());
                nodes.push(node);
            }
        }
        let end = |id: &str| match groups.get(id) {
            Some(&group) => Some(End::Group(group)),
            None => kept[*self.named.get(id)?].map(End::Node),
        };
        let edges = self
            .links
            .iter()
            .filter_map(|Linked { from, to, line }| {
                Some(Edge {
                    from: end(from)?,
                    to: end(to)?,
                    label: line.label.clone(),
                    stroke: line.stroke,
                    tips: line.tips,
                    length: line.length,
                })
            })
            .collect();
        Chart { title: self.title, flow: self.flow, nodes, edges, groups: self.groups }
    }
}

/// A subgraph's id and title: `id`, `id [Title]`, `"Title"`, or words that are both.
fn subgraph(rest: &str) -> Option<(String, String)> {
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('"') {
        let title = words(rest);
        return Some((title.clone(), title));
    }
    let mut at = Cursor { rest };
    if let Some(id) = ident(&mut at) {
        at.skip_space();
        if at.rest.is_empty() {
            return Some((id.to_owned(), id.to_owned()));
        }
        if at.eat("[")
            && let Some(title) = at.until("]")
        {
            return Some((id.to_owned(), words(title)));
        }
    }
    Some((rest.to_owned(), words(rest)))
}

/// A statement of nodes and the links between them (`A --> B & C -.-> D`): the nodes it names and
/// the links it makes, or `None` when it is not one.
fn chain(statement: &str) -> Option<Said> {
    let mut at = Cursor { rest: statement };
    let mut named = Vec::new();
    let mut links = Vec::new();
    let mut from = nodes(&mut at, &mut named)?;
    loop {
        at.skip_space();
        if at.rest.is_empty() {
            break;
        }
        let mut line = link(&mut at)?;
        at.skip_space();
        if at.eat("|") {
            line.label = words(at.until("|")?);
            at.skip_space();
        }
        let to = nodes(&mut at, &mut named)?;
        for a in &from {
            for b in &to {
                links.push(Linked { from: a.clone(), to: b.clone(), line: line.clone() });
            }
        }
        from = to;
    }
    Some(Said { named, links })
}

/// Nodes joined by `&`, noted in `named`; their ids.
fn nodes(at: &mut Cursor<'_>, named: &mut Vec<Named>) -> Option<Vec<String>> {
    let mut ids = Vec::new();
    loop {
        let node = node(at)?;
        ids.push(node.id.clone());
        named.push(node);
        at.skip_space();
        if !at.eat("&") {
            return Some(ids);
        }
        at.skip_space();
    }
}

/// A node: its id, then its shape and words (`A[words]`, `A{words}`, `A@{ shape: ... }`), then
/// a class (`:::name`), which it passes over.
fn node(at: &mut Cursor<'_>) -> Option<Named> {
    let id = ident(at)?.to_owned();
    let form = if at.eat("@{") { Some(described(at.until("}")?, &id)) } else { shaped(at)? };
    if at.eat(":::") {
        ident(at)?;
    }
    Some(Named { id, form })
}

/// Mermaid's brackets, each with how it may close and the shape that makes, longest first.
const BRACKETS: [(&str, &[(&str, Shape)]); 12] = [
    ("(((", &[(")))", Shape::DoubleCircle)]),
    ("((", &[("))", Shape::Circle)]),
    ("([", &[("])", Shape::Stadium)]),
    ("(", &[(")", Shape::Round)]),
    ("[[", &[("]]", Shape::Subroutine)]),
    ("[(", &[(")]", Shape::Cylinder)]),
    ("[/", &[("/]", Shape::Lean), ("\\]", Shape::Trapezoid)]),
    ("[\\", &[("\\]", Shape::LeanBack), ("/]", Shape::TrapezoidBack)]),
    ("[", &[("]", Shape::Box)]),
    ("{{", &[("}}", Shape::Hexagon)]),
    ("{", &[("}", Shape::Diamond)]),
    (">", &[("]", Shape::Flag)]),
];

/// A node's shape and words in brackets; `Some(None)` when it has none, `None` when they are not
/// closed.
fn shaped(at: &mut Cursor<'_>) -> Option<Option<(Shape, String)>> {
    for (open, closes) in BRACKETS {
        let Some(inside) = at.rest.strip_prefix(open) else { continue };
        if let Some((said, shape, used)) = closed(inside, closes) {
            at.rest = &inside[used..];
            return Some(Some((shape, words(said))));
        }
    }
    if at.rest.starts_with(['[', '(', '{', '>']) { None } else { Some(None) }
}

/// The words before the first of `closes` in `inside` (all of a quoted text), the shape that
/// close makes, and how far it reaches.
fn closed<'a>(inside: &'a str, closes: &[(&str, Shape)]) -> Option<(&'a str, Shape, usize)> {
    let lead = inside.len() - inside.trim_start().len();
    if let Some(quoted) = inside[lead..].strip_prefix('"') {
        let said = &quoted[..quoted.find('"')?];
        let after = &quoted[said.len() + 1..];
        let space = after.len() - after.trim_start().len();
        let (close, shape) = closes.iter().find(|(close, _)| after[space..].starts_with(close))?;
        return Some((said, *shape, inside.len() - after.len() + space + close.len()));
    }
    closes
        .iter()
        .filter_map(|&(close, shape)| inside.find(close).map(|at| (at, close, shape)))
        .min_by_key(|(at, ..)| *at)
        .map(|(at, close, shape)| (&inside[..at], shape, at + close.len()))
}

/// A node described as Mermaid's `A@{ shape: diamond, label: "Words" }` has it.
fn described(inside: &str, id: &str) -> (Shape, String) {
    let mut shape = Shape::Box;
    let mut label = id.to_owned();
    for pair in inside.split(',') {
        let Some((key, value)) = pair.split_once(':') else { continue };
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "label" => label = words(value),
            "shape" => shape = shape_named(value),
            _ => {}
        }
    }
    (shape, label)
}

fn shape_named(name: &str) -> Shape {
    match name {
        "rounded" | "event" => Shape::Round,
        "stadium" | "pill" | "terminal" => Shape::Stadium,
        "subproc" | "subprocess" | "subroutine" | "fr-rect" | "framed-rectangle" => Shape::Subroutine,
        "cyl" | "cylinder" | "database" | "db" => Shape::Cylinder,
        "circle" | "circ" => Shape::Circle,
        "dbl-circ" | "double-circle" => Shape::DoubleCircle,
        "diam" | "diamond" | "decision" | "question" => Shape::Diamond,
        "hex" | "hexagon" | "prepare" => Shape::Hexagon,
        "lean-r" | "lean-right" | "in-out" => Shape::Lean,
        "lean-l" | "lean-left" | "out-in" => Shape::LeanBack,
        "trap-b" | "trapezoid" | "trapezoid-bottom" | "priority" => Shape::Trapezoid,
        "trap-t" | "inv-trapezoid" | "trapezoid-top" | "manual" => Shape::TrapezoidBack,
        "flag" | "asymmetric" | "odd" => Shape::Flag,
        _ => Shape::Box,
    }
}

/// A link: its tips, its stroke, its length, and the words written in it (`-- words -->`).
fn link(at: &mut Cursor<'_>) -> Option<Line> {
    // A link's own id (`e1@-->`), passed over.
    let before = at.rest;
    if ident(at).is_none() || !at.eat("@") {
        at.rest = before;
    }
    let mut letters = at.rest.chars();
    let tail = match (letters.next()?, letters.next()) {
        ('<', _) => Tip::Arrow,
        ('o', Some('-' | '=')) => Tip::Circle,
        ('x', Some('-' | '=')) => Tip::Cross,
        _ => Tip::None,
    };
    if tail != Tip::None {
        at.bump();
    }
    let (stroke, head, length, label) = match at.rest.chars().next()? {
        '~' => {
            let long = at.count('~');
            (long >= 3).then_some((Stroke::Hidden, Tip::None, long - 2, String::new()))?
        }
        '-' if at.rest.starts_with("-.") => dotted(at)?,
        mark @ ('-' | '=') => solid(at, mark)?,
        _ => return None,
    };
    Some(Line { stroke, tips: [tail, head], length: length as u32, label })
}

/// `-.->`, `-..->`, `-.-`, or `-. words .->`.
fn dotted(at: &mut Cursor<'_>) -> Option<(Stroke, Tip, usize, String)> {
    at.eat("-");
    let dots = at.count('.');
    if at.eat("-") {
        return Some((Stroke::Dotted, head(at), dots, String::new()));
    }
    if dots != 1 || !at.rest.starts_with(char::is_whitespace) {
        return None;
    }
    let said = at.until(".-")?;
    let more = at.count('.');
    Some((Stroke::Dotted, head(at), 1 + more, words(said.trim_end_matches('.'))))
}

/// `-->`, `---`, `--->`, `==>`, `===`, or `-- words -->`, `== words ==>`.
fn solid(at: &mut Cursor<'_>, mark: char) -> Option<(Stroke, Tip, usize, String)> {
    let stroke = if mark == '=' { Stroke::Thick } else { Stroke::Solid };
    let long = at.count(mark);
    let tip = head(at);
    if tip != Tip::None {
        return (long >= 2).then_some((stroke, tip, long - 1, String::new()));
    }
    if long >= 3 {
        return Some((stroke, Tip::None, long - 2, String::new()));
    }
    if long != 2 || !at.rest.starts_with(char::is_whitespace) {
        return None;
    }
    let said = at.until(&format!("{mark}{mark}"))?;
    let long = 2 + at.count(mark);
    let tip = head(at);
    let length = if tip == Tip::None { long.checked_sub(2).filter(|&length| length > 0)? } else { long - 1 };
    Some((stroke, tip, length, words(said)))
}

/// The tip at a link's end: `>`, or `o` and `x` when no name goes on after them.
fn head(at: &mut Cursor<'_>) -> Tip {
    let mut letters = at.rest.chars();
    let tip = match (letters.next(), letters.next()) {
        (Some('>'), _) => Tip::Arrow,
        (Some('o'), next) if !next.is_some_and(named_by) => Tip::Circle,
        (Some('x'), next) if !next.is_some_and(named_by) => Tip::Cross,
        _ => return Tip::None,
    };
    at.bump();
    tip
}

fn named_by(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

/// A name: letters, digits and `_`, with `-` or `.` between them (`icebow-client`), but not the
/// start of a link (`A-->B`).
fn ident<'a>(at: &mut Cursor<'a>) -> Option<&'a str> {
    let mut end = 0;
    let mut letters = at.rest.char_indices().peekable();
    while let Some((spot, letter)) = letters.next() {
        let joins = matches!(letter, '-' | '.') && end > 0 && letters.peek().is_some_and(|&(_, next)| named_by(next));
        if !named_by(letter) && !joins {
            break;
        }
        end = spot + letter.len_utf8();
    }
    let id = &at.rest[..end];
    at.rest = &at.rest[end..];
    (end > 0).then_some(id)
}

/// Mermaid's words as shown: without quotes, Markdown's marks, or HTML tags but `<br>` (a new
/// line), with its entities (`#quot;`, `&amp;`) as what they stand for.
fn words(said: &str) -> String {
    let said = said.trim();
    let said = said.strip_prefix('"').and_then(|said| said.strip_suffix('"')).unwrap_or(said);
    let (said, marked) = match said.strip_prefix('`').and_then(|said| said.strip_suffix('`')) {
        Some(inner) => (inner, true),
        None => (said, false),
    };
    let mut plain = untagged(said);
    if marked {
        plain = plain.replace("**", "").replace("__", "");
    }
    let plain = unescaped(&plain);
    let lines: Vec<String> = plain.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    lines.join("\n").trim().to_owned()
}

/// `said` without HTML tags, a `<br>` a new line.
fn untagged(said: &str) -> String {
    let mut plain = String::with_capacity(said.len());
    let mut rest = said;
    while let Some(open) = rest.find('<') {
        plain.push_str(&rest[..open]);
        let tag = &rest[open..];
        let close =
            tag.find('>').filter(|_| tag[1..].starts_with(|letter: char| letter.is_alphabetic() || letter == '/'));
        match close {
            Some(close) => {
                let name = tag[1..close].trim().trim_end_matches('/').trim();
                if name.eq_ignore_ascii_case("br") {
                    plain.push('\n');
                }
                rest = &tag[close + 1..];
            }
            None => {
                plain.push('<');
                rest = &tag[1..];
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// `said` with Mermaid's entities (`#quot;`, `#35;`) and HTML's (`&amp;`, `&#35;`) as what they
/// stand for.
fn unescaped(said: &str) -> String {
    let mut plain = String::with_capacity(said.len());
    let mut rest = said;
    while let Some(start) = rest.find(['#', '&']) {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let after = if rest[start..].starts_with('&') { after.strip_prefix('#').unwrap_or(after) } else { after };
        let stands = after.find(';').filter(|&end| end > 0 && end <= 8).and_then(|end| {
            let name = &after[..end];
            let letter = match name {
                "quot" => '"',
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "nbsp" => ' ',
                "apos" => '\'',
                number => char::from_u32(number.parse().ok()?)?,
            };
            Some((letter, &after[end + 1..]))
        });
        match stands {
            Some((letter, after)) => {
                plain.push(letter);
                rest = after;
            }
            None => {
                plain.push_str(&rest[start..start + 1]);
                rest = &rest[start + 1..];
            }
        }
    }
    plain.push_str(rest);
    plain
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn eat(&mut self, said: &str) -> bool {
        match self.rest.strip_prefix(said) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn bump(&mut self) {
        let mut letters = self.rest.chars();
        letters.next();
        self.rest = letters.as_str();
    }

    fn skip_space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// How many `letter`s in a row it passed.
    fn count(&mut self, letter: char) -> usize {
        let after = self.rest.trim_start_matches(letter);
        let count = (self.rest.len() - after.len()) / letter.len_utf8();
        self.rest = after;
        count
    }

    /// What comes before `end`, passing both.
    fn until(&mut self, end: &str) -> Option<&'a str> {
        let at = self.rest.find(end)?;
        let before = &self.rest[..at];
        self.rest = &self.rest[at + end.len()..];
        Some(before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(chart: &Chart) -> Vec<&str> {
        chart.nodes.iter().map(|node| node.label.as_str()).collect()
    }

    fn links(chart: &Chart) -> Vec<(String, String)> {
        let name = |end: End| match end {
            End::Node(at) => chart.nodes[at].id.clone(),
            End::Group(at) => format!("[{}]", chart.groups[at].id),
        };
        chart.edges.iter().map(|edge| (name(edge.from), name(edge.to))).collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.to_owned(), b.to_owned())
    }

    #[test]
    fn the_chart_from_the_dashboard_reads_as_five_nodes_and_nine_links() {
        let chart = read(
            "flowchart LR\n    App[Icebow app] --> Client[icebow-client]\n    Host[icebowd] --> Client\n    App --> Link[icebow-link]\n    Host --> Link\n    Client --> Link\n    App --> Proto[icebow-proto]\n    Host --> Proto\n    Client --> Proto\n    Link --> Proto",
        )
        .unwrap();
        assert_eq!(chart.flow, Flow::Right);
        assert_eq!(labels(&chart), ["Icebow app", "icebow-client", "icebowd", "icebow-link", "icebow-proto"]);
        assert_eq!(chart.edges.len(), 9);
        assert_eq!(links(&chart)[0], pair("App", "Client"));
        assert!(chart.edges.iter().all(|edge| edge.tips == [Tip::None, Tip::Arrow] && edge.stroke == Stroke::Solid));
    }

    #[test]
    fn only_a_flowchart_is_read() {
        assert!(read("sequenceDiagram\n  A->>B: hi").is_none());
        assert!(read("").is_none());
        assert_eq!(read("graph").unwrap().flow, Flow::Down);
        assert_eq!(read("graph BT").unwrap().flow, Flow::Up);
        assert_eq!(read("flowchart RL").unwrap().flow, Flow::Left);
    }

    #[test]
    fn brackets_give_shapes() {
        let chart = read(
            "flowchart TD\nA[box] --> B(round) --> C([stadium]) --> D[[sub]] --> E[(db)] --> F((circle))\nG{choice} --> H{{hex}} --> I[/lean/] --> J[\\back\\] --> K[/trap\\] --> L[\\inv/] --> M>flag] --> N(((ring)))",
        )
        .unwrap();
        let shapes: Vec<Shape> = chart.nodes.iter().map(|node| node.shape).collect();
        use Shape::*;
        assert_eq!(
            shapes,
            [
                Box,
                Round,
                Stadium,
                Subroutine,
                Cylinder,
                Circle,
                Diamond,
                Hexagon,
                Lean,
                LeanBack,
                Trapezoid,
                TrapezoidBack,
                Flag,
                DoubleCircle
            ]
        );
        assert_eq!(chart.nodes[4].label, "db");
        assert_eq!(chart.edges.len(), 12);
    }

    #[test]
    fn links_have_strokes_tips_lengths_and_words() {
        let chart = read(
            "graph LR\nA -.-> B\nB ==> C\nC --- D\nD --o E\nE --x F\nF <--> G\nG ~~~ H\nH ---> I\nI -- yes --> J\nJ -->|no| K\nK -. maybe .-> L\nL == sure ==> M\nM -- plain --- N",
        )
        .unwrap();
        let seen: Vec<(Stroke, [Tip; 2], u32, &str)> =
            chart.edges.iter().map(|edge| (edge.stroke, edge.tips, edge.length, edge.label.as_str())).collect();
        use Stroke::*;
        use Tip::{Arrow, Circle, Cross};
        let none = Tip::None;
        assert_eq!(
            seen,
            [
                (Dotted, [none, Arrow], 1, ""),
                (Thick, [none, Arrow], 1, ""),
                (Solid, [none, none], 1, ""),
                (Solid, [none, Circle], 1, ""),
                (Solid, [none, Cross], 1, ""),
                (Solid, [Arrow, Arrow], 1, ""),
                (Hidden, [none, none], 1, ""),
                (Solid, [none, Arrow], 2, ""),
                (Solid, [none, Arrow], 1, "yes"),
                (Solid, [none, Arrow], 1, "no"),
                (Dotted, [none, Arrow], 1, "maybe"),
                (Thick, [none, Arrow], 1, "sure"),
                (Solid, [none, none], 1, "plain"),
            ]
        );
    }

    #[test]
    fn chains_and_ampersands_link_every_pair() {
        let chart = read("graph TD\nA & B --> C & D --> E").unwrap();
        assert_eq!(
            links(&chart),
            [pair("A", "C"), pair("A", "D"), pair("B", "C"), pair("B", "D"), pair("C", "E"), pair("D", "E")]
        );
    }

    #[test]
    fn subgraphs_hold_the_nodes_first_named_in_them_and_links_to_them_reach_the_subgraph() {
        let chart = read(
            "flowchart TB\n  c1-->a2\n  subgraph one [The first]\n    direction LR\n    a1-->a2\n  end\n  subgraph two\n    b1-->b2\n    subgraph three\n      t1\n    end\n  end\n  one --> two\n  c1 --> three",
        )
        .unwrap();
        let group = |id: &str| chart.nodes.iter().find(|node| node.id == id).unwrap().group;
        assert_eq!(group("c1"), None);
        assert_eq!(group("a2"), Some(0), "named in a subgraph after the chart named it");
        assert_eq!(group("b2"), Some(1));
        assert_eq!(group("t1"), Some(2));
        assert_eq!(chart.groups[0].title, "The first");
        assert_eq!(chart.groups[0].flow, Some(Flow::Right));
        assert_eq!(chart.groups[2].parent, Some(1));
        assert!(links(&chart).contains(&pair("[one]", "[two]")));
        assert!(links(&chart).contains(&pair("c1", "[three]")));
        assert!(!chart.nodes.iter().any(|node| node.id == "one"), "a subgraph is not a node");
    }

    #[test]
    fn words_lose_quotes_tags_and_entities() {
        let chart = read(
            "graph TD\nA[\"Say (it) [here]\"] --> B[\"line one<br/>line two\"]\nC[\"`**bold** words`\"] --> D[#quot;quoted#quot; &amp; more]",
        )
        .unwrap();
        assert_eq!(labels(&chart), ["Say (it) [here]", "line one\nline two", "bold words", "\"quoted\" & more"]);
    }

    #[test]
    fn what_cannot_be_read_is_passed_over() {
        let chart = read(
            "%%{init: {'theme':'dark'}}%%\ngraph TD\n%% a note\nA --> B\nclassDef warm fill:#f96\nclass A warm\nstyle B fill:#fff\nA:::warm --> C\nB --> D[half writ",
        )
        .unwrap();
        assert_eq!(links(&chart), [pair("A", "B"), pair("A", "C")]);
    }

    #[test]
    fn a_title_comes_from_front_matter_and_statements_split_at_semicolons() {
        let chart = read("---\ntitle: How it flows\n---\ngraph LR; A-->B; B-->C").unwrap();
        assert_eq!(chart.title(), Some("How it flows"));
        assert_eq!(links(&chart), [pair("A", "B"), pair("B", "C")]);
    }

    #[test]
    fn shapes_can_be_described() {
        let chart = read("flowchart TD\nA@{ shape: diamond, label: \"Ready?\" } --> B@{ shape: cyl }").unwrap();
        assert_eq!((chart.nodes[0].shape, chart.nodes[0].label.as_str()), (Shape::Diamond, "Ready?"));
        assert_eq!((chart.nodes[1].shape, chart.nodes[1].label.as_str()), (Shape::Cylinder, "B"));
    }
}
