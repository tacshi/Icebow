use std::{rc::Rc, time::Duration};

use gannet_proto::{HandedFile, Mention, Quote, SessionId};
use nsh_base::{
    ButtonElement, TextViewElement, TextViewLinkPressEvent, TextViewLinks, TextViewPart, TextViewParts,
    TextViewSelectionEvent, TextViewStyles, button as base_button, input, text_view,
    text_view::{Block as TextBlock, CodeBlock, CustomNode, Document},
    theme,
};
use nsh_core::{
    ResizeMode,
    element::{ImageSrc, Style, StyleRefinement, desktop::MenuItem},
    keymap::Modifiers,
    platform::Os,
    prelude::*,
    time::unix_ms,
};

use super::{
    asking::plan_tile,
    drawing::{WIDE, drawn, flowchart, flowcharts},
    notice::{
        AutomatedNotice, RoleCards, Tone, automated_card, parse_automated, role_notice, role_offer_notice,
        spawned_notice,
    },
    pictures, words,
};
use crate::{
    stage::{Stage, SurfaceId},
    timeline::{
        Answer, Back, Block, CanvasCard, Entry, Folds, Fork, Going, Picture, Reply, RoleCard, Said, SpawnedCard,
        Stands, Visual, Work, ago, is_video, lasted,
    },
    ui::{
        button::{LINE_BUTTON, commit_icon_button, focus_ring, message_act},
        icons::{Icon, icon, icon_of},
        layout::kept_in_view,
        line::{Along, Fill, Naming, Shown, went_along},
        motion,
        status::breathing_dot,
        text::{STRONG, Type, label, mono, quoted},
        tokens::{self, Corner, Ink},
    },
};

const DOT_SLOT: f32 = 14.0;

fn canvas_card(shown: impl Fn() -> CanvasCard + Copy + 'static, stage: Option<Stage>) -> View {
    let title = move || {
        let card = shown();
        if card.title.is_empty() { card.id } else { card.title }
    };
    let subtitle = move || {
        let rev = shown().rev;
        SharedString::from(if rev > 1 { format!("Canvas · rev {rev}") } else { "Interactive canvas".to_owned() })
    };
    let card_btn = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3p5()
        .py_3()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border)
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Open canvas {}", title()))))
        .on_press(move || {
            if let Some(stage) = stage {
                let card = untracked(shown);
                stage.open(SurfaceId::canvas(card.producer.as_ref(), card.id.as_ref()));
            }
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .flex_1()
                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Canvas, 16.0)))
                .child(
                    view()
                        .min_w_0()
                        .flex_1()
                        .gap_0p5()
                        .child(label(title, Type::Step).font_weight(STRONG))
                        .child(label(subtitle, Type::Micro).text_color(|| theme().muted_foreground)),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .text_color(|| theme().muted_foreground)
                .child(label(|| SharedString::from("Open"), Type::Micro))
                .child(icon(Icon::ChevronRight, 14.0)),
        );
    view().w_full().child(card_btn)
}
const TICKS: Duration = Duration::from_secs(1);
const MINUTES: Duration = Duration::from_secs(30);
const COPIED: Duration = Duration::from_millis(1500);

const FORK_SAID: &str = "A new session goes on from just before this. This one stays as it is.";
const FORK_REPLY: &str = "A new session goes on from here. This one stays as it is.";
const REWIND: &str = "Takes this message, and all that came after it, out of the conversation.";
const EDIT: &str = "Change it and send. It takes the place of this message and all after it.";
const SHELLS: [&str; 11] = ["sh", "bash", "zsh", "shell", "fish", "powershell", "pwsh", "ps1", "cmd", "bat", "batch"];
const CODE_SIZE: f32 = 13.0;
const CODE_LINE: f32 = 1.6;
const CODE_LINE_HEIGHT: f32 = CODE_SIZE * CODE_LINE;
const CODE_ACTIONS_INSET: f32 = 6.0;
const CODE_ACTION_SIZE: f32 = 24.0;
const CODE_COPIED: Duration = Duration::from_millis(1500);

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

fn send_to_main_act(words: impl Fn() -> SharedString + 'static, send: Rc<dyn Fn(&str)>) -> ButtonElement {
    let sent = signal(false);
    message_act(move || if sent.get() { Icon::Check } else { Icon::ChevronLeft }, "Send to main", None)
        .test_id("reply-send-to-main")
        .on_press(move || {
            let text = words();
            if text.trim().is_empty() {
                return;
            }
            send(text.as_str());
            sent.set(true);
            spawn(async move {
                timer(COPIED).await;
                sent.set(false);
            });
        })
}

fn when_said(at: impl Fn() -> u64 + 'static, now: ReadSignal<f64>) -> impl IntoElement {
    let at = Rc::new(at);
    let has_at = at.clone();
    when(
        move || has_at() != 0,
        move || {
            let at = at.clone();
            let says = move || match at() {
                0 => SharedString::default(),
                at => ago(now.get(), at).into(),
            };
            label(says, Type::Meta).px_1().number_of_lines(1).text_color(|| theme().muted_foreground)
        },
    )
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
    let copy = when(move || !words().trim().is_empty(), move || copy_act(words));
    let row = view().child(when_said(at, now)).child(fork).child(rewind).child(edit).child(copy);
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
    let send_main = use_context::<RoleCards>().and_then(|roles| roles.send_to_main).map(|send| {
        when(move || !whole().trim().is_empty(), move || send_to_main_act(whole, send.clone()))
    });
    let row = view()
        .child(copy_act(whole))
        .child(send_main)
        .child(forks)
        .child(when_said(move || reply().map_or(0, |reply| reply.at), now));
    acts(row, shown)
}

fn note(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    quotable(told(words, on_run).gap_1p5(), on_ask)
}

/// The agent's words: prose, its shell commands runnable, its flowcharts drawn, the sessions and
/// files it names chips that open them, its pictures set apart.
fn told(words: impl Fn() -> SharedString + 'static, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    let written = move |fenced: SharedString| runnable(prose(move || fenced.clone()), on_run).into_element();
    let shown = words::reading(styled(text_view()), words, vec![flowcharts()], Fill::Page);
    runnable(shown, on_run).render_custom(move |node: &CustomNode| flowchart(node, written))
}

fn prose(words: impl Fn() -> SharedString + 'static) -> TextViewElement {
    styled(text_view()).markdown(move || Some(words()))
}

fn styled(shown: TextViewElement) -> TextViewElement {
    shown.text_size(px(tokens::prose())).line_height(px(tokens::prose_line())).text_color(|| theme().foreground)
}

pub(crate) fn is_shell_language(language: Option<&str>) -> bool {
    let Some(lang) = language.map(str::trim).filter(|lang| !lang.is_empty()) else {
        return false;
    };
    SHELLS.iter().any(|shell| shell.eq_ignore_ascii_case(lang))
}

fn trimmed_code(code: &str) -> &str {
    code.strip_suffix('\n').unwrap_or(code)
}

fn code_line_numbers(code: &str) -> String {
    let lines = trimmed_code(code).split('\n').count().max(1);
    let mut out = String::with_capacity(lines * 4);
    for n in 1..=lines {
        if n > 1 {
            out.push('\n');
        }
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{n}"));
    }
    out
}

fn mono_font() -> SharedString {
    theme().font_mono.clone().unwrap_or_else(|| SharedString::from("monospace"))
}

fn code_action_button(
    icon_el: impl IntoElement,
    label: impl Fn() -> SharedString + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    base_button()
        .w(px(CODE_ACTION_SIZE))
        .h(px(CODE_ACTION_SIZE))
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().accent).text_color(|| theme().foreground))
        .active(|s| s.bg(|| theme().accent.opacity(0.8)).scale(0.95))
        .focus_visible(focus_ring)
        .transition_transform()
        .duration(motion::INSTANT)
        .ease_out()
        .accessibility_label(move || Some(label()))
        .on_press(on_press)
        .child(icon_el)
}

fn code_block_view(code: &CodeBlock, on_run: Option<impl Fn(SharedString) + Copy + 'static>) -> AnyElement {
    let hover = is_desktop();
    let copied = signal(false);
    let copy_text = code.code.clone();
    let copy_btn = code_action_button(
        icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 14.0),
        move || SharedString::from(if copied.get() { "Copied" } else { "Copy" }),
        move || {
            drop(set_clipboard(copy_text.clone()));
            copied.set(true);
            spawn(async move {
                timer(CODE_COPIED).await;
                let _ = copied.try_set(false);
            });
        },
    );
    let run_btn = on_run.filter(|_| is_shell_language(code.language.as_deref())).map(|run| {
        let command: SharedString = code.code.clone().into();
        code_action_button(icon(Icon::Run, 14.0), || SharedString::from("Run"), move || run(command.clone()))
    });
    let header = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .when(hover, |h| {
            h.absolute()
                .top(px(CODE_ACTIONS_INSET))
                .right(px(CODE_ACTIONS_INSET))
                .rounded(px(6.0))
                .bg(|| theme().muted)
                .opacity(0.0)
                .group_hover(|s| s.opacity(1.0))
                .transition_opacity()
                .duration(motion::INSTANT)
        })
        .when(!hover, |h| h.justify_end().pt(px(CODE_ACTIONS_INSET)).px(px(CODE_ACTIONS_INSET)))
        .child(copy_btn)
        .child(run_btn);
    let (above, over) = if hover { (None, Some(header)) } else { (Some(header), None) };
    let top_pad = if above.is_some() { 4.0 } else { 14.0 };

    let numbers = text(code_line_numbers(&code.code))
        .font_family(mono_font)
        .text_size(px(CODE_SIZE))
        .line_height(px(CODE_LINE_HEIGHT))
        .tabular_nums()
        .text_right()
        .text_color(|| theme().muted_foreground)
        .selectable(false);
    let gutter = view().flex_none().items_end().pl(px(14.0)).pr(px(12.0)).pt(px(top_pad)).pb(px(14.0)).child(numbers);

    let mut inner_code = code.clone();
    inner_code.code = trimmed_code(&code.code).to_owned();
    let inner_doc = Document::new(vec![TextBlock::CodeBlock(inner_code)]);
    let inner = text_view()
        .document(move || Some(inner_doc.clone()))
        .styles(move || {
            let mut styles = TextViewStyles::default();
            styles.code_block = Some(
                Style::from(StyleRefinement::default().border(px(0.0)).rounded(px(0.0)).bg(theme().muted.opacity(0.0)))
                    .into(),
            );
            styles.code_block_code =
                Some(Style::from(StyleRefinement::default().pl(px(12.0)).pr(px(16.0)).pt(px(top_pad)).pb(px(14.0))).into());
            styles
        });
    let body = view().flex_row().items_start().child(gutter).child(view().flex_1().min_w(px(0.0)).child(inner));

    view()
        .relative()
        .flex_col()
        .when(hover, |b| b.group())
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .text_size(px(CODE_SIZE))
        .line_height(px(CODE_LINE_HEIGHT))
        .child(above)
        .child(body)
        .child(over)
        .into_element()
}

pub(super) fn numbered_code_blocks(shown: TextViewElement) -> TextViewElement {
    shown.render_code_block(|code: &CodeBlock| code_block_view(code, None::<fn(SharedString)>))
}

fn runnable(shown: TextViewElement, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    shown.render_code_block(move |code: &CodeBlock| code_block_view(code, Some(on_run)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Words,
    Step,
    Pictures,
    Todos,
    Proposal,
}

/// A line of a stretch of work: an entry, or the pictures that come one after another in it,
/// shown together.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Entry(Entry),
    Pictures(Vec<Picture>),
}

impl Line {
    fn look(&self) -> Look {
        match self {
            Line::Entry(Entry::Note(_)) => Look::Words,
            Line::Entry(Entry::Step { .. } | Entry::Moment(_)) => Look::Step,
            Line::Entry(Entry::Todos(_)) => Look::Todos,
            Line::Entry(Entry::Proposal(_)) => Look::Proposal,
            Line::Entry(Entry::Picture(_)) | Line::Pictures(_) => Look::Pictures,
        }
    }

    fn words(&self) -> SharedString {
        match self {
            Line::Entry(
                Entry::Note(words) | Entry::Moment(words) | Entry::Step { text: words, .. } | Entry::Proposal(words),
            ) => words.clone(),
            Line::Entry(Entry::Picture(_) | Entry::Todos(_)) | Line::Pictures(_) => SharedString::default(),
        }
    }
}

/// `shown` in lines, each run of pictures in one, keyed by where it starts.
fn gathered(shown: Vec<(usize, Entry)>) -> Vec<(usize, Line)> {
    let mut lines: Vec<(usize, Line)> = Vec::with_capacity(shown.len());
    for (at, entry) in shown {
        match (entry, lines.last_mut()) {
            (Entry::Picture(picture), Some((_, Line::Pictures(run)))) => run.push(picture),
            (Entry::Picture(picture), _) => lines.push((at, Line::Pictures(vec![picture]))),
            (entry, _) => lines.push((at, Line::Entry(entry))),
        }
    }
    lines
}

/// Splits trailing file line-change stats (`+N -M`, `+N`, or `-M`) from a step's label so they
/// can be drawn with tabular diff colors without changing the wire format.
fn split_step_changes(text: &str) -> (&str, Option<&str>, Option<&str>) {
    let digits = |part: &str, sign: char| {
        part.strip_prefix(sign).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    let is_file_edit = |head: &str| {
        ["Edit ", "Write ", "Append ", "Create ", "Update ", "File "].iter().any(|verb| head.starts_with(verb))
    };
    let Some((before_last, last)) = text.rsplit_once(' ') else {
        return (text, None, None);
    };
    if digits(last, '-') {
        if let Some((head, prev)) = before_last.rsplit_once(' ')
            && digits(prev, '+')
            && !head.is_empty()
        {
            return (head, Some(prev), Some(last));
        }
        if !before_last.is_empty() && is_file_edit(before_last) {
            return (before_last, None, Some(last));
        }
    } else if digits(last, '+') && !before_last.is_empty() && is_file_edit(before_last) {
        return (before_last, Some(last), None);
    }
    (text, None, None)
}

fn diff_badges(words: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    let added = move || {
        let whole = words();
        split_step_changes(&whole).1.map(|part| SharedString::from(part.to_owned())).unwrap_or_default()
    };
    let removed = move || {
        let whole = words();
        split_step_changes(&whole).2.map(|part| SharedString::from(part.to_owned())).unwrap_or_default()
    };
    when(
        move || {
            let whole = words();
            let (_, a, r) = split_step_changes(&whole);
            a.is_some() || r.is_some()
        },
        move || {
            view()
                .flex_row()
                .items_baseline()
                .flex_shrink_0()
                .gap_1()
                .child(when(
                    move || !added().is_empty(),
                    move || label(added, Type::Meta).tabular_nums().text_color(|| tokens::ink(Ink::Success)),
                ))
                .child(when(
                    move || !removed().is_empty(),
                    move || label(removed, Type::Meta).tabular_nums().text_color(|| theme().destructive),
                ))
        },
    )
}

fn lines(
    all: impl Fn() -> Vec<(usize, Entry)> + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_read: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let keyed = move || gathered(all()).into_iter().map(|(at, line)| ((at, line.look()), line)).collect::<Vec<_>>();
    let line = move |line: ReadSignal<((usize, Look), Line)>, _| {
        let arrives = motion().entering(motion::line_arrives());
        let words = move || line.with(|(_, line)| line.words());
        match line.with_untracked(|((_, look), _)| *look) {
            Look::Words => {
                return view().bind_motion(&arrives).py_1().child(note(words, on_ask, on_run)).into_element();
            }
            Look::Pictures => {
                let run = move || {
                    line.with(|(_, line)| match line {
                        Line::Pictures(run) => run.clone(),
                        Line::Entry(_) => Vec::new(),
                    })
                };
                return view().bind_motion(&arrives).py_1().child(shots(run, on_look)).into_element();
            }
            Look::Todos => {
                let items = move || {
                    line.with(|(_, line)| match line {
                        Line::Entry(Entry::Todos(items)) => items.clone(),
                        Line::Entry(_) | Line::Pictures(_) => Vec::new(),
                    })
                };
                return view()
                    .bind_motion(&arrives)
                    .py_1()
                    .child(super::todos::todos_card(items, false, false))
                    .into_element();
            }
            Look::Proposal => {
                let read = move || on_read(words());
                return view().bind_motion(&arrives).py_1().child(plan_tile(words, read)).into_element();
            }
            Look::Step => {}
        }
        let times = move || {
            line.with(|(_, line)| match line {
                Line::Entry(Entry::Step { times, .. }) if *times > 1 => SharedString::from(format!("\u{00d7}{times}")),
                _ => SharedString::default(),
            })
        };
        let base = move || {
            let whole = words();
            let (head, added, removed) = split_step_changes(&whole);
            if added.is_some() || removed.is_some() { SharedString::from(head.to_owned()) } else { whole }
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
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_baseline()
                    .gap_1p5()
                    .child(
                        label(base, Type::Step).flex_shrink(1.0).min_w(px(0.0)).text_color(|| theme().muted_foreground),
                    )
                    .child(diff_badges(words)),
            )
            .child(when(
                move || !times().is_empty(),
                move || label(times, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground),
            ))
            .into_element()
    };
    view().gap_1().child(each(keyed, |keyed: &((usize, Look), Line)| keyed.0, line))
}

const SHOT: f32 = 200.0;

/// Pictures side by side on one row, each the row's whole height and as wide as its shape; a row
/// wider than the column scrolls across.
fn shots(
    run: impl Fn() -> Vec<Picture> + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> impl IntoElement {
    let keyed = move || run().into_iter().enumerate().collect::<Vec<_>>();
    let one = move |picture: ReadSignal<(usize, Picture)>, _| {
        let at = picture.with_untracked(|(at, _)| *at);
        let look = move || on_look(run().into_iter().map(|picture| (picture.name, picture.address)).collect(), at);
        shot(move || picture.with(|(_, picture)| picture.clone()), look)
    };
    let row = view().flex_row().gap_1p5().child(each(
        keyed,
        |(at, picture): &(usize, Picture)| (*at, picture.address.clone()),
        one,
    ));
    scroll().horizontal().label("Pictures").child(row)
}

fn shot(picture: impl Fn() -> Picture + Copy + 'static, look: impl Fn() + 'static) -> ButtonElement {
    let ratio = signal(None::<f32>);
    let name = move || picture().name;
    let address = move || ImageSrc::from(picture().address);
    let loaded = move |size: &Size<DevicePixels>| {
        let (wide, tall) = (size.width.0 as f32, size.height.0 as f32);
        if wide > 0.0 && tall > 0.0 {
            ratio.set(Some(wide / tall));
        }
    };
    let seen = image(address)
        .h(px(SHOT))
        .aspect_ratio(move || ratio.get().unwrap_or(WIDE))
        .object_fit(ResizeMode::Contain)
        .fade_duration(180.0)
        .on_load(loaded);
    nsh_base::button()
        .flex_shrink_0()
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

fn head(
    stretch: impl Fn() -> Work + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    on_fold: impl Fn() + 'static,
) -> ButtonElement {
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
            Some(match (folds(), open()) {
                (false, _) => says,
                (true, true) => SharedString::from(format!("{says}. Hide the steps")),
                (true, false) => SharedString::from(format!("{says}. Show the steps")),
            })
        })
        .on_press(on_fold)
        .child(
            view()
                .w(px(DOT_SLOT))
                .items_center()
                .text_color(|| theme().muted_foreground)
                .child(when(folds, move || {
                    icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0)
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
    let doing = move || stretch().doing().unwrap_or_else(|| "Working\u{2026}".into());
    let base = move || {
        let whole = doing();
        let (head, added, removed) = split_step_changes(&whole);
        if added.is_some() || removed.is_some() { SharedString::from(head.to_owned()) } else { whole }
    };
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .py_1()
        .test_id("live-work")
        .child(view().w(px(DOT_SLOT)).items_center().child(breathing_dot(Ink::Live)))
        .child(
            label(base, Type::Step)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(|| theme().foreground),
        )
        .child(diff_badges(doing))
        .child(when(
            move || stretch().from_ms != 0,
            move || label(took, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground),
        ))
}

pub type LinkHandler = Rc<dyn Fn(&str, Modifiers) -> bool>;

/// Intercepts link presses inside Markdown prose, returning `true` when the app handled the URL
/// itself instead of opening it in the external browser.
#[derive(Clone)]
pub struct OpenLink(pub LinkHandler);

/// The stretches of a conversation's work the person opened to their steps or folded ([`Folds`]),
/// as whoever keeps the conversation remembers them. Provided over [`history`], they show as the
/// person left them when the conversation is drawn anew, as when they come back to its session;
/// without it, each is left alone again then.
#[derive(Clone, Copy)]
pub struct Unfolded(pub Signal<Folds>);

impl Unfolded {
    fn open(self, at: usize, live: bool) -> bool {
        self.0.with(|folds| folds.open(at, live))
    }

    fn fold(self, at: usize, live: bool) {
        self.0.update(|folds| folds.turn(at, live));
    }
}

/// Whether an overlay (such as Settings) covers the surface a quote reply card sits on. While
/// covered, the reply card releases keyboard focus so Escape dismisses the overlay instead of the
/// quote, keeps an empty draft open, and takes focus back once the overlay closes.
#[derive(Clone, Copy)]
pub struct QuoteCover(Memo<bool>);

impl QuoteCover {
    pub fn new(covered: impl Fn() -> bool + 'static) -> Self {
        Self(computed(covered))
    }

    pub fn get(self) -> bool {
        self.0.get()
    }

    pub fn get_untracked(self) -> bool {
        self.0.get_untracked()
    }
}

/// How many passages of a conversation are being quoted right now: words selected to quote, or a
/// reply card open on them. Provided over [`history`], floating controls such as `Latest` can step
/// aside while the person is quoting.
#[derive(Clone, Copy)]
pub struct Quoting {
    active: Signal<usize>,
    kept: Stored<usize>,
}

impl Default for Quoting {
    fn default() -> Self {
        Self::new()
    }
}

impl Quoting {
    pub fn new() -> Self {
        Self { active: signal(0), kept: stored(0) }
    }

    pub fn active(self) -> bool {
        self.active.get() > 0
    }

    fn set(self, now: bool) {
        if let Some(next) = self.kept.try_with(|count| {
            *count = if now { *count + 1 } else { count.saturating_sub(1) };
            *count
        }) {
            let _ = self.active.try_set(next);
        }
    }

    fn track(self, active: impl Fn() -> bool + 'static) {
        let was = Rc::new(std::cell::Cell::new(false));
        let held = was.clone();
        effect(move || {
            let now = active();
            if held.replace(now) != now {
                self.set(now);
            }
        });
        cleanup(move || {
            if was.replace(false) {
                self.set(false);
            }
        });
    }
}

fn work(
    stretch: impl Fn() -> Work + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    on_fold: impl Fn() + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_read: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let live = computed(move || stretch().stands == Stands::Live);
    let live = move || live.get();
    let shown = move || stretch().shown(open());
    let any = computed(move || !shown().is_empty());
    view()
        .gap_1p5()
        .child(head(stretch, open, on_fold))
        .child(when(move || any.get(), move || lines(shown, on_ask, on_look, on_run, on_read)))
        .child(when(live, move || going(stretch)))
        .child(when(move || !live(), || view().mt_1p5().h(px(1.0)).bg(|| theme().border)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    Said,
    Automated,
    Work,
    Answer,
    Visual,
    Canvas,
    Role,
    Spawned,
    RoleOffer,
}

fn is_automated(said: &Said) -> bool {
    said.from.is_none()
        && said.about.is_empty()
        && said.files.is_empty()
        && said.pictures.is_empty()
        && said.mentions.is_empty()
        && parse_automated(&said.text).is_some()
}

fn shape(block: &Block) -> Shape {
    match block {
        Block::Said(said) if is_automated(said) => Shape::Automated,
        Block::Said(_) => Shape::Said,
        Block::Work(_) => Shape::Work,
        Block::Answer(_) => Shape::Answer,
        Block::Visual(_) => Shape::Visual,
        Block::Canvas(_) => Shape::Canvas,
        Block::Role(_) => Shape::Role,
        Block::Spawned(_) => Shape::Spawned,
        Block::RoleOffer(_) => Shape::RoleOffer,
    }
}

/// The pictures of a conversation in their order, by name and address: those sent with what was
/// said, those its agent looked at, and those words show.
fn pictures_in(blocks: &[Block]) -> Vec<(SharedString, SharedString)> {
    let seen = |picture: &Picture| (picture.name.clone(), picture.address.clone());
    let mut all = Vec::new();
    for block in blocks {
        match block {
            Block::Said(said) => {
                all.extend(said.pictures.iter().map(seen));
                all.extend(pictures::shown_in(&said.text));
            }
            Block::Work(work) => {
                for entry in &work.entries {
                    match entry {
                        Entry::Picture(picture) => all.push(seen(picture)),
                        Entry::Note(words) => all.extend(pictures::shown_in(words)),
                        _ => {}
                    }
                }
            }
            Block::Answer(answer) => all.extend(pictures::shown_in(&answer.text)),
            Block::Visual(visual) => all.push(super::drawing::shot(visual)),
            Block::Canvas(_) | Block::Role(_) | Block::Spawned(_) | Block::RoleOffer(_) => {}
        }
    }
    all
}

/// A session's conversation: what was said, the work done, the answers. `on_read` opens a plan its
/// agent asked to have approved, kept where the person answered it. Its stretches of work show
/// their steps as the [`Unfolded`] provided over it keeps them, or else for as long as it is shown.
pub fn history(
    blocks: impl Fn() -> Vec<Block> + Copy + 'static,
    sessions: Option<Naming>,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_read: impl Fn(SharedString) + Copy + 'static,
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
    let held = signal(false);
    provide_context(Held(held));
    let unfolded = use_context::<Unfolded>().unwrap_or_else(|| Unfolded(signal(Folds::default())));
    words::provide(sessions, Rc::new(on_look));
    provide_context(parts());
    let keyed =
        move || blocks().into_iter().enumerate().map(|(at, block)| ((at, shape(&block)), block)).collect::<Vec<_>>();
    let block = move |block: ReadSignal<((usize, Shape), Block)>, _| {
        let said_of =
            move || block.with(|(_, block)| if let Block::Said(said) = block { Some(said.clone()) } else { None });
        match block.with_untracked(|((_, shape), _)| *shape) {
            Shape::Said => {
                let of = move || said_of().unwrap_or_default();
                let shown = signal(false);
                let acts = said_acts(move || of().text, move || of().at, move || of().back, now, shown, on_go);
                said(of, on_ask, on_look, acts, shown).into_element()
            }
            Shape::Automated => {
                let of = move || said_of().unwrap_or_default();
                let notice = move || {
                    let text = of().text;
                    parse_automated(&text).unwrap_or_else(|| AutomatedNotice {
                        source: SharedString::from("Gannet"),
                        summary: text.clone(),
                        prompt: text,
                        ..AutomatedNotice::new(Tone::Live)
                    })
                };
                let shown = signal(false);
                let acts = said_acts(move || notice().prompt, move || of().at, move || of().back, now, shown, on_go);
                automated_card(notice, on_ask, acts, shown, None).into_element()
            }
            Shape::Answer => {
                let answer_of = move || {
                    block.with(|(_, block)| if let Block::Answer(answer) = block { Some(answer.clone()) } else { None })
                };
                let words = move || answer_of().map(|answer: Answer| answer.text).unwrap_or_default();
                let reply = move || answer_of().and_then(|answer| answer.reply);
                let shown = signal(false);
                let acts = when(move || reply().is_some(), move || reply_acts(reply, now, shown, on_go));
                let body = view()
                    .group()
                    .gap_1()
                    .on_long_press(move || shown.update(|shown| *shown = !*shown))
                    .child(answer(words, on_ask, on_run))
                    .child(acts);
                swipe_to_quote(body, words, on_ask, "swipe-quote-answer").into_element()
            }
            Shape::Visual => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Visual(visual) => visual.clone(),
                        _ => Visual { title: SharedString::default(), svg: SharedString::default() },
                    })
                };
                drawn(shown, on_look).into_element()
            }
            Shape::Canvas => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Canvas(card) => card.clone(),
                        _ => CanvasCard {
                            producer: SharedString::default(),
                            id: SharedString::default(),
                            title: SharedString::default(),
                            rev: 0,
                        },
                    })
                };
                let stage = use_context::<Stage>();
                canvas_card(shown, stage).into_element()
            }
            Shape::Role => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Role(card) => card.clone(),
                        _ => RoleCard {
                            handle: SharedString::default(),
                            label: SharedString::default(),
                            agent: SharedString::default(),
                            child: SessionId(String::new()),
                            asked: SharedString::default(),
                        },
                    })
                };
                let roles = use_context::<RoleCards>();
                let kept = stored(roles.clone());
                let notice = move || {
                    let card = shown();
                    let status = kept.get().and_then(|roles| (roles.status)(&card.child));
                    role_notice(&card, status.as_ref())
                };
                let open = roles.map(|roles| {
                    let open: Rc<dyn Fn()> = Rc::new(move || (roles.open)(&untracked(shown).child));
                    open
                });
                automated_card(notice, on_ask, view(), signal(false), open).into_element()
            }
            Shape::Spawned => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Spawned(card) => card.clone(),
                        _ => SpawnedCard {
                            child: SessionId(String::new()),
                            computer: SharedString::default(),
                            here: true,
                            agent: SharedString::default(),
                            model: SharedString::default(),
                            effort: SharedString::default(),
                            swapped_from: SharedString::default(),
                            asked: SharedString::default(),
                        },
                    })
                };
                let roles = use_context::<RoleCards>();
                let kept = stored(roles.clone());
                let notice = move || {
                    let card = shown();
                    let status = card.here.then(|| kept.get().and_then(|roles| (roles.status)(&card.child))).flatten();
                    spawned_notice(&card, status.as_ref())
                };
                let open = roles.and_then(|roles| {
                    untracked(shown).here.then(|| {
                        let open: Rc<dyn Fn()> = Rc::new(move || (roles.open)(&untracked(shown).child));
                        open
                    })
                });
                automated_card(notice, on_ask, view(), signal(false), open).into_element()
            }
            Shape::RoleOffer => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::RoleOffer(card) => Some(card.clone()),
                        _ => None,
                    })
                };
                let kept = stored(use_context::<RoleCards>());
                let ran = move || {
                    let card = shown()?;
                    kept.get().and_then(|roles| (roles.ran_since)(&card.handle, card.at))
                };
                let notice = move || match shown() {
                    Some(card) => role_offer_notice(&card, ran().is_some()),
                    None => AutomatedNotice::new(Tone::Quiet),
                };
                let press: Rc<dyn Fn()> = Rc::new(move || {
                    let (Some(roles), Some(card)) = (kept.get(), untracked(shown)) else { return };
                    match untracked(ran) {
                        Some(child) => (roles.open)(&child),
                        None => (roles.run)(&card.handle, &card.ask),
                    }
                });
                automated_card(notice, on_ask, view(), signal(false), Some(press)).into_element()
            }
            Shape::Work => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Work(work) => work.clone(),
                        _ => Work { entries: Vec::new(), from_ms: 0, to_ms: 0, stands: Stands::Done, busy: None },
                    })
                };
                let at = block.with_untracked(|((at, _), _)| *at);
                let live = move || shown().stands == Stands::Live;
                let (open, fold) = (move || unfolded.open(at, live()), move || unfolded.fold(at, live()));
                work(shown, open, fold, on_ask, on_look, on_run, on_read).into_element()
            }
        }
    };
    view()
        .gap_4()
        .on_mouse_move(move |event: &MouseEvent| {
            let down = event.pressed_button.is_some();
            if held.get_untracked() != down {
                held.set(down);
            }
        })
        .on_mouse_up(move |_: &MouseEvent| held.set(false))
        .child(each(keyed, |keyed: &((usize, Shape), Block)| keyed.0, block))
}

/// How the agent's Markdown is drawn: its list numbers lined up, its bold, its links.
fn parts() -> TextViewParts {
    TextViewParts::new()
        .part(TextViewPart::ListMarker, |s| s.tabular_nums())
        .part(TextViewPart::Strong, |s| s.font_weight(STRONG))
        .part(TextViewPart::Link, |s| {
            s.text_color(|| tokens::ink(Ink::Link)).text_decoration_color(|| tokens::ink(Ink::Link).opacity(0.45))
        })
}

/// The agent's words to read on their own, as the plan it asks to carry out: drawn as its answers
/// are, and quoted as they are.
pub fn reading(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    provide_context(parts());
    answer(words, on_ask, on_run)
}

/// A document (such as an agent artifact or linked markdown file) to read on its own, with its
/// embedded pictures set apart and opened by `on_look` when pressed.
pub fn reading_document(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + 'static,
) -> View {
    words::provide(None, Rc::new(on_look));
    reading(words, on_ask, on_run)
}

pub fn printout(text: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    scroll()
        .max_h(px(320.0))
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(view().p_2p5().child(mono(text, Type::Micro).selectable(true).text_color(|| theme().foreground)))
}

fn said(
    of: impl Fn() -> Said + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let words = move || of().text;
    let about = move || of().about;
    let from = move || of().from;
    let along = move || {
        let said = of();
        said.files.iter().map(sent_file).chain(said.mentions.iter().map(pointed_at)).collect::<Vec<_>>()
    };
    let has_bubble = move || !words().trim().is_empty() || !about().is_empty();
    let bubble = when(has_bubble, move || {
        view()
            .max_w(relative(BUBBLE))
            .px_4()
            .py_3()
            .gap_2()
            .rounded(|| tokens::corner(Corner::Largest))
            .bg(|| theme().muted)
            .child(each(about, |quote: &Quote| quote.words.clone(), move |quote, _| sent_quote(quote, on_look)))
            .child(when(
                move || !words().trim().is_empty(),
                move || {
                    quotable(
                        numbered_code_blocks(words::reading(
                            text_view(),
                            move || kept_lines(&words()).into(),
                            Vec::new(),
                            Fill::Bubble,
                        ))
                        .gap_1p5()
                        .text_size(px(tokens::prose()))
                        .line_height(px(tokens::prose_line()))
                        .text_color(|| theme().foreground),
                        on_ask,
                    )
                },
            ))
    });
    let turn = view()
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
        .child(sent_pictures(move || of().pictures, on_look))
        .child(went_along(along))
        .child(bubble)
        .child(acts);
    swipe_to_quote(turn, words, on_ask, "swipe-quote-said")
}

const QUICK_QUOTE_MAX_CHARS: usize = 280;

/// Normalizes a message into a concise quote snippet for touch swipe-to-quote.
fn quote_snippet(raw: &str) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= QUICK_QUOTE_MAX_CHARS {
        return joined;
    }
    let prefix: String = joined.chars().take(QUICK_QUOTE_MAX_CHARS - 1).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

/// On touch devices, a short rightward swipe across a conversation turn (starting past the
/// leading 24pt edge so it never competes with `nav_stack` back-swipe) quotes the message into
/// the Line and springs back to rest.
fn swipe_to_quote(
    content: View,
    words: impl Fn() -> SharedString + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    test_id: &'static str,
) -> View {
    if is_desktop() {
        return content;
    }
    let drag_x = animated_value(0.0);
    let dragging = signal(false);
    let slide = drag_x.node().interpolate(&[0.0, 64.0], &[0.0, 44.0]);
    let badge_opacity = drag_x.node().interpolate(&[8.0, 36.0], &[0.0, 1.0]);
    let badge_scale = drag_x.node().interpolate(&[8.0, 44.0], &[0.75, 1.0]);
    let badge = when(
        move || dragging.get(),
        move || {
            let icon_pill = view()
                .size(px(28.0))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(|| theme().muted)
                .text_color(|| theme().foreground)
                .bind_opacity(&badge_opacity)
                .child(icon(Icon::Quote, 13.0));
            let icon_pill = if reduce_motion() { icon_pill } else { icon_pill.bind_scale(&badge_scale) };
            view()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .justify_center()
                .pl_1()
                .pointer_events(PointerEvents::None)
                .child(icon_pill)
        },
    );
    let body = view()
        .bind_translate_x(&slide)
        .test_id(test_id)
        .pan_values(Some(&drag_x), None)
        .pan_activation(
            PanActivation::default().direction(PanDirection::Right).active_offset_x(px(16.0)).fail_offset_y(px(10.0)),
        )
        .pan_enabled(move || !words().trim().is_empty())
        .on_pan_start(move |event: &PanEvent| {
            if event.origin.x.0 > 24.0 {
                dragging.set(true);
            }
        })
        .on_pan_end(move |event: &PanEvent| {
            dragging.set(false);
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            if dx <= 0.0 || reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(event.velocity_x));
            }
            if event.origin.x.0 <= 24.0 {
                return;
            }
            if motion::swipe_committed(event.cancelled, dx, event.velocity_x, 220.0, motion::SwipeRule::HORIZONTAL_ROW) {
                let snippet = quote_snippet(&untracked(words));
                if !snippet.is_empty() {
                    on_ask(Quote::from(snippet.as_str()));
                }
            }
        })
        .child(content);
    view().relative().child(badge).child(body)
}

/// A file or folder sent with a message that is not a picture, as its card names it.
fn sent_file(file: &HandedFile) -> Along {
    let name = SharedString::from(file.name.clone());
    match file.place.as_str() {
        "" => {
            let shown = if is_video(&name) { Shown::Video } else { Shown::File };
            Along::file(format!("file {}/{}", file.at, file.name).into(), name, Some(file.bytes), shown)
        }
        place => Along::folder(format!("folder {place}").into(), name),
    }
}

fn pointed_at(session: &Mention) -> Along {
    let under = match &session.on {
        Some(on) => format!("Session \u{00b7} {on}"),
        None => "Session".to_owned(),
    };
    let key = format!("{}\n{}", session.title, session.on.as_deref().unwrap_or_default());
    Along { key: key.into(), name: session.title.clone().into(), under: under.into(), shown: Shown::Session }
}

const BUBBLE: f32 = 0.8;
const FENCES: [&str; 2] = ["```", "~~~"];

pub(super) fn kept_lines(words: &str) -> String {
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
/// A quote sent with a message, and what the person said about it under it. A picture quoted
/// shows small, opened by `on_look` when pressed.
fn sent_quote(
    quote: ReadSignal<Quote>,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let words = move || SharedString::from(quote.with(|quote| quote.words.clone()));
    let reply = move || SharedString::from(quote.with(|quote| quote.reply.clone()));
    // A quote is known by its words, so what it quotes stays what it was.
    let picture = quote.with_untracked(|quote| {
        quote
            .quoted_picture()
            .map(|(name, at)| (SharedString::from(name.to_owned()), SharedString::from(at.to_owned())))
    });
    let shown = match picture {
        Some((name, address)) => quoted_picture(name, address, on_look),
        None => quoted(words),
    };
    view().gap_1p5().child(shown).child(when(
        move || quote.with(|quote| !quote.reply.is_empty()),
        move || {
            text(reply)
                .text_size(px(tokens::prose()))
                .line_height(px(tokens::prose_line()))
                .text_color(|| theme().foreground)
        },
    ))
}

const THUMBNAIL: f32 = 64.0;

/// A picture quoted, small beside the quote's rule, opened by `on_look` when pressed.
fn quoted_picture(
    name: SharedString,
    address: SharedString,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let look = {
        let (name, address) = (name.clone(), address.clone());
        move || on_look(vec![(name.clone(), address.clone())], 0)
    };
    let label_name = name.clone();
    let shot = nsh_base::button()
        .size(px(THUMBNAIL))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let label = if label_name.is_empty() {
                SharedString::from("Look at the quoted picture")
            } else {
                SharedString::from(format!("Look at the quoted picture {label_name}"))
            };
            Some(label)
        })
        .on_press(look)
        .child(image(ImageSrc::from(address)).size_full().object_fit(ResizeMode::Cover).fade_duration(180.0));
    view().border_l(px(3.0)).border_color(|| theme().border).pl_2p5().items_start().child(shot)
}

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

/// The words being replied to, and where the Quote button that opened the reply stood: the reply
/// grows out of it, up and to the right, as far as there is room.
#[derive(Clone, PartialEq)]
struct Replying {
    words: SharedString,
    at: (f32, f32),
}

impl Replying {
    fn left(&self, room: f32) -> f32 {
        self.at.0.min(room - REPLY_WIDTH).max(0.0)
    }

    fn bottom(&self, tall: f32) -> f32 {
        tall - self.at.1 - QUOTE_HEIGHT
    }
}

/// Whether a mouse button is down over the conversation: words a drag is still selecting are
/// offered for quoting once it lets go.
#[derive(Clone, Copy)]
struct Held(Signal<bool>);

const QUOTE_WIDTH: f32 = 84.0;
const QUOTE_HEIGHT: f32 = 30.0;
const REPLY_WIDTH: f32 = 320.0;
const LINGER: Duration = Duration::from_millis(400);

fn answer(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    quotable(told(words, on_run).gap_2p5(), on_ask)
}

pub(super) fn quotable(shown: TextViewElement, on_ask: impl Fn(Quote) + Copy + 'static) -> View {
    let held = use_context::<Held>().map(|held| held.0);
    let held = move || held.is_some_and(|held| held.get());
    let marked = signal(None::<Marked>);
    let settled = signal(true);
    let replying = signal(None::<Replying>);
    if let Some(quoting) = use_context::<Quoting>() {
        quoting.track(move || marked.with(Option::is_some) || replying.with(Option::is_some));
    }
    let typed = signal(String::new());
    let let_go = signal(None::<(f32, f32)>);
    let room = signal((f32::INFINITY, 0.0_f32));
    effect(move || {
        if !held() {
            settled.set(true);
        }
    });
    let selected = move |text: &str, bounds: Option<Bounds<Points>>| {
        let words = SharedString::from(text.split_whitespace().collect::<Vec<_>>().join(" "));
        match bounds {
            Some(bounds) if !words.is_empty() => {
                let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
                let (right, bottom) = (left + bounds.size.width.0, top + bounds.size.height.0);
                settled.set(!untracked(held));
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
    };
    let at = move || {
        let over = marked.with(|marked| marked.as_ref().map(|marked| marked.over));
        over.map_or((0.0, 0.0), |over| over.quote_at(let_go.get(), room.get().0))
    };
    let quote = move || {
        if let Some(marked) = marked.get_untracked() {
            typed.set(String::new());
            replying.set(Some(Replying { words: marked.words, at: untracked(at) }));
        }
        marked.set(None);
    };
    let open_link = use_context::<OpenLink>();
    let shown = shown
        .links(TextViewLinks::Report)
        .on_link_press(move |event: &TextViewLinkPressEvent| {
            if event.url.starts_with('#') {
                return;
            }
            let handled = open_link.as_ref().is_some_and(|open| (open.0)(&event.url, event.modifiers));
            if !handled {
                drop(open_url(event.url.to_string()));
            }
        })
        .selectable(true);
    // iPhone and iPad have an edit menu over a selection, so Quote is in it, after Select All: the
    // selection is the outer view's, which holds the menu's items and reports what is selected.
    let in_menu = os() == Os::Ios;
    let shown = if in_menu {
        view()
            .selectable(true)
            .selection_menu(vec![MenuItem::new("Quote").on_select(quote)])
            .on_text_selection_change(move |event: &TextSelectionEvent| selected(&event.text, event.bounds))
            .child(shown)
            .into_element()
    } else {
        shown
            .on_selection_change(move |event: &TextViewSelectionEvent| selected(&event.text, event.bounds))
            .into_element()
    };
    let close = move || {
        replying.set(None);
        typed.set(String::new());
    };
    let keep = move || {
        if let Some(replying) = replying.get_untracked() {
            on_ask(Quote { words: replying.words.to_string(), reply: typed.get_untracked().trim().to_owned() });
        }
        close();
    };
    let offered = move || !in_menu && replying.with(Option::is_none) && marked.with(Option::is_some) && settled.get();
    let ask = when(offered, move || {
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
                .accessibility_label(|| Some(SharedString::from("Quote this and say something about it")))
                .on_press(quote)
                .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Quote, 13.0)))
                .child(label("Quote", Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1)),
        )
    });
    let reply = when(
        move || replying.with(Option::is_some),
        move || {
            let shown =
                move || replying.get().map(|replying| (replying.left(room.get().0), replying.bottom(room.get().1)));
            let words = move || {
                replying.with(|replying| replying.as_ref().map(|replying| replying.words.clone()).unwrap_or_default())
            };
            view()
                .absolute()
                .left(move || px(shown().map_or(0.0, |(left, _)| left)))
                .bottom(move || px(shown().map_or(0.0, |(_, bottom)| bottom)))
                .w(px(REPLY_WIDTH))
                .max_w(relative(1.0))
                .child(kept_in_view(reply_card(words, typed, keep, close)))
        },
    );
    view()
        .relative()
        .on_layout(move |bounds: &Bounds<Points>| room.set((bounds.size.width.0, bounds.size.height.0)))
        .on_mouse_up(move |event: &MouseEvent| let_go.set(Some((event.position.x.0, event.position.y.0))))
        .child(shown)
        .child(ask)
        .child(reply)
}

/// The Quote button grown into a card: the words it quotes, and a field for what the person says
/// about them. Enter keeps both for the next message; Escape, or leaving it empty, lets them go.
pub(crate) fn reply_card(
    words: impl Fn() -> SharedString + 'static,
    typed: Signal<String>,
    keep: impl Fn() + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> View {
    let field_ref = element_ref();
    let focused = signal(true);
    let returns = Rc::new(std::cell::Cell::new(false));
    let covered = use_context::<QuoteCover>();
    let is_covered = move || covered.is_some_and(QuoteCover::get);
    if let Some(covered) = covered {
        let was = std::cell::Cell::new(covered.get_untracked());
        let returns = returns.clone();
        effect(move || {
            let now = covered.get();
            if was.replace(now) == now {
                return;
            }
            if now {
                let had = focused.get_untracked();
                returns.set(had);
                if had {
                    field_ref.blur();
                }
            } else if returns.replace(false) {
                field_ref.focus();
            }
        });
    }
    let field = input()
        .element_ref(&field_ref)
        .value(move || typed.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| keep())
        .on_key_press(move |key: &str| {
            if key == "Escape" && !untracked(is_covered) {
                close();
            }
        })
        .on_focus(move || focused.set(true))
        .on_blur(move || {
            focused.set(false);
            spawn(async move {
                timer(LINGER).await;
                if !focused.get_untracked()
                    && !untracked(is_covered)
                    && typed.with_untracked(|typed| typed.trim().is_empty())
                {
                    close();
                }
            });
        })
        .auto_focus(true)
        .placeholder("Say something about it")
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label("What you say about the quoted words")
        .flex_1()
        .min_w(px(0.0))
        .h(px(LINE_BUTTON))
        // A Mac's field reaches 2 points past the input on each side, where its cell starts the
        // text: padded by as much, text longer than the field stops inside it, a whole gap before
        // the send button.
        .px_0p5()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }));
    let send = commit_icon_button(|| Icon::Send, || "Quote it").on_press(keep);
    view()
        .w_full()
        .p_2()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_lg()
        .child(quoted(words))
        .child(view().flex_row().items_center().gap_2().pl_0p5().child(field).child(send))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(stands: Stands, from_ms: u64, to_ms: u64, steps: u32) -> Work {
        let entries = (0..steps).map(|at| Entry::Step { text: format!("Step {at}").into(), times: 1 }).collect();
        Work { entries, from_ms, to_ms, stands, busy: None }
    }

    #[test]
    fn what_the_person_said_keeps_each_line_they_broke_but_not_inside_code() {
        assert_eq!(kept_lines("this default state.\nWhat do you think?"), "this default state.  \nWhat do you think?");
        assert_eq!(kept_lines("one\n\ntwo"), "one\n\ntwo");
        assert_eq!(kept_lines("run\n```\nmake a\nmake b\n```\nthen"), "run  \n```\nmake a\nmake b\n```  \nthen");
        assert_eq!(kept_lines("only"), "only");
    }

    #[test]
    fn quote_snippet_collapses_whitespace_and_truncates_cleanly() {
        assert_eq!(quote_snippet("  First line\n\n  second   line  "), "First line second line");
        let long = "word ".repeat(80);
        let clipped = quote_snippet(&long);
        assert!(clipped.ends_with('\u{2026}'));
        assert!(clipped.chars().count() <= QUICK_QUOTE_MAX_CHARS);
    }

    #[test]
    fn a_reply_grows_up_and_right_out_of_the_quote_button_and_stays_inside() {
        let replying = Replying { words: "at 02:14".into(), at: (100.0, 12.0) };
        assert_eq!(replying.left(600.0), 100.0);
        assert_eq!(replying.left(380.0), 380.0 - REPLY_WIDTH, "kept inside on the right");
        assert_eq!(replying.left(200.0), 0.0, "narrower than it, from the left");
        assert_eq!(replying.bottom(300.0), 300.0 - 12.0 - QUOTE_HEIGHT, "its foot where the button's was");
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

    #[test]
    fn pictures_one_after_another_go_on_one_line_where_the_first_began() {
        let picture = |name: &str| Picture { name: name.to_owned().into(), address: format!("http://h/{name}").into() };
        let step = |text: &str| Entry::Step { text: text.to_owned().into(), times: 1 };
        let note = Entry::Note("Checking the phone.".into());
        let entries = vec![
            note.clone(),
            step("Read phone.png"),
            Entry::Picture(picture("phone.png")),
            step("Read tablet.png"),
            Entry::Picture(picture("tablet.png")),
            Entry::Note("And the Mac.".into()),
            Entry::Picture(picture("mac.png")),
        ];
        let work = Work { entries, from_ms: 0, to_ms: 0, stands: Stands::Done, busy: None };
        let folded = gathered(work.shown(false));
        assert_eq!(
            folded,
            [
                (0, Line::Entry(note.clone())),
                (2, Line::Pictures(vec![picture("phone.png"), picture("tablet.png")])),
                (5, Line::Entry(Entry::Note("And the Mac.".into()))),
                (6, Line::Pictures(vec![picture("mac.png")])),
            ]
        );
        let open = gathered(work.shown(true));
        assert_eq!(open[2], (2, Line::Pictures(vec![picture("phone.png")])), "a step shown between parts them");
        assert_eq!(open[4], (4, Line::Pictures(vec![picture("tablet.png")])));
    }

    #[test]
    fn quoting_stays_active_across_passages_and_clears_when_done() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let quoting = Quoting::new();
        assert!(!quoting.active());

        let first = signal(false);
        let second = signal(false);
        quoting.track(move || first.get());
        quoting.track(move || second.get());
        assert!(!quoting.active());

        first.set(true);
        assert!(quoting.active());
        second.set(true);
        assert!(quoting.active());
        first.set(false);
        assert!(quoting.active(), "still active while another passage is being quoted");
        second.set(false);
        assert!(!quoting.active());
    }

    #[test]
    fn step_line_change_stats_split_without_touching_commands() {
        assert_eq!(split_step_changes("Edit src/main.rs +12 -4"), ("Edit src/main.rs", Some("+12"), Some("-4")));
        assert_eq!(split_step_changes("Write notes.md +8"), ("Write notes.md", Some("+8"), None));
        assert_eq!(split_step_changes("Edit old.rs -3"), ("Edit old.rs", None, Some("-3")));
        assert_eq!(split_step_changes("Read scripts/publish.sh"), ("Read scripts/publish.sh", None, None));
        assert_eq!(split_step_changes("Run git log -5"), ("Run git log -5", None, None));
    }

    #[test]
    fn code_line_numbers_count_lines_without_trailing_blank_line() {
        assert_eq!(code_line_numbers(""), "1");
        assert_eq!(code_line_numbers("git status"), "1");
        assert_eq!(code_line_numbers("fn a() {}\nfn b() {}"), "1\n2");
        assert_eq!(code_line_numbers("fn a() {}\nfn b() {}\n"), "1\n2");
        assert_eq!(code_line_numbers("a\n\nc"), "1\n2\n3");
    }

    #[test]
    fn shell_languages_match_case_insensitively() {
        assert!(is_shell_language(Some("bash")));
        assert!(is_shell_language(Some(" SH ")));
        assert!(is_shell_language(Some("pwsh")));
        assert!(!is_shell_language(Some("rust")));
        assert!(!is_shell_language(None));
    }
}
