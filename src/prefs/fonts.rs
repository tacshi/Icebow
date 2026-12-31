//! The fonts the person chose for Icebow's words: one for Latin letters, one for Chinese, Japanese
//! and Korean.

use nsh_core::prelude::*;

/// What draws Latin letters, digits and signs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum LatinFont {
    /// Icebow's own.
    #[default]
    Own,
    /// The one chosen for Chinese, Japanese and Korean, which has Latin letters too.
    SameAsCjk,
    /// An installed family.
    Family(SharedString),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Fonts {
    pub latin: LatinFont,
    /// The installed family that draws Chinese, Japanese and Korean, or none for the system's.
    pub cjk: Option<SharedString>,
}

/// Lets `ui::tokens` follow the choice without knowing `Desk`.
#[derive(Clone, Default, PartialEq)]
struct FontsState(Fonts);

pub(crate) fn chosen_fonts() -> Fonts {
    try_global::<FontsState>().map(|state| state.get().0).unwrap_or_default()
}

pub(super) fn publish(fonts: Fonts) {
    if let Some(state) = try_global::<FontsState>()
        && state.with_untracked(|state| state.0 != fonts)
    {
        state.set(FontsState(fonts));
    }
}
