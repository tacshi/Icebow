//! What stands for a plugin: a service's logo for Icebow's own plugins, or a glyph.

use icebow_proto::{BuiltInPlugin, PluginSourceKind, PluginSummary};
use nsh_core::prelude::*;

use super::{Icon, ProviderLogo, icon, provider_badge};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Glyph(Icon),
    Logo(ProviderLogo),
}

impl From<Icon> for Mark {
    fn from(glyph: Icon) -> Self {
        Self::Glyph(glyph)
    }
}

impl Mark {
    /// The logo is only for a plugin installed from Icebow's own copy: any other can take the same id
    /// and would pass for the service's. The source says so on older hosts too, unlike `built_in`.
    pub fn of_plugin(plugin: &PluginSummary) -> Self {
        let glyph = Self::Glyph(Icon::of_plugin(plugin.icon));
        if plugin.source.kind == PluginSourceKind::BuiltIn { Self::logo_or(&plugin.id, glyph) } else { glyph }
    }

    pub fn of_built_in(plugin: &BuiltInPlugin) -> Self {
        Self::logo_or(&plugin.id, Self::Glyph(Icon::of_plugin(plugin.icon)))
    }

    fn logo_or(id: &str, glyph: Self) -> Self {
        ProviderLogo::for_plugin(id).map_or(glyph, Self::Logo)
    }
}

pub fn mark(mark: Mark, size: f32) -> View {
    let slot = view().size(px(size)).flex_shrink_0();
    match mark {
        Mark::Glyph(glyph) => slot.child(icon(glyph, size)),
        Mark::Logo(logo) => slot.overflow_hidden().rounded(px(size * 0.25)).child(provider_badge(logo, size)),
    }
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
        assert_eq!(Mark::of_plugin(&plugin("linear", "built_in", "board")), Mark::Logo(ProviderLogo::Linear));
        for source in ["local_dir", "git_hub", "remote_url", "custom", "mcp", "a_later_kind"] {
            assert_eq!(
                Mark::of_plugin(&plugin("linear", source, "board")),
                Mark::Glyph(Icon::Board),
                "a plugin from {source} that took the id"
            );
        }
    }

    #[test]
    fn a_plugin_without_a_logo_is_its_own_icon() {
        assert_eq!(Mark::of_plugin(&plugin("mobile-ota", "built_in", "bolt")), Mark::Glyph(Icon::Bolt));
        assert_eq!(Mark::of_plugin(&plugin("mine", "custom", "chart")), Mark::Glyph(Icon::Chart));
        assert_eq!(Mark::of_plugin(&plugin("mine", "custom", "a_later_icon")), Mark::Glyph(Icon::Plug));
    }

    #[test]
    fn a_plugin_of_an_older_host_is_a_plug() {
        let mut told = serde_json::to_value(plugin("mine", "custom", "chart")).unwrap();
        told.as_object_mut().unwrap().remove("icon");
        let plugin: PluginSummary = serde_json::from_value(told).unwrap();
        assert_eq!(plugin.icon, PluginIcon::Plug);
    }
}
