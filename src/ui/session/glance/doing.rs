//! What an agent says on a tile of Glance: the step it is on, the last thing it said, and how far
//! through its to-dos it is. A session's own agent and those beside it say it alike.

use icebow_proto::SessionState;
use nsh_core::prelude::*;

use crate::{
    i18n::{tr, tr_args},
    timeline::Glimpse,
    ui::{
        icons::{Icon, icon},
        motion,
        session::turn::step::{STEP_ICON_SLOT, StepGlyphKind, classify_doing, running_glyph},
        text::{STRONG, Type, label},
    },
};

/// How tall a line of what an agent does is, at the least.
pub(super) const DOING_LINE: f32 = 19.0;
const SAID_LINE: f32 = 18.0;
const SAID_COMPACT_LINE: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Running(StepGlyphKind),
    Waiting,
    Replied,
    Done,
    Stopped,
}

/// What an agent is doing: the step its turn is on, what it asks, or how it ended.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Doing {
    state: SessionState,
    mark: Mark,
    words: SharedString,
}

impl Doing {
    pub(super) fn of(state: SessionState, glimpse: &Glimpse, asks: Option<&SharedString>) -> Self {
        let doing = glimpse.doing.as_deref();
        let (mark, words) = match state {
            SessionState::Running => {
                let kind = classify_doing(doing.unwrap_or("Working\u{2026}"), glimpse.doing_kind);
                (Mark::Running(kind), doing.map_or_else(|| tr("host.working"), crate::i18n::said))
            }
            SessionState::Waiting => {
                (Mark::Waiting, asks.cloned().unwrap_or_else(|| tr("app.glance_tile.waiting_for_you")))
            }
            SessionState::Done => (Mark::Done, tr("common.done")),
            SessionState::Stopped => (Mark::Stopped, tr("common.stopped")),
        };
        Self { state, mark, words }
    }

    /// It finished, and the person has not read what it said.
    pub(super) fn replied() -> Self {
        Self { state: SessionState::Done, mark: Mark::Replied, words: tr("app.screens_tray.new_reply") }
    }

    pub(super) fn words(&self) -> &SharedString {
        &self.words
    }
}

/// The line of what an agent is doing: its mark, then its words, which take the room there is.
pub(super) fn now(doing: Memo<Doing>) -> View {
    let state = move || doing.with(|doing| doing.state);
    let drawn = |mark: Mark| {
        let dot = |color| view().size(px(7.0)).rounded_full().bg(color).into_element();
        match mark {
            Mark::Running(kind) => running_glyph(kind),
            Mark::Waiting => dot(crate::ui::paint::ATTENTION),
            Mark::Replied => dot(crate::ui::paint::LIVE),
            Mark::Done => view().text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 14.0)).into_element(),
            Mark::Stopped => view().size(px(7.0)).rounded(px(1.5)).bg(crate::ui::paint::MUTED_FG).into_element(),
        }
    };
    let mark = computed(move || doing.with(|doing| doing.mark));
    let mark = dynamic(move || {
        let mark = mark.get();
        untracked(|| drawn(mark))
    });
    let words = rising(computed(move || doing.with(|doing| doing.words.clone())), move |words| {
        label(words, Type::Step).font_weight(STRONG).number_of_lines(1_u32).style_with(move |s| match state() {
            SessionState::Waiting => s.text_color(crate::ui::paint::ATTENTION_TEXT),
            SessionState::Running => s.text_color(crate::ui::paint::FOREGROUND),
            SessionState::Done | SessionState::Stopped => s.text_color(crate::ui::paint::MUTED_FG),
        })
    });
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .child(view().w(px(STEP_ICON_SLOT)).items_center().justify_center().flex_shrink_0().child(mark))
        .child(view().flex_1().min_w(px(0.0)).child(words))
}

/// The last thing an agent said, its latest words up to so many `lines`; none hides them.
pub(super) fn said(
    words: impl Fn() -> SharedString + 'static,
    lines: impl Fn() -> u32 + Copy + 'static,
) -> impl IntoElement {
    said_with(words, lines, Type::Step, SAID_LINE)
}

/// Subordinate preview of what a Stage sidecar agent said last inside its inset box.
pub(super) fn said_compact(
    words: impl Fn() -> SharedString + 'static,
    lines: impl Fn() -> u32 + Copy + 'static,
) -> impl IntoElement {
    said_with(words, lines, Type::Meta, SAID_COMPACT_LINE)
}

fn said_with(
    words: impl Fn() -> SharedString + 'static,
    lines: impl Fn() -> u32 + Copy + 'static,
    step: Type,
    line_height: f32,
) -> impl IntoElement {
    let words = computed(words);
    when(
        move || lines() > 0 && !words.with(|words| words.is_empty()),
        move || {
            let shown = move |words: SharedString| {
                label(words, step)
                    .line_height(px(line_height))
                    .number_of_lines(lines)
                    .text_color(crate::ui::paint::MUTED_FG)
            };
            view()
                .flex_shrink_0()
                .border_l(px(2.0))
                .border_color(crate::ui::paint::BORDER)
                .pl_2()
                .child(rising(words, shown))
        },
    )
}

/// How many whole lines of what an agent said fit, a `gap` under what it is doing, in a room so
/// `tall`.
pub(super) fn lines_under_doing(tall: f32, gap: f32) -> u32 {
    let text = font_scale();
    ((tall - DOING_LINE * text.max(1.0) - gap) / (SAID_LINE * text)).max(0.0) as u32
}

/// `words` as they change, each new one fading in a few points below where it comes to rest.
fn rising(words: Memo<SharedString>, shown: impl Fn(SharedString) -> Text + Copy + 'static) -> impl IntoElement {
    dynamic(move || {
        let now = words.get();
        untracked(|| {
            let rises = motion().entering(motion::words_rise());
            view().bind_motion(&rises).child(shown(now))
        })
    })
}

/// The bar of the to-dos done of all.
pub(super) fn todo_bar(todos: impl Fn() -> Option<(usize, usize)> + Copy + 'static) -> View {
    let fraction = move || todos().map_or(0.0, |(done, all)| done as f32 / all.max(1) as f32);
    let filled = view()
        .h_full()
        .rounded_full()
        .bg(crate::ui::paint::LIVE)
        .transition_all()
        .duration(motion::BASE)
        .ease_out()
        .style_with(move |s| s.w(relative(fraction())));
    view().h(px(4.0)).flex_shrink_0().rounded_full().overflow_hidden().bg(crate::ui::paint::MUTED).child(filled)
}

/// The to-dos done of all, in words.
pub(super) fn todos_counted(todos: impl Fn() -> Option<(usize, usize)> + Copy + 'static) -> Text {
    let counted = move || {
        let (done, all) = todos().unwrap_or_default();
        tr_args("sessions.turn.todos.tally", &[("done", &done), ("all", &all)])
    };
    label(counted, Type::Micro)
        .flex_shrink_0()
        .number_of_lines(1_u32)
        .tabular_nums()
        .text_color(crate::ui::paint::MUTED_FG)
}
