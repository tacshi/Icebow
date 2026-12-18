//! Customizable button and card keybinding system for Icebow (keyboard, native desktop game
//! console controllers, generalized spatial navigation, and pluggable input extensions).

pub(crate) mod binding;
mod catalog;
mod dispatch;
mod gamepad;
mod macos_beep;
pub(crate) mod spatial;
pub(crate) mod store;

pub(crate) use binding::{Binding, GlyphStyle, key_event_to_binding};
#[cfg(test)]
pub(crate) use binding::{PadButton, PadChord};
pub(crate) use catalog::{ActionGroup, ActionId, PluginPresetSpec, Preset};
pub(crate) use dispatch::{
    CardHandlers, CardPriority, ExternalMicProvider, InputPluginIcon, InputPluginSpec, Keybindings, LastInput,
    PaneActive, current_keybindings, enable_hardware_input, focus_scope, hardware_input_enabled,
};
#[cfg(test)]
pub(crate) use gamepad::GamepadInfo;
pub(crate) use spatial::{NavAction, NavDirection, NavHandlers, NavMode, NavPriority, NavZone, current_focus_scope};
pub(crate) use store::BadgeMode;
#[cfg(test)]
pub(crate) use store::KeybindingsConfig;
