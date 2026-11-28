//! A device's view of its hosts (`docs/architecture.md`). It draws nothing.
//!
//! A kept connection to a host, on this machine by its socket or elsewhere over the link, and
//! the Works list it fills. The cache of surface packages arrives later.

#[cfg(unix)]
mod client;
#[cfg(not(unix))]
#[path = "elsewhere.rs"]
mod client;
mod link;
mod works;

pub use client::{Client, Host};
pub use link::{By, Link, Step, Update};
pub use works::{Heard, Works};
