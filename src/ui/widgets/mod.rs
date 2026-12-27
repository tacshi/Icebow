use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::Icon,
    tokens::{self, Ink},
};

pub(in crate::ui) mod agents;
pub(crate) mod dictation;
pub(in crate::ui) mod effort;
pub(in crate::ui) mod github;
pub(in crate::ui) mod glow;
pub(in crate::ui) mod key_bar;
pub(in crate::ui) mod key_recorder;
pub(in crate::ui) mod open;
pub(crate) mod pane_stage;
pub(in crate::ui) mod plugins;
pub(in crate::ui) mod quota;
pub(in crate::ui) mod rex;
pub(in crate::ui) mod terminal;
pub(in crate::ui) mod tunnels;

/// Visual tone of a touch swipe action revealed behind a list row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeTone {
    Neutral,
    Success,
    Attention,
    Danger,
}

impl SwipeTone {
    pub(crate) fn bg(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().secondary,
            Self::Success => tokens::ink(Ink::Success),
            Self::Attention => tokens::ink(Ink::Attention),
            Self::Danger => {
                if os() == nsh_core::platform::Os::Ios {
                    AdaptiveColor::new(theme().destructive.light, nsh_core::color::rgb(0xD70015))
                } else {
                    theme().destructive
                }
            }
        }
    }

    pub(crate) fn fg(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().secondary_foreground,
            Self::Attention => tokens::ink(Ink::AttentionForeground),
            Self::Danger if os() == nsh_core::platform::Os::Ios => tokens::ink(Ink::ScrimForeground),
            Self::Success | Self::Danger => theme().primary_foreground,
        }
    }
}

/// One action revealed behind a swiped list row on touch devices.
#[derive(Clone)]
pub struct SwipeAct {
    pub key: &'static str,
    pub label: &'static str,
    pub glyph: Icon,
    pub tone: SwipeTone,
    pub on_press: Rc<dyn Fn()>,
}

/// Touch swipe actions for one list row: an optional leading full-swipe action (swipe right)
/// and trailing revealed buttons (swipe left), coordinated across the list by `open_row`.
#[derive(Clone)]
pub struct RowSwipes {
    pub open_row: Signal<Option<String>>,
    pub leading: Rc<dyn Fn() -> Option<SwipeAct>>,
    pub trailing: Rc<dyn Fn() -> Vec<SwipeAct>>,
}
