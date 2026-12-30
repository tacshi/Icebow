//! The small labels beside or under a name that say what it is, adds or needs.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::{Icon, icon},
    text::{Type, label},
    tokens::{Ink, ink},
};

/// What a badge tells of, which gives it its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Live,
    Attention,
    Danger,
    /// What a plugin adds.
    Source,
    Command,
    Canvas,
    Tool,
    Skill,
}

impl BadgeTone {
    fn fg(self) -> AdaptiveColor {
        match self {
            Self::Live => ink(Ink::Live),
            Self::Attention => ink(Ink::AttentionText),
            Self::Danger => theme().destructive,
            Self::Source => ink(Ink::TagSource),
            Self::Command => ink(Ink::TagCommand),
            Self::Canvas => ink(Ink::TagCanvas),
            Self::Tool => ink(Ink::TagTool),
            Self::Skill => ink(Ink::TagSkill),
        }
    }

    fn bg(self) -> AdaptiveColor {
        match self {
            Self::Live => ink(Ink::LiveWash),
            Self::Attention => ink(Ink::AttentionWash),
            Self::Danger => ink(Ink::DangerWash),
            Self::Source | Self::Command | Self::Canvas | Self::Tool | Self::Skill => self.fg().opacity(0.14),
        }
    }
}

/// A small label in `tone`, or a quiet one without.
pub fn badge(says: impl IntoReactive<SharedString>, tone: Option<BadgeTone>) -> View {
    badge_inner(None, says.into_reactive(), tone)
}

/// A [`badge`] led by `glyph`.
pub fn glyph_badge(glyph: Icon, says: impl IntoReactive<SharedString>, tone: Option<BadgeTone>) -> View {
    badge_inner(Some(glyph), says.into_reactive(), tone)
}

fn badge_inner(glyph: Option<Icon>, says: Reactive<SharedString>, tone: Option<BadgeTone>) -> View {
    let words = move || tone.map_or_else(crate::ui::paint::MUTED_FG, BadgeTone::fg);
    let ground = move || tone.map_or_else(crate::ui::paint::MUTED, BadgeTone::bg);
    // Names of connectors and computers can be longer than a phone's row: the badge wraps within it.
    view()
        .max_w(relative(1.0))
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(ground)
        .text_color(words)
        .child(glyph.map(|glyph| view().flex_shrink_0().child(icon(glyph, 11.0))))
        .child(
            label(says, Type::Micro).flex_shrink(1.0).min_w(px(0.0)).font_weight(FontWeight::MEDIUM).text_color(words),
        )
}
