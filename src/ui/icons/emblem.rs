//! What stands for a plugin: a service's logo for Icebow's own plugins, or a glyph.

use icebow_proto::{BuiltInPlugin, PluginDockItem, PluginSummary};
use nsh_core::prelude::*;

use super::{Icon, ProviderLogo, icon, logo_tile};
use crate::ui::tokens::{paint, tile_radius};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emblem {
    Glyph(Icon),
    Logo(ProviderLogo),
}

impl From<Icon> for Emblem {
    fn from(glyph: Icon) -> Self {
        Self::Glyph(glyph)
    }
}

impl Emblem {
    /// The logo is only for Icebow's own copy: any other plugin can take the same id and would pass
    /// for the service's.
    pub fn of_plugin(plugin: &PluginSummary) -> Self {
        Self::of_part(plugin, Icon::of_plugin(plugin.icon))
    }

    /// `item` is one of `plugin`'s own, and names its own glyph.
    pub fn of_dock(plugin: &PluginSummary, item: &PluginDockItem) -> Self {
        Self::of_part(plugin, Icon::of_plugin(item.icon))
    }

    fn of_part(plugin: &PluginSummary, glyph: Icon) -> Self {
        let glyph = Self::Glyph(glyph);
        if plugin.is_built_in() { Self::logo_or(&plugin.id, glyph) } else { glyph }
    }

    pub fn of_built_in(plugin: &BuiltInPlugin) -> Self {
        Self::logo_or(&plugin.id, Self::Glyph(Icon::of_plugin(plugin.icon)))
    }

    fn logo_or(id: &str, glyph: Self) -> Self {
        ProviderLogo::for_plugin(id).map_or(glyph, Self::Logo)
    }

    pub fn logo(self) -> Option<ProviderLogo> {
        match self {
            Self::Glyph(_) => None,
            Self::Logo(logo) => Some(logo),
        }
    }

    /// Concise human display name for a plugin: short brand name for built-in service plugins
    /// (`Discord`, `Slack`, `Linear`), custom manifest `name` for third-party plugins, falling back
    /// to humanized id.
    pub fn plugin_display_name(plugin: &PluginSummary) -> SharedString {
        if plugin.is_built_in() && ProviderLogo::for_plugin(&plugin.id).is_some() {
            return SharedString::from(icebow_proto::plugin_short_name(&plugin.id));
        }
        let name = plugin.name.trim();
        if !name.is_empty() {
            SharedString::from(name.to_owned())
        } else {
            SharedString::from(icebow_proto::plugin_short_name(&plugin.id))
        }
    }

    /// A glyph takes the text colour around it; a logo keeps its own.
    pub fn drawn(self, size: f32) -> AnyElement {
        match self {
            Self::Glyph(glyph) => icon(glyph, size).into_element(),
            Self::Logo(logo) => logo_tile(logo, size).into_element(),
        }
    }

    /// Draws the emblem on a square rounded tile of `side`, matching project tiles in session rows
    /// and navigation bars.
    pub fn tile(self, side: f32) -> View {
        match self {
            Self::Logo(logo) => logo_tile(logo, side),
            Self::Glyph(glyph) => view()
                .size(px(side))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(tile_radius(side))
                .bg(paint::MUTED)
                .text_color(paint::MUTED_FG)
                .child(icon(glyph, (side * 0.68).max(10.0))),
        }
    }
}

/// The emblem `of` gives, following its changes, in the muted colour of a row's leading glyph.
pub fn emblem_of(of: impl Fn() -> Emblem + 'static, size: f32) -> View {
    emblem_of_inner(Box::new(of), size)
}

fn emblem_of_inner(of: Box<dyn Fn() -> Emblem>, size: f32) -> View {
    let of = computed(of);
    view()
        .size(px(size))
        .flex_shrink_0()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(dynamic(move || of.get().drawn(size)))
}

#[cfg(test)]
mod tests {
    use icebow_proto::PluginIcon;

    use super::*;

    fn plugin(id: &str, source: &str, icon: &str) -> PluginSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "version": "0.1.0", "enabled": true, "built_in": true, "icon": icon,
            "source": { "kind": source },
        }))
        .unwrap()
    }

    #[test]
    fn a_service_logo_is_only_for_icebows_own_plugin() {
        assert_eq!(Emblem::of_plugin(&plugin("linear", "built_in", "board")), Emblem::Logo(ProviderLogo::Linear));
        for source in ["local_dir", "git_hub", "remote_url", "custom", "mcp", "a_later_kind"] {
            assert_eq!(
                Emblem::of_plugin(&plugin("linear", source, "board")),
                Emblem::Glyph(Icon::Board),
                "a plugin from {source} that took the id"
            );
        }
    }

    #[test]
    fn a_dock_button_wears_the_logo_of_icebows_own_plugin_or_the_glyph_it_names() {
        let item = |icon: &str| -> PluginDockItem {
            serde_json::from_value(serde_json::json!({
                "plugin": "p", "id": "board", "label": "Board", "icon": icon, "canvas": "board",
            }))
            .unwrap()
        };
        let linear = Emblem::of_dock(&plugin("linear", "built_in", "plug"), &item("board"));
        assert_eq!(linear, Emblem::Logo(ProviderLogo::Linear));
        assert_eq!(linear.logo(), Some(ProviderLogo::Linear));

        let copied = Emblem::of_dock(&plugin("linear", "custom", "plug"), &item("board"));
        assert_eq!(copied, Emblem::Glyph(Icon::Board), "a plugin from elsewhere that took the id");
        assert_eq!(copied.logo(), None);

        let tunnels = Emblem::of_dock(&plugin("preview-tunnel", "built_in", "plug"), &item("globe"));
        assert_eq!(tunnels, Emblem::Glyph(Icon::Globe), "its own glyph, not its plugin's");
    }

    #[test]
    fn a_plugin_without_a_logo_is_its_own_icon() {
        assert_eq!(Emblem::of_plugin(&plugin("mobile-ota", "built_in", "bolt")), Emblem::Glyph(Icon::Bolt));
        assert_eq!(Emblem::of_plugin(&plugin("mine", "custom", "chart")), Emblem::Glyph(Icon::Chart));
        assert_eq!(Emblem::of_plugin(&plugin("mine", "custom", "a_later_icon")), Emblem::Glyph(Icon::Plug));
    }

    #[test]
    fn a_plugin_of_an_older_host_is_a_plug() {
        let mut told = serde_json::to_value(plugin("mine", "custom", "chart")).unwrap();
        told.as_object_mut().unwrap().remove("icon");
        let plugin: PluginSummary = serde_json::from_value(told).unwrap();
        assert_eq!(plugin.icon, PluginIcon::Plug);
    }
}
