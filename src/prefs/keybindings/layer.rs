//! Which shortcuts answer while an overlay lies over the sessions: its own, not those beneath it.

use nsh_core::prelude::*;

/// Whose cards and shortcuts answer while something may lie over the sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum KeysOf {
    /// Everything mounted: nothing lies over the sessions.
    #[default]
    Sessions,
    /// Everything mounted, but of the cards only those of the Stage, which lies over the session's.
    Stage,
    /// Only what is mounted under [`OverlayKeys`], in the overlay on top.
    Overlay,
    /// Nothing: the overlay on top has none.
    Nobody,
}

impl KeysOf {
    /// Whether an overlay keeps the sessions from their shortcuts.
    pub(super) fn covers_sessions(self) -> bool {
        matches!(self, Self::Overlay | Self::Nobody)
    }

    pub(super) fn reaches(self, in_overlay: bool) -> bool {
        match self {
            Self::Sessions | Self::Stage => true,
            Self::Overlay => in_overlay,
            Self::Nobody => false,
        }
    }
}

/// Marks an overlay whose own cards and shortcuts answer while it is on top, as those of the
/// sessions beneath it do not.
#[derive(Clone, Copy)]
pub(crate) struct OverlayKeys;

impl OverlayKeys {
    pub(crate) fn provide() {
        provide_context(Self);
    }

    /// Whether what is being mounted is in such an overlay.
    pub(super) fn here() -> bool {
        use_context::<Self>().is_some()
    }
}
