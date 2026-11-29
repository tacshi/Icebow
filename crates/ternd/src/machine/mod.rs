//! The computer the host runs on, as its system offers it to the host: how the host keeps
//! running there with nobody at a terminal (`service`), the editors it opens what a session
//! changed in (`editors`), and what the system allows the agents it starts (`permissions`).
//! None of it knows of sessions or devices: the host above uses it, and it uses nothing of the
//! host's.

pub(crate) mod editors;
pub(crate) mod permissions;
pub(crate) mod service;
