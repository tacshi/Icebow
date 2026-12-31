//! The fonts the person chose for Icebow's words: one for Latin letters, one for Chinese, Japanese
//! and Korean, and one fixed-width family for code and the terminal.

use nsh_core::prelude::*;

/// Strips control characters (including line breaks) and trims whitespace; empty is none.
pub(crate) fn clean_family(raw: &str) -> Option<SharedString> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()))
}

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

impl LatinFont {
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Own => "",
            Self::SameAsCjk => "cjk",
            Self::Family(name) => name.as_str(),
        }
    }

    pub(crate) fn from_key(key: &str) -> Self {
        match clean_family(key) {
            None => Self::Own,
            Some(name) if name.as_ref() == "cjk" => Self::SameAsCjk,
            Some(name) => Self::Family(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Fonts {
    pub latin: LatinFont,
    /// The installed family that draws Chinese, Japanese and Korean, or none for the system's.
    pub cjk: Option<SharedString>,
    /// The installed fixed-width family that draws code and the terminal, or none for Icebow's own.
    pub mono: Option<SharedString>,
}

impl Fonts {
    pub(super) fn cleaned(self) -> Self {
        let latin = match self.latin {
            LatinFont::Own => LatinFont::Own,
            LatinFont::SameAsCjk => LatinFont::SameAsCjk,
            LatinFont::Family(name) => LatinFont::from_key(&name),
        };
        Self {
            latin,
            cjk: self.cjk.and_then(|name| clean_family(&name)),
            mono: self.mono.and_then(|name| clean_family(&name)),
        }
    }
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
