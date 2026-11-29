//! A device's view of its hosts (`docs/architecture.md`). It draws nothing.
//!
//! A kept connection to a host, on this machine or elsewhere over the link, and the sessions list
//! it fills; one thing asked of the host on this machine and answered; a file sent to a host
//! ahead of what is said; pairing with one more host; and the saving of a file a session handed
//! over. The cache of surface packages arrives
//! later.

mod client;
mod fetch;
mod join;
mod link;
mod once;
mod pair;
mod sessions;

pub use client::{Client, Host};
pub use fetch::{address, asked_by, save};
pub use join::{Joined, join};
pub use link::{By, Link, Step, Update};
pub use once::{ask_once, attach, describe};
pub use sessions::{Heard, Sessions};
