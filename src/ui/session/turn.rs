use std::time::Duration;

use nsh_base::{
    ButtonElement, TextViewCodeAction, TextViewCodeActionEvent, TextViewElement, TextViewLinks, TextViewPart,
    TextViewParts, TextViewSelectionEvent, text_view, theme,
};
use nsh_core::{ResizeMode, color::Rgba, element::ImageSrc, prelude::*, time::unix_ms};

use crate::{
    timeline::{Answer, Back, Block, Entry, Fork, Going, Picture, Reply, Stands, Visual, Work, ago, lasted},
    ui::{
        button::{focus_ring, message_act},
        icons::{Icon, data_url, icon, icon_of},
        motion,
        status::breathing_dot,
        text::{STRONG, Type, label, mono, quoted},
        tokens::{self, Corner, Ink},
    },
};

const DOT_SLOT: f32 = 14.0;
const TICKS: Duration = Duration::from_secs(1);
const MINUTES: Duration = Duration::from_secs(30);
const COPIED: Duration = Duration::from_millis(1500);

const FORK_SAID: &str = "A new session goes on from just before this. This one stays as it is.";
const FORK_REPLY: &str = "A new session goes on from here. This one stays as it is.";
const REWIND: &str = "Takes this message, and all that came after it, out of the conversation.";
const EDIT: &str = "Change it and send. It takes the place of this message and all after it.";
const RUN: &str = "run";
const SHELLS: [&str; 11] = ["sh", "bash", "zsh", "shell", "fish", "powershell", "pwsh", "ps1", "cmd", "bat", "batch"];

fn clock() -> ReadSignal<f64> {
    every(TICKS)
}

fn every(tick: Duration) -> ReadSignal<f64> {
    let now = signal(unix_ms());
    spawn(async move {
        loop {
            timer(tick).await;
            now.set(unix_ms());
        }
    });
    now.read_only()
}

fn copy_act(words: impl Fn() -> SharedString + 'static) -> ButtonElement {
    let copied = signal(false);
    message_act(move || if copied.get() { Icon::Check } else { Icon::Copy }, "Copy", None).on_press(move || {
        drop(set_clipboard(words().to_string()));
        copied.set(true);
        spawn(async move {
            timer(COPIED).await;
            copied.set(false);
        });
    })
}

fn when_said(at: impl Fn() -> u64 + 'static, now: ReadSignal<f64>) -> impl IntoElement {
    let says = move || match at() {
        0 => SharedString::default(),
        at => ago(now.get(), at).into(),
    };
    label(says, Type::Meta).px_1().number_of_lines(1).text_color(|| theme().muted_foreground)
}

fn acts(row: View, shown: Signal<bool>) -> View {
    row.flex_row()
        .items_center()
        .gap_0p5()
        .opacity(0.0)
        .pointer_events(PointerEvents::None)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
        .focus_within(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
        .style_when(move || shown.get(), |s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
}

fn said_acts(
    words: impl Fn() -> SharedString + Copy + 'static,
    at: impl Fn() -> u64 + Copy + 'static,
    back: impl Fn() -> Option<Back> + Copy + 'static,
    now: ReadSignal<f64>,
    shown: Signal<bool>,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let said = move || back().map(|back| back.said).unwrap_or_default();
    let fork = when(
        move || back().is_some_and(|back| back.fork),
        move || {
            message_act(|| Icon::Fork, "Fork from here", Some(FORK_SAID))
                .on_press(move || on_go(Going::Fork { before: Some(said()), words: Some(words()) }))
        },
    );
    let rewinds = move || back().is_some_and(|back| back.rewind);
    let rewind = when(rewinds, move || {
        message_act(|| Icon::Rewind, "Rewind to here", Some(REWIND)).on_press(move || on_go(Going::Rewind(said())))
    });
    let edit = when(rewinds, move || {
        message_act(|| Icon::Edit, "Edit", Some(EDIT)).on_press(move || on_go(Going::Edit(said(), words())))
    });
    let row = view().child(when_said(at, now)).child(fork).child(rewind).child(edit).child(copy_act(words));
    acts(row, shown)
}

fn reply_acts(
    reply: impl Fn() -> Option<Reply> + Copy + 'static,
    now: ReadSignal<f64>,
    shown: Signal<bool>,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let fork = move || reply().and_then(|reply| reply.fork);
    let forks = when(
        move || fork().is_some(),
        move || {
            let before = move || match fork() {
                Some(Fork::Before(said)) => Some(said),
                Some(Fork::Latest) | None => None,
            };
            message_act(|| Icon::Fork, "Fork from here", Some(FORK_REPLY))
                .on_press(move || on_go(Going::Fork { before: before(), words: None }))
        },
    );
    let whole = move || reply().map(|reply| reply.whole).unwrap_or_default();
    let row =
        view().child(copy_act(whole)).child(forks).child(when_said(move || reply().map_or(0, |reply| reply.at), now));
    acts(row, shown)
}

fn note(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let shown = text_view()
        .markdown(move || Some(words()))
        .gap_1p5()
        .text_size(px(tokens::prose()))
        .line_height(px(tokens::prose_line()))
        .text_color(|| theme().foreground);
    quotable(runnable(shown, on_run), on_ask)
}

fn runnable(shown: TextViewElement, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    let actions = vec![
        TextViewCodeAction::new("copy").with_label("Copy"),
        TextViewCodeAction::new(RUN).with_label("Run").with_languages(SHELLS),
    ];
    shown
        .code_block_actions(actions)
        .render_code_block_action(|_: &TextViewCodeAction| {
            view().text_color(|| theme().muted_foreground).child(icon(Icon::Run, 14.0))
        })
        .on_code_block_action(move |event: &TextViewCodeActionEvent| {
            if event.id == RUN {
                on_run(event.code.code.clone().into());
            }
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Words,
    Step,
    Picture,
    Plan,
}

fn look(entry: &Entry) -> Look {
    match entry {
        Entry::Note(_) => Look::Words,
        Entry::Step { .. } | Entry::Moment(_) => Look::Step,
        Entry::Picture(_) => Look::Picture,
        Entry::Plan(_) => Look::Plan,
    }
}

fn lines(
    all: impl Fn() -> Vec<(usize, Entry)> + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let keyed = move || all().into_iter().map(|(at, line)| ((at, look(&line)), line)).collect::<Vec<_>>();
    let line = move |line: ReadSignal<((usize, Look), Entry)>, _| {
        let arrives = motion().entering(motion::line_arrives());
        let words = move || {
            line.with(|(_, line)| match line {
                Entry::Note(words) | Entry::Moment(words) | Entry::Step { text: words, .. } => words.clone(),
                Entry::Picture(picture) => picture.name.clone(),
                Entry::Plan(_) => SharedString::default(),
            })
        };
        match line.with_untracked(|((_, look), _)| *look) {
            Look::Words => {
                return view().bind_motion(&arrives).py_1().child(note(words, on_ask, on_run)).into_element();
            }
            Look::Picture => {
                let picture = move || {
                    line.with(|(_, line)| if let Entry::Picture(picture) = line { Some(picture.clone()) } else { None })
                };
                return view().bind_motion(&arrives).py_1().child(shot(picture, on_look)).into_element();
            }
            Look::Plan => {
                let items = move || {
                    line.with(|(_, line)| if let Entry::Plan(items) = line { items.clone() } else { Vec::new() })
                };
                return view()
                    .bind_motion(&arrives)
                    .py_1()
                    .child(super::plan::plan_card(items, false, false))
                    .into_element();
            }
            Look::Step => {}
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
    view().gap_1().child(each(keyed, |keyed: &((usize, Look), Entry)| keyed.0, line))
}

const SHOT: f32 = 200.0;

fn shot(
    picture: impl Fn() -> Option<Picture> + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> ButtonElement {
    let ratio = signal(None::<f32>);
    let name = move || picture().map(|picture| picture.name).unwrap_or_default();
    let address = move || ImageSrc::from(picture().map(|picture| picture.address).unwrap_or_default());
    let look = move || {
        if let Some(picture) = picture() {
            on_look(vec![(picture.name, picture.address)], 0);
        }
    };
    let loaded = move |size: &Size<DevicePixels>| {
        let (wide, tall) = (size.width.0 as f32, size.height.0 as f32);
        if wide > 0.0 && tall > 0.0 {
            ratio.set(Some(wide / tall));
        }
    };
    let seen = image(address)
        .h(px(SHOT))
        .max_w(relative(1.0))
        .aspect_ratio(move || ratio.get().unwrap_or(WIDE))
        .object_fit(ResizeMode::Contain)
        .fade_duration(180.0)
        .on_load(loaded);
    nsh_base::button()
        .self_start()
        .max_w(relative(1.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Look at {}", name()))))
        .on_press(look)
        .child(seen)
}

fn summed(stretch: &Work) -> SharedString {
    let took =
        (stretch.from_ms > 0 && stretch.to_ms >= stretch.from_ms).then(|| lasted(stretch.to_ms - stretch.from_ms));
    let head = match (stretch.stands, took) {
        (Stands::Live, _) => "Working".to_owned(),
        (Stands::Stopped, Some(took)) => format!("Stopped after {took}"),
        (Stands::Stopped, None) => "Stopped".to_owned(),
        (Stands::Done, Some(took)) => format!("Worked for {took}"),
        (Stands::Done, None) => "Worked".to_owned(),
    };
    match stretch.steps() {
        0 => head.into(),
        1 => format!("{head} \u{00b7} 1 step").into(),
        steps => format!("{head} \u{00b7} {steps} steps").into(),
    }
}

fn head(stretch: impl Fn() -> Work + Copy + 'static, open: Signal<bool>) -> ButtonElement {
    let says = move || summed(&stretch());
    let folds = move || stretch().steps() > 0;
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
        .disabled(move || !folds())
        .accessibility_label(move || {
            let says = says();
            Some(match (folds(), open.get()) {
                (false, _) => says,
                (true, true) => SharedString::from(format!("{says}. Hide the steps")),
                (true, false) => SharedString::from(format!("{says}. Show the steps")),
            })
        })
        .on_press(move || open.update(|open| *open = !*open))
        .child(
            view()
                .w(px(DOT_SLOT))
                .items_center()
                .text_color(|| theme().muted_foreground)
                .child(when(folds, move || {
                    icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0)
                })),
        )
        .child(label(says, Type::Step).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground))
}

fn going(stretch: impl Fn() -> Work + Copy + 'static) -> View {
    let now = clock();
    let took = move || {
        let from = stretch().from_ms;
        if from == 0 { SharedString::default() } else { lasted((now.get() as u64).saturating_sub(from)).into() }
    };
    let doing = move || stretch().doing().unwrap_or_else(|| "Thinking\u{2026}".into());
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .py_1()
        .test_id("live-work")
        .child(view().w(px(DOT_SLOT)).items_center().child(breathing_dot(Ink::Live)))
        .child(
            label(doing, Type::Step)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(|| theme().foreground),
        )
        .child(label(took, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground))
}

fn work(
    stretch: impl Fn() -> Work + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let live = computed(move || stretch().stands == Stands::Live);
    let live = move || live.get();
    let shown = move || stretch().shown(open.get());
    let any = computed(move || !shown().is_empty());
    view()
        .gap_1p5()
        .child(head(stretch, open))
        .child(when(move || any.get(), move || lines(shown, on_ask, on_look, on_run)))
        .child(when(live, move || going(stretch)))
        .child(when(move || !live(), || view().mt_1p5().h(px(1.0)).bg(|| theme().border)))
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

fn pictures_in(blocks: &[Block]) -> Vec<(SharedString, SharedString)> {
    let mut all = Vec::new();
    for block in blocks {
        match block {
            Block::Said(said) => all.extend(said.pictures.iter().cloned()),
            Block::Work(work) => all.extend(work.entries.iter().filter_map(|entry| match entry {
                Entry::Picture(picture) => Some(picture.clone()),
                _ => None,
            })),
            Block::Answer(_) | Block::Visual(_) => {}
        }
    }
    all.into_iter().map(|picture| (picture.name, picture.address)).collect()
}

pub fn history(
    blocks: impl Fn() -> Vec<Block> + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let now = every(MINUTES);
    let on_look = move |shown: Vec<(SharedString, SharedString)>, at: usize| {
        let all = pictures_in(&untracked(blocks));
        let pressed = shown.get(at).map(|(_, address)| address.clone());
        match pressed.and_then(|pressed| all.iter().position(|(_, address)| *address == pressed)) {
            Some(at) => on_look(all, at),
            None => on_look(shown, at),
        }
    };
    provide_context(
        TextViewParts::new()
            .part(TextViewPart::ListMarker, |s| s.tabular_nums())
            .part(TextViewPart::Strong, |s| s.font_weight(STRONG))
            .part(TextViewPart::Link, |s| {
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
                let about = move || said_of().map(|said| said.about).unwrap_or_default();
                let from = move || said_of().and_then(|said| said.from);
                let pictures = move || said_of().map(|said| said.pictures).unwrap_or_default();
                let shown = signal(false);
                let at = move || said_of().map_or(0, |said| said.at);
                let back = move || said_of().and_then(|said| said.back);
                let acts = said_acts(text, at, back, now, shown, on_go);
                said(text, about, from, on_ask, sent_pictures(pictures, on_look), acts, shown).into_element()
            }
            Shape::Answer => {
                let answer_of = move || {
                    block.with(|(_, block)| if let Block::Answer(answer) = block { Some(answer.clone()) } else { None })
                };
                let words = move || answer_of().map(|answer: Answer| answer.text).unwrap_or_default();
                let reply = move || answer_of().and_then(|answer| answer.reply);
                let shown = signal(false);
                let acts = when(move || reply().is_some(), move || reply_acts(reply, now, shown, on_go));
                view()
                    .group()
                    .gap_1()
                    .on_long_press(move || shown.update(|shown| *shown = !*shown))
                    .child(answer(words, on_ask, on_run))
                    .child(acts)
                    .into_element()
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
                work(shown, on_ask, on_look, on_run).into_element()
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
    words: impl Fn() -> SharedString + Copy + 'static,
    about: impl Fn() -> Vec<SharedString> + Copy + 'static,
    from: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    pictures: impl IntoElement + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let bubble = view()
        .max_w(relative(BUBBLE))
        .px_4()
        .py_3()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Largest))
        .bg(|| theme().muted)
        .child(each(
            about,
            |words: &SharedString| words.clone(),
            |words: ReadSignal<SharedString>, _| quoted(move || words.get()),
        ))
        .child(quotable(
            text_view()
                .markdown(move || Some(kept_lines(&words()).into()))
                .gap_1p5()
                .text_size(px(tokens::prose()))
                .line_height(px(tokens::prose_line()))
                .text_color(|| theme().foreground),
            on_ask,
        ));
    view()
        .group()
        .items_end()
        .gap_1p5()
        .pt_1()
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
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
        .child(acts)
}

const BUBBLE: f32 = 0.8;
const FENCES: [&str; 2] = ["```", "~~~"];

fn kept_lines(words: &str) -> String {
    let mut fenced = None;
    let mut kept = String::with_capacity(words.len() + 16);
    let mut lines = words.split('\n').peekable();
    while let Some(line) = lines.next() {
        kept.push_str(line);
        let Some(next) = lines.peek() else { break };
        if let Some(fence) = FENCES.into_iter().find(|fence| line.trim_start().starts_with(fence)) {
            fenced = match fenced {
                None => Some(fence),
                Some(open) if open == fence => None,
                open => open,
            };
        }
        let flows_on = fenced.is_none() && !line.trim().is_empty() && !next.trim().is_empty();
        kept.push_str(if flows_on { "  \n" } else { "\n" });
    }
    kept
}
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
        .child(label("Details", Type::Meta).font_weight(STRONG));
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

fn answer(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(SharedString) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let shown = text_view()
        .markdown(move || Some(words()))
        .gap_2p5()
        .text_size(px(tokens::prose()))
        .line_height(px(tokens::prose_line()))
        .text_color(|| theme().foreground);
    quotable(runnable(shown, on_run), on_ask)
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
    fn what_the_person_said_keeps_each_line_they_broke_but_not_inside_code() {
        assert_eq!(kept_lines("this default state.\nWhat do you think?"), "this default state.  \nWhat do you think?");
        assert_eq!(kept_lines("one\n\ntwo"), "one\n\ntwo");
        assert_eq!(kept_lines("run\n```\nmake a\nmake b\n```\nthen"), "run  \n```\nmake a\nmake b\n```  \nthen");
        assert_eq!(kept_lines("only"), "only");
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
    fn work_says_how_long_it_took_and_how_many_steps() {
        assert_eq!(summed(&work(Stands::Done, 1_000, 193_000, 24)), "Worked for 3m 12s \u{00b7} 24 steps");
        assert_eq!(summed(&work(Stands::Stopped, 1_000, 13_000, 1)), "Stopped after 12s \u{00b7} 1 step");
        assert_eq!(summed(&work(Stands::Done, 0, 13_000, 0)), "Worked");
        assert_eq!(summed(&work(Stands::Live, 1_000, 0, 2)), "Working \u{00b7} 2 steps");
    }
}
