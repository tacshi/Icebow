//! What a session has at a forge: the pull requests and issues linked to it, and the checks of what it
//! pushed.

mod ci;
mod github;

pub(crate) use self::github::PrWatchRecord;

/// What a session says under its title, and offers to do next, of something that failed at a forge.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Failed<'a> {
    pub says: &'a str,
    pub next: &'a str,
}
