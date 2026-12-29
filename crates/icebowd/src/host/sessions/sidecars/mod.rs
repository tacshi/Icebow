//! Session-bound `@provider` sidecars and general session Teams & shared Boards.

mod local;
mod remote;
mod team;

pub(super) use team::{Wakes, team_start_moment};
