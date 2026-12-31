//! The processes running on this computer.

#[cfg(target_os = "macos")]
mod lineage;
mod running;
#[cfg(unix)]
mod unix;

#[cfg(target_os = "macos")]
pub(crate) use lineage::Lineage;
pub(crate) use running::Running;
#[cfg(unix)]
pub(crate) use unix::{Launch, Process};
