//! The design's named values (DESIGN.md, "Visual language"): colors by role, corner radii, and the
//! sizes that change between a computer and a phone. Each is read from the theme with a fallback,
//! so the whole app takes them from one place.

use nsh_base::theme;
use nsh_core::prelude::*;

/// A color the theme file names beyond the standard roles, by what it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    /// The primary action under the pointer.
    PrimaryHover,
    /// Sulphur: something waits for a person. Nothing else is yellow.
    Attention,
    /// Sulphur as text on a light surface.
    AttentionText,
    /// A sulphur wash behind a request.
    AttentionWash,
    /// River teal: something is running.
    Live,
    LiveWash,
    Success,
}

fn role(name: &str, fallback: AdaptiveColor) -> AdaptiveColor {
    theme().color(name).unwrap_or(fallback)
}

/// The color for `ink`, in the theme now.
pub fn ink(which: Ink) -> AdaptiveColor {
    match which {
        Ink::PrimaryHover => role("primary-hover", theme().primary),
        Ink::Attention => role("attention", theme().primary),
        Ink::AttentionText => role("attention-ink", theme().foreground),
        Ink::AttentionWash => role("attention-wash", theme().accent),
        Ink::Live => role("live", theme().ring),
        Ink::LiveWash => role("live-wash", theme().muted),
        Ink::Success => role("success", theme().ring),
    }
}

/// A color of the mark and the app's icons. They are the same by day and by night: an icon is
/// a picture of itself, not a part of the page it is shown on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brand {
    Ink,
    Paper,
    /// The live dot's teal, light enough to glow on ink.
    Live,
    /// River teal, as a whole tile.
    Sea,
    /// Sulphur, as a whole tile or a dot.
    Sun,
}

/// The color for `brand`.
pub fn brand(which: Brand) -> AdaptiveColor {
    match which {
        Brand::Ink => role("icon-ink", theme().foreground),
        Brand::Paper => role("icon-paper", theme().background),
        Brand::Live => role("icon-live", theme().ring),
        Brand::Sea => role("icon-sea", theme().ring),
        Brand::Sun => role("icon-sun", theme().primary),
    }
}

/// How round a corner is. An inner radius is the outer one minus the gap between them, so nested
/// corners stay concentric: 20 around 10, 14 around 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    /// Inset parts: a glyph's tile, a command in a request.
    Small,
    /// Controls.
    Medium,
    /// Containers: the open session, a result, a request, sheets.
    Large,
    /// The Line.
    Largest,
}

/// The radius of `corner`, in the theme now.
pub fn corner(which: Corner) -> Length {
    match which {
        Corner::Small => px(theme().number("radius-sm").unwrap_or(7.0)).into(),
        Corner::Medium => theme().radius.into(),
        Corner::Large => px(theme().number("radius-lg").unwrap_or(14.0)).into(),
        Corner::Largest => px(theme().number("radius-xl").unwrap_or(20.0)).into(),
    }
}

/// The widest the column gets. It centers in a wider window.
pub const COLUMN: f32 = 660.0;

/// Whether the app is in its phone form: 40pt controls and stacked request buttons.
/// Read while building; the root builds again when a window crosses the line.
pub fn compact() -> bool {
    window().width.0 < 520.0
}

/// Whether the window is wide enough for two panes: the inbox, and the open session beside it.
pub fn panes() -> bool {
    window().width.0 >= 820.0
}

/// How tall a control in a bar is: an icon button, the project button, the Line's field with one
/// line in it. They sit side by side, so they share one height.
pub fn control() -> f32 {
    if compact() { 40.0 } else { 34.0 }
}

/// The one page inset, shared by the sessions column and the Line: how far anything stands from
/// the window's edge. The same in a narrow window, where a tighter one crowds the Line against
/// the window's corners.
pub fn inset() -> f32 {
    16.0
}
