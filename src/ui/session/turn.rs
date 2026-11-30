use std::time::Duration;

use nsh_base::{
    ButtonElement, TextViewElement, TextViewLinks, TextViewPart, TextViewParts, TextViewSelectionEvent, text_view,
    theme,
};
use nsh_core::{ResizeMode, color::Rgba, element::ImageSrc, prelude::*, time::unix_ms};

use crate::{
    timeline::{Block, Entry, Picture, Stands, Visual, Work, lasted},
    ui::{
        button::focus_ring,
        icons::{Icon, data_url, icon_of},
        motion,
        text::{Type, label, mono, quoted},
        tokens::{self, Corner, Ink},
    },
};

const DOT_SLOT: f32 = 14.0;
const TICKS: Duration = Duration::from_secs(1);

fn clock() -> ReadSignal<f64> {
    let now = signal(unix_ms());
    spawn(async move {
        loop {
            timer(TICKS).await;
            now.set(unix_ms());
        }
    });
    now.read_only()
}

pub fn breathing_dot(ink: Ink) -> View {
    let breath = motion();
    if !reduce_motion() {
        let _ = breath.play(motion::breathes());
    }
    view().size(px(7.0)).flex_shrink_0().rounded_full().bg(move || tokens::ink(ink)).bind_motion(&breath)
}

fn note(words: impl Fn() -> SharedString + 'static, on_ask: impl Fn(SharedString) + Copy + 'static) -> View {
    let shown = text_view()
        .markdown(move || Some(words()))
        .gap_1p5()
        .text_size(px(tokens::prose()))
        .line_height(px(tokens::prose_line()))
        .text_color(|| theme().foreground);
    quotable(shown, on_ask)
}

fn lines(all: impl Fn() -> Vec<Entry> + Copy + 'static, on_ask: impl Fn(SharedString) + Copy + 'static) -> View {
    let keyed = move || {
        let all = all();
        all.into_iter().enumerate().map(|(at, line)| ((at, matches!(line, Entry::Note(_))), line)).collect::<Vec<_>>()
    };
    let line = move |line: ReadSignal<((usize, bool), Entry)>, _| {
        let arrives = motion().entering(motion::line_arrives());
        let words = move || {
            line.with(|(_, line)| match line {
                Entry::Note(words) | Entry::Step { text: words, .. } => words.clone(),
            })
        };
        if line.with_untracked(|((_, said), _)| *said) {
            return view().bind_motion(&arrives).py_1().child(note(words, on_ask)).into_element();
        }
        let times = move || {
            line.with(|(_, line)| match line {
                Entry::Step { times, .. } if *times > 1 => SharedString::from(format!("\u{00d7}{times}")),
                _ => SharedString::default(),
            })
        };
        view()
            .bind_motion(&arrives)
            .flex_row()
            .items_baseline()
            .gap_1p5()
            .child(
                view()
                    .w(px(DOT_SLOT))
                    .items_center()
                    .child(view().size(px(5.0)).mb_0p5().rounded_full().bg(|| theme().border)),
            )
            .child(label(words, Type::Step).flex_1().min_w(px(0.0)).text_color(|| theme().muted_foreground))
            .child(label(times, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground))
            .into_element()
    };
    view().gap_1().child(each(keyed, |keyed: &((usize, bool), Entry)| keyed.0, line))
}

fn toggle(open: Signal<bool>, spoken: impl Fn() -> SharedString + 'static) -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .py_1()
        .pr_1()
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .self_start()
        .max_w(relative(1.0))
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(SharedString::from(format!(
                "{}. {}",
                spoken(),
                if open.get() { "Hide the steps" } else { "Show the steps" }
            )))
        })
        .on_press(move || open.update(|open| *open = !*open))
}

fn chevron(open: Signal<bool>) -> View {
    view()
        .text_color(|| theme().muted_foreground)
        .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
}

fn summed(stretch: &Work) -> SharedString {
    let took =
        (stretch.from_ms > 0 && stretch.to_ms >= stretch.from_ms).then(|| lasted(stretch.to_ms - stretch.from_ms));
    let head = match (stretch.stands, took) {
        (Stands::Stopped, Some(took)) => format!("Stopped after {took}"),
        (Stands::Stopped, None) => "Stopped".to_owned(),
        (_, Some(took)) => format!("Worked for {took}"),
        (_, None) => "Worked".to_owned(),
    };
    match stretch.steps() {
        0 => head.into(),
        1 => format!("{head} \u{00b7} 1 step").into(),
        steps => format!("{head} \u{00b7} {steps} steps").into(),
    }
}

fn folded(
    stretch: impl Fn() -> Work + Copy + 'static,
    open: Signal<bool>,
    on_ask: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let says = move || summed(&stretch());
    let head = toggle(open, says)
        .child(chevron(open))
        .child(label(says, Type::Step).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground));
    view()
        .gap_1()
        .child(head)
        .child(when(move || open.get(), move || lines(move || stretch().entries, on_ask).pl(px(DOT_SLOT))))
        .child(view().mt_2().h(px(1.0)).bg(|| theme().border))
}

fn going(
    stretch: impl Fn() -> Work + Copy + 'static,
    open: Signal<bool>,
    on_ask: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let now = clock();
    let doing = move || stretch().doing().unwrap_or_else(|| "Thinking\u{2026}".into());
    let took = move || {
        let from = stretch().from_ms;
        if from == 0 { SharedString::default() } else { lasted((now.get() as u64).saturating_sub(from)).into() }
    };
    let has_lines = move || !stretch().entries.is_empty();
    let spoken = move || match took() {
        took if took.is_empty() => doing(),
        took => SharedString::from(format!("{}, for {took}", doing())),
    };
    let tail = toggle(open, spoken)
        .disabled(move || !has_lines())
        .child(view().w(px(DOT_SLOT)).items_center().child(breathing_dot(Ink::Live)))
        .child(
            label(doing, Type::Step)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(|| theme().foreground),
        )
        .child(label(took, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground))
        .child(when(has_lines, move || chevron(open)));
    let shown = move || if open.get() { stretch().behind() } else { stretch().said() };
    view().gap_1p5().test_id("live-work").child(lines(shown, on_ask)).child(tail)
}

fn work(
    stretch: impl Fn() -> Work + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let live = computed(move || stretch().stands == Stands::Live);
    dynamic(move || {
        let live = live.get();
        untracked(|| if live { going(stretch, open, on_ask) } else { folded(stretch, open, on_ask) })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    Said,
    Work,
    Answer,
    Visual,
}

fn shape(block: &Block) -> Shape {
    match block {
        Block::Said(_) => Shape::Said,
        Block::Work(_) => Shape::Work,
        Block::Answer(_) => Shape::Answer,
        Block::Visual(_) => Shape::Visual,
    }
}

pub fn history(
    blocks: impl Fn() -> Vec<Block> + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> impl IntoElement {
    provide_context(
        TextViewParts::new().part(TextViewPart::ListMarker, |s| s.tabular_nums()).part(TextViewPart::Link, |s| {
            s.text_color(|| tokens::ink(Ink::Link)).text_decoration_color(|| tokens::ink(Ink::Link).opacity(0.45))
        }),
    );
    let keyed =
        move || blocks().into_iter().enumerate().map(|(at, block)| ((at, shape(&block)), block)).collect::<Vec<_>>();
    let block = move |block: ReadSignal<((usize, Shape), Block)>, _| {
        let said_of =
            move || block.with(|(_, block)| if let Block::Said(said) = block { Some(said.clone()) } else { None });
        match block.with_untracked(|((_, shape), _)| *shape) {
            Shape::Said => {
                let text = move || said_of().map(|said| said.text).unwrap_or_default();
                let about = move || said_of().and_then(|said| said.about);
                let from = move || said_of().and_then(|said| said.from);
                let pictures = move || said_of().map(|said| said.pictures).unwrap_or_default();
                said(text, about, from, on_ask, sent_pictures(pictures, on_look)).into_element()
            }
            Shape::Answer => {
                let words =
                    move || {
                        block.with(|(_, block)| {
                            if let Block::Answer(words) = block { words.clone() } else { SharedString::default() }
                        })
                    };
                answer(words, on_ask).into_element()
            }
            Shape::Visual => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Visual(visual) => visual.clone(),
                        _ => Visual { title: SharedString::default(), svg: SharedString::default() },
                    })
                };
                drawn(shown).into_element()
            }
            Shape::Work => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Work(work) => work.clone(),
                        _ => Work { entries: Vec::new(), from_ms: 0, to_ms: 0, stands: Stands::Done },
                    })
                };
                work(shown, on_ask).into_element()
            }
        }
    };
    view().gap_4().child(each(keyed, |keyed: &((usize, Shape), Block)| keyed.0, block))
}

fn drawn(shown: impl Fn() -> Visual + Copy + 'static) -> View {
    let ratio = move || shown().proportion().unwrap_or(WIDE);
    let inked = move || {
        let ink = Rgba::from(color(theme().foreground));
        let hex = format!("#{:02x}{:02x}{:02x}", to_byte(ink.r), to_byte(ink.g), to_byte(ink.b));
        let svg = shown().svg.replace("currentColor", &hex).replace("currentcolor", &hex);
        ImageSrc::from(data_url(&svg))
    };
    let picture = image(inked).w_full().aspect_ratio(ratio).object_fit(ResizeMode::Contain);
    view()
        .gap_1p5()
        .accessible(true)
        .label(move || match shown().title {
            title if title.is_empty() => SharedString::from("Picture"),
            title => SharedString::from(format!("Picture: {title}")),
        })
        .child(when(
            move || !shown().title.is_empty(),
            move || label(move || shown().title, Type::Meta).text_color(|| theme().muted_foreground),
        ))
        .child(view().p_3().rounded(|| tokens::corner(Corner::Large)).bg(|| theme().card).child(picture))
}

const WIDE: f32 = 16.0 / 9.0;

fn to_byte(part: f32) -> u8 {
    (part.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn printout(text: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    scroll()
        .max_h(px(320.0))
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(view().p_2p5().child(mono(text, Type::Micro).selectable(true).text_color(|| theme().foreground)))
}

fn said(
    text: impl IntoReactive<SharedString>,
    about: impl Fn() -> Option<SharedString> + Copy + 'static,
    from: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    pictures: impl IntoElement + 'static,
) -> impl IntoElement {
    let words = text.into_reactive();
    let bubble = view()
        .max_w(relative(BUBBLE))
        .px_4()
        .py_3()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Largest))
        .bg(|| theme().muted)
        .child(when(move || about().is_some(), move || quoted(move || about().unwrap_or_default())))
        .child(quotable(
            text_view()
                .markdown(move || Some(words.get()))
                .gap_1p5()
                .text_size(px(tokens::prose()))
                .line_height(px(tokens::prose_line()))
                .text_color(|| theme().foreground),
            on_ask,
        ));
    view()
        .items_end()
        .gap_1p5()
        .pt_1()
        .child(when(
            move || from().is_some(),
            move || {
                label(move || format!("From the agent of {}", from().unwrap_or_default()), Type::Meta)
                    .text_pretty()
                    .text_right()
                    .max_w(relative(BUBBLE))
                    .text_color(|| theme().muted_foreground)
            },
        ))
        .child(pictures)
        .child(bubble)
}

const BUBBLE: f32 = 0.8;
const THUMBNAIL: f32 = 64.0;

fn sent_pictures(
    all: impl Fn() -> Vec<Picture> + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> impl IntoElement {
    let keyed = move || all().into_iter().enumerate().collect::<Vec<_>>();
    let one = move |picture: ReadSignal<(usize, Picture)>, _| {
        let (at, name) = picture.with_untracked(|(at, picture)| (*at, picture.name.clone()));
        let address = move || picture.with(|(_, picture)| ImageSrc::from(picture.address.clone()));
        let look = move || {
            let pairs = all().into_iter().map(|picture| (picture.name, picture.address)).collect();
            on_look(pairs, at);
        };
        nsh_base::button()
            .size(px(THUMBNAIL))
            .rounded(|| tokens::corner(Corner::Medium))
            .overflow_hidden()
            .bg(|| theme().muted)
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(SharedString::from(format!("Look at {name}"))))
            .on_press(look)
            .child(image(address).size_full().object_fit(ResizeMode::Cover).fade_duration(180.0))
    };
    when(
        move || !all().is_empty(),
        move || {
            view().flex_row().flex_wrap().justify_end().gap_1p5().max_w(relative(BUBBLE)).child(each(
                keyed,
                |(at, picture): &(usize, Picture)| (*at, picture.address.clone()),
                one,
            ))
        },
    )
}

pub fn in_background(
    says: impl Fn() -> Option<(SharedString, u64)> + Copy + 'static,
    on_details: impl Fn() + 'static,
) -> impl IntoElement {
    let now = clock();
    let live = computed(move || says().is_some_and(|(_, since)| since > 0));
    let live = move || live.get();
    let words = move || says().map(|(words, _)| words).unwrap_or_default();
    let took = move || match says() {
        Some((_, since)) if since > 0 => lasted((now.get() as u64).saturating_sub(since)).into(),
        _ => SharedString::default(),
    };
    let mark = dynamic(move || {
        let live = live();
        untracked(|| match live {
            true => breathing_dot(Ink::Live).into_element(),
            false => view().size(px(7.0)).rounded_full().bg(|| theme().border).into_element(),
        })
    });
    let details = nsh_base::button()
        .h(px(if tokens::fingers() { tokens::small() } else { 26.0 }))
        .px_2()
        .flex_row()
        .items_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .hover(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(|| Some(SharedString::from("Details of what runs in the background")))
        .on_press(on_details)
        .child(label("Details", Type::Meta).font_weight(FontWeight::SEMIBOLD));
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(move || if live() { tokens::ink(Ink::LiveWash) } else { theme().muted })
        .test_id("in-background")
        .child(view().w(px(DOT_SLOT)).items_center().child(mark))
        .child(label(words, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
        .child(label(took, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground))
        .child(details)
}

#[derive(Clone, PartialEq)]
struct Marked {
    words: SharedString,
    over: Span,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Span {
    const REACH: f32 = 12.0;

    fn holds(self, (x, y): (f32, f32)) -> bool {
        (self.left - Self::REACH..=self.right + Self::REACH).contains(&x)
            && (self.top - Self::REACH..=self.bottom + Self::REACH).contains(&y)
    }

    fn quote_at(self, let_go: Option<(f32, f32)>, room: f32) -> (f32, f32) {
        let middle = (self.left + self.right) / 2.0;
        let x = let_go.filter(|&at| self.holds(at)).map_or(middle, |(x, _)| x);
        let left = (x - QUOTE_WIDTH / 2.0).min(room - QUOTE_WIDTH).max(0.0);
        (left, self.top - QUOTE_HEIGHT - 8.0)
    }
}

const QUOTE_WIDTH: f32 = 84.0;
const QUOTE_HEIGHT: f32 = 30.0;
const LINGER: Duration = Duration::from_millis(400);

fn answer(words: impl Fn() -> SharedString + 'static, on_ask: impl Fn(SharedString) + Copy + 'static) -> View {
    let shown = text_view()
        .markdown(move || Some(words()))
        .gap_2p5()
        .text_size(px(tokens::prose()))
        .line_height(px(tokens::prose_line()))
        .text_color(|| theme().foreground);
    quotable(shown, on_ask)
}

fn quotable(shown: TextViewElement, on_ask: impl Fn(SharedString) + Copy + 'static) -> View {
    let marked = signal(None::<Marked>);
    let let_go = signal(None::<(f32, f32)>);
    let room = signal(f32::INFINITY);
    let shown =
        shown.links(TextViewLinks::Open).selectable(true).on_selection_change(move |event: &TextViewSelectionEvent| {
            let words = SharedString::from(event.text.split_whitespace().collect::<Vec<_>>().join(" "));
            match event.bounds {
                Some(bounds) if !words.is_empty() => {
                    let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
                    let (right, bottom) = (left + bounds.size.width.0, top + bounds.size.height.0);
                    marked.set(Some(Marked { words, over: Span { left, top, right, bottom } }));
                }
                _ => {
                    let was = marked.get_untracked();
                    spawn(async move {
                        timer(LINGER).await;
                        if marked.get_untracked() == was {
                            marked.set(None);
                        }
                    });
                }
            }
        });
    let ask = when(
        move || marked.with(Option::is_some),
        move || {
            let at = move || {
                let over = marked.with(|marked| marked.as_ref().map(|marked| marked.over));
                over.map_or((0.0, 0.0), |over| over.quote_at(let_go.get(), room.get()))
            };
            view().absolute().left(move || px(at().0)).top(move || px(at().1)).child(
                nsh_base::button()
                    .w(px(QUOTE_WIDTH))
                    .h(px(QUOTE_HEIGHT))
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded(|| tokens::corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .text_color(|| theme().foreground)
                    .shadow_lg()
                    .transition_all()
                    .duration(motion::INSTANT)
                    .hover(|s| s.bg(|| theme().muted))
                    .focus_visible(focus_ring)
                    .accessibility_label(|| Some(SharedString::from("Quote this in what you say next")))
                    .on_press(move || {
                        if let Some(marked) = marked.get_untracked() {
                            on_ask(marked.words);
                        }
                        marked.set(None);
                    })
                    .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Quote, 13.0)))
                    .child(label("Quote", Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1)),
            )
        },
    );
    view()
        .relative()
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size.width.0))
        .on_mouse_up(move |event: &MouseEvent| let_go.set(Some((event.position.x.0, event.position.y.0))))
        .child(shown)
        .child(ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(stands: Stands, from_ms: u64, to_ms: u64, steps: u32) -> Work {
        let entries = (0..steps).map(|at| Entry::Step { text: format!("Step {at}").into(), times: 1 }).collect();
        Work { entries, from_ms, to_ms, stands }
    }

    #[test]
    fn quote_goes_above_where_the_pointer_let_go_or_else_the_middle() {
        let two_lines = Span { left: 0.0, top: 40.0, right: 600.0, bottom: 82.0 };
        let at = |let_go| two_lines.quote_at(let_go, 600.0).0;
        assert_eq!(two_lines.quote_at(None, 600.0).1, 40.0 - QUOTE_HEIGHT - 8.0);
        assert_eq!(at(Some((180.0, 75.0))), 180.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(None), 300.0 - QUOTE_WIDTH / 2.0);
        assert_eq!(at(Some((180.0, 400.0))), 300.0 - QUOTE_WIDTH / 2.0, "a press elsewhere");
        assert_eq!(at(Some((10.0, 60.0))), 0.0, "kept inside on the left");
        assert_eq!(at(Some((595.0, 60.0))), 600.0 - QUOTE_WIDTH, "kept inside on the right");
        assert_eq!(two_lines.quote_at(Some((40.0, 60.0)), 50.0).0, 0.0, "narrower than it, from the left");
    }

    #[test]
    fn work_done_says_how_long_it_took_and_how_many_steps() {
        assert_eq!(summed(&work(Stands::Done, 1_000, 193_000, 24)), "Worked for 3m 12s \u{00b7} 24 steps");
        assert_eq!(summed(&work(Stands::Stopped, 1_000, 13_000, 1)), "Stopped after 12s \u{00b7} 1 step");
        assert_eq!(summed(&work(Stands::Done, 0, 13_000, 0)), "Worked");
    }
}
