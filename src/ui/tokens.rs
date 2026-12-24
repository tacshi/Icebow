use nsh_base::{Theme, theme};
use nsh_core::{
    color::rgb,
    platform::{Idiom, Os},
    prelude::*,
};

/// On an iPhone or an iPad Icebow takes iOS's own colours: its whites, blacks
/// and greys, controls in the colour of the text, orange only for what
/// waits for the person, green for what succeeded or was added, red for
/// what failed or destroys, and blue for links and what is live, all deep enough to read as text; and iOS's own font. The Mac keeps Icebow's theme,
/// and a project's mark wears the same hue on every device. Values as iOS
/// draws them, light then dark.
const IOS: [(&str, u32, u32); 40] = [
    ("background", 0xF9F9FB, 0x000000),
    ("foreground", 0x000000, 0xFFFFFF),
    ("card", 0xFFFFFF, 0x1C1C1E),
    ("card-foreground", 0x000000, 0xFFFFFF),
    ("popover", 0xFFFFFF, 0x1C1C1E),
    ("popover-foreground", 0x000000, 0xFFFFFF),
    ("primary", 0x000000, 0xFFFFFF),
    ("primary-foreground", 0xFFFFFF, 0x000000),
    ("primary-hover", 0x3A3A3C, 0xE5E5EA),
    ("secondary", 0xEEEEF0, 0x2C2C2E),
    ("secondary-foreground", 0x000000, 0xFFFFFF),
    ("muted", 0xEEEEF0, 0x2C2C2E),
    ("selection", 0xE3E4E9, 0x343438),
    ("message", 0xEBEBF0, 0x2C2C2E),
    ("muted-foreground", 0x606066, 0xB0B0B7),
    ("segment", 0xEEEEF0, 0x1C1C1E),
    ("segment-active", 0xFFFFFF, 0x3A3A3C),
    ("accent", 0xEEEEF0, 0x2C2C2E),
    ("accent-foreground", 0x000000, 0xFFFFFF),
    ("destructive", 0xD70015, 0xFF453A),
    ("del-wash", 0xFDECEC, 0x3D1C1C),
    ("border", 0xE5E5EA, 0x38383A),
    ("input", 0xE5E5EA, 0x38383A),
    ("ring", 0x8A8A8E, 0x8D8D93),
    ("attention", 0xFF9500, 0xFF9F0A),
    ("attention-foreground", 0x1D1A05, 0x1D1A05),
    ("attention-wash", 0xFFF3E0, 0x3A2A12),
    ("attention-ink", 0x994800, 0xFFB340),
    ("live", 0x0055D4, 0x409CFF),
    ("live-wash", 0xE5EEFB, 0x12243A),
    ("link", 0x0055D4, 0x409CFF),
    ("success", 0x1B7131, 0x30D158),
    ("sidebar", 0xF9F9FB, 0x000000),
    ("sidebar-accent", 0xEEEEF0, 0x2C2C2E),
    ("stage", 0xEFEFF4, 0x0B0B0A),
    ("toast-action", 0xFF9500, 0x994800),
    ("grouped-background", 0xF2F2F7, 0x000000),
    ("grouped-card", 0xFFFFFF, 0x1C1C1E),
    ("scrim", 0x000000, 0x000000),
    ("scrim-foreground", 0xFFFFFF, 0xFFFFFF),
];

fn base_theme_for(is_ios: bool) -> Theme {
    let mut theme = Theme::from_json(include_str!("../../theme.json")).expect("theme.json is a valid theme");
    if is_ios {
        for (name, light, dark) in IOS {
            theme.set_color(name, AdaptiveColor::new(rgb(light), rgb(dark)));
        }
        theme.set_font("font-sans", "system-ui");
        theme.set_font("font-display", "system-ui");
    }
    theme
}

/// The contrast words need against what is behind them (WCAG AA).
const READABLE: f32 = 4.5;

/// `accent` as words can wear it: the same hue, taken towards the text's colour only as far as it
/// takes to be read on the page and on a card. The system lets a person choose yellow.
fn readable(accent: AdaptiveColor, theme: &Theme) -> AdaptiveColor {
    let deepen = |accent: Hsla, text: Hsla, behind: [Hsla; 2]| {
        (0..=20)
            .map(|step| accent.mix(text, 1.0 - step as f32 / 20.0))
            .find(|color| behind.iter().all(|behind| color.contrast_ratio(*behind) >= READABLE))
            .unwrap_or(text)
    };
    let (page, card, text) = (theme.background, theme.card, theme.foreground);
    AdaptiveColor {
        light: deepen(accent.light, text.light, [page.light, card.light]),
        dark: deepen(accent.dark, text.dark, [page.dark, card.dark]),
    }
}

fn themed_with_accent(mut theme: Theme, accent: Option<AdaptiveColor>) -> Theme {
    if let Some(accent) = accent {
        let words = readable(accent, &theme);
        theme.set_color("ring", accent);
        theme.set_color("live", words);
        theme.set_color("link", words);
        theme.set_color("live-wash", accent.opacity(0.14));
        theme.set_color("selection", accent.opacity(0.20));
    }
    theme
}

pub fn take_the_systems_colours() {
    if os() == Os::Ios {
        set_tokens(base_theme_for(true));
    }
    watch_system_accent(crate::prefs::system_accent_enabled);
}

/// Reactively overlays the OS accent color onto Icebow's interactive accent tokens while `enabled()`
/// is true and the platform exposes an accent color, restoring base theme tokens when disabled.
fn watch_system_accent(enabled: impl Fn() -> bool + 'static) {
    let applied = std::cell::Cell::new(None::<Option<AdaptiveColor>>);
    effect(move || {
        let next = if enabled() { accent_color() } else { None };
        let previous = applied.replace(Some(next));
        if previous == Some(next) {
            return;
        }
        if previous.is_none() && next.is_none() {
            return;
        }
        set_tokens(themed_with_accent(base_theme_for(os() == Os::Ios), next));
    });
}

/// A page that is one of the system's grouped lists (Settings on a phone or
/// a tablet): its background, its bar's and its cards' are those lists'.
#[derive(Clone, Copy)]
struct Grouped;

pub fn grouped_here() {
    provide_context(Grouped);
}

pub fn grouped() -> bool {
    use_context::<Grouped>().is_some()
}

/// The background of a page here: a grouped list's, or the screen's.
pub fn page() -> impl Fn() -> AdaptiveColor + Copy {
    let grouped = grouped();
    move || if grouped { role("grouped-background", theme().background) } else { theme().background }
}

/// A card of a grouped list.
pub fn grouped_card() -> AdaptiveColor {
    role("grouped-card", theme().card)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Selection,
    Message,
    PrimaryHover,
    Attention,
    AttentionForeground,
    AttentionText,
    AttentionWash,
    DangerWash,
    Live,
    LiveWash,
    Success,
    Link,
    Scrim,
    ScrimForeground,
    Segment,
    SegmentActive,
    Sidebar,
    SidebarAccent,
    Stage,
    Toast,
    ToastForeground,
    Term,
    TermForeground,
}

fn role(name: &str, fallback: AdaptiveColor) -> AdaptiveColor {
    theme().color(name).unwrap_or(fallback)
}

pub fn ink(which: Ink) -> AdaptiveColor {
    match which {
        Ink::Selection => role("selection", theme().accent),
        Ink::Message => role("message", theme().muted),
        Ink::PrimaryHover => role("primary-hover", theme().primary),
        Ink::Attention => role("attention", theme().primary),
        Ink::AttentionForeground => role("attention-foreground", theme().primary_foreground),
        Ink::AttentionText => role("attention-ink", theme().foreground),
        Ink::AttentionWash => role("attention-wash", theme().accent),
        Ink::DangerWash => role("del-wash", theme().destructive.opacity(0.12)),
        Ink::Live => role("live", theme().ring),
        Ink::LiveWash => role("live-wash", theme().muted),
        Ink::Success => role("success", theme().ring),
        Ink::Link => role("link", theme().ring),
        Ink::Scrim => role("scrim", theme().foreground),
        Ink::ScrimForeground => role("scrim-foreground", theme().primary_foreground),
        Ink::Segment => role("segment", theme().muted),
        Ink::SegmentActive => role("segment-active", theme().card),
        Ink::Sidebar => role("sidebar", theme().background),
        Ink::SidebarAccent => role("sidebar-accent", theme().muted),
        Ink::Stage => role("stage", theme().muted),
        Ink::Toast => role("toast", theme().primary),
        Ink::ToastForeground => role("toast-foreground", theme().primary_foreground),
        Ink::Term => role("term", theme().foreground),
        Ink::TermForeground => role("term-foreground", theme().background),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    Small,
    Medium,
    Large,
    Largest,
    Pill,
}

pub fn corner(which: Corner) -> Length {
    match which {
        Corner::Small => px(theme().number("radius-sm").unwrap_or(7.0)).into(),
        Corner::Medium => theme().radius.into(),
        Corner::Large => px(theme().number("radius-lg").unwrap_or(14.0)).into(),
        Corner::Largest => px(theme().number("radius-xl").unwrap_or(20.0)).into(),
        Corner::Pill => px(theme().number("radius-2xl").unwrap_or(24.0)).into(),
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

/// Minimum window height on touch devices before splitting into side-by-side panes:
/// landscape phones (390–440pt tall) stay single-column even when wide or before horizontal
/// safe areas settle during rotation.
const PANES_MIN_TOUCH_HEIGHT: f32 = 500.0;

pub fn panes() -> bool {
    across() >= 820.0 && (is_desktop() || idiom() == Idiom::Pad || window().height.0 >= PANES_MIN_TOUCH_HEIGHT)
}

pub const WIDE_STAGE_BREAKPOINT: f32 = 1180.0;

pub fn wide_stage() -> bool {
    across() >= WIDE_STAGE_BREAKPOINT
}

pub fn across_width() -> f32 {
    across()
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

pub fn floating(width: f32) -> f32 {
    width.min(across() - 2.0 * MARGIN)
}

pub fn inset() -> f32 {
    16.0
}

/// Concrete reactive color and radius getters (`fn() -> ...`) so `.bg(...)`, `.border_color(...)`,
/// `.text_color(...)`, and `.rounded(...)` share one monomorphization across the whole crate
/// instead of generating a distinct closure type at every call site.
pub type ColorFn = fn() -> AdaptiveColor;
pub type RadiusFn = fn() -> Length;

pub mod paint {
    use super::*;

    pub const BACKGROUND: ColorFn = || theme().background;
    pub const FOREGROUND: ColorFn = || theme().foreground;
    pub const CARD: ColorFn = || theme().card;
    pub const POPOVER: ColorFn = || theme().popover;
    pub const POPOVER_FG: ColorFn = || theme().popover_foreground;
    pub const PRIMARY: ColorFn = || theme().primary;
    pub const PRIMARY_FG: ColorFn = || theme().primary_foreground;
    pub const MUTED: ColorFn = || theme().muted;
    pub const MUTED_FG: ColorFn = || theme().muted_foreground;
    pub const BORDER: ColorFn = || theme().border;
    pub const RING: ColorFn = || theme().ring;
    pub const DESTRUCTIVE: ColorFn = || theme().destructive;
    pub const LIVE: ColorFn = || ink(Ink::Live);
    pub const SELECTION: ColorFn = || ink(Ink::Selection);
    pub const ATTENTION: ColorFn = || ink(Ink::Attention);
    pub const ATTENTION_TEXT: ColorFn = || ink(Ink::AttentionText);
    pub const ATTENTION_WASH: ColorFn = || ink(Ink::AttentionWash);
    pub const SUCCESS: ColorFn = || ink(Ink::Success);
    pub const CORNER_SM: RadiusFn = || corner(Corner::Small);
    pub const CORNER_MD: RadiusFn = || corner(Corner::Medium);
    pub const CORNER_LG: RadiusFn = || corner(Corner::Large);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themed_with_accent_overrides_interactive_tokens_and_restores_base() {
        let base = base_theme_for(false);
        let accent = AdaptiveColor::new(rgb(0x0066CC), rgb(0x4DA3FF));

        let accented = themed_with_accent(base.clone(), Some(accent));
        assert_eq!(accented.ring, accent);
        assert_eq!(accented.color("live"), Some(accent));
        assert_eq!(accented.color("link"), Some(accent));
        assert_eq!(accented.color("live-wash"), Some(accent.opacity(0.14)));
        assert_eq!(accented.color("selection"), Some(accent.opacity(0.20)));
        assert_eq!(accented.background, base.background);
        assert_eq!(accented.foreground, base.foreground);
        assert_eq!(accented.destructive, base.destructive);

        let restored = themed_with_accent(base.clone(), None);
        assert_eq!(restored, base);
    }

    #[test]
    fn colours_of_words_can_be_read() {
        let yellow = AdaptiveColor::new(rgb(0xFFCC00), rgb(0x3A2A00));
        let accented = themed_with_accent(base_theme_for(false), Some(yellow));
        assert_ne!(accented.color("link"), Some(accented.foreground), "it keeps some of its hue");
        for theme in [base_theme_for(true), accented] {
            for name in ["live", "link", "destructive"] {
                let color = theme.color(name).unwrap_or(theme.destructive);
                for behind in [theme.background, theme.card] {
                    assert!(color.light.contrast_ratio(behind.light) >= READABLE, "{name} in light");
                    assert!(color.dark.contrast_ratio(behind.dark) >= READABLE, "{name} in dark");
                }
            }
        }
    }

    #[test]
    fn android_theme_defines_distinct_grouped_settings_surfaces() {
        let android_theme = base_theme_for(false);
        let bg = android_theme.color("grouped-background").expect("theme.json defines grouped-background");
        let card = android_theme.color("grouped-card").expect("theme.json defines grouped-card");
        assert_ne!(bg.light, card.light, "light grouped cards must stand out from grouped background");
        assert_ne!(bg.dark, card.dark, "dark grouped cards must stand out from grouped background");
    }
}
