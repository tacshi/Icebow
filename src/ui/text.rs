//! Type (DESIGN.md, "Type"): three typefaces the app ships, five sizes and two weights. Screens
//! name a step, never a number.

use nsh_base::theme;
use nsh_core::{element::FontAsset, prelude::*};

use super::tokens::{self, Corner};

/// The wordmark, sheet titles and headings.
const DISPLAY: FontAsset = asset!("fonts/bricolage-grotesque/BricolageGrotesque.ttf");
/// The terminal, commands and paths.
const MONO: FontAsset = asset!("fonts/jetbrains-mono/JetBrainsMono.ttf");

/// A step of the type scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    /// The open Work's title where it has a pane to itself: 20pt semibold.
    Head,
    /// A Work's title in a phone's list, where a thumb picks the row: 16pt semibold.
    Title,
    /// Reading text: 14pt.
    Body,
    /// A step, a button's label: 13pt.
    Step,
    /// Times, captions, small labels: 12pt.
    Meta,
    /// Project lines and chip captions: 11pt.
    Micro,
}

impl Type {
    fn size(self) -> f32 {
        match self {
            Type::Head => 20.0,
            Type::Title => 16.0,
            Type::Body => 14.0,
            Type::Step => 13.0,
            Type::Meta => 12.0,
            Type::Micro => 11.0,
        }
    }
}

/// Where a folder is, on one line under its name: small, in the code face, and quiet.
pub fn path_line(path: impl IntoReactive<SharedString>) -> Text {
    mono(path, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)
}

/// Text at a step of the scale, in the interface's face: the theme's `font-sans`.
pub fn label(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    let content = text(content).text_size(px(step.size()));
    if matches!(step, Type::Title | Type::Head) { content.font_weight(FontWeight::SEMIBOLD) } else { content }
}

/// Text in the monospace face: commands and paths.
pub fn mono(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    text(content).text_size(px(step.size())).font_family(|| theme().font_mono.clone().unwrap_or(MONO.family.into()))
}

/// A command or a path, set apart on a tile. A person can select it.
pub fn code_tile(content: impl IntoReactive<SharedString>) -> View {
    view()
        .px_2p5()
        .py_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(mono(content, Type::Meta).selectable(true))
}

/// Words taken from somewhere else: something a Work showed, that a question is about. Two
/// lines at most, with a bar at their edge.
pub fn quoted(content: impl IntoReactive<SharedString>) -> View {
    view()
        .border_l(px(3.0))
        .border_color(|| theme().border)
        .pl_2p5()
        .child(label(content, Type::Step).number_of_lines(2_u32).text_color(|| theme().muted_foreground))
}

/// The name of a key, on a small tile: what to press.
pub fn keycap(name: &'static str) -> View {
    view()
        .h(px(22.0))
        .px_1p5()
        .flex_shrink_0()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .child(mono(name, Type::Micro).text_color(|| theme().muted_foreground))
}

/// A heading in the display face: the wordmark, a sheet's title.
pub fn heading(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_size(px(22.0)).font_weight(FontWeight::BOLD).font_family(DISPLAY.family)
}

#[cfg(test)]
mod tests {
    use nsh_base::Theme;

    use super::*;

    /// The theme names faces by family, and a file registers under the family inside it. If the
    /// two drift apart, text falls back to the system's face and nothing else says so.
    #[test]
    fn the_theme_names_the_faces_the_app_ships() {
        const SANS: FontAsset = asset!("fonts/geist/Geist.ttf");
        let theme = Theme::from_json(include_str!("../../theme.json")).unwrap();
        assert_eq!(theme.font_sans.as_deref(), Some(SANS.family));
        assert_eq!(theme.font_mono.as_deref(), Some(MONO.family));
        assert_eq!(DISPLAY.family, "Bricolage Grotesque");
    }
}
