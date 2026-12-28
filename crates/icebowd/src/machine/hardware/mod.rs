//! What this computer is made of, and how much of it is free.

mod info;
mod resources;

pub(crate) use info::{detect_fast, enrich};
pub(crate) use resources::{ResourceSampler, on_battery};
