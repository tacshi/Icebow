use std::{rc::Rc, time::Duration};

use icebow_proto::{
    Mention, Quote, SessionId, StepStatus,
    session_error::{AgentError, AgentErrorKind, parse_executor_error},
};
use nsh_base::{
    ButtonElement, TextViewElement, TextViewPart, TextViewParts, text_view,
    text_view::{CustomNode, MarkdownOptions},
    theme,
};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*, time::unix_ms};

use super::{
    asking::plan_tile,
    compaction::compaction_divider,
    drawing::{WIDE, drawn, flowchart, flowcharts},
    error_card::executor_error_card,
    notice::{AutomatedNotice, RoleCards, Tone, automated_card, parse_automated, role_notice, spawned_notice},
    plugin_card::plugin_card,
    prose::{numbered_code_blocks, quotable, runnable},
    step::{
        DOT_SLOT, StepGlyphKind, classify_step, command_summary, computer_chip, diff_badges, split_step_changes,
        step_drawer, step_glyph, step_glyph_middle, step_key, step_row, step_status,
    },
    subagents::{SubagentRun, extract_subagent_run, subagents_card},
    words,
};
use crate::{
    timeline::{
        Answer, Back, Block, CanvasCard, CompactionCard, Entry, Folds, Fork, Going, Picture, PictureLoad,
        PluginCardData, Reply, RoleCard, Said, SentFile, SentPicture, SpawnedCard, Stands, StepKey, Visual, Work, ago,
        is_video, lasted,
    },
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, button, focus_ring, icon_text_button_of, message_act},
        icons::{Icon, icon, icon_of},
        line::{Along, ChipSurface, Fill, Naming, Shown, went_along},
        motion,
        status::muted_ring,
        text::{STRONG, Type, label, quoted},
        tokens::{self, Corner, Ink},
    },
};

/// Optional context provided by a live session screen so [`history`] can render inline interactive
/// Canvas / MCP App cards directly in the timeline (falling back to the compact Stage launcher
/// card when absent or when a Canvas is Stage-only).
#[derive(Clone)]
pub struct InlineCanvasRenderer {
    pub render: Rc<dyn Fn(Rc<dyn Fn() -> CanvasCard>, Rc<dyn Fn() -> AnyElement>) -> AnyElement>,
}

fn canvas_card(shown: impl Fn() -> CanvasCard + Copy + 'static, on_go: impl Fn(Going) + Copy + 'static) -> View {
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
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Open canvas {}", title()))))
        .on_press(move || {
            let card = untracked(shown);
            on_go(Going::Canvas { producer: card.producer, id: card.id });
        })
        .nav_focus_in_scope(10, 20, false, move || {
            let card = untracked(shown);
            on_go(Going::Canvas { producer: card.producer, id: card.id });
            true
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
                        .child(label(subtitle, Type::Meta).text_color(|| theme().muted_foreground)),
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

fn clock() -> ReadSignal<f64> {
    every(TICKS)
}

fn every(tick: Duration) -> ReadSignal<f64> {
    let now = signal(unix_ms());
    let active = crate::keybindings::PaneActive::current();
    if let Some(active) = active {
        let tick_ms = tick.as_millis() as f64;
        effect(move || {
            if active.get() {
                let current = unix_ms();
                if current - now.get_untracked() >= tick_ms {
                    now.set(current);
                }
            }
        });
    }
    spawn(async move {
        loop {
            timer(tick).await;
            if active.is_none_or(|gate| gate.get_untracked()) {
                now.set(unix_ms());
            }
        }
    });
    now.read_only()
}

fn copy_act(words: impl Fn() -> SharedString + 'static) -> ButtonElement {
    let copied = signal(false);
    message_act(move || if copied.get() { Icon::Check } else { Icon::Copy }, "Copy", None).on_press(move || {
        drop(set_clipboard_text(words().to_string()));
        copied.set(true);
        spawn(async move {
            timer(COPIED).await;
            copied.set(false);
        });
    })
}

fn send_to_main_act(words: impl Fn() -> SharedString + 'static, send: Rc<dyn Fn(&str)>) -> ButtonElement {
    let sent = signal(false);
    let do_send = Rc::new(move || {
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
    });
    let do_send_nav = Rc::clone(&do_send);
    icon_text_button_of(
        Variant::Default,
        ButtonSize::Xs,
        move || if sent.get() { Icon::Check } else { Icon::Quote },
        move || SharedString::from(if sent.get() { "Quoted" } else { "Quote in Main" }),
    )
    .test_id("reply-send-to-main")
    .accessibility_label(|| Some(SharedString::from("Quote reply in Main composer")))
    .on_press(move || do_send())
    .nav_focus_in_scope(10, 45, false, move || {
        do_send_nav();
        true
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
    let secondary = acts(
        view().child(copy_act(whole)).child(forks).child(when_said(move || reply().map_or(0, |reply| reply.at), now)),
        shown,
    );
    let send_main = use_context::<RoleCards>().map(|roles| {
        let has_main = roles.has_main;
        let send = roles.send_to_main;
        when(move || has_main() && !whole().trim().is_empty(), move || send_to_main_act(whole, send.clone()))
    });
    view().flex_row().items_center().gap_2().pt_0p5().child(send_main).child(secondary)
}

fn note(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let words = Rc::new(words);
    let shown = told(
        {
            let words = words.clone();
            move || words()
        },
        on_run,
    )
    .gap_1p5();
    quotable(shown, move || words(), on_ask)
}

/// The agent's words: prose, its shell commands runnable, its flowcharts drawn, the sessions and
/// files it names chips that open them, its pictures set apart.
fn told(words: impl Fn() -> SharedString + 'static, on_run: impl Fn(SharedString) + Copy + 'static) -> TextViewElement {
    let written = move |fenced: SharedString| runnable(prose(move || fenced.clone()), on_run).into_element();
    let shown = words::reading(styled(text_view()), words, MarkdownOptions::default(), vec![flowcharts()], Fill::Page);
    runnable(shown, on_run).render_custom(move |node: &CustomNode| flowchart(node, written))
}

fn prose(words: impl Fn() -> SharedString + 'static) -> TextViewElement {
    styled(text_view()).markdown(move || Some(words()))
}

fn styled(shown: TextViewElement) -> TextViewElement {
    shown.text_size(px(tokens::prose())).line_height(px(tokens::prose_line())).text_color(|| theme().foreground)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Words,
    Error,
    Step,
    Pictures,
    Subagents,
    Todos,
    Proposal,
}

/// A line of a stretch of work: an entry, consecutive pictures shown together, or consecutive
/// delegated subagents grouped into a single cluster card.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Entry(Entry),
    Pictures(Vec<Picture>),
    Subagents(Vec<SubagentRun>),
}

impl Line {
    fn look(&self) -> Look {
        match self {
            Line::Entry(Entry::Note(words)) if parse_executor_error(words).is_some() => Look::Error,
            Line::Entry(Entry::Note(_)) => Look::Words,
            Line::Entry(Entry::Step { .. } | Entry::Moment { .. }) => Look::Step,
            Line::Entry(Entry::Todos(_)) => Look::Todos,
            Line::Entry(Entry::Proposal(_)) => Look::Proposal,
            Line::Entry(Entry::Picture(_)) | Line::Pictures(_) => Look::Pictures,
            Line::Subagents(_) => Look::Subagents,
        }
    }

    fn words(&self) -> SharedString {
        match self {
            Line::Entry(
                Entry::Note(words)
                | Entry::Moment { text: words, .. }
                | Entry::Step { text: words, .. }
                | Entry::Proposal(words),
            ) => words.clone(),
            Line::Entry(Entry::Picture(_) | Entry::Todos(_)) | Line::Pictures(_) | Line::Subagents(_) => {
                SharedString::default()
            }
        }
    }
}

/// `shown` in lines, grouping consecutive pictures or consecutive subagent launches together,
/// keyed by where each run starts.
fn gathered(work_at: usize, shown: Vec<(usize, Entry)>, live: bool) -> Vec<(usize, Line)> {
    let mut lines: Vec<(usize, Line)> = Vec::with_capacity(shown.len());
    for (at, entry) in shown {
        if let Entry::Step { ref text, ref detail, .. } = entry
            && let Some(run) = extract_subagent_run(work_at, at, text, detail.as_ref(), live)
        {
            match lines.last_mut() {
                Some((_, Line::Subagents(cluster))) => cluster.push(run),
                _ => lines.push((at, Line::Subagents(vec![run]))),
            }
            continue;
        }
        match (entry, lines.last_mut()) {
            (Entry::Picture(picture), Some((_, Line::Pictures(run)))) => run.push(picture),
            (Entry::Picture(picture), _) => lines.push((at, Line::Pictures(vec![picture]))),
            (entry, _) => lines.push((at, Line::Entry(entry))),
        }
    }
    lines
}

#[derive(Clone, Copy)]
struct TurnActions<Ask, Look, Go, Run, Read> {
    ask: Ask,
    look: Look,
    go: Go,
    run: Run,
    read: Read,
}

fn lines<Ask, LookFn, Go, Run, Read>(
    work_at: usize,
    all: impl Fn() -> Vec<(usize, Entry)> + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    subagents_live: impl Fn() -> bool + Copy + 'static,
    unfolded: Unfolded,
    acts: TurnActions<Ask, LookFn, Go, Run, Read>,
) -> View
where
    Ask: Fn(Quote) + Copy + 'static,
    LookFn: Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    Go: Fn(Going) + Copy + 'static,
    Run: Fn(SharedString) + Copy + 'static,
    Read: Fn(SharedString) + Copy + 'static,
{
    let keyed = computed(move || {
        gathered(work_at, all(), subagents_live())
            .into_iter()
            .map(|(at, line)| ((at, line.look()), line))
            .collect::<Vec<_>>()
    });
    let order = computed(move || keyed.with(|keyed| keyed.iter().map(|(key, _)| *key).collect::<Vec<_>>()));
    let line = move |line: ReadSignal<((usize, Look), Line)>, _| {
        let arrives = motion().entering(motion::line_arrives());
        let words = move || line.with(|(_, line)| line.words());
        let entry_at = line.with_untracked(|((at, _), _)| *at);
        match line.with_untracked(|((_, look), _)| *look) {
            Look::Words => {
                return view().bind_motion(&arrives).py_1p5().child(note(words, acts.ask, acts.run)).into_element();
            }
            Look::Error => {
                let err = move || {
                    let raw = words();
                    parse_executor_error(&raw).unwrap_or_else(|| fallback_agent_error(&raw))
                };
                return view()
                    .bind_motion(&arrives)
                    .py_1p5()
                    .child(executor_error_card(err, view(), signal(false)))
                    .into_element();
            }
            Look::Pictures => {
                let run = move || {
                    line.with(|(_, line)| match line {
                        Line::Pictures(run) => run.clone(),
                        Line::Entry(_) | Line::Subagents(_) => Vec::new(),
                    })
                };
                return view().bind_motion(&arrives).py_1p5().child(shots(run, acts.look)).into_element();
            }
            Look::Subagents => {
                let runs = move || {
                    line.with(|(_, line)| match line {
                        Line::Subagents(runs) => runs.clone(),
                        Line::Entry(_) | Line::Pictures(_) => Vec::new(),
                    })
                };
                return view()
                    .bind_motion(&arrives)
                    .py_1p5()
                    .child(subagents_card(
                        runs,
                        subagents_live,
                        move |k| unfolded.step_open(k),
                        move |k| unfolded.fold_step(k),
                    ))
                    .into_element();
            }
            Look::Todos => {
                let items = move || {
                    line.with(|(_, line)| match line {
                        Line::Entry(Entry::Todos(items)) => items.clone(),
                        Line::Entry(_) | Line::Pictures(_) | Line::Subagents(_) => Vec::new(),
                    })
                };
                return view()
                    .bind_motion(&arrives)
                    .py_1p5()
                    .child(super::todos::todos_card(items, false, false))
                    .into_element();
            }
            Look::Proposal => {
                let read = move || (acts.read)(words());
                return view().bind_motion(&arrives).py_1p5().child(plan_tile(words, read)).into_element();
            }
            Look::Step => {}
        }
        let times = move || {
            line.with(|(_, line)| match line {
                Line::Entry(Entry::Step { times, .. }) if *times > 1 => SharedString::from(format!("\u{00d7}{times}")),
                _ => SharedString::default(),
            })
        };
        let detail = move || {
            line.with(|(_, line)| match line {
                Line::Entry(Entry::Step { detail, .. }) => detail.clone().map(|mut d| {
                    if !live() && d.status == StepStatus::Running {
                        d.status = StepStatus::Done;
                    }
                    d
                }),
                Line::Entry(Entry::Moment { detail, .. }) => detail.clone(),
                _ => None,
            })
        };
        let is_moment = line.with_untracked(|(_, line)| matches!(line, Line::Entry(Entry::Moment { .. })));
        let key = move || step_key(work_at, entry_at, detail().as_ref());
        let expanded = move || unfolded.step_open(&key());
        let on_toggle = move || unfolded.fold_step(untracked(key));
        let me = line.with_untracked(|(key, _)| *key);
        // The rail runs on into whatever comes next only if that is a step too (or the live row);
        // otherwise it stops level with this row's glyph.
        let reach = move || {
            let runs_on = order.with(|order| match order.iter().position(|key| *key == me) {
                Some(i) => order.get(i + 1).map_or_else(live, |(_, look)| *look == Look::Step),
                None => false,
            });
            (!runs_on).then(|| RAIL_PAD + step_glyph_middle(&words(), detail().as_ref(), is_moment))
        };
        on_rail(step_row(words, detail, times, is_moment, expanded, on_toggle, acts.go), reach).into_element()
    };
    view().child(each(move || keyed.get(), |keyed: &((usize, Look), Line)| keyed.0, line))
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
    let look = Rc::new(look);
    let look_nav = Rc::clone(&look);
    nsh_base::button()
        .flex_shrink_0()
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Look at {}", name()))))
        .on_press(move || look())
        .nav_focus_in_scope(10, 35, false, move || {
            look_nav();
            true
        })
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

/// Space above and below each row on the steps' rail; between two rows it adds up to the gap the
/// rail bridges.
const RAIL_PAD: f32 = 2.0;

/// A row on the rail that strings a stretch's steps together: a hairline down from the row's top,
/// on through its bottom into the next row, or, where `reach` gives a height, only that far, so the
/// last row's rail stops level with its glyph instead of trailing past it.
fn on_rail(row: View, reach: impl Fn() -> Option<f32> + Copy + 'static) -> View {
    view()
        .relative()
        .ml(px(DOT_SLOT / 2.0))
        .pl_2()
        .py(px(RAIL_PAD))
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .test_id("step-rail")
                .w(px(1.0))
                .h(move || reach().map_or(auto(), |h| Length::from(px(h))))
                .bg(|| theme().border),
        )
        .child(row)
}

fn failed_steps(work: &Work) -> u32 {
    work.entries
        .iter()
        .map(|entry| {
            let (text, detail, count) = match entry {
                Entry::Step { text, detail, times } => (text, detail, *times),
                Entry::Moment { text, detail } => (text, detail, 1),
                _ => return 0,
            };
            if step_status(text, detail.as_ref()) == StepStatus::Failed { count } else { 0 }
        })
        .sum()
}

fn head(
    stretch: impl Fn() -> Work + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    on_fold: impl Fn() + 'static,
) -> ButtonElement {
    let says = move || summed(&stretch());
    let failed = computed(move || failed_steps(&stretch()));
    let failures = move || SharedString::from(format!("{} failed", failed.get()));
    let folds = move || stretch().steps() > 0;
    let on_fold = Rc::new(on_fold);
    let on_fold_nav = Rc::clone(&on_fold);
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_1p5()
        .pr_2()
        .py_1()
        .ml(px(-6.0))
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .self_start()
        .max_w(relative(1.0))
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .disabled(move || !folds())
        .accessibility_label(move || {
            let says =
                if failed.get() > 0 { SharedString::from(format!("{}, {}", says(), failures())) } else { says() };
            Some(match (folds(), open()) {
                (false, _) => says,
                (true, true) => SharedString::from(format!("{says}. Hide the steps")),
                (true, false) => SharedString::from(format!("{says}. Show the steps")),
            })
        })
        .on_press(move || on_fold())
        .nav_focus_in_scope_when(10, 15, false, folds, move || {
            on_fold_nav();
            true
        })
        .child(
            view()
                .w(px(DOT_SLOT))
                .items_center()
                .text_color(|| theme().muted_foreground)
                .child(when(folds, move || {
                    icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0)
                })),
        )
        .child(
            label(says, Type::Step)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .number_of_lines(1)
                .tabular_nums()
                .text_color(|| theme().muted_foreground),
        )
        .child(when(
            move || failed.get() > 0,
            move || label(failures, Type::Meta).flex_shrink_0().tabular_nums().text_color(|| theme().destructive),
        ))
}

fn live_line_height() -> f32 {
    if tokens::fingers() { 22.0 } else { 18.0 }
}

/// The live row's height while folded: its line between `py_1` padding, or, when it opens to
/// details, the touch target on fingers, whichever is taller.
fn live_row_height(tappable: bool) -> f32 {
    let touch = if tappable && tokens::fingers() { tokens::small() } else { 0.0 };
    (live_line_height() + 8.0).max(touch)
}

fn going(work_at: usize, stretch: impl Fn() -> Work + Copy + 'static, unfolded: Unfolded) -> View {
    let now = clock();
    let took = move || {
        let from = stretch().from_ms;
        if from == 0 { SharedString::default() } else { lasted((now.get() as u64).saturating_sub(from)).into() }
    };
    let doing = move || stretch().doing().unwrap_or_else(|| "Working\u{2026}".into());
    let detail = move || stretch().doing_detail().map(|(_, detail)| detail);
    let summary = computed(move || command_summary(&doing(), detail().as_ref()));
    let base = move || {
        if let Some((_, label)) = summary.get() {
            return label;
        }
        let whole = doing();
        let (head, added, removed) = split_step_changes(&whole);
        if added.is_some() || removed.is_some() { SharedString::from(head.to_owned()) } else { whole }
    };
    let live_kind = move || {
        if let Some((kind, _)) = summary.get() {
            return kind;
        }
        let work = stretch();
        let text = work.doing().unwrap_or_else(|| "Working\u{2026}".into());
        let det = work.doing_detail().map(|(_, d)| d);
        let classified = classify_step(&text, det.as_ref(), false);
        if classified == StepGlyphKind::Other && work.doing_is_todo() { StepGlyphKind::Plan } else { classified }
    };
    let live_line_h = live_line_height();
    let expandable = move || detail().is_some_and(|d| d.is_expandable());
    let key = move || {
        let work = stretch();
        work.doing_detail().map(|(entry_at, detail)| {
            let base = step_key(work_at, entry_at, Some(&detail));
            if work.busy.is_some() { base.for_waiting() } else { base }
        })
    };
    let expanded = move || key().is_some_and(|k| unfolded.step_open(&k));
    let on_toggle = move || {
        if let Some(k) = untracked(key) {
            unfolded.fold_step(k);
        }
    };
    let row = when(expandable, move || {
        let spoken = move || {
            let text = base();
            let where_on = detail()
                .and_then(|d| d.computer)
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .map(|c| format!(" on {c}"))
                .unwrap_or_default();
            Some(SharedString::from(if expanded() {
                format!("{text}{where_on}. Hide details")
            } else {
                format!("{text}{where_on}. Show details")
            }))
        };
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1p5()
            .py_1()
            .pr_1p5()
            .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
            .w_full()
            .rounded(|| tokens::corner(Corner::Small))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .active(|s| s.bg(|| theme().muted))
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(on_toggle)
            .nav_focus_in_scope(10, 20, false, move || {
                on_toggle();
                true
            })
            .child(step_glyph(live_kind, || StepStatus::Running, live_line_h))
            .child(computer_chip(detail))
            .child(label(base, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1).text_color(|| theme().foreground))
            .child(diff_badges(doing))
            .child(when(
                move || stretch().from_ms != 0,
                move || label(took, Type::Meta).tabular_nums().text_color(|| theme().muted_foreground),
            ))
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(|| theme().muted_foreground)
                    .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0)),
            )
    })
    .otherwise(move || {
        view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .py_1()
            .child(step_glyph(live_kind, || StepStatus::Running, live_line_h))
            .child(computer_chip(detail))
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
    });
    view()
        .w_full()
        .test_id("live-work")
        .child(row)
        .child(when(move || expandable() && expanded(), move || step_drawer(detail)))
}

/// The stretches of a conversation's work the person opened to their steps or folded ([`Folds`]),
/// as whoever keeps the conversation remembers them. Provided over [`history`], they show as the
/// person left them when the conversation is drawn anew, as when they come back to its session;
/// without it, each is left alone again then.
#[derive(Clone, Copy)]
pub struct Unfolded(Memo<Signal<Folds>>);

impl Unfolded {
    pub fn dynamic(resolve: impl Fn() -> Signal<Folds> + 'static) -> Self {
        Self(computed(resolve))
    }

    fn local() -> Self {
        let folds = signal(Folds::default());
        Self(computed(move || folds))
    }

    fn open(self, at: usize, live: bool) -> bool {
        self.0.get().with(|folds| folds.open(at, live))
    }

    fn fold(self, at: usize, live: bool) {
        self.0.get_untracked().update(|folds| folds.turn(at, live));
    }

    fn step_open(self, key: &StepKey) -> bool {
        self.0.get().with(|folds| folds.step_open(key))
    }

    fn fold_step(self, key: StepKey) {
        self.0.get_untracked().update(|folds| folds.turn_step(key));
    }
}

fn work<Ask, LookFn, Go, Run, Read>(
    work_at: usize,
    stretch: impl Fn() -> Work + Copy + 'static,
    unfolded: Unfolded,
    open: impl Fn() -> bool + Copy + 'static,
    on_fold: impl Fn() + 'static,
    acts: TurnActions<Ask, LookFn, Go, Run, Read>,
) -> impl IntoElement
where
    Ask: Fn(Quote) + Copy + 'static,
    LookFn: Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
    Go: Fn(Going) + Copy + 'static,
    Run: Fn(SharedString) + Copy + 'static,
    Read: Fn(SharedString) + Copy + 'static,
{
    let live = computed(move || stretch().stands == Stands::Live);
    let live = move || live.get();
    let subagents_live = computed(move || stretch().subagents_live);
    let subagents_live = move || subagents_live.get();
    let shown = move || stretch().shown(open());
    let any = computed(move || !shown().is_empty());
    view()
        .gap_1p5()
        .child(head(stretch, open, on_fold))
        .child(when(
            move || any.get() || live(),
            move || {
                view()
                    .child(when(move || any.get(), move || lines(work_at, shown, live, subagents_live, unfolded, acts)))
                    .child(when(live, move || {
                        let tappable = move || stretch().doing_detail().is_some_and(|(_, d)| d.is_expandable());
                        on_rail(going(work_at, stretch, unfolded), move || {
                            Some(RAIL_PAD + live_row_height(tappable()) / 2.0)
                        })
                    }))
            },
        ))
        .child(when(move || !live(), || view().mt_1p5().h(px(1.0)).bg(|| theme().border)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    Said,
    Automated,
    Work,
    Answer,
    Error,
    Visual,
    Canvas,
    PluginCard,
    Role,
    Spawned,
    Compacted,
}

fn fallback_agent_error(raw: &str) -> AgentError {
    let trimmed = raw.trim().to_owned();
    AgentError {
        kind: AgentErrorKind::Other,
        title: "Agent request failed".to_owned(),
        badge: None,
        guidance: trimmed.clone(),
        host: None,
        summary: trimmed.clone(),
        detail: (!trimmed.is_empty()).then_some(trimmed),
        retryable: false,
    }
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
        Block::Answer(answer) if parse_executor_error(&answer.text).is_some() => Shape::Error,
        Block::Answer(_) => Shape::Answer,
        Block::Visual(_) => Shape::Visual,
        Block::Canvas(_) => Shape::Canvas,
        Block::PluginCard(_) => Shape::PluginCard,
        Block::Role(_) => Shape::Role,
        Block::Spawned(_) => Shape::Spawned,
        Block::Compacted(_) => Shape::Compacted,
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
                all.extend(
                    said.pictures
                        .iter()
                        .filter_map(|picture| Some((picture.name.clone(), picture.ready_address()?.clone()))),
                );
                all.extend(words::pictures_in(&said.text));
            }
            Block::Work(work) => {
                for entry in &work.entries {
                    match entry {
                        Entry::Picture(picture) => all.push(seen(picture)),
                        Entry::Note(words) => all.extend(words::pictures_in(words)),
                        _ => {}
                    }
                }
            }
            Block::Answer(answer) => all.extend(words::pictures_in(&answer.text)),
            Block::Visual(visual) => all.push(super::drawing::shot(visual)),
            Block::Canvas(_) | Block::PluginCard(_) | Block::Role(_) | Block::Spawned(_) | Block::Compacted(_) => {}
        }
    }
    all
}

/// A session's conversation: what was said, the work done, the answers. `on_read` opens a plan its
/// agent asked to have approved, kept where the person answered it. Its stretches of work show
/// their steps as the [`Unfolded`] provided over it keeps them, or else for as long as it is shown.
pub fn history(
    blocks: impl Fn() -> Rc<Vec<Block>> + Copy + 'static,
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
    let unfolded = use_context::<Unfolded>().unwrap_or_else(Unfolded::local);
    let chip_layout = ChipSurface::provide();
    words::provide(sessions, Rc::new(on_look));
    provide_context(parts());
    const INITIAL_WINDOW: usize = 24;
    const HYDRATE_STEP: usize = 24;
    const DEFAULT_WINDOW: usize = 120;
    const HYDRATE_FIRST_DELAY: Duration = Duration::from_millis(120);
    const HYDRATE_STEP_DELAY: Duration = Duration::from_millis(24);

    let target_limit = signal(DEFAULT_WINDOW);
    let rendered_limit = signal(INITIAL_WINDOW);
    let pane_active = crate::keybindings::PaneActive::current();
    let hydrating = Rc::new(std::cell::Cell::new(false));
    let total_blocks = computed(move || blocks().len());
    effect(move || {
        let total = total_blocks.get();
        let target = target_limit.get();
        let visible = pane_active.is_none_or(|gate| gate.get());
        if !visible || hydrating.get() {
            return;
        }
        let current = rendered_limit.get_untracked();
        if current >= target || current >= total {
            return;
        }
        hydrating.set(true);
        let flag = Rc::clone(&hydrating);
        spawn(async move {
            timer(HYDRATE_FIRST_DELAY).await;
            loop {
                if pane_active.is_some_and(|gate| !gate.get_untracked()) {
                    break;
                }
                let goal = target_limit.get_untracked().min(total_blocks.get_untracked());
                let cur = rendered_limit.get_untracked();
                if cur >= goal {
                    break;
                }
                let next = (cur + HYDRATE_STEP).min(goal);
                if !rendered_limit.try_set(next) {
                    break;
                }
                if next >= goal {
                    break;
                }
                timer(HYDRATE_STEP_DELAY).await;
            }
            flag.set(false);
        });
    });

    let hidden_count = computed(move || total_blocks.get().saturating_sub(target_limit.get()));
    let keyed = move || {
        let all = blocks();
        let limit = rendered_limit.get().min(target_limit.get());
        let skip = all.len().saturating_sub(limit);
        all[skip..]
            .iter()
            .enumerate()
            .map(|(offset, block)| ((skip + offset, shape(block)), block.clone()))
            .collect::<Vec<_>>()
    };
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
                        source: SharedString::from("Icebow"),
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
            Shape::Error => {
                let answer_of = move || {
                    block.with(|(_, block)| if let Block::Answer(answer) = block { Some(answer.clone()) } else { None })
                };
                let err = move || {
                    let text = answer_of().map(|answer: Answer| answer.text).unwrap_or_default();
                    parse_executor_error(&text).unwrap_or_else(|| fallback_agent_error(&text))
                };
                let reply = move || answer_of().and_then(|answer| answer.reply);
                let shown = signal(false);
                let acts = view().child(when(move || reply().is_some(), move || reply_acts(reply, now, shown, on_go)));
                executor_error_card(err, acts, shown).into_element()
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
                if let Some(inline) = use_context::<InlineCanvasRenderer>() {
                    let fallback: Rc<dyn Fn() -> AnyElement> =
                        Rc::new(move || canvas_card(shown, on_go).into_element());
                    (inline.render)(Rc::new(shown), fallback)
                } else {
                    canvas_card(shown, on_go).into_element()
                }
            }
            Shape::PluginCard => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::PluginCard(card) => card.clone(),
                        _ => PluginCardData::default(),
                    })
                };
                plugin_card(shown, on_go).into_element()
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
            Shape::Compacted => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Compacted(card) => card.clone(),
                        _ => CompactionCard::default(),
                    })
                };
                compaction_divider(shown, on_go).into_element()
            }
            Shape::Work => {
                let shown = move || {
                    block.with(|(_, block)| match block {
                        Block::Work(work) => work.clone(),
                        _ => Work {
                            entries: Vec::new(),
                            from_ms: 0,
                            to_ms: 0,
                            stands: Stands::Done,
                            busy: None,
                            keep_open: false,
                            subagents_live: false,
                        },
                    })
                };
                let at = block.with_untracked(|((at, _), _)| *at);
                let default_open = move || shown().default_open();
                let (open, fold) =
                    (move || unfolded.open(at, default_open()), move || unfolded.fold(at, default_open()));
                let acts = TurnActions { ask: on_ask, look: on_look, go: on_go, run: on_run, read: on_read };
                work(at, shown, unfolded, open, fold, acts).into_element()
            }
        }
    };
    view()
        .gap_4()
        .on_layout(chip_layout)
        .child(when(
            move || hidden_count.get() > 0,
            move || {
                view().items_center().py_1().child(
                    button(Variant::Default, ButtonSize::Sm, move || {
                        let hidden = hidden_count.get();
                        let chunk = hidden.min(120);
                        if hidden <= 120 {
                            SharedString::from(format!("Show {hidden} earlier items"))
                        } else {
                            SharedString::from(format!("Show {chunk} earlier items ({hidden} older)"))
                        }
                    })
                    .on_press(move || {
                        let next = target_limit.get_untracked().saturating_add(DEFAULT_WINDOW);
                        batch(|| {
                            target_limit.set(next);
                            rendered_limit.set(next);
                        });
                    })
                    .nav_focus_in_scope(10, 5, false, move || {
                        let next = target_limit.get_untracked().saturating_add(DEFAULT_WINDOW);
                        batch(|| {
                            target_limit.set(next);
                            rendered_limit.set(next);
                        });
                        true
                    }),
                )
            },
        ))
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
        said.files
            .iter()
            .enumerate()
            .map(|(idx, file)| sent_file(idx, file))
            .chain(said.mentions.iter().map(pointed_at))
            .collect::<Vec<_>>()
    };
    let about_keyed = move || about().into_iter().enumerate().collect::<Vec<_>>();
    let has_bubble = move || !words().trim().is_empty() || !about().is_empty();
    let bubble = when(has_bubble, move || {
        view()
            .max_w(relative(BUBBLE))
            .px_4()
            .py_3()
            .gap_2()
            .rounded(|| tokens::corner(Corner::Large))
            .bg(|| tokens::ink(Ink::Message))
            .child(each(
                about_keyed,
                |(idx, quote): &(usize, Quote)| (*idx, quote.words.clone()),
                move |item, _| sent_quote(item, on_look),
            ))
            .child(when(
                move || !words().trim().is_empty(),
                move || {
                    quotable(
                        numbered_code_blocks(words::reading(
                            text_view(),
                            words,
                            MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
                            Vec::new(),
                            Fill::Bubble,
                        ))
                        .gap_1p5()
                        .text_size(px(tokens::prose()))
                        .line_height(px(tokens::prose_line()))
                        .text_color(|| theme().foreground),
                        words,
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
            if motion::swipe_committed(event.cancelled, dx, event.velocity_x, 220.0, motion::SwipeRule::HORIZONTAL_ROW)
            {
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
fn sent_file(idx: usize, file: &SentFile) -> Along {
    match file {
        SentFile::Ready(file) => {
            let name = SharedString::from(file.name.clone());
            match file.place.as_str() {
                "" => {
                    let shown = if is_video(&name) { Shown::Video } else { Shown::File };
                    Along::file(format!("sent-file {idx} {}", file.name).into(), name, Some(file.bytes), shown)
                }
                _ => Along::folder(format!("sent-folder {idx} {}", file.name).into(), name),
            }
        }
        SentFile::Uploading { name, bytes, is_dir, uploading } => {
            let key: SharedString =
                if *is_dir { format!("sent-folder {idx} {name}") } else { format!("sent-file {idx} {name}") }.into();
            if *uploading {
                Along::uploading(key, name.clone())
            } else if *is_dir {
                Along::folder(key, name.clone())
            } else {
                let shown = if is_video(name) { Shown::Video } else { Shown::File };
                Along::file(key, name.clone(), *bytes, shown)
            }
        }
        SentFile::Pending { name } => {
            let key: SharedString = match name {
                Some(name) => format!("sent-file {idx} {name}").into(),
                None => format!("sent-pending {idx}").into(),
            };
            Along::pending(key, name.clone())
        }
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
/// A quote sent with a message, and what the person said about it under it. A picture quoted
/// shows small, opened by `on_look` when pressed.
fn sent_quote(
    quote: ReadSignal<(usize, Quote)>,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> View {
    let words = move || SharedString::from(quote.with(|(_, quote)| quote.words.clone()));
    let reply = move || SharedString::from(quote.with(|(_, quote)| quote.reply.clone()));
    // A quote is known by its words, so what it quotes stays what it was.
    let picture = quote.with_untracked(|(_, quote)| {
        quote
            .quoted_picture()
            .map(|(name, at)| (SharedString::from(name.to_owned()), SharedString::from(at.to_owned())))
    });
    let role = quote.with_untracked(|(_, quote)| {
        quote
            .quoted_sidecar()
            .map(|(handle, body)| (SharedString::from(format!("@{handle}")), SharedString::from(body.to_owned())))
    });
    let shown = match (picture, role) {
        (Some((name, address)), _) => quoted_picture(name, address, on_look),
        (None, Some((handle, body))) => view()
            .border_l(px(3.0))
            .border_color(|| theme().border)
            .pl_2p5()
            .gap_0p5()
            .child(label(handle, Type::Micro).font_weight(STRONG).text_color(|| theme().foreground))
            .child(label(body, Type::Step).number_of_lines(2_u32).text_color(|| theme().muted_foreground)),
        (None, None) => quoted(words),
    };
    view().gap_1p5().child(shown).child(when(
        move || quote.with(|(_, quote)| !quote.reply.is_empty()),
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
    let look = Rc::new({
        let (name, address) = (name.clone(), address.clone());
        move || on_look(vec![(name.clone(), address.clone())], 0)
    });
    let look_nav = Rc::clone(&look);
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
        .on_press(move || look())
        .nav_focus_in_scope(10, 35, false, move || {
            look_nav();
            true
        })
        .child(image(ImageSrc::from(address)).size_full().object_fit(ResizeMode::Cover).fade_duration(180.0));
    view().border_l(px(3.0)).border_color(|| theme().border).pl_2p5().items_start().child(shot)
}

fn sent_picture_label(name: &str, load: &PictureLoad) -> SharedString {
    match load {
        PictureLoad::Uploading { uploading: true, .. } => {
            if name.is_empty() {
                "Uploading picture".into()
            } else {
                format!("Uploading {name}").into()
            }
        }
        PictureLoad::Uploading { uploading: false, .. } | PictureLoad::Pending => {
            if name.is_empty() {
                "Loading picture".into()
            } else {
                format!("Loading {name}").into()
            }
        }
        PictureLoad::Ready(_) => {
            if name.is_empty() {
                "Look at picture".into()
            } else {
                format!("Look at {name}").into()
            }
        }
    }
}

fn sent_picture_placeholder(failed: bool) -> View {
    let glyph = view()
        .size_full()
        .items_center()
        .justify_center()
        .text_color(|| theme().muted_foreground)
        .style_when(move || failed, |s| s.opacity(0.55))
        .child(icon(Icon::Photo, 20.0));
    if failed || reduce_motion() {
        glyph
    } else {
        let pulse = motion();
        let _ = pulse.play(motion::glows());
        glyph.bind_motion(&pulse)
    }
}

fn sent_pictures(
    all: impl Fn() -> Vec<SentPicture> + Copy + 'static,
    on_look: impl Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
) -> impl IntoElement {
    let keyed = move || all().into_iter().enumerate().collect::<Vec<_>>();
    let one = move |picture: ReadSignal<(usize, SentPicture)>, _| {
        let at = picture.with_untracked(|(at, _)| *at);
        let initial_local = picture.with_untracked(|(_, picture)| match &picture.load {
            PictureLoad::Uploading { local, .. } => Some(local.clone()),
            PictureLoad::Pending | PictureLoad::Ready(_) => None,
        });
        let last_local = stored(initial_local);
        let ready_loaded = signal(false);
        let ready_failed = signal(false);
        let local_failed = signal(false);
        let ready_url = computed(move || {
            picture.with(|(_, picture)| match &picture.load {
                PictureLoad::Ready(address) => Some(address.clone()),
                PictureLoad::Uploading { local, .. } => {
                    last_local.replace(Some(local.clone()));
                    None
                }
                PictureLoad::Pending => None,
            })
        });
        let is_uploading =
            move || picture.with(|(_, picture)| matches!(picture.load, PictureLoad::Uploading { uploading: true, .. }));
        let is_ready = move || ready_url.with(Option::is_some) && !ready_failed.get();
        let spoken = move || picture.with(|(_, picture)| sent_picture_label(&picture.name, &picture.load));
        let look = move || {
            let current = all();
            let Some(target) = current.get(at).and_then(SentPicture::ready_address).cloned() else {
                return;
            };
            let pairs: Vec<(SharedString, SharedString)> = current
                .into_iter()
                .filter_map(|picture| Some((picture.name.clone(), picture.ready_address()?.clone())))
                .collect();
            if let Some(pos) = pairs.iter().position(|(_, address)| *address == target) {
                on_look(pairs, pos);
            }
        };
        let local_src = computed(move || {
            let failed = ready_failed.get();
            if ready_loaded.get() && !failed {
                return None;
            }
            if failed || local_failed.get() {
                return None;
            }
            picture
                .with(|(_, picture)| match &picture.load {
                    PictureLoad::Uploading { local, .. } => {
                        last_local.replace(Some(local.clone()));
                        Some(local.clone())
                    }
                    PictureLoad::Pending | PictureLoad::Ready(_) => None,
                })
                .or_else(|| last_local.get())
        });
        let show_under = computed(move || ready_failed.get() || !ready_loaded.get());
        let under = dynamic(move || {
            if !show_under.get() {
                return view().into_element();
            }
            let failed = ready_failed.get();
            match local_src.get() {
                Some(src) => untracked(|| {
                    view()
                        .absolute()
                        .inset_0()
                        .child(
                            image(ImageSrc::from(src))
                                .size_full()
                                .object_fit(ResizeMode::Cover)
                                .fade_duration(0.0)
                                .on_error(move |_: &str| local_failed.set(true)),
                        )
                        .into_element()
                }),
                None => {
                    untracked(|| view().absolute().inset_0().child(sent_picture_placeholder(failed)).into_element())
                }
            }
        });
        let remote = dynamic(move || {
            let Some(url) = ready_url.get() else {
                return view().into_element();
            };
            untracked(|| {
                ready_loaded.set(false);
                ready_failed.set(false);
                view()
                    .absolute()
                    .inset_0()
                    .child(
                        image(ImageSrc::from(url))
                            .size_full()
                            .object_fit(ResizeMode::Cover)
                            .fade_duration(if reduce_motion() { 0.0 } else { 180.0 })
                            .on_load(move |_: &Size<DevicePixels>| ready_loaded.set(true))
                            .on_error(move |_: &str| ready_failed.set(true)),
                    )
                    .into_element()
            })
        });
        let upload_overlay = view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bg(|| theme().background.opacity(0.52))
            .pointer_events(PointerEvents::None)
            .transition_opacity()
            .duration(if reduce_motion() { 0.0 } else { motion::INSTANT })
            .ease_out()
            .style_when(move || !is_uploading(), |s| s.opacity(0.0))
            .child(when(is_uploading, || muted_ring(18.0)));
        let look = Rc::new(look);
        let look_nav = Rc::clone(&look);
        nsh_base::button()
            .relative()
            .size(px(THUMBNAIL))
            .rounded(|| tokens::corner(Corner::Medium))
            .overflow_hidden()
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().muted)
            .focus_visible(focus_ring)
            .disabled(move || !is_ready())
            .accessibility_label(move || Some(spoken()))
            .on_press(move || look())
            .nav_focus_in_scope_when(10, 35, false, is_ready, move || {
                look_nav();
                true
            })
            .child(under)
            .child(remote)
            .child(upload_overlay)
    };
    when(
        move || !all().is_empty(),
        move || {
            view().flex_row().flex_wrap().justify_end().gap_1p5().max_w(relative(BUBBLE)).child(each(
                keyed,
                |(at, picture): &(usize, SentPicture)| (*at, picture.name.clone()),
                one,
            ))
        },
    )
}

fn answer(
    words: impl Fn() -> SharedString + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    on_run: impl Fn(SharedString) + Copy + 'static,
) -> View {
    let words = Rc::new(words);
    let shown = told(
        {
            let words = words.clone();
            move || words()
        },
        on_run,
    )
    .gap_2p5();
    quotable(shown, move || words(), on_ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(stands: Stands, from_ms: u64, to_ms: u64, steps: u32) -> Work {
        let entries =
            (0..steps).map(|at| Entry::Step { text: format!("Step {at}").into(), times: 1, detail: None }).collect();
        Work {
            entries,
            from_ms,
            to_ms,
            stands,
            busy: None,
            keep_open: stands == Stands::Live,
            subagents_live: stands == Stands::Live,
        }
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
    fn work_says_how_long_it_took_and_how_many_steps() {
        assert_eq!(summed(&work(Stands::Done, 1_000, 193_000, 24)), "Worked for 3m 12s \u{00b7} 24 steps");
        assert_eq!(summed(&work(Stands::Stopped, 1_000, 13_000, 1)), "Stopped after 12s \u{00b7} 1 step");
        assert_eq!(summed(&work(Stands::Done, 0, 13_000, 0)), "Worked");
        assert_eq!(summed(&work(Stands::Live, 1_000, 0, 2)), "Working \u{00b7} 2 steps");
    }

    #[test]
    fn pictures_one_after_another_go_on_one_line_where_the_first_began() {
        let picture = |name: &str| Picture { name: name.to_owned().into(), address: format!("http://h/{name}").into() };
        let step = |text: &str| Entry::Step { text: text.to_owned().into(), times: 1, detail: None };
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
        let work = Work {
            entries,
            from_ms: 0,
            to_ms: 0,
            stands: Stands::Done,
            busy: None,
            keep_open: false,
            subagents_live: false,
        };
        let folded = gathered(0, work.shown(false), false);
        assert_eq!(
            folded,
            [
                (0, Line::Entry(note.clone())),
                (2, Line::Pictures(vec![picture("phone.png"), picture("tablet.png")])),
                (5, Line::Entry(Entry::Note("And the Mac.".into()))),
                (6, Line::Pictures(vec![picture("mac.png")])),
            ]
        );
        let open = gathered(0, work.shown(true), false);
        assert_eq!(open[2], (2, Line::Pictures(vec![picture("phone.png")])), "a step shown between parts them");
        assert_eq!(open[4], (4, Line::Pictures(vec![picture("tablet.png")])));
    }

    #[test]
    fn executor_error_answers_and_notes_route_to_error_shape_and_look() {
        let raw = "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable";
        assert_eq!(shape(&Block::Answer(Answer { text: raw.into(), reply: None })), Shape::Error);
        assert_eq!(shape(&Block::Answer(Answer { text: "All tests passed.".into(), reply: None })), Shape::Answer);
        assert_eq!(Line::Entry(Entry::Note(raw.into())).look(), Look::Error);
        assert_eq!(Line::Entry(Entry::Note("Compiling now.".into())).look(), Look::Words);
    }

    #[test]
    fn sent_file_keys_stay_stable_across_uploading_and_ready_states() {
        let uploading =
            SentFile::Uploading { name: "spec.pdf".into(), bytes: Some(2_400), is_dir: false, uploading: true };
        let ready = SentFile::Ready(icebow_proto::HandedFile {
            name: "spec.pdf".into(),
            bytes: 2_400,
            at: "a1".into(),
            place: String::new(),
        });
        assert_eq!(sent_file(0, &uploading).key, sent_file(0, &ready).key);
        assert_eq!(sent_file(0, &uploading).shown, Shown::Uploading);
        assert_eq!(sent_file(0, &ready).shown, Shown::File);

        assert_eq!(
            sent_picture_label(
                "Pasted image.png",
                &PictureLoad::Uploading { local: "/tmp/a.png".into(), uploading: true }
            ),
            "Uploading Pasted image.png"
        );
        assert_eq!(sent_picture_label("", &PictureLoad::Pending), "Loading picture");
        assert_eq!(
            sent_picture_label("Pasted image.png", &PictureLoad::Ready("http://h/a.png".into())),
            "Look at Pasted image.png"
        );
    }

    #[test]
    fn steps_rail_runs_unbroken_and_stops_level_with_the_last_row() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        #[component]
        fn RailBench() -> impl IntoElement {
            let blocks = signal(Rc::new(vec![Block::Work(work(Stands::Done, 1000, 72000, 3))]));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(360.0)).child(history(
                    move || blocks.get(),
                    None,
                    |_| {},
                    |_, _| {},
                    |_| {},
                    |_| {},
                    |_| {},
                ))
            })
        }
        let mut app = Headless::start(EngineConfig::new(Root::of::<RailBench>())).map_err(|e| e.to_string())?;
        app.wait_for("label:/Show the steps/")?;
        app.press("label:/Show the steps/")?;
        app.wait_for("text:Step 2")?;
        let mut rails: Vec<_> = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|node| node.test_id.as_deref() == Some("step-rail"))
            .map(|node| node.bounds)
            .collect();
        rails.sort_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0));
        assert_eq!(rails.len(), 3);
        for pair in rails.windows(2) {
            let bottom = pair[0].origin.y.0 + pair[0].size.height.0;
            assert!(
                (bottom - pair[1].origin.y.0).abs() < 0.5,
                "rail breaks between rows: {bottom} vs {}",
                pair[1].origin.y.0
            );
        }
        let last = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|node| node.test_id.as_deref() == Some("step-status-dot"))
            .map(|node| node.bounds)
            .max_by(|a, b| a.origin.y.0.total_cmp(&b.origin.y.0))
            .ok_or("no last glyph")?;
        let middle = last.origin.y.0 + last.size.height.0 / 2.0;
        let end = rails[2].origin.y.0 + rails[2].size.height.0;
        assert!((end - middle).abs() < 0.5, "rail ends at {end}, last glyph's middle is {middle}");
        Ok(())
    }

    #[test]
    fn collapsed_work_reports_failures_and_expands_to_command_details() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        #[component]
        fn FailedWorkBench() -> impl IntoElement {
            let mut group = work(Stands::Done, 1000, 72000, 0);
            group.entries.push(Entry::Step {
                text: "Run sed -n '12,30p' src/settings.rs".into(),
                times: 1,
                detail: Some(icebow_proto::StepDetail {
                    command: Some("sed -n '12,30p' src/settings.rs".into()),
                    output: Some("missing file".into()),
                    status: StepStatus::Failed,
                    exit_code: Some(2),
                    ..Default::default()
                }),
            });
            group.entries.push(Entry::Note("Checking the settings path.".into()));
            let blocks = signal(Rc::new(vec![Block::Work(group)]));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(360.0)).child(history(
                    move || blocks.get(),
                    None,
                    |_| {},
                    |_, _| {},
                    |_| {},
                    |_| {},
                    |_| {},
                ))
            })
        }
        let mut app = Headless::start(EngineConfig::new(Root::of::<FailedWorkBench>())).map_err(|e| e.to_string())?;
        app.wait_for("text:1 failed")?;
        app.wait_for("text:/Checking the settings path/")?;
        assert_eq!(app.screen().count("text:/Read settings/")?, 0);
        app.press("label:/1 failed.*Show the steps/")?;
        app.wait_for("text:Read settings.rs · lines 12–30")?;
        app.press("label:/Read settings.*Show details/")?;
        app.wait_for("text:/sed -n/")?;
        app.wait_for("text:/missing file/")?;
        app.press("label:/1 failed.*Hide the steps/")?;
        app.wait_for("label:/1 failed.*Show the steps/")?;
        assert_eq!(app.screen().count("text:/missing file/")?, 0);
        Ok(())
    }

    #[test]
    fn mid_turn_message_keeps_previous_steps_expanded_and_subagents_running_in_ui() -> Result<(), String> {
        use icebow_proto::StepDetail;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn make_blocks(status: StepStatus, subagents_live: bool, keep_open: bool) -> Rc<Vec<Block>> {
            let sub_entry = |id: &str, role: &str| Entry::Step {
                text: SharedString::from(format!("Subagent \u{00b7} {role}")),
                times: 1,
                detail: Some(StepDetail {
                    id: id.into(),
                    status,
                    subagent: Some(Box::new(icebow_proto::StepSubagent {
                        role: role.into(),
                        kind: Some("research".into()),
                        ..icebow_proto::StepSubagent::default()
                    })),
                    ..StepDetail::default()
                }),
            };
            Rc::new(vec![
                Block::Said(Said { text: "Fix icebowd crash".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![
                        sub_entry("sub_1", "Icebowd Deadlock Auditor"),
                        sub_entry("sub_2", "Startup Recovery Auditor"),
                        Entry::Step { text: "Read store/mod.rs".into(), times: 1, detail: None },
                        Entry::Note("I'll report the root cause once the audit completes.".into()),
                    ],
                    from_ms: 1_000,
                    to_ms: 5_000,
                    stands: Stands::Done,
                    busy: None,
                    keep_open,
                    subagents_live,
                }),
                Block::Said(Said { text: "w1413 found a deadlock".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: Vec::new(),
                    from_ms: 5_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: Some("Working\u{2026}".into()),
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        #[component]
        fn SteeredTurnBench() -> impl IntoElement {
            let blocks = signal(make_blocks(StepStatus::Running, true, true));
            let finish = move || blocks.set(make_blocks(StepStatus::Done, true, true));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(720.0))
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("finish-subagents")
                            .on_press(finish)
                            .child(label(|| SharedString::from("Finish"), Type::Meta)),
                    )
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SteeredTurnBench>());
        config.viewport = nsh_core::Size::new(Points(900.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Previous steps stay visible (not collapsed) and both subagents remain Running.
        app.wait_for("text:store/mod.rs")?;
        app.wait_for("text:2 running")?;
        app.wait_for("text:Icebowd Deadlock Auditor")?;
        app.wait_for("text:Startup Recovery Auditor")?;
        assert_eq!(app.screen().count("text:Running")?, 2);

        // Once the subagents finish, the cluster flips cleanly to 2 done.
        app.press("id:finish-subagents")?;
        app.wait_for("text:2 done")?;
        assert_eq!(app.screen().count("text:Running")?, 0);
        Ok(())
    }

    #[test]
    fn waiting_busy_row_says_waiting_on_and_expands_independently_of_shown_step() -> Result<(), String> {
        use icebow_proto::{StepDetail, StepKind};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn running_step() -> Entry {
            Entry::Step {
                text: "Run settings UI headless tests".into(),
                times: 1,
                detail: Some(StepDetail {
                    id: "call_339".into(),
                    kind: Some(StepKind::Command),
                    status: StepStatus::Running,
                    command: Some("cargo test --lib ui::settings::tests".into()),
                    ..StepDetail::default()
                }),
            }
        }

        fn blocks_before_note() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Run the settings tests".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![
                        Entry::Step { text: "Check iOS library build".into(), times: 1, detail: None },
                        running_step(),
                    ],
                    from_ms: 1_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: None,
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        fn blocks_with_note() -> Rc<Vec<Block>> {
            Rc::new(vec![
                Block::Said(Said { text: "Run the settings tests".into(), ..Said::default() }),
                Block::Work(Work {
                    entries: vec![
                        Entry::Step { text: "Check iOS library build".into(), times: 1, detail: None },
                        running_step(),
                        Entry::Note("Waiting for the targeted ui::settings::tests headless run to finish now.".into()),
                    ],
                    from_ms: 1_000,
                    to_ms: 0,
                    stands: Stands::Live,
                    busy: Some("Run settings UI headless tests".into()),
                    keep_open: true,
                    subagents_live: true,
                }),
            ])
        }

        #[component]
        fn WaitingRowBench() -> impl IntoElement {
            let blocks = signal(blocks_before_note());
            let add_note = move || blocks.set(blocks_with_note());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(720.0))
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("emit-note")
                            .on_press(add_note)
                            .child(label(|| SharedString::from("Emit note"), Type::Meta)),
                    )
                    .child(history(move || blocks.get(), None, |_| {}, |_, _| {}, |_| {}, |_| {}, |_| {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<WaitingRowBench>());
        config.viewport = nsh_core::Size::new(Points(900.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Initially the running command is only in `going()`. Expand it there.
        app.wait_for("text:Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 0);
        app.press("text:Run settings UI headless tests")?;
        app.wait_for("text:$ cargo test --lib ui::settings::tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);

        // Mid-turn prose arrives and `busy` points back to the still-running step:
        // the step row above the prose stays expanded while the bottom "Waiting on …" row starts collapsed.
        app.press("id:emit-note")?;
        app.wait_for("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);

        // Expanding the bottom "Waiting on …" row opens its own drawer independently.
        app.press("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 2);

        // Pressing it again collapses only the bottom drawer, leaving the earlier step drawer open.
        app.press("text:Waiting on Run settings UI headless tests")?;
        assert_eq!(app.screen().count("text:$ cargo test --lib ui::settings::tests")?, 1);
        Ok(())
    }
}
