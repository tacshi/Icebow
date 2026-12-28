//! How much room there is, and how large things are in it: what the window and the way it is pressed,
//! by finger or pointer, ask of a layout.

use nsh_core::{
    platform::{Idiom, Os},
    prelude::*,
};

pub const COLUMN: f32 = 660.0;

/// The width of the window between its safe areas.
pub fn across() -> f32 {
    let edges = safe_area();
    window().width.0 - edges.left.0 - edges.right.0
}

/// Whether the window is as narrow as a phone.
pub fn compact() -> bool {
    across() < 520.0
}

/// Whether what is pressed must be large enough for a finger.
pub fn fingers() -> bool {
    !is_desktop() || compact()
}

/// Minimum window height on touch devices before splitting into side-by-side panes:
/// landscape phones (390–440pt tall) stay single-column even when wide or before horizontal
/// safe areas settle during rotation.
const PANES_MIN_TOUCH_HEIGHT: f32 = 500.0;

pub fn panes() -> bool {
    across() >= 820.0 && (is_desktop() || idiom() == Idiom::Pad || window().height.0 >= PANES_MIN_TOUCH_HEIGHT)
}

/// How much of its row a one-pane window's top bar has room for beside the window's own buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BarRoom {
    /// Back, New session, what needs you and Settings.
    Least,
    /// Search as well.
    Some,
    /// Every button.
    All,
}

/// Only a computer's window shares its bar with buttons of the system, so elsewhere all fits.
pub fn bar_room() -> BarRoom {
    if !is_desktop() { BarRoom::All } else { bar_room_in(across()) }
}

fn bar_room_in(across: f32) -> BarRoom {
    match across {
        wide if wide >= 640.0 => BarRoom::All,
        some if some >= 500.0 => BarRoom::Some,
        _ => BarRoom::Least,
    }
}

/// Whether the app is a program on a desktop computer, whose folders and other programs it can open.
pub fn on_a_computer() -> bool {
    is_desktop() && !icebow_ground::IN_BROWSER
}

pub const WIDE_STAGE_BREAKPOINT: f32 = 1180.0;

pub fn wide_stage() -> bool {
    across() >= WIDE_STAGE_BREAKPOINT
}

pub fn touch_target() -> f32 {
    if os() == Os::Android { 48.0 } else { 44.0 }
}

pub fn control() -> f32 {
    if !is_desktop() {
        return touch_target();
    }
    if fingers() { 40.0 } else { 34.0 }
}

pub fn small() -> f32 {
    if !is_desktop() {
        return touch_target();
    }
    if fingers() { 34.0 } else { 28.0 }
}

/// Visual height of sidebar section headers (`group`, `server_group`) and their inline trailing
/// icon buttons so headers with or without actions share identical vertical rhythm.
pub fn section_header_height() -> f32 {
    if fingers() { 26.0 } else { 24.0 }
}

pub fn prose() -> f32 {
    if fingers() { 16.0 } else { 15.0 }
}

pub fn prose_line() -> f32 {
    (prose() * 1.53).round()
}

pub const MARGIN: f32 = 8.0;

/// How far what is in a page or a dialog keeps from its edges.
pub const INSET: f32 = 16.0;

pub fn floating(width: f32) -> f32 {
    width.min(across() - 2.0 * MARGIN)
}
