use nsh_base::{Theme, theme};
use nsh_core::{color::rgb, platform::Os, prelude::*};

use crate::prefs::{Fonts, Palette, chosen_backdrop, chosen_fonts, chosen_palette, system_accent_enabled};

mod backdrop;
mod fonts;
mod palettes;
pub(crate) use backdrop::{
    bar_ground, blur_tint, faint_line, ground, page_ground, pictured, pictured_panel, sidebar_ground,
};
pub(crate) use fonts::quote_family;
pub(crate) use palettes::palette_picture;

/// On an iPhone or an iPad Icebow takes iOS's own colours: its whites, blacks
/// and greys, controls in the colour of the text, orange only for what
/// waits for the person, green for what succeeded or was added, red for
/// what failed or destroys, and blue for links and what is live, all deep enough to read as text; and iOS's own font. The Mac keeps Icebow's theme,
/// and a project's mark wears the same hue on every device. Values as iOS
/// draws them, light then dark.
const IOS: [(&str, u32, u32); 41] = [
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
    ("destructive", 0xD70015, 0xFF6961),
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
    ("add-wash", 0xE3F6E8, 0x163820),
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
    use std::sync::OnceLock;
    static DESKTOP: OnceLock<Theme> = OnceLock::new();
    static IOS_BASE: OnceLock<Theme> = OnceLock::new();
    let base = || {
        DESKTOP
            .get_or_init(|| Theme::from_json(include_str!("../../../theme.json")).expect("theme.json is a valid theme"))
    };
    if is_ios {
        IOS_BASE
            .get_or_init(|| {
                let mut theme = base().clone();
                for (name, light, dark) in IOS {
                    theme.set_color(name, AdaptiveColor::new(rgb(light), rgb(dark)));
                }
                theme.set_font("font-sans", "system-ui");
                // Headings on iOS draw in Archivo unless the person picks another font.
                theme.set_font("font-display", "Archivo, system-ui");
                theme
            })
            .clone()
    } else {
        base().clone()
    }
}

/// The contrast words need against what is behind them (WCAG AA).
const READABLE: f32 = 4.5;
/// The contrast focus rings and UI indicators need against adjacent surfaces (WCAG AA 1.4.11).
const RING_CONTRAST: f32 = 3.0;

/// `color` deepened towards `text` only as far as needed to reach `min_contrast` on each of
/// `behind`. One that does already stays as it is.
fn readable_against(
    color: AdaptiveColor,
    text: AdaptiveColor,
    behind: &[AdaptiveColor],
    min_contrast: f32,
) -> AdaptiveColor {
    let deepen = |color: Hsla, text: Hsla, side: fn(&AdaptiveColor) -> Hsla| {
        (0..=20)
            .map(|step| color.mix(text, 1.0 - step as f32 / 20.0))
            .find(|color| behind.iter().all(|behind| color.contrast_ratio(side(behind)) >= min_contrast))
            .unwrap_or(text)
    };
    AdaptiveColor {
        light: deepen(color.light, text.light, |behind| behind.light),
        dark: deepen(color.dark, text.dark, |behind| behind.dark),
    }
}

fn themed_with_accent(mut theme: Theme, accent: Option<AdaptiveColor>) -> Theme {
    if let Some(accent) = accent {
        let (wash, selection) = (accent.opacity(0.14), accent.opacity(0.20));
        let on_page = |wash: AdaptiveColor| AdaptiveColor {
            light: theme.background.light.mix(wash.light.opacity(1.0), 1.0 - wash.light.a),
            dark: theme.background.dark.mix(wash.dark.opacity(1.0), 1.0 - wash.dark.a),
        };
        let behind = [theme.background, theme.card, on_page(wash), on_page(selection)];
        let words = readable_against(accent, theme.foreground, &behind, READABLE);
        let ring = readable_against(accent, theme.foreground, &behind[..2], RING_CONTRAST);
        theme.set_color("ring", ring);
        theme.set_color("live", words);
        theme.set_color("link", words);
        theme.set_color("live-wash", wash);
        theme.set_color("selection", selection);
    }
    theme
}

pub fn take_the_systems_colours() {
    if os() == Os::Ios {
        set_tokens(base_theme_for(true));
    }
    follow_what_is_chosen();
}

/// Keeps the colours and fonts those the person chose: palette, system accent where wanted and
/// present, legibility over any picture behind the app, and the chosen font stacks.
fn follow_what_is_chosen() {
    let applied = std::cell::RefCell::new((Palette::default(), None::<AdaptiveColor>, None::<u8>, Fonts::default()));
    effect(move || {
        let accent = if system_accent_enabled() { accent_color() } else { None };
        let next = (chosen_palette(), accent, chosen_backdrop().map(|behind| behind.shows), chosen_fonts());
        if *applied.borrow() != next {
            *applied.borrow_mut() = next.clone();
            let theme = palettes::painted(base_theme_for(os() == Os::Ios), next.0);
            let theme = themed_with_accent(theme, accent);
            let theme = match next.2 {
                Some(shows) => backdrop::over_a_picture(theme, next.0, shows),
                None => theme,
            };
            set_tokens(fonts::applied(theme, &next.3));
        }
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
    SuccessWash,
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
    /// What a plugin adds, each kind in its own colour.
    TagSource,
    TagCommand,
    TagCanvas,
    TagTool,
    TagSkill,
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
        Ink::SuccessWash => role("add-wash", ink(Ink::Success).opacity(0.14)),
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
        Ink::TagSource => role("tag-source", theme().muted_foreground),
        Ink::TagCommand => role("tag-command", theme().muted_foreground),
        Ink::TagCanvas => role("tag-canvas", theme().muted_foreground),
        Ink::TagTool => role("tag-tool", theme().muted_foreground),
        Ink::TagSkill => role("tag-skill", theme().muted_foreground),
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

/// Side of the tile that leads a row.
pub const TILE: f32 = 30.0;

/// Corner radius for a square tile of `side`, matching [`Corner::Small`] at [`TILE`] and scaling
/// proportionally at smaller badge sizes.
pub fn tile_radius(side: f32) -> impl Fn() -> Length + Copy + 'static {
    move || px(theme().number("radius-sm").unwrap_or(7.0) * (side / TILE)).into()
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
    pub const LIVE_WASH: ColorFn = || ink(Ink::LiveWash);
    pub const SELECTION: ColorFn = || ink(Ink::Selection);
    pub const SEGMENT: ColorFn = || ink(Ink::Segment);
    pub const SEGMENT_ACTIVE: ColorFn = || ink(Ink::SegmentActive);
    pub const ATTENTION: ColorFn = || ink(Ink::Attention);
    pub const ATTENTION_TEXT: ColorFn = || ink(Ink::AttentionText);
    pub const ATTENTION_WASH: ColorFn = || ink(Ink::AttentionWash);
    pub const DANGER_WASH: ColorFn = || ink(Ink::DangerWash);
    pub const SUCCESS: ColorFn = || ink(Ink::Success);
    pub const SUCCESS_WASH: ColorFn = || ink(Ink::SuccessWash);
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
        let live = accented.color("live").unwrap();
        assert_eq!(accented.color("link"), Some(live));
        assert_eq!(live.light, accent.light, "it reads as it is");
        // Lighter only as far as it takes to read on the wash of a selection.
        let selected = accented.background.dark.mix(accent.dark, 0.8);
        assert!(live.dark.contrast_ratio(selected) >= READABLE && live.dark != accented.foreground.dark);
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
            for behind in [theme.background, theme.card] {
                assert!(theme.ring.light.contrast_ratio(behind.light) >= RING_CONTRAST, "ring in light");
                assert!(theme.ring.dark.contrast_ratio(behind.dark) >= RING_CONTRAST, "ring in dark");
            }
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
    fn words_can_be_read_in_every_palette() {
        for palette in Palette::ALL {
            let theme = palettes::painted(base_theme_for(false), palette);
            let color = |name: &str| theme.color(name).unwrap_or_else(|| panic!("{name}"));
            let reads = |words: &str, behind: &str| {
                let (over, under) = (color(words), color(behind));
                let ratio = over.light.contrast_ratio(under.light).min(over.dark.contrast_ratio(under.dark));
                assert!(ratio >= READABLE, "{words} on {behind} in {palette:?}: {ratio}");
            };
            for behind in ["background", "card", "muted", "message", "sidebar", "sidebar-accent", "stage"] {
                reads("foreground", behind);
                reads("muted-foreground", behind);
            }
            for words in ["live", "link", "destructive", "success"] {
                reads(words, "background");
                reads(words, "card");
            }
            // The washes of Icebow's own colours are seen through, and told apart below.
            if palette != Palette::Icebow {
                for (words, behind) in [
                    ("live", "live-wash"),
                    ("live", "selection"),
                    ("destructive", "del-wash"),
                    ("success", "add-wash"),
                    ("muted-foreground", "selection"),
                ] {
                    reads(words, behind);
                }
            }
            for (words, behind) in [
                ("primary-foreground", "primary"),
                ("attention-foreground", "attention"),
                ("attention-ink", "attention-wash"),
                ("attention-ink", "background"),
                ("toast-foreground", "toast"),
                ("toast-action", "toast"),
                ("foreground", "add-wash"),
                ("foreground", "del-wash"),
                ("foreground", "selection"),
            ] {
                reads(words, behind);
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
