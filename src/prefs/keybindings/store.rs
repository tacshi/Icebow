//! Atomic local persistence for user keybinding profiles, per-action overrides, and display
//! preferences (`keybindings.json`).

use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use nsh_core::platform::Os;
use serde::{Deserialize, Serialize};

use super::{
    binding::{Binding, GlyphStyle},
    catalog::{ActionId, PluginPresetSpec, Preset},
};

const FILE_NAME: &str = "keybindings.json";
const DEFAULT_ARRIVAL_GUARD_MS: u64 = 300;

/// When inline shortcut/controller badges appear on card buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BadgeMode {
    /// Show automatically when a controller is connected, a non-default preset is active, or the
    /// user recently triggered a shortcut or customized a binding.
    #[default]
    Auto,
    /// Always show bound keycap/controller badges on card buttons.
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

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Always => "Always",
            Self::Off => "Off",
        }
    }
}

/// Legacy TV-remote settings read once from pre-plugin `keybindings.json` files so existing
/// TV Remote users auto-migrate into the `tv-remote` built-in plugin without losing preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LegacyTvRemoteConfig {
    pub(crate) exclusive_capture: Option<bool>,
    pub(crate) voice_release: Option<String>,
    pub(crate) background_mode: Option<String>,
}

fn default_arrival_guard_ms() -> u64 {
    DEFAULT_ARRIVAL_GUARD_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct KeybindingsConfig {
    pub(crate) preset: Preset,
    pub(crate) badge_mode: BadgeMode,
    pub(crate) glyph_style: GlyphStyle,
    /// When enabled, arriving cards blur an empty composer so single-key shortcuts work
    /// immediately without pressing Escape first.
    pub(crate) couch_mode: bool,
    /// Minimum milliseconds after a card mounts before commit actions (`card.primary`,
    /// `card.secondary`, `card.reject`, etc.) can fire, preventing accidental blind approvals.
    #[serde(default = "default_arrival_guard_ms")]
    pub(crate) arrival_guard_ms: u64,
    /// Per-action override lists keyed by `ActionId::id()`. Missing entries inherit the preset.
    /// An empty `Vec` means the user explicitly unbound the action.
    pub(crate) overrides: HashMap<String, Vec<Binding>>,
    /// One-time migration marker ensuring pre-plugin TV remote users are auto-migrated once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) tv_remote_migrated: bool,
    /// Legacy pre-plugin fields read for one-time migration and never written back.
    #[serde(default, skip_serializing)]
    pub(crate) remote_exclusive: Option<bool>,
    #[serde(default, skip_serializing)]
    pub(crate) remote_voice_release: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) remote_background_mode: Option<String>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Default,
            badge_mode: BadgeMode::Auto,
            glyph_style: GlyphStyle::Auto,
            couch_mode: false,
            arrival_guard_ms: DEFAULT_ARRIVAL_GUARD_MS,
            overrides: HashMap::new(),
            tv_remote_migrated: false,
            remote_exclusive: None,
            remote_voice_release: None,
            remote_background_mode: None,
        }
    }
}

impl KeybindingsConfig {
    pub(crate) fn read(folder: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(folder.join(FILE_NAME)) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub(crate) fn write(&self, folder: &Path) {
        let _ = std::fs::create_dir_all(folder);
        let Ok(mut body) = serde_json::to_string_pretty(self) else {
            return;
        };
        body.push('\n');
        static NEXT_TMP: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let tmp = folder.join(format!("{FILE_NAME}.tmp.{}.{seq}", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(&tmp) {
            if std::io::Write::write_all(&mut file, body.as_bytes()).is_ok() {
                drop(file);
                let _ = std::fs::rename(&tmp, folder.join(FILE_NAME));
            } else {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    /// Returns legacy TV Remote settings if this config was actively configured for TV Remote
    /// prior to the plugin split and has not yet been migrated.
    pub(crate) fn pending_tv_remote_migration(&self) -> Option<LegacyTvRemoteConfig> {
        if self.tv_remote_migrated {
            return None;
        }
        let has_preset = self.preset == Preset::Plugin("tv_remote".to_owned());
        let has_remote_override =
            self.overrides.values().any(|list| list.iter().any(|b| b.is_plugin_namespace("remote")));
        let has_non_default_legacy = self.remote_exclusive == Some(false)
            || self.remote_voice_release.as_deref().is_some_and(|v| v != "confirm")
            || self.remote_background_mode.as_deref().is_some_and(|v| v != "pause");
        if has_preset || has_remote_override || has_non_default_legacy {
            Some(LegacyTvRemoteConfig {
                exclusive_capture: self.remote_exclusive,
                voice_release: self.remote_voice_release.clone(),
                background_mode: self.remote_background_mode.clone(),
            })
        } else {
            None
        }
    }

    pub(crate) fn mark_tv_remote_migrated(&mut self) {
        self.tv_remote_migrated = true;
        self.remote_exclusive = None;
        self.remote_voice_release = None;
        self.remote_background_mode = None;
    }

    /// Effective bindings for `action` on `os` (user override if present, otherwise preset default).
    pub(crate) fn bindings_for(&self, action: ActionId, os: Os, plugin_presets: &[PluginPresetSpec]) -> Vec<Binding> {
        match self.overrides.get(action.id()) {
            Some(custom) => custom.clone(),
            None => action.defaults(&self.preset, os, plugin_presets),
        }
    }

    /// Whether any action currently has a gamepad binding (from the active preset or overrides).
    pub(crate) fn has_any_gamepad_bindings(&self, os: Os, plugin_presets: &[PluginPresetSpec]) -> bool {
        ActionId::ALL
            .into_iter()
            .any(|action| self.bindings_for(action, os, plugin_presets).iter().any(Binding::is_gamepad))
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
    use crate::keybindings::binding::PadButton;

    #[test]
    fn persists_overrides_and_prunes_defaults() {
        let dir = std::env::temp_dir().join(format!("alton-kb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = KeybindingsConfig::default();
        cfg.add_binding(ActionId::CardPrimary, Binding::key("f9"), Os::Windows, false, &[]);
        cfg.add_binding(ActionId::NavGlance, Binding::pad(PadButton::Start), Os::Windows, false, &[]);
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
    fn scope_aware_conflict_detection_allows_card_and_global_sharing() {
        let mut cfg = KeybindingsConfig::default();
        cfg.apply_preset(Preset::Gamepad, &[]);
        assert!(cfg.conflicts(ActionId::CardReject, &Binding::pad(PadButton::East), Os::Windows, &[]).is_empty());
        let conflicts = cfg.conflicts(ActionId::NavSettings, &Binding::key("mod+n"), Os::Windows, &[]);
        assert_eq!(conflicts, vec![ActionId::SessionNew]);
    }

    #[test]
    fn detects_legacy_tv_remote_config_for_one_time_migration() {
        let legacy_json = r#"{
            "preset": "tv_remote",
            "remote_exclusive": false,
            "remote_voice_release": "auto_send",
            "remote_background_mode": "wake_on_power",
            "overrides": { "card.primary": ["remote:ok"] }
        }"#;
        let mut cfg: KeybindingsConfig = serde_json::from_str(legacy_json).unwrap();
        let pending = cfg.pending_tv_remote_migration().expect("should detect legacy TV remote config");
        assert_eq!(pending.exclusive_capture, Some(false));
        assert_eq!(pending.voice_release.as_deref(), Some("auto_send"));
        assert_eq!(pending.background_mode.as_deref(), Some("wake_on_power"));

        cfg.mark_tv_remote_migrated();
        assert!(cfg.pending_tv_remote_migration().is_none());
        let serialized = serde_json::to_string(&cfg).unwrap();
        assert!(!serialized.contains("remote_exclusive"));
        assert!(serialized.contains("\"tv_remote_migrated\":true"));
        assert!(serialized.contains("\"remote:ok\""));
    }
}
