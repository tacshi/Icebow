//! What an agent draws: a picture from its draw tool, and a flowchart written in its words
//! (```` ```mermaid ````), each on a card with its title.

mod flowchart;

use crate::i18n::{tr, tr_args};
use std::rc::Rc;

use nsh_base::{MarkdownExtension, text_view::CustomNode, theme};
use nsh_core::{
    ResizeMode,
    canvas::{CanvasTextAlign, CanvasTextBaseline, LineCap, LineJoin},
    color::Rgba,
    element::ImageSrc,
    prelude::*,
};

use self::flowchart::{Chart, Ink, Mark, Picture, Step, Text, Type as Words, Types};
use crate::{
    timeline::Visual,
    ui::{
        button::{NavFocusable, focus_ring},
        icons::data_url,
        text::{Type, label},
        tokens::{self, Corner},
    },
};

const MERMAID: &str = "mermaid";
const FLOWCHART: &str = "flowchart";
/// How wide a picture is for its height until it says.
pub(super) const WIDE: f32 = 16.0 / 9.0;
/// The least a chart is scaled down to fit its card: past that it scrolls across instead.
const LEAST_SCALE: f32 = 0.7;

/// Replaces `currentColor` in `svg` with the theme's foreground ink hex.
pub(super) fn ink_svg(svg: &str) -> String {
    let ink = Rgba::from(color(theme().foreground));
    let hex = format!("#{:02x}{:02x}{:02x}", to_byte(ink.r), to_byte(ink.g), to_byte(ink.b));
    svg.replace("currentColor", &hex).replace("currentcolor", &hex)
}

/// `visual` as a picture entry `(name, data_url)` for the fullscreen viewer.
pub(super) fn shot(visual: &Visual) -> (SharedString, SharedString) {
    let name = if visual.title.trim().is_empty() { tr("app.turn_drawing.sketch") } else { visual.title.clone() };
    (name, data_url(&ink_svg(&visual.svg)).into())
}

/// A picture the agent drew, in the text color, pressed to open fullscreen.
pub(super) fn drawn(
    shown: impl Fn() -> Visual + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let ratio = move || shown().proportion().unwrap_or(WIDE);
    let inked = move || ImageSrc::from(data_url(&ink_svg(&shown().svg)));
    let picture = image(inked).w_full().aspect_ratio(ratio).object_fit(ResizeMode::Contain);
    let spoken = move || match shown().title {
        title if title.is_empty() => tr("app.turn_drawing.look_at_sketch"),
        title => tr_args("app.turn_drawing.look_at_title", &[("title", &title)]),
    };
    let card = nsh_base::button()
        .w_full()
        .p_3()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| theme().card)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(move || on_look(vec![shot(&untracked(shown))], 0))
        .nav_focus_in_scope(10, 35, false, move || {
            on_look(vec![shot(&untracked(shown))], 0);
            true
        })
        .child(picture);
    view()
        .gap_1p5()
        .child(when(
            move || !shown().title.is_empty(),
            move || label(move || shown().title, Type::Meta).text_color(|| theme().muted_foreground),
        ))
        .child(card)
}

fn to_byte(part: f32) -> u8 {
    (part.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Mermaid blocks in the words, read as custom nodes [`FLOWCHART`] for [`flowchart`] to draw.
pub(super) fn flowcharts() -> MarkdownExtension {
    MarkdownExtension::language(FLOWCHART, MERMAID)
}

/// Mermaid block `node` as its flowchart drawn; other Mermaid diagrams are code, as `written`
/// shows a fenced block.
pub(super) fn flowchart(node: &CustomNode, written: impl Fn(SharedString) -> AnyElement) -> AnyElement {
    match Chart::read(&node.text).filter(|chart| !chart.is_empty()) {
        Some(chart) => charted(&chart).into_element(),
        None => written(fenced(&node.text)),
    }
}

/// `code` as a fenced Mermaid block, its fence longer than any run of backticks in it.
fn fenced(code: &str) -> SharedString {
    let longest = code.split(|letter| letter != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{MERMAID}\n{code}\n{fence}").into()
}

/// The faces a chart's words are set in.
struct Faces {
    node: Face,
    label: Face,
    title: Face,
}

struct Face {
    font: String,
    line: f32,
}

impl Face {
    fn of(size: f32, weight: u16) -> Face {
        let family = theme().font_sans.clone().unwrap_or_else(|| "system-ui".into());
        Face { font: format!("{weight} {size}px {family}"), line: (size * 1.4).round() }
    }

    fn width(&self, line: &str) -> f32 {
        measure_text(&self.font, line).0
    }
}

fn charted(chart: &Chart) -> View {
    let size = (tokens::prose() * font_scale()).round();
    let faces =
        Faces { node: Face::of(size - 2.0, 400), label: Face::of(size - 3.0, 400), title: Face::of(size - 3.0, 500) };
    let node = |line: &str| faces.node.width(line);
    let label = |line: &str| faces.label.width(line);
    let types = Types {
        node: Words { width: &node, line: faces.node.line },
        label: Words { width: &label, line: faces.label.line },
    };
    let picture = Rc::new(chart.drawn(&types));
    let natural = picture.size;
    let room = signal(0.0_f32);
    let scale = move || fitted(room.get(), natural.w);
    let faces = Rc::new(faces);
    let painting = move || painted(&picture, scale(), &faces);
    let shown = canvas(painting).w(move || px(natural.w * scale())).h(move || px(natural.h * scale()));
    let across = scroll()
        .horizontal()
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size.width.0))
        .child(view().items_center().w(move || px(room.get().max(natural.w * scale()))).child(shown));
    let spoken: SharedString = chart.spoken().into();
    let title = signal(SharedString::from(chart.title().unwrap_or_default().to_owned()));
    carded(move || spoken.clone(), move || title.get(), across)
}

/// How much a chart `natural` wide is scaled to fit `room`: never up, and down only so far.
fn fitted(room: f32, natural: f32) -> f32 {
    if room <= 0.0 || natural <= room { 1.0 } else { (room / natural).max(LEAST_SCALE) }
}

/// `picture` drawn at `scale`, in the theme's colors.
fn painted(picture: &Picture, scale: f32, faces: &Faces) -> Painter {
    let theme = theme();
    let ink = |ink: Ink| {
        color(match ink {
            Ink::Node => theme.muted,
            Ink::Rim => theme.border,
            Ink::Line => theme.muted_foreground,
            Ink::Chip => theme.card,
            Ink::Group => theme.muted_foreground.opacity(0.5),
        })
    };
    let mut painter = Painter::new()
        .scale(scale, scale)
        .line_cap(LineCap::Round)
        .line_join(LineJoin::Round)
        .text_align(CanvasTextAlign::Center)
        .text_baseline(CanvasTextBaseline::Middle);
    for mark in &picture.marks {
        painter = match mark {
            Mark::Shape { path, fill, pen } => {
                let mut painter = traced(painter.begin_path(), path);
                if let Some(fill) = fill {
                    painter = painter.fill_color(ink(*fill)).fill();
                }
                if let Some(pen) = pen {
                    let dashes = pen.dashes.map(|[dash, gap]| vec![px(dash), px(gap)]).unwrap_or_default();
                    painter = painter.stroke_color(ink(pen.ink)).line_width(pen.width).line_dash(&dashes).stroke();
                }
                painter
            }
            Mark::Words { lines, at, text } => {
                let (face, words) = match text {
                    Text::Node => (&faces.node, theme.foreground),
                    Text::Label => (&faces.label, theme.muted_foreground),
                    Text::Title => (&faces.title, theme.muted_foreground),
                };
                let top = at.y - (lines.len() as f32 - 1.0) * face.line / 2.0;
                let painter = painter.font(&face.font).fill_color(color(words));
                lines
                    .iter()
                    .enumerate()
                    .fold(painter, |painter, (row, line)| painter.fill_text(line, at.x, top + row as f32 * face.line))
            }
        };
    }
    painter
}

fn traced(painter: Painter, path: &[Step]) -> Painter {
    let at = |point: flowchart::Point| point2(point);
    path.iter().fold(painter, |painter, step| match *step {
        Step::Move(to) => painter.move_to(to.x, to.y),
        Step::Line(to) => painter.line_to(to.x, to.y),
        Step::Curve(a, b, to) => painter.bezier_curve_to(at(a), at(b), at(to)),
        Step::Close => painter.close_path(),
    })
}

fn point2(point: flowchart::Point) -> Point<Points> {
    Point { x: px(point.x), y: px(point.y) }
}

/// A picture on a card, its title over it, named `spoken` to screen readers.
fn carded(
    spoken: impl Fn() -> SharedString + 'static,
    title: impl Fn() -> SharedString + Copy + 'static,
    picture: impl IntoElement,
) -> View {
    view()
        .gap_1p5()
        .accessible(true)
        .label(spoken)
        .child(when(
            move || !title().is_empty(),
            move || label(title, Type::Meta).text_color(|| theme().muted_foreground),
        ))
        .child(view().p_3().rounded(|| tokens::corner(Corner::Large)).bg(|| theme().card).child(picture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_shrinks_to_fit_but_not_past_where_it_would_be_hard_to_read() {
        assert_eq!(fitted(600.0, 400.0), 1.0, "never grown");
        assert_eq!(fitted(300.0, 400.0), 0.75);
        assert_eq!(fitted(100.0, 400.0), LEAST_SCALE, "then scrolled");
        assert_eq!(fitted(0.0, 400.0), 1.0, "before its card is laid out");
    }

    #[test]
    fn a_fence_outlasts_the_backticks_inside() {
        assert_eq!(fenced("graph TD"), "```mermaid\ngraph TD\n```");
        assert_eq!(fenced("A[\"````\"]"), "`````mermaid\nA[\"````\"]\n`````");
    }
}
