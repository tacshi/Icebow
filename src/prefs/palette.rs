//! The colours the person chose for Icebow.

use nsh_core::prelude::*;

/// A set of colours, each with a light and a dark side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Palette {
    #[default]
    Icebow,
    Catppuccin,
    Gruvbox,
    Nord,
    Solarized,
    HighContrast,
}

impl Palette {
    pub(crate) const ALL: [Self; 6] =
        [Self::Icebow, Self::Catppuccin, Self::Gruvbox, Self::Nord, Self::Solarized, Self::HighContrast];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Icebow => "icebow",
            Self::Catppuccin => "catppuccin",
            Self::Gruvbox => "gruvbox",
            Self::Nord => "nord",
            Self::Solarized => "solarized",
            Self::HighContrast => "high_contrast",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|palette| palette.key() == key)
    }

    /// What it is called: by its own name, but for the one named for what it does.
    pub(crate) fn name(self) -> SharedString {
        match self {
            Self::Icebow => "Icebow".into(),
            Self::Catppuccin => "Catppuccin".into(),
            Self::Gruvbox => "Gruvbox".into(),
            Self::Nord => "Nord".into(),
            Self::Solarized => "Solarized".into(),
            Self::HighContrast => crate::i18n::tr("settings.appearance.high_contrast"),
        }
    }
}

/// Lets `ui::tokens` follow the choice without knowing `Desk`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PaletteState(Palette);

pub(crate) fn chosen_palette() -> Palette {
    try_global::<PaletteState>().map(|state| state.get().0).unwrap_or_default()
}

pub(super) fn publish(palette: Palette) {
    if let Some(state) = try_global::<PaletteState>()
        && state.get_untracked().0 != palette
    {
        state.set(PaletteState(palette));
    }
}
