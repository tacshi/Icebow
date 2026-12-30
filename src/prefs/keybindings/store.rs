//! Atomic local persistence for user keybinding profiles, per-action overrides, and display
//! preferences (`keybindings.json`).

use std::{collections::HashMap, path::Path};

use icebow_ground::files::{self, Lasts};
use nsh_core::platform::Os;
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    binding::Binding,
    catalog::{ActionId, PluginPresetSpec, Preset},
};

const FILE_NAME: &str = "keybindings.json";
const DEFAULT_ARRIVAL_GUARD_MS: u64 = 300;

/// When inline shortcut badges appear on card buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BadgeMode {
    /// Show automatically when an input plugin is connected, a non-default preset is active, or
    /// the user recently triggered a shortcut or customized a binding.
    #[default]
    Auto,
    /// Always show bound keycap/plugin badges on card buttons.
    Always,
    /// Hide inline keycap badges on card buttons (tooltips and Settings still show them).
    Off,
}

impl BadgeMode {
    pub(crate) const ALL: [Self; 3] = [Self::Auto, Self::Always, Self::Off];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Off => "off",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    #[allow(dead_code)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Always => "Always",
            Self::Off => "Off",
        }
    }
}

fn default_arrival_guard_ms() -> u64 {
    DEFAULT_ARRIVAL_GUARD_MS
}

/// Deserializes per-action binding override lists while gracefully dropping obsolete trigger
/// formats (such as legacy `"pad:..."` bindings) instead of resetting the entire file.
fn deserialize_overrides<'de, D>(deserializer: D) -> Result<HashMap<String, Vec<Binding>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = HashMap::<String, Vec<String>>::deserialize(deserializer)?;
    let mut out = HashMap::with_capacity(raw.len());
    for (action_id, items) in raw {
        let mut parsed = Vec::with_capacity(items.len());
        let mut dropped_legacy = false;
        for item in items {
            let trimmed = item.trim();
            if trimmed.starts_with("pad:") {
                dropped_legacy = true;
                continue;
            }
            if let Ok(binding) = serde_json::from_value::<Binding>(serde_json::Value::String(item)) {
                parsed.push(binding);
            } else {
                dropped_legacy = true;
            }
        }
        if !parsed.is_empty() || !dropped_legacy {
            out.insert(action_id, parsed);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct KeybindingsConfig {
    pub(crate) preset: Preset,
    pub(crate) badge_mode: BadgeMode,
    /// When enabled, arriving cards blur an empty composer so single-key shortcuts work
    /// immediately without pressing Escape first.
    pub(crate) couch_mode: bool,
    /// Minimum milliseconds after a card mounts before commit actions (`card.primary`,
    /// `card.secondary`, `card.reject`, etc.) can fire, preventing accidental blind approvals.
    #[serde(default = "default_arrival_guard_ms")]
    pub(crate) arrival_guard_ms: u64,
    /// Per-action override lists keyed by `ActionId::id()`. Missing entries inherit the preset.
    /// An empty `Vec` means the user explicitly unbound the action.
    #[serde(default, deserialize_with = "deserialize_overrides")]
    pub(crate) overrides: HashMap<String, Vec<Binding>>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Default,
            badge_mode: BadgeMode::Auto,
            couch_mode: false,
            arrival_guard_ms: DEFAULT_ARRIVAL_GUARD_MS,
            overrides: HashMap::new(),
        }
    }
}

impl KeybindingsConfig {
    pub(crate) fn read(folder: &Path) -> Self {
        let kept = files::read(&folder.join(FILE_NAME)).ok();
        kept.and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default()
    }

    pub(crate) fn write(&self, folder: &Path) {
        let Ok(mut body) = serde_json::to_string_pretty(self) else {
            return;
        };
        body.push('\n');
        let _ = files::keep(&folder.join(FILE_NAME), body.as_bytes(), Lasts::ForGood);
    }

    /// Effective bindings for `action` on `os` (user override if present, otherwise preset default).
    pub(crate) fn bindings_for(&self, action: ActionId, os: Os, plugin_presets: &[PluginPresetSpec]) -> Vec<Binding> {
        match self.overrides.get(action.id()) {
            Some(custom) => custom.clone(),
            None => action.defaults(&self.preset, os, plugin_presets),
        }
    }

    /// Whether any action currently has a binding under plugin namespace `namespace`.
    pub(crate) fn has_any_plugin_bindings(&self, namespace: &str, os: Os, plugin_presets: &[PluginPresetSpec]) -> bool {
        ActionId::ALL.into_iter().any(|action| {
            self.bindings_for(action, os, plugin_presets).iter().any(|b| b.is_plugin_namespace(namespace))
        })
    }

    /// Whether `action` has been customized away from the active preset's defaults.
    pub(crate) fn is_customized(&self, action: ActionId) -> bool {
        self.overrides.contains_key(action.id())
    }

    /// Finds actions whose scope overlaps `target`'s scope and that already use `binding`.
    pub(crate) fn conflicts(
        &self,
        target: ActionId,
        binding: &Binding,
        os: Os,
        plugin_presets: &[PluginPresetSpec],
    ) -> Vec<ActionId> {
        let scope = target.scope();
        ActionId::ALL
            .into_iter()
            .filter(|&other| {
                other != target
                    && scope.conflicts_with(other.scope())
                    && self
                        .bindings_for(other, os, plugin_presets)
                        .iter()
                        .any(|existing| existing.same_trigger(binding, os))
            })
            .collect()
    }

    /// Adds `binding` to `action` (deduplicated). If `replace_conflicts` is true, strips that
    /// trigger from conflicting actions in overlapping scopes.
    pub(crate) fn add_binding(
        &mut self,
        action: ActionId,
        binding: Binding,
        os: Os,
        replace_conflicts: bool,
        plugin_presets: &[PluginPresetSpec],
    ) {
        if replace_conflicts {
            let conflicts = self.conflicts(action, &binding, os, plugin_presets);
            for other in conflicts {
                self.remove_binding(other, &binding, os, plugin_presets);
            }
        }
        let mut list = self.bindings_for(action, os, plugin_presets);
        if !list.iter().any(|existing| existing.same_trigger(&binding, os)) {
            list.insert(0, binding);
        }
        self.set_bindings(action, list, os, plugin_presets);
    }

    /// Removes `binding` from `action`.
    pub(crate) fn remove_binding(
        &mut self,
        action: ActionId,
        binding: &Binding,
        os: Os,
        plugin_presets: &[PluginPresetSpec],
    ) {
        let mut list = self.bindings_for(action, os, plugin_presets);
        list.retain(|existing| !existing.same_trigger(binding, os));
        self.set_bindings(action, list, os, plugin_presets);
    }

    /// Replaces `action`'s bindings unless one of them would now be another action's too: gives back
    /// that one and whose it is.
    pub(crate) fn give_bindings(
        &mut self,
        action: ActionId,
        list: Vec<Binding>,
        os: Os,
        plugin_presets: &[PluginPresetSpec],
    ) -> Result<(), (Binding, ActionId)> {
        let usual = action.defaults(&self.preset, os, plugin_presets);
        let now = self.bindings_for(action, os, plugin_presets);
        for binding in list.iter().filter(|binding| !usual.contains(binding) && !now.contains(binding)) {
            if let Some(other) = self.conflicts(action, binding, os, plugin_presets).first() {
                return Err((binding.clone(), *other));
            }
        }
        self.set_bindings(action, list, os, plugin_presets);
        Ok(())
    }

    /// Replaces `action`'s bindings, pruning the override entry if it matches the preset default.
    pub(crate) fn set_bindings(
        &mut self,
        action: ActionId,
        list: Vec<Binding>,
        os: Os,
        plugin_presets: &[PluginPresetSpec],
    ) {
        if list == action.defaults(&self.preset, os, plugin_presets) {
            self.overrides.remove(action.id());
        } else {
            self.overrides.insert(action.id().to_owned(), list);
        }
    }

    /// Resets a single action back to the active preset's defaults.
    pub(crate) fn reset_action(&mut self, action: ActionId) {
        self.overrides.remove(action.id());
    }

    /// Switches preset, clearing overrides and applying the preset's recommended couch mode.
    pub(crate) fn apply_preset(&mut self, preset: Preset, plugin_presets: &[PluginPresetSpec]) {
        self.couch_mode = preset.default_couch_mode(plugin_presets);
        self.preset = preset;
        self.overrides.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_overrides_and_prunes_defaults() {
        let dir = std::env::temp_dir().join(format!("icebow-kb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = KeybindingsConfig::default();
        cfg.add_binding(ActionId::CardPrimary, Binding::key("f9"), Os::Windows, false, &[]);
        cfg.add_binding(ActionId::NavGlance, Binding::plugin("remote:home"), Os::Windows, false, &[]);
        cfg.badge_mode = BadgeMode::Always;
        cfg.couch_mode = true;
        cfg.write(&dir);

        let loaded = KeybindingsConfig::read(&dir);
        assert_eq!(loaded, cfg);
        assert!(loaded.is_customized(ActionId::CardPrimary));
        assert_eq!(loaded.bindings_for(ActionId::CardPrimary, Os::Windows, &[])[0], Binding::key("f9"));

        let mut reset = loaded;
        reset.reset_action(ActionId::CardPrimary);
        assert!(!reset.is_customized(ActionId::CardPrimary));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_gamepad_config_migrates_cleanly() {
        let raw = r#"{
            "preset": "gamepad",
            "glyph_style": "playstation",
            "badge_mode": "always",
            "overrides": {
                "card.primary": ["pad:south", "f9"],
                "nav.glance": ["pad:start"]
            }
        }"#;
        let loaded: KeybindingsConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(loaded.preset, Preset::Default);
        assert_eq!(loaded.badge_mode, BadgeMode::Always);
        assert_eq!(loaded.overrides.get("card.primary"), Some(&vec![Binding::key("f9")]));
        assert!(!loaded.overrides.contains_key("nav.glance"));
    }

    #[test]
    fn scope_aware_conflict_detection_allows_card_and_global_sharing() {
        let mut cfg = KeybindingsConfig::default();
        cfg.add_binding(ActionId::CardReject, Binding::key("escape"), Os::Windows, false, &[]);
        assert!(cfg.conflicts(ActionId::CardReject, &Binding::key("escape"), Os::Windows, &[]).is_empty());
        let conflicts = cfg.conflicts(ActionId::NavSettings, &Binding::key("mod+n"), Os::Windows, &[]);
        assert_eq!(conflicts, vec![ActionId::SessionNew]);
    }
}
