use crate::ui::room;
use nsh_base::theme;
use nsh_core::{
    desktop::MenuRole,
    element::{FontAsset, desktop::MenuItem},
    platform::Os,
    prelude::*,
};

const DISPLAY: FontAsset = asset!("fonts/archivo/Archivo.ttf");
const MONO: FontAsset = asset!("fonts/jetbrains-mono/JetBrainsMono.ttf");

pub const STRONG: FontWeight = if cfg!(target_os = "macos") { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Head,
    Title,
    Body,
    Step,
    Meta,
    Micro,
}

impl Type {
    pub(crate) fn size(self) -> f32 {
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

pub fn path_line(path: impl IntoReactive<SharedString>) -> Text {
    mono(path, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
}

pub fn label(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    let content = text(content).text_size(px(step.size()));
    if matches!(step, Type::Title | Type::Head) { content.font_weight(STRONG) } else { content }
}

pub(crate) fn mono_family() -> SharedString {
    theme().font_mono.clone().unwrap_or(MONO.family.into())
}

pub fn mono(content: impl IntoReactive<SharedString>, step: Type) -> Text {
    text(content).text_size(px(step.size())).font_family(mono_family)
}

/// The menu of a selection that offers `items`: after the system's Copy and Select All, which a menu
/// of the app's own replaces. The system's menu stays where there are none, and in browsers.
pub(crate) fn selection_menu(items: Vec<MenuItem>) -> Option<Vec<MenuItem>> {
    if items.is_empty() || os() == Os::Web {
        return None;
    }
    let system = [MenuItem::role(MenuRole::Copy), MenuItem::role(MenuRole::SelectAll), MenuItem::separator()];
    Some(system.into_iter().chain(items).collect())
}

pub fn code_tile(content: impl IntoReactive<SharedString>) -> View {
    view()
        .px_2p5()
        .py_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(mono(content, Type::Meta).selectable(true))
}

pub fn quoted(content: impl IntoReactive<SharedString>) -> View {
    view()
        .border_l(px(3.0))
        .border_color(crate::ui::paint::BORDER)
        .pl_2p5()
        .child(label(content, Type::Step).number_of_lines(2_u32).text_color(crate::ui::paint::MUTED_FG))
}

pub fn heading(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .style_with(|s| s.text_size(px(if room::compact() { 22.0 } else { 26.0 })))
        .font_weight(FontWeight::SEMIBOLD)
        .font_family(DISPLAY.family)
        .text_pretty()
}

pub fn printout(text: impl Fn() -> SharedString + 'static) -> impl IntoElement {
    scroll()
        .max_h(px(320.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(view().p_2p5().child(mono(text, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND)))
}

#[cfg(test)]
mod tests {
    use nsh_base::Theme;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[component]
    fn Menus() -> impl IntoElement {
        let items = |menu: Option<Vec<MenuItem>>| menu.map_or(0, |menu| menu.len());
        let (quoting, bare) = (selection_menu(vec![MenuItem::new("Quote")]), selection_menu(Vec::new()));
        text(format!("{} and {}", items(quoting), items(bare)))
    }

    #[test]
    fn a_selection_menu_keeps_the_systems_items_before_the_apps() -> Result<(), String> {
        let mut app = Headless::start(EngineConfig::new(Root::of::<Menus>())).map_err(|error| error.to_string())?;
        // Copy, Select All and a separator before Quote, and no menu of the app's own without items.
        app.wait_for("text:4 and 0")
    }

    #[test]
    fn the_theme_names_the_faces_the_app_ships() {
        const SANS: FontAsset = asset!("fonts/geist/Geist.ttf");
        let theme = Theme::from_json(include_str!("../../theme.json")).unwrap();
        assert_eq!(
            nsh_core::font_families(theme.font_sans.as_deref().unwrap()).next(),
            Some(nsh_core::FamilyName::Named(SANS.family)),
        );
        assert_eq!(
            nsh_core::font_families(theme.font_mono.as_deref().unwrap()).next(),
            Some(nsh_core::FamilyName::Named(MONO.family)),
        );
        assert_eq!(DISPLAY.family, "Archivo");
    }
}
