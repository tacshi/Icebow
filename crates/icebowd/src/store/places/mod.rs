//! Where sessions work: the projects on this host, and the folders and worktrees of each session.

mod folders;
mod preparing;
mod projects;
mod told;
mod worktrees;

pub(in crate::store) use self::projects::Seen;
#[cfg(test)]
pub(in crate::store) use self::worktrees::RawMadePlace;
pub(crate) use self::{folders::Kept, preparing::PendingPrepare, projects::Repository, worktrees::MadePlace};
