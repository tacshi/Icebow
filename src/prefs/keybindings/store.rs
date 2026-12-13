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
    catalog::{ActionId, Preset},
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

/// What happens when the user releases the TV remote's voice/microphone button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemoteVoiceRelease {
    /// Land the transcript in the Line so the user can review and tap OK to send (or Back to discard).
    #[default]
    Confirm,
    /// Automatically send the transcript after a short 1.2 s cancelable countdown.
    AutoSend,
}

impl RemoteVoiceRelease {
    pub(crate) const ALL: [Self; 2] = [Self::Confirm, Self::AutoSend];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::AutoSend => "auto_send",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Confirm => "Confirm with OK",
            Self::AutoSend => "Auto-send",
        }
    }
}

/// How Alton behaves with a native HID TV remote while minimized or in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemoteBackgroundMode {
    /// Release HID capture cleanly while minimized/backgrounded so remote presses never interfere
    /// or trigger macOS alert beeps.
    #[default]
    Pause,
    /// Pause action dispatch while backgrounded, except tapping Power brings Alton back to front.
    WakeOnPower,
}

impl RemoteBackgroundMode {
    pub(crate) const ALL: [Self; 2] = [Self::Pause, Self::WakeOnPower];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::WakeOnPower => "wake_on_power",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause safely",
            Self::WakeOnPower => "Power wakes",
        }
    }
}

fn default_arrival_guard_ms() -> u64 {
    DEFAULT_ARRIVAL_GUARD_MS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct KeybindingsConfig {
    pub(crate) preset: Preset,
    pub(crate) badge_mode: BadgeMode,
    pub(crate) glyph_style: GlyphStyle,
    /// When enabled, arriving cards blur an empty composer so single-key remote/keyboard bindings
    /// work immediately without pressing Escape first.
    pub(crate) couch_mode: bool,
    /// Minimum milliseconds after a card mounts before commit actions (`card.primary`,
    /// `card.secondary`, `card.reject`, etc.) can fire, preventing accidental blind approvals.
    #[serde(default = "default_arrival_guard_ms")]
    pub(crate) arrival_guard_ms: u64,
    /// Seize supported BLE HID TV remotes exclusively while Alton is active so special buttons
    /// (such as Xiaomi's `F5` mic button) never leak stuck keys or trigger macOS alert beeps.
    #[serde(default = "default_true")]
    pub(crate) remote_exclusive: bool,
    /// Behavior when releasing the TV remote's voice button.
    #[serde(default)]
    pub(crate) remote_voice_release: RemoteVoiceRelease,
    /// Behavior with the native HID TV remote while Alton is minimized or backgrounded.
    #[serde(default)]
    pub(crate) remote_background_mode: RemoteBackgroundMode,
    /// Per-action override lists keyed by `ActionId::id()`. Missing entries inherit the preset.
    /// An empty `Vec` means the user explicitly unbound the action.
    pub(crate) overrides: HashMap<String, Vec<Binding>>,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Default,
            badge_mode: BadgeMode::Auto,
            glyph_style: GlyphStyle::Auto,
            couch_mode: false,
            arrival_guard_ms: DEFAULT_ARRIVAL_GUARD_MS,
            remote_exclusive: true,
            remote_voice_release: RemoteVoiceRelease::Confirm,
            remote_background_mode: RemoteBackgroundMode::Pause,
            overrides: HashMap::new(),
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

    /// Effective bindings for `action` on `os` (user override if present, otherwise preset default).
    pub(crate) fn bindings_for(&self, action: ActionId, os: Os) -> Vec<Binding> {
        match self.overrides.get(action.id()) {
            Some(custom) => custom.clone(),
            None => action.defaults(self.preset, os),
        }
    }

    /// Whether any action currently has a gamepad binding (from the active preset or overrides).
    pub(crate) fn has_any_gamepad_bindings(&self, os: Os) -> bool {
        ActionId::ALL.into_iter().any(|action| self.bindings_for(action, os).iter().any(Binding::is_gamepad))
    }

    /// Whether any action currently has a native HID remote binding (from the active preset or
    /// overrides).
    pub(crate) fn has_any_remote_bindings(&self, os: Os) -> bool {
        ActionId::ALL.into_iter().any(|action| self.bindings_for(action, os).iter().any(Binding::is_remote))
    }

    /// Whether `action` has been customized away from the active preset's defaults.
    pub(crate) fn is_customized(&self, action: ActionId) -> bool {
        self.overrides.contains_key(action.id())
    }

    /// Finds actions whose scope overlaps `target`'s scope and that already use `binding`.
    pub(crate) fn conflicts(&self, target: ActionId, binding: &Binding, os: Os) -> Vec<ActionId> {
        let scope = target.scope();
        ActionId::ALL
            .into_iter()
            .filter(|&other| {
                other != target
                    && scope.conflicts_with(other.scope())
                    && self.bindings_for(other, os).iter().any(|existing| existing.same_trigger(binding, os))
            })
            .collect()
    }

    /// Adds `binding` to `action` (deduplicated). If `replace_conflicts` is true, strips that
    /// trigger from conflicting actions in overlapping scopes.
    pub(crate) fn add_binding(&mut self, action: ActionId, binding: Binding, os: Os, replace_conflicts: bool) {
        if replace_conflicts {
            let conflicts = self.conflicts(action, &binding, os);
            for other in conflicts {
                self.remove_binding(other, &binding, os);
            }
        }
        let mut list = self.bindings_for(action, os);
        if !list.iter().any(|existing| existing.same_trigger(&binding, os)) {
            // Put newly bound trigger first so badges reflect the user's explicit choice.
            list.insert(0, binding);
        }
        self.set_bindings(action, list, os);
    }

    /// Removes `binding` from `action`.
    pub(crate) fn remove_binding(&mut self, action: ActionId, binding: &Binding, os: Os) {
        let mut list = self.bindings_for(action, os);
        list.retain(|existing| !existing.same_trigger(binding, os));
        self.set_bindings(action, list, os);
    }

    /// Replaces `action`'s bindings, pruning the override entry if it matches the preset default.
    pub(crate) fn set_bindings(&mut self, action: ActionId, list: Vec<Binding>, os: Os) {
        if list == action.defaults(self.preset, os) {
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
    pub(crate) fn apply_preset(&mut self, preset: Preset) {
        self.preset = preset;
        self.couch_mode = preset.default_couch_mode();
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
        cfg.add_binding(ActionId::CardPrimary, Binding::key("f9"), Os::Windows, false);
        cfg.add_binding(ActionId::NavGlance, Binding::pad(PadButton::Start), Os::Windows, false);
        cfg.badge_mode = BadgeMode::Always;
        cfg.couch_mode = true;
        cfg.write(&dir);

        let loaded = KeybindingsConfig::read(&dir);
        assert_eq!(loaded, cfg);
        assert!(loaded.is_customized(ActionId::CardPrimary));
        assert_eq!(loaded.bindings_for(ActionId::CardPrimary, Os::Windows)[0], Binding::key("f9"));

        let mut reset = loaded;
        reset.reset_action(ActionId::CardPrimary);
        assert!(!reset.is_customized(ActionId::CardPrimary));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_aware_conflict_detection_allows_card_and_global_sharing() {
        let mut cfg = KeybindingsConfig::default();
        cfg.apply_preset(Preset::Gamepad);
        // `pad:east` is bound to both CardReject (Card scope) and NavDismiss (Global scope):
        // different scopes should not conflict.
        assert!(cfg.conflicts(ActionId::CardReject, &Binding::pad(PadButton::East), Os::Windows).is_empty());
        // Binding `mod+n` (Global) to NavSettings (Global) should conflict with SessionNew (Global).
        let conflicts = cfg.conflicts(ActionId::NavSettings, &Binding::key("mod+n"), Os::Windows);
        assert_eq!(conflicts, vec![ActionId::SessionNew]);
    }
}
