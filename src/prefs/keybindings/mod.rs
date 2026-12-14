//! Customizable button and card keybinding system for Alton (keyboard, HID TV remotes, and
//! native desktop game console controllers).

pub(crate) mod binding;
mod catalog;
mod dispatch;
mod gamepad;
mod macos_beep;
mod remote;
pub(crate) mod store;

pub(crate) use binding::{Binding, GlyphStyle, key_event_to_binding};
#[cfg(test)]
pub(crate) use binding::{PadButton, PadChord, RemoteButton, RemoteTrigger};
pub(crate) use catalog::{ActionGroup, ActionId, Preset};
pub(crate) use dispatch::{
    CardHandlers, CardPriority, Keybindings, RemoteMode, RemoteNavHandlers, RemoteNavPriority, RemoteNavZone,
    current_keybindings, current_remote_focus_scope, enable_hardware_input, hardware_input_enabled, remote_focus_scope,
};
#[cfg(test)]
pub(crate) use gamepad::GamepadInfo;
#[cfg(test)]
pub(crate) use remote::RemoteInfo;
#[cfg(test)]
pub(crate) use store::KeybindingsConfig;
pub(crate) use store::{BadgeMode, RemoteBackgroundMode, RemoteVoiceRelease};
