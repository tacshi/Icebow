//! What this app keeps for the device it is on: its pages in Settings, and what agents read and change
//! of it.

mod asked;
mod fonts;
mod general;
mod shortcuts;
mod speech;

pub(crate) use asked::answer;
#[cfg(test)]
pub(super) use general::stop_hosting_warning;
pub(super) use general::{appearance, general};
pub(super) use shortcuts::shortcuts;
#[cfg(test)]
pub(super) use shortcuts::shortcuts_view;
