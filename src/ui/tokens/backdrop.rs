//! The picture behind the app, and what keeps words readable over it: a veil in the page's colour,
//! and inks deep enough for the lightest and the darkest spot a picture may have.

use nsh_base::{Theme, theme};
use nsh_core::{ResizeMode, color::white, element::ImageSrc, prelude::*};

use super::{Ink, READABLE, ink, readable_against, role};
use crate::prefs::{Palette, chosen_backdrop};

const VEIL: &str = "backdrop-veil";
/// How much of the list's own colour is over the picture, on top of the veil.
const SIDEBAR: f32 = 0.5;
/// How much of the page's colour is over the picture in the side panel, on top of the veil: what is
/// read there is long and small.
const PANEL: f32 = 0.5;
/// How much of the page's colour is on the system's bar over a picture: the least a screen can show.
/// A bar of no colour at all would be given the system's own.
const BAR: f32 = 0.004;
/// The contrast words keep over a picture in the colours chosen for high contrast (WCAG AAA).
const HIGH: f32 = 7.0;
/// The colours of code, light and dark, by their names in a theme.
const CODE: [(&str, u32, u32); 7] = [
    ("syntax-comment", 0x6e7781, 0x7d7a72),
    ("syntax-keyword", 0x8250df, 0xc4a7ff),
    ("syntax-string", 0x116329, 0x9fd68a),
    ("syntax-number", 0x953800, 0xf5b27a),
    ("syntax-title", 0x0550ae, 0x82b8ff),
    ("syntax-attribute", 0x7d4e00, 0xf0c674),
    ("syntax-type", 0x0a7285, 0x6fd3d8),
];

/// Whether a picture is behind the app now.
fn there() -> bool {
    theme().color(VEIL).is_some()
}

/// What stands right on the app's ground is painted with: its colour, or nothing at all over a
/// picture, whose veil has that colour already.
pub(crate) fn ground() -> AdaptiveColor {
    if there() { theme().background.opacity(0.0) } else { theme().background }
}

/// The system's bar over a page with [`page_ground`] behind it: the page's colour, or hardly any over
/// a picture, which is behind the bar too.
pub(crate) fn bar_ground() -> AdaptiveColor {
    if there() { theme().background.opacity(BAR) } else { theme().background }
}

/// The page's colour over what is blurred behind a bar, `share` of it. Over a picture the veil has
/// done most of that already: as much again would leave a plain band across it.
pub(crate) fn blur_tint(share: f32) -> AdaptiveColor {
    theme().background.opacity(if there() { share * 0.3 } else { share })
}

/// A thin line that is there to be found, and quieter than words: over a picture it needs all of
/// their contrast.
pub(crate) fn faint_line() -> AdaptiveColor {
    let quiet = theme().muted_foreground;
    if there() { quiet } else { quiet.opacity(0.7) }
}

/// The ground of the list of sessions.
pub(crate) fn sidebar_ground() -> AdaptiveColor {
    let own = ink(Ink::Sidebar);
    if there() { own.opacity(SIDEBAR) } else { own }
}

/// `page` with the app's ground behind what it holds: the page's colour, and the picture chosen.
pub(crate) fn pictured(page: View) -> View {
    over_picture(page.relative(), "backdrop", || view().absolute().inset_0(), 0.0)
}

/// The same ground, to lie behind what a page of a stack holds: it is as large as the whole page, up
/// to the top of the screen, where what the page holds starts below the system's bar. The page starts
/// `from` points into the window, and shows the window's picture from there: pages side by side are
/// then one picture. On a computer it ends `above` the window's bottom.
pub(crate) fn page_ground(from: impl Fn() -> f32 + Copy + 'static, above: impl Fn() -> f32 + Copy + 'static) -> View {
    let whole = view().absolute().inset_0().pointer_events(PointerEvents::None);
    over_picture(whole, "page-backdrop", move || as_the_window(above).left(move || px(-from())), 0.0)
}

/// The side panel, `panel`, with the same behind it. It ends where the safe area does on the right,
/// and its picture where the window does: the two are then one picture, however wide the panel is.
/// On a computer it ends `above` the window's bottom.
pub(crate) fn pictured_panel(panel: View, above: impl Fn() -> f32 + Copy + 'static) -> View {
    let place = move || as_the_window(above).right(|| px(-safe_area().right.0));
    over_picture(panel, "panel-backdrop", place, PANEL)
}

/// As high up and as large as the window's picture, in a part of the window that shows its share of
/// it. On a computer such a part starts somewhere below the window's bar, and ends `above` the
/// window's bottom. On a phone or a tablet it starts at the window's top, and may end above the
/// keyboard.
fn as_the_window(above: impl Fn() -> f32 + Copy + 'static) -> View {
    let place = view().absolute().style_with(|s| s.w(window().width).h(window().height));
    if is_desktop() { place.bottom(move || px(-above())) } else { place.top(px(0.0)) }
}

/// `page` over the picture, which fills what `place` makes, under the veil and `tint` of the page's colour.
fn over_picture(page: View, id: &'static str, place: impl Fn() -> View + 'static, tint: f32) -> View {
    let picture = computed(move || chosen_backdrop().map(|chosen| chosen.picture.to_string_lossy().into_owned()));
    let behind = dynamic(move || {
        let Some(picture) = picture.get() else { return view().into_element() };
        view()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .pointer_events(PointerEvents::None)
            .test_id(id)
            .child(
                place()
                    .test_id("backdrop-picture")
                    .child(image(ImageSrc::from(picture)).size_full().object_fit(ResizeMode::Cover)),
            )
            .child(view().absolute().inset_0().bg(|| role(VEIL, theme().background)))
            .when(tint > 0.0, |s| s.child(view().absolute().inset_0().bg(move || theme().background.opacity(tint))))
            .into_element()
    });
    page.bg(crate::ui::paint::BACKGROUND).child(behind)
}

/// `under` with `share` of it given up to `over`, as a screen shows one through the other.
fn through(under: Hsla, over: Hsla, share: f32) -> Hsla {
    let (under, over) = (under.to_rgb(), over.to_rgb());
    let part = |under: f32, over: f32| under * (1.0 - share) + over * share;
    Rgba { r: part(under.r, over.r), g: part(under.g, over.g), b: part(under.b, over.b), a: 1.0 }.into()
}

/// What may be behind words where `share` of a picture shows: its lightest and darkest spots, on
/// the page and in the list.
fn grounds(page: Hsla, sidebar: Hsla, share: f32) -> [Hsla; 4] {
    let [light, dark] = [white(), black()].map(|spot| through(page, spot, share));
    [light, dark, through(light, sidebar, SIDEBAR), through(dark, sidebar, SIDEBAR)]
}

/// The contrast words need over a picture in the colours of `palette`.
fn needed(palette: Palette) -> f32 {
    if palette == Palette::HighContrast { HIGH } else { READABLE }
}

/// The most of a picture that leaves `text` with the contrast it `needs`, wherever it is.
fn most(text: Hsla, page: Hsla, sidebar: Hsla, needs: f32) -> f32 {
    let reads = |share: f32| grounds(page, sidebar, share).iter().all(|behind| text.contrast_ratio(*behind) >= needs);
    (0..=90).rev().map(|share| share as f32 / 100.0).find(|share| reads(*share)).unwrap_or(0.0)
}

/// `theme`, in the colours of `palette`, over a picture of which `shows` in a hundred of the most it
/// may shows.
pub(super) fn over_a_picture(mut theme: Theme, palette: Palette, shows: u8) -> Theme {
    let needs = needed(palette);
    let (text, page) = (theme.foreground, theme.background);
    let sidebar = theme.color("sidebar").unwrap_or(page);
    let shows = f32::from(shows.min(100)) / 100.0;
    let share = |text, page, sidebar| most(text, page, sidebar, needs) * shows;
    let light = share(text.light, page.light, sidebar.light);
    let dark = share(text.dark, page.dark, sidebar.dark);
    let (on_light, on_dark) = (grounds(page.light, sidebar.light, light), grounds(page.dark, sidebar.dark, dark));
    let behind: Vec<_> = on_light.into_iter().zip(on_dark).map(|(light, dark)| AdaptiveColor { light, dark }).collect();
    for name in ["muted-foreground", "live", "link", "ring", "success", "destructive", "attention-ink"] {
        if let Some(color) = theme.color(name) {
            theme.set_color(name, readable_against(color, text, &behind, needs));
        }
    }
    for (name, light, dark) in CODE {
        let color = theme.color(name).unwrap_or(AdaptiveColor::rgb(light, dark));
        theme.set_color(name, readable_against(color, text, &behind, needs));
    }
    let veil = AdaptiveColor { light: page.light.opacity(1.0 - light), dark: page.dark.opacity(1.0 - dark) };
    theme.set_color(VEIL, veil);
    theme
}

#[cfg(test)]
mod tests {
    use super::{
        super::{base_theme_for, palettes::painted},
        *,
    };

    #[test]
    fn words_can_be_read_over_any_picture() {
        for palette in Palette::ALL {
            for shows in [1, 60, 100] {
                let theme = over_a_picture(painted(base_theme_for(false), palette), palette, shows);
                let veil = theme.color(VEIL).unwrap();
                let sidebar = theme.color("sidebar").unwrap();
                for side in [|color: AdaptiveColor| color.light, |color: AdaptiveColor| color.dark] {
                    let share = 1.0 - side(veil).a;
                    assert!(share > 0.0, "something of the picture shows in {palette:?}");
                    for behind in grounds(side(theme.background), side(sidebar), share) {
                        let words = ["foreground", "muted-foreground", "live", "link", "destructive", "success"];
                        for name in words.into_iter().chain(CODE.map(|(name, ..)| name)) {
                            let ratio = side(theme.color(name).unwrap()).contrast_ratio(behind);
                            assert!(ratio >= needed(palette) - 0.02, "{name} in {palette:?} at {shows}: {ratio}");
                        }
                    }
                }
            }
        }
    }
}
