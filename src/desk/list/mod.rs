//! What the list of sessions shows, and in which order: those in their groups, or those a search
//! finds.

mod folds;
pub(crate) mod moving;
pub(crate) mod order;
mod search;
pub(crate) mod settling;

pub(super) use search::Searching;
#[cfg(test)]
pub(super) use search::{about, found_in, search_words};
