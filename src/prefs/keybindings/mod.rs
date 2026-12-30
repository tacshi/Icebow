//! Customizable button and card keybinding system for Icebow (keyboard, generalized spatial
//! navigation, and pluggable input extensions).

pub(crate) mod binding;
mod catalog;
mod dispatch;
mod layer;
mod macos_beep;
pub(crate) mod spatial;
pub(crate) mod store;

pub(crate) use binding::{Binding, recorded_binding};
pub(crate) use catalog::{ActionGroup, ActionId, PluginPresetSpec, Preset};
pub(crate) use dispatch::{
    CardHandlers, CardPriority, ExternalMicProvider, InputPluginIcon, InputPluginSpec, Keybindings, LastInput,
    PaneActive, current_keybindings, enable_hardware_input, floating_scope, focus_scope, hardware_input_enabled,
};
pub(crate) use layer::{KeysOf, OverlayKeys};
pub(crate) use spatial::{NavAction, NavDirection, NavHandlers, NavMode, NavPriority, NavZone, current_focus_scope};
pub(crate) use store::BadgeMode;
#[cfg(test)]
pub(crate) use store::KeybindingsConfig;
