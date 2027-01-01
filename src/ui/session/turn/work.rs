use crate::ui::room;
use std::{rc::Rc, sync::Arc};

use icebow_proto::{StepStatus, session_error::parse_executor_error};
use nsh_base::{ButtonElement, theme};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use super::super::{error_card::executor_error_card, plan::plan_tile};
use super::{
    TurnActions, clock,
    drawing::WIDE,
    fallback_agent_error, note,
    prose::Raised,
    step::{
        DOT_SLOT, StepGlyphKind, classify_step, command_summary, computer_chip, diff_badges, seen_step_row,
        split_step_changes, step_drawer, step_glyph, step_key, step_status,
    },
    subagents::{SubagentRun, extract_subagent_run, subagents_card},
    todos,
};
use crate::{
    i18n::{tr, tr_args, tr_args_string, tr_string},
    timeline::{Entry, Folds, Going, Picture, Stands, StepKey, Viewed, Work, lasted, step_lasted},
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon_of},
        motion,
        text::{Type, label},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Look {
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
pub(super) enum Line {
    Entry(Box<Entry>),
    Pictures(Vec<Picture>),
    Subagents(Vec<SubagentRun>),
}

impl Line {
    pub(super) fn look(&self) -> Look {
        match self {
            Line::Entry(entry) => match entry.as_ref() {
                Entry::Note(words) if parse_executor_error(words).is_some() => Look::Error,
                Entry::Note(_) => Look::Words,
                Entry::Step { .. } | Entry::Moment { .. } => Look::Step,
                Entry::Todos(_) => Look::Todos,
                Entry::Proposal(_) => Look::Proposal,
                Entry::Picture(_) => Look::Pictures,
            },
            Line::Pictures(_) => Look::Pictures,
            Line::Subagents(_) => Look::Subagents,
        }
    }

    fn words(&self) -> SharedString {
        match self {
            Line::Entry(entry) => match entry.as_ref() {
                Entry::Note(words)
                | Entry::Moment { text: words, .. }
                | Entry::Step { text: words, .. }
                | Entry::Proposal(words) => words.clone(),
                Entry::Picture(_) | Entry::Todos(_) => SharedString::default(),
            },
            Line::Pictures(_) | Line::Subagents(_) => SharedString::default(),
        }
    }
}

/// The pictures among `shown`, each paired with the step that looked at it.
fn viewed(shown: &[(usize, Entry)]) -> Vec<(Option<SharedString>, Viewed)> {
    shown
        .iter()
        .filter_map(|(_, entry)| match entry {
            Entry::Picture(Picture { name, address, of, .. }) => {
                Some((of.clone(), Viewed { name: name.clone(), address: address.clone() }))
            }
            _ => None,
        })
        .collect()
}

/// `shown` in lines, grouping consecutive pictures or consecutive subagent launches together,
/// keyed by where each run starts. A picture whose step has a row shows on that row instead.
fn gathered(work_at: usize, shown: Vec<(usize, Entry)>, live: bool) -> Vec<(usize, Line)> {
    let rows: Vec<String> = shown
        .iter()
        .filter_map(|(at, entry)| match entry {
            Entry::Step { text, detail: Some(detail), .. }
                if !detail.id.is_empty() && extract_subagent_run(work_at, *at, text, Some(detail), live).is_none() =>
            {
                Some(detail.id.clone())
            }
            _ => None,
        })
        .collect();
    let on_a_row = |picture: &Picture| picture.of.as_deref().is_some_and(|of| rows.iter().any(|id| id == of));
    let mut lines: Vec<(usize, Line)> = Vec::with_capacity(shown.len());
    for (at, entry) in shown {
        if let Entry::Step { ref text, ref detail, .. } = entry
            && let Some(run) = extract_subagent_run(work_at, at, text, detail.as_deref(), live)
        {
            match lines.last_mut() {
                Some((_, Line::Subagents(cluster))) => cluster.push(run),
                _ => lines.push((at, Line::Subagents(vec![run]))),
            }
            continue;
        }
        if let Entry::Picture(picture) = &entry
            && (picture.own || on_a_row(picture))
        {
            continue;
        }
        match (entry, lines.last_mut()) {
            (Entry::Picture(picture), Some((_, Line::Pictures(run)))) => run.push(picture),
            (Entry::Picture(picture), _) => lines.push((at, Line::Pictures(vec![picture]))),
            (entry, _) => lines.push((at, Line::Entry(Box::new(entry)))),
        }
    }
    lines
}
fn lines(
    work_at: usize,
    all: Memo<Vec<(usize, Entry)>>,
    live: Memo<bool>,
    subagents_live: Memo<bool>,
    unfolded: Unfolded,
    acts: TurnActions,
) -> View {
    let raised = Raised::provide();
    let keyed = computed(move || {
        gathered(work_at, all.get(), subagents_live.get())
            .into_iter()
            .map(|(at, line)| ((at, line.look()), line))
            .collect::<Vec<_>>()
    });
    let seen = computed(move || all.with(|all| viewed(all)));
    let warm = signal(0_u32);
    let on_look = move |address: SharedString| {
        let pictures: Vec<Viewed> = seen.get_untracked().into_iter().map(|(_, picture)| picture).collect();
        if let Some(at) = pictures.iter().position(|picture| picture.address == address) {
            acts.go(Going::Picture { all: pictures, at });
        }
    };
    let line = move |line: ReadSignal<((usize, Look), Line)>, _| {
        let arrives = motion().entering(motion::line_arrives());
        let words = move || line.with(|(_, line)| line.words());
        let entry_at = line.with_untracked(|((at, _), _)| *at);
        match line.with_untracked(|((_, look), _)| *look) {
            Look::Words => {
                let raised = Raised::provide();
                return view()
                    .z_index(move || raised.z_index())
                    .bind_motion(&arrives)
                    .py_1p5()
                    .child(note(words, live, move |q| acts.ask(q), move |c| acts.run(c)))
                    .into_element();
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
                return view()
                    .bind_motion(&arrives)
                    .py_1p5()
                    .child(shots(run, move |shown, at| acts.look(shown, at)))
                    .into_element();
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
                        move || subagents_live.get(),
                        move |k| unfolded.step_open(k),
                        move |k| unfolded.fold_step(k),
                    ))
                    .into_element();
            }
            Look::Todos => {
                let items = move || {
                    line.with(|(_, line)| match line {
                        Line::Entry(entry) => match entry.as_ref() {
                            Entry::Todos(items) => items.clone(),
                            _ => Vec::new(),
                        },
                        Line::Pictures(_) | Line::Subagents(_) => Vec::new(),
                    })
                };
                return view().bind_motion(&arrives).py_1p5().child(todos::todos_card(items)).into_element();
            }
            Look::Proposal => {
                let read = move || acts.read(words());
                return view().bind_motion(&arrives).py_1p5().child(plan_tile(words, read)).into_element();
            }
            Look::Step => {}
        }
        let times = move || {
            line.with(|(_, line)| match line {
                Line::Entry(entry) => match entry.as_ref() {
                    Entry::Step { times, .. } if *times > 1 => SharedString::from(format!("\u{00d7}{times}")),
                    _ => SharedString::default(),
                },
                _ => SharedString::default(),
            })
        };
        let detail = move || {
            line.with(|(_, line)| match line {
                Line::Entry(entry) => match entry.as_ref() {
                    Entry::Step { detail, .. } => detail.as_ref().map(|d| {
                        if !live.get() && d.status == StepStatus::Running {
                            let mut settled = (**d).clone();
                            settled.status = StepStatus::Done;
                            Arc::new(settled)
                        } else {
                            Arc::clone(d)
                        }
                    }),
                    Entry::Moment { detail, .. } => detail.clone(),
                    _ => None,
                },
                _ => None,
            })
        };
        let is_moment = line.with_untracked(
            |(_, line)| matches!(line, Line::Entry(entry) if matches!(entry.as_ref(), Entry::Moment { .. })),
        );
        let key = move || step_key(work_at, entry_at, detail().as_deref());
        let expanded = move || unfolded.step_open(&key());
        let on_toggle = move || unfolded.fold_step(untracked(key));
        let pictures = move || {
            let Some(det) = detail() else { return Vec::new() };
            if det.id.is_empty() {
                return Vec::new();
            }
            seen.with(|all| {
                all.iter().filter(|(of, _)| of.as_deref() == Some(det.id.as_str())).map(|(_, p)| p.clone()).collect()
            })
        };
        on_rail(seen_step_row(
            words,
            detail,
            times,
            is_moment,
            expanded,
            on_toggle,
            move |g| acts.go(g),
            pictures,
            on_look,
            warm,
        ))
        .into_element()
    };
    view().z_index(move || raised.z_index()).child(each(
        move || keyed.get(),
        |keyed: &((usize, Look), Line)| keyed.0,
        line,
    ))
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
    scroll().horizontal().label(crate::i18n::Tr("sessions.turn.pictures")).child(row)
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
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("sessions.turn.look_at", &[("name", &name())])))
        .on_press(move || look())
        .nav_focus_in_scope(10, 35, false, move || {
            look_nav();
            true
        })
        .child(seen)
}

/// What came of a stretch of work, in a line: how long it took and its steps.
fn summed(stretch: &Work) -> SharedString {
    summed_up(&[stretch]).unwrap_or_default()
}

/// What came of all of `stretches`, one after the other, in a line. `None` when there are none.
pub(super) fn summed_up(stretches: &[&Work]) -> Option<SharedString> {
    summed_by(stretches, None)
}

/// As [`summed_up`], and by `now_ms` how long the last of them has gone on, if it still does.
fn summed_by(stretches: &[&Work], now_ms: Option<u64>) -> Option<SharedString> {
    let last = stretches.last()?;
    let timed = |work: &&Work| (work.from_ms > 0 && work.to_ms >= work.from_ms).then(|| work.to_ms - work.from_ms);
    let took = stretches.iter().filter_map(timed).reduce(|all, one| all + one).map(lasted);
    let so_far = now_ms
        .and_then(|now| {
            let work_ms = (last.from_ms > 0).then(|| now.saturating_sub(last.from_ms));
            let step_ms = last.doing_took_ms(now);
            match (work_ms, step_ms) {
                (Some(w), Some(s)) => Some(w.max(s)),
                (Some(w), None) => Some(w),
                (None, Some(s)) => Some(s),
                (None, None) => None,
            }
        })
        .map(lasted);
    let head = match (last.stands, took) {
        (Stands::Live, _) => match so_far {
            Some(took) => tr_args_string("sessions.turn.work.working_for", &[("took", &took)]),
            None => tr_string("sessions.turn.work.working"),
        },
        (Stands::Stopped, Some(took)) => tr_args_string("sessions.turn.work.stopped_after", &[("took", &took)]),
        (Stands::Stopped, None) => tr_string("tray.status.stopped"),
        (Stands::Done, Some(took)) => tr_args_string("sessions.turn.work.worked_for", &[("took", &took)]),
        (Stands::Done, None) => tr_string("sessions.turn.work.worked"),
    };
    Some(match stretches.iter().map(|work| work.steps()).sum::<u32>() {
        0 => head.into(),
        1 => tr_args("sessions.turn.work.steps_one", &[("head", &head)]),
        steps => tr_args("sessions.turn.work.steps_many", &[("head", &head), ("steps", &steps)]),
    })
}

/// Space above and below each row on the steps' rail; between two rows it adds up to the gap the
/// rail bridges.
const RAIL_PAD: f32 = 2.0;

/// A row on the rail that strings a stretch's steps together: a hairline the row's full height,
/// meeting the next row's so the rail runs unbroken from the first step to the bottom of the last.
fn on_rail(row: View) -> View {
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
                .bg(crate::ui::paint::BORDER),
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
            if step_status(text, detail.as_deref()) == StepStatus::Failed { count } else { 0 }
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
    let failures = move || tr_args("sessions.turn.work.failed_count", &[("count", &failed.get())]);
    let folds = move || stretch().steps() > 0;
    let words = |says: Reactive<SharedString>| {
        label(says, Type::Step)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .number_of_lines(1)
            .tabular_nums()
            .text_color(crate::ui::paint::MUTED_FG)
    };
    let live = move || stretch().stands == Stands::Live;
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
        .min_h(px(if room::fingers() { room::small() } else { 0.0 }))
        .self_start()
        .max_w(relative(1.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_colors()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .disabled(move || !folds())
        .accessibility_label(move || {
            let says =
                if failed.get() > 0 { SharedString::from(format!("{}, {}", says(), failures())) } else { says() };
            Some(match (folds(), open()) {
                (false, _) => says,
                (true, true) => tr_args("sessions.turn.work.hide_steps_a11y", &[("summary", &says)]),
                (true, false) => tr_args("sessions.turn.work.show_steps_a11y", &[("summary", &says)]),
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
                .text_color(crate::ui::paint::MUTED_FG)
                .child(when(folds, move || {
                    icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0)
                })),
        )
        .child(
            when(live, move || {
                let now = clock();
                let so_far = move || summed_by(&[&stretch()], Some(now.get() as u64)).unwrap_or_default();
                words(so_far.into_reactive())
            })
            .otherwise(move || words(says.into_reactive())),
        )
        .child(when(
            move || failed.get() > 0,
            move || {
                label(failures, Type::Meta).flex_shrink_0().tabular_nums().text_color(crate::ui::paint::DESTRUCTIVE)
            },
        ))
}

fn live_line_height() -> f32 {
    if room::fingers() { 22.0 } else { 18.0 }
}

fn going(work_at: usize, stretch: impl Fn() -> Work + Copy + 'static, unfolded: Unfolded) -> View {
    let now = clock();
    let took = move || {
        let took = stretch().doing_took_ms(now.get() as u64);
        took.map(|ms| SharedString::from(step_lasted(ms))).unwrap_or_default()
    };
    let doing = move || stretch().doing().unwrap_or_else(|| tr("sessions.turn.work.working_ellipsis"));
    let detail = move || stretch().doing_detail().map(|(_, detail)| detail);
    let summary = computed(move || command_summary(&doing(), detail().as_deref()));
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
        let text = work.doing().unwrap_or_else(|| tr("sessions.turn.work.working_ellipsis"));
        let det = work.doing_detail().map(|(_, d)| d);
        let classified = classify_step(&text, det.as_deref(), false);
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
                .as_deref()
                .and_then(|d| d.computer.as_deref())
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(|c| format!(" on {c}"))
                .unwrap_or_default();
            let key = if expanded() {
                "sessions.turn.work.hide_details_a11y"
            } else {
                "sessions.turn.work.show_details_a11y"
            };
            let subject = format!("{text}{where_on}");
            Some(tr_args(key, &[("subject", &subject)]))
        };
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1p5()
            .py_1()
            .pr_1p5()
            .min_h(px(if room::fingers() { room::small() } else { 0.0 }))
            .w_full()
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .active(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(on_toggle)
            .nav_focus_in_scope(10, 20, false, move || {
                on_toggle();
                true
            })
            .child(step_glyph(live_kind, || StepStatus::Running, live_line_h))
            .child(computer_chip(detail))
            .child(
                label(base, Type::Step)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::FOREGROUND),
            )
            .child(diff_badges(doing))
            .child(when(
                move || !took().is_empty(),
                move || label(took, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
            ))
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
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
                    .text_color(crate::ui::paint::FOREGROUND),
            )
            .child(diff_badges(doing))
            .child(when(
                move || !took().is_empty(),
                move || label(took, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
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

    pub(super) fn local() -> Self {
        let folds = signal(Folds::default());
        Self(computed(move || folds))
    }

    pub(super) fn open(self, at: usize, live: bool) -> bool {
        self.0.get().with(|folds| folds.open(at, live))
    }

    pub(super) fn fold(self, at: usize, live: bool) {
        self.0.get_untracked().update(|folds| folds.turn(at, live));
    }

    fn step_open(self, key: &StepKey) -> bool {
        self.0.get().with(|folds| folds.step_open(key))
    }

    fn fold_step(self, key: StepKey) {
        self.0.get_untracked().update(|folds| folds.turn_step(key));
    }
}

pub(super) fn work(work_at: usize, stretch: Memo<Work>, unfolded: Unfolded, acts: TurnActions) -> impl IntoElement {
    let raised = Raised::provide();
    let default_open = move || stretch.with(Work::default_open);
    let open = move || unfolded.open(work_at, default_open());
    let on_fold = move || unfolded.fold(work_at, default_open());
    let live = computed(move || stretch.with(|work| work.stands == Stands::Live));
    let subagents_live = computed(move || stretch.with(|work| work.subagents_live));
    let shown = computed(move || stretch.with(|work| work.shown(open())));
    let any = computed(move || shown.with(|entries| !entries.is_empty()));
    view()
        .z_index(move || raised.z_index())
        .gap_1p5()
        .child(head(move || stretch.get(), open, on_fold))
        .child(when(
            move || any.get() || live.get(),
            move || {
                let raised = Raised::provide();
                view()
                    .z_index(move || raised.z_index())
                    .child(when(move || any.get(), move || lines(work_at, shown, live, subagents_live, unfolded, acts)))
                    .child(when(move || live.get(), move || on_rail(going(work_at, move || stretch.get(), unfolded))))
            },
        ))
        .child(when(move || !live.get(), || view().mt_1p5().h(px(1.0)).bg(crate::ui::paint::BORDER)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::ui::session::turn) fn work(stands: Stands, from_ms: u64, to_ms: u64, steps: u32) -> Work {
        let entries =
            (0..steps).map(|at| Entry::Step { text: format!("Step {at}").into(), times: 1, detail: None }).collect();
        Work {
            entries,
            from_ms,
            to_ms,
            stands,
            busy: None,
            busy_since_ms: None,
            keep_open: stands == Stands::Live,
            subagents_live: stands == Stands::Live,
        }
    }

    #[test]
    fn work_says_how_long_it_took_and_how_many_steps() {
        assert_eq!(summed(&work(Stands::Done, 1_000, 193_000, 24)), "Worked for 3m 12s \u{00b7} 24 steps");
        assert_eq!(summed(&work(Stands::Stopped, 1_000, 13_000, 1)), "Stopped after 12s \u{00b7} 1 step");
        assert_eq!(summed(&work(Stands::Done, 0, 13_000, 0)), "Worked");
        let live = work(Stands::Live, 1_000, 0, 2);
        assert_eq!(summed(&live), "Working \u{00b7} 2 steps");
        assert_eq!(summed_by(&[&live], Some(1_196_000)).unwrap(), "Working for 19m 55s \u{00b7} 2 steps");

        // Even if a live work's `from_ms` lags behind its active step's `started_ms`, the header
        // duration never reports shorter than `doing_took_ms`.
        let mut skew = work(Stands::Live, 361_000, 0, 0);
        skew.entries.push(Entry::Step {
            text: "Waiting".into(),
            times: 1,
            detail: Some(Arc::new(icebow_proto::StepDetail {
                status: StepStatus::Running,
                started_ms: Some(1_000),
                ..Default::default()
            })),
        });
        assert_eq!(summed_by(&[&skew], Some(545_000)).unwrap(), "Working for 9m 4s \u{00b7} 1 step");
    }

    #[test]
    fn a_picture_shows_on_its_steps_row_while_the_steps_are_shown() {
        let looked = |name: &str, of: &str, own: bool| Picture {
            name: name.to_owned().into(),
            address: format!("http://h/{name}").into(),
            of: Some(of.to_owned().into()),
            own,
        };
        let detail = Arc::new(icebow_proto::StepDetail { id: "a".into(), ..Default::default() });
        let step = Entry::Step { text: "View shot.png".into(), times: 1, detail: Some(detail) };
        let shot = looked("shot.png", "a", false);
        let entries = vec![step.clone(), Entry::Picture(shot.clone()), Entry::Picture(looked("own.png", "a", true))];
        let work = Work {
            entries,
            from_ms: 0,
            to_ms: 0,
            stands: Stands::Done,
            busy: None,
            busy_since_ms: None,
            keep_open: false,
            subagents_live: false,
        };
        assert_eq!(gathered(0, work.shown(true), false), [(0, Line::Entry(Box::new(step)))]);
        assert_eq!(gathered(0, work.shown(false), false), [(1, Line::Pictures(vec![shot]))], "not the person's own");
        assert_eq!(viewed(&work.shown(true)).len(), 2);
    }

    #[test]
    fn pictures_one_after_another_go_on_one_line_where_the_first_began() {
        let picture = |name: &str| Picture {
            name: name.to_owned().into(),
            address: format!("http://h/{name}").into(),
            of: None,
            own: false,
        };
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
            busy_since_ms: None,
            keep_open: false,
            subagents_live: false,
        };
        let folded = gathered(0, work.shown(false), false);
        assert_eq!(
            folded,
            [
                (0, Line::Entry(Box::new(note.clone()))),
                (2, Line::Pictures(vec![picture("phone.png"), picture("tablet.png")])),
                (5, Line::Entry(Box::new(Entry::Note("And the Mac.".into())))),
                (6, Line::Pictures(vec![picture("mac.png")])),
            ]
        );
        let open = gathered(0, work.shown(true), false);
        assert_eq!(open[2], (2, Line::Pictures(vec![picture("phone.png")])), "a step shown between parts them");
        assert_eq!(open[4], (4, Line::Pictures(vec![picture("tablet.png")])));
    }
}
