use nsh_base::theme;
use nsh_core::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    PrimaryHover,
    Attention,
    AttentionText,
    AttentionWash,
    Live,
    LiveWash,
    Success,
    Link,
}

fn role(name: &str, fallback: AdaptiveColor) -> AdaptiveColor {
    theme().color(name).unwrap_or(fallback)
}

pub fn ink(which: Ink) -> AdaptiveColor {
    match which {
        Ink::PrimaryHover => role("primary-hover", theme().primary),
        Ink::Attention => role("attention", theme().primary),
        Ink::AttentionText => role("attention-ink", theme().foreground),
        Ink::AttentionWash => role("attention-wash", theme().accent),
        Ink::Live => role("live", theme().ring),
        Ink::LiveWash => role("live-wash", theme().muted),
        Ink::Success => role("success", theme().ring),
        Ink::Link => role("link", theme().ring),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brand {
    Ink,
    Paper,
    Live,
    Sea,
    Sun,
}

pub fn brand(which: Brand) -> AdaptiveColor {
    match which {
        Brand::Ink => role("icon-ink", theme().foreground),
        Brand::Paper => role("icon-paper", theme().background),
        Brand::Live => role("icon-live", theme().ring),
        Brand::Sea => role("icon-sea", theme().ring),
        Brand::Sun => role("icon-sun", theme().primary),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    Small,
    Medium,
    Large,
    Largest,
}

pub fn corner(which: Corner) -> Length {
    match which {
        Corner::Small => px(theme().number("radius-sm").unwrap_or(7.0)).into(),
        Corner::Medium => theme().radius.into(),
        Corner::Large => px(theme().number("radius-lg").unwrap_or(14.0)).into(),
        Corner::Largest => px(theme().number("radius-xl").unwrap_or(20.0)).into(),
    }
}

pub const COLUMN: f32 = 660.0;

fn across() -> f32 {
    let edges = safe_area();
    window().width.0 - edges.left.0 - edges.right.0
}

pub fn compact() -> bool {
    across() < 520.0
}

pub fn fingers() -> bool {
    !is_desktop() || compact()
}

pub fn panes() -> bool {
    across() >= 820.0
}

pub fn control() -> f32 {
    if fingers() { 40.0 } else { 34.0 }
}

pub fn small() -> f32 {
    if fingers() { 34.0 } else { 28.0 }
}

pub fn prose() -> f32 {
    if fingers() { 16.0 } else { 15.0 }
}

pub fn prose_line() -> f32 {
    (prose() * 1.47).round()
}

pub const MARGIN: f32 = 8.0;

pub fn floating(width: f32) -> f32 {
    width.min(across() - 2.0 * MARGIN)
}

pub fn inset() -> f32 {
    16.0
}
