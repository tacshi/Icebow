use nsh_base::theme;
use nsh_core::prelude::*;
use tern_proto::SessionState;

use super::{
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Ink},
};

const GLYPH_SLOT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Live,
    Attention,
}

impl Tone {
    pub(super) fn ink(self) -> AdaptiveColor {
        match self {
            Tone::Neutral => theme().muted_foreground,
            Tone::Live => tokens::ink(Ink::Live),
            Tone::Attention => tokens::ink(Ink::AttentionText),
        }
    }

    fn wash(self) -> AdaptiveColor {
        match self {
            Tone::Neutral => theme().muted,
            Tone::Live => tokens::ink(Ink::LiveWash),
            Tone::Attention => tokens::ink(Ink::AttentionWash),
        }
    }
}

pub fn pill(content: impl IntoReactive<SharedString>, tone: Tone) -> View {
    view().px_2().py_0p5().self_start().rounded_full().bg(move || tone.wash()).child(
        label(content, Type::Micro).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).text_color(move || tone.ink()),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Here,
    Away,
}

pub fn host_mark(
    name: impl IntoReactive<SharedString>,
    reach: impl Fn() -> Reach + Copy + 'static,
    note: impl IntoReactive<SharedString>,
) -> View {
    let dot = view().size(px(7.0)).rounded_full().transition_all().duration(motion::BASE).style_with(move |s| {
        match reach() {
            Reach::Here => s.bg(|| tokens::ink(Ink::Live)),
            Reach::Away => s.bg(|| theme().muted_foreground.opacity(0.45)),
        }
    });
    view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .child(view().w(px(GLYPH_SLOT)).flex_shrink_0().items_center().child(dot))
        .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
        .child(label(note, Type::Step).number_of_lines(1).text_color(|| theme().muted_foreground))
}

fn spoken(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "Running",
        SessionState::Waiting => "Waiting for you",
        SessionState::Done => "Done",
        SessionState::Stopped => "Stopped",
    }
}

fn shape(state: SessionState) -> AnyElement {
    match state {
        SessionState::Running => {
            let turn = motion();
            let _ = turn.play(MotionPreset::Spin);
            view()
                .bind_motion(&turn)
                .size(px(16.0))
                .text_color(|| tokens::ink(Ink::Live))
                .child(icon(Icon::Arc, 16.0))
                .into_element()
        }
        SessionState::Waiting => view()
            .size(px(20.0))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(|| tokens::ink(Ink::AttentionWash))
            .child(view().size(px(14.0)).rounded_full().bg(|| tokens::ink(Ink::Attention)))
            .into_element(),
        SessionState::Done => {
            view().text_color(|| tokens::ink(Ink::Success)).child(icon(Icon::Check, 16.0)).into_element()
        }
        SessionState::Stopped => view().size(px(10.0)).rounded(px(2.0)).bg(|| theme().muted_foreground).into_element(),
    }
}

pub fn status_glyph(state: impl Fn() -> SessionState + Copy + 'static) -> View {
    view()
        .w(px(GLYPH_SLOT))
        .h(px(24.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .label(move || spoken(state()))
        .child(dynamic(move || {
            let now = state();
            untracked(|| {
                let swap = motion().entering(motion::glyph_swaps());
                view().bind_motion(&swap).items_center().justify_center().child(shape(now))
            })
        }))
}
