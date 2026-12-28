//! The colours of each palette besides Icebow's own, worked out from a few of its own.

use nsh_base::Theme;
use nsh_core::{color::rgb, prelude::*};

use super::{READABLE, readable_against};
use crate::prefs::Palette;

/// One side of a palette: what all the other colours of that side come from.
#[derive(Clone, Copy)]
pub(super) struct Side {
    /// The list of sessions, the page, what stands on it, and what is set apart there.
    pub sidebar: u32,
    pub page: u32,
    pub card: u32,
    pub muted: u32,
    pub border: u32,
    pub text: u32,
    pub quiet: u32,
    /// Links, focus, and what is live.
    pub accent: u32,
    pub good: u32,
    pub bad: u32,
    pub waiting: u32,
}

/// The light and the dark side of `palette`, or none for Icebow's own colours.
pub(super) fn sides(palette: Palette) -> Option<(Side, Side)> {
    Some(match palette {
        Palette::Icebow => return None,
        Palette::Catppuccin => (
            Side {
                sidebar: 0xE6E9EF,
                page: 0xEFF1F5,
                card: 0xF8F9FB,
                muted: 0xDFE3EA,
                border: 0xCCD0DA,
                text: 0x4C4F69,
                quiet: 0x5C5F77,
                accent: 0x8839EF,
                good: 0x40A02B,
                bad: 0xD20F39,
                waiting: 0xDF8E1D,
            },
            Side {
                sidebar: 0x181825,
                page: 0x1E1E2E,
                card: 0x28283B,
                muted: 0x313244,
                border: 0x45475A,
                text: 0xCDD6F4,
                quiet: 0xA6ADC8,
                accent: 0xCBA6F7,
                good: 0xA6E3A1,
                bad: 0xF38BA8,
                waiting: 0xF9E2AF,
            },
        ),
        Palette::Gruvbox => (
            Side {
                sidebar: 0xF2E5BC,
                page: 0xFBF1C7,
                card: 0xFDF7DC,
                muted: 0xEBDBB2,
                border: 0xD5C4A1,
                text: 0x3C3836,
                quiet: 0x5F564E,
                accent: 0x076678,
                good: 0x79740E,
                bad: 0x9D0006,
                waiting: 0xD79921,
            },
            Side {
                sidebar: 0x1D2021,
                page: 0x282828,
                card: 0x32302F,
                muted: 0x3C3836,
                border: 0x504945,
                text: 0xEBDBB2,
                quiet: 0xBDAE93,
                accent: 0x83A598,
                good: 0xB8BB26,
                bad: 0xFB4934,
                waiting: 0xFABD2F,
            },
        ),
        Palette::Nord => (
            Side {
                sidebar: 0xE5E9F0,
                page: 0xECEFF4,
                card: 0xF8F9FB,
                muted: 0xE0E5ED,
                border: 0xD0D6E0,
                text: 0x2E3440,
                quiet: 0x4C566A,
                accent: 0x5E81AC,
                good: 0x5B7F47,
                bad: 0xBF616A,
                waiting: 0xEBCB8B,
            },
            Side {
                sidebar: 0x292E39,
                page: 0x2E3440,
                card: 0x3B4252,
                muted: 0x434C5E,
                border: 0x4C566A,
                text: 0xECEFF4,
                quiet: 0xC3CBD9,
                accent: 0x88C0D0,
                good: 0xA3BE8C,
                bad: 0xE08A93,
                waiting: 0xEBCB8B,
            },
        ),
        Palette::Solarized => (
            Side {
                sidebar: 0xF5EFDC,
                page: 0xFDF6E3,
                card: 0xFFFBF0,
                muted: 0xEEE8D5,
                border: 0xDDD6C1,
                text: 0x073642,
                quiet: 0x586E75,
                accent: 0x268BD2,
                good: 0x859900,
                bad: 0xDC322F,
                waiting: 0xB58900,
            },
            Side {
                sidebar: 0x00212B,
                page: 0x002B36,
                card: 0x073642,
                muted: 0x0F4350,
                border: 0x1F5460,
                text: 0xEEE8D5,
                quiet: 0xA3B1B1,
                accent: 0x268BD2,
                good: 0x859900,
                bad: 0xDC322F,
                waiting: 0xB58900,
            },
        ),
        Palette::HighContrast => (
            Side {
                sidebar: 0xFFFFFF,
                page: 0xFFFFFF,
                card: 0xFFFFFF,
                muted: 0xEDEDED,
                border: 0x6E6E6E,
                text: 0x000000,
                quiet: 0x303030,
                accent: 0x0038A8,
                good: 0x005A1E,
                bad: 0xA00000,
                waiting: 0xFFC400,
            },
            Side {
                sidebar: 0x000000,
                page: 0x000000,
                card: 0x0A0A0A,
                muted: 0x242424,
                border: 0x949494,
                text: 0xFFFFFF,
                quiet: 0xDADADA,
                accent: 0x8AC4FF,
                good: 0x7CF29A,
                bad: 0xFF9C94,
                waiting: 0xFFD84A,
            },
        ),
    })
}

/// How much of a colour is in the wash behind words about it.
const WASH: f32 = 0.16;

/// `theme` in the colours of `palette`.
pub(super) fn painted(mut theme: Theme, palette: Palette) -> Theme {
    let Some((light, dark)) = sides(palette) else { return theme };
    let of = |pick: fn(&Side) -> u32| AdaptiveColor::new(rgb(pick(&light)), rgb(pick(&dark)));
    let (page, card, muted) = (of(|s| s.page), of(|s| s.card), of(|s| s.muted));
    let (text, border, waiting) = (of(|s| s.text), of(|s| s.border), of(|s| s.waiting));
    // Words stand on any of these.
    let behind = [page, card, muted, of(|s| s.sidebar)];
    let washed = |color: AdaptiveColor| AdaptiveColor {
        light: page.light.mix(color.light, 1.0 - WASH),
        dark: page.dark.mix(color.dark, 1.0 - WASH),
    };
    let (accent, good, bad) = (of(|s| s.accent), of(|s| s.good), of(|s| s.bad));
    // And on the wash of what they are about.
    let words = |color: AdaptiveColor, wash: AdaptiveColor| {
        let [page, card, muted, sidebar] = behind;
        readable_against(color, text, &[page, card, muted, sidebar, washed(wash)], READABLE)
    };
    let on_attention = AdaptiveColor::new(rgb(0x1D1A05), rgb(0x1D1A05));
    for (name, color) in [
        ("background", page),
        ("foreground", text),
        ("card", card),
        ("card-foreground", text),
        ("popover", card),
        ("popover-foreground", text),
        ("primary", text),
        ("primary-foreground", page),
        ("primary-hover", words(of(|s| s.quiet), accent)),
        ("secondary", muted),
        ("secondary-foreground", text),
        ("muted", muted),
        ("muted-foreground", words(of(|s| s.quiet), accent)),
        ("message", muted),
        ("segment", muted),
        ("segment-active", card),
        ("accent", muted),
        ("accent-foreground", text),
        ("border", border),
        ("input", border),
        ("sidebar", of(|s| s.sidebar)),
        ("sidebar-accent", muted),
        ("stage", of(|s| s.sidebar)),
        ("grouped-background", muted),
        ("grouped-card", card),
        ("ring", words(accent, accent)),
        ("live", words(accent, accent)),
        ("link", words(accent, accent)),
        ("live-wash", washed(accent)),
        ("selection", washed(accent)),
        ("success", words(good, good)),
        ("add-wash", washed(good)),
        ("destructive", words(bad, bad)),
        ("del-wash", washed(bad)),
        ("attention", waiting),
        ("attention-foreground", on_attention),
        ("attention-wash", washed(waiting)),
        ("attention-ink", readable_against(waiting, text, &[page, card, washed(waiting)], READABLE)),
        ("toast", text),
        ("toast-foreground", page),
        ("toast-action", readable_against(waiting, page, &[text], READABLE)),
    ] {
        theme.set_color(name, color);
    }
    theme
}

/// A small picture of `palette`: its light side and its dark one.
pub(crate) fn palette_picture(palette: Palette) -> String {
    let own = super::base_theme_for(os() == nsh_core::platform::Os::Ios);
    let theme = painted(own, palette);
    let hex = |color: Hsla| {
        let color = color.to_rgb();
        let part = |part: f32| (part * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", part(color.r), part(color.g), part(color.b))
    };
    let accent = theme.color("live").unwrap_or(theme.ring);
    let half = |x: u32, page: Hsla, text: Hsla, accent: Hsla| {
        format!(
            r#"<rect x="{x}" width="50" height="100" fill="{}"/><rect x="{}" y="30" width="26" height="8" rx="4" fill="{}"/><rect x="{}" y="48" width="18" height="8" rx="4" fill="{}"/>"#,
            hex(page),
            x + 12,
            hex(text),
            x + 12,
            hex(accent),
        )
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{}{}</svg>"#,
        half(0, theme.background.light, theme.foreground.light, accent.light),
        half(50, theme.background.dark, theme.foreground.dark, accent.dark),
    )
}
