//! Customizable button and card keybinding system for Alton (keyboard, HID TV remotes, and
//! native desktop game console controllers).

pub(crate) mod binding;
mod catalog;
mod dispatch;
mod gamepad;
mod macos_beep;
pub(crate) mod store;

pub(crate) use binding::{Binding, GlyphStyle, key_event_to_binding};
#[cfg(test)]
pub(crate) use binding::{PadButton, PadChord};
pub(crate) use catalog::{ActionGroup, ActionId, Preset};
pub(crate) use dispatch::{CardHandlers, CardPriority, Keybindings, current_keybindings};
#[cfg(test)]
pub(crate) use gamepad::GamepadInfo;
pub(crate) use store::BadgeMode;
#[cfg(test)]
pub(crate) use store::KeybindingsConfig;
