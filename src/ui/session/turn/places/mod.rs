//! The places of a conversation's messages, and the ways to go to one of them: from one to the next
//! that has some words, and by the marks of those the person sent.

mod finding;
mod marks;

use std::rc::Rc;

use nsh_core::prelude::*;

pub use finding::Finding;
pub use marks::Marks;

use crate::timeline::Block;

/// The place of the message the views below are part of, among all of the conversation's.
#[derive(Clone, Copy)]
pub(super) struct Place(pub usize);

/// Looks among `blocks` for what the ways to them here look for, and says the earliest place one of
/// them goes to, which has to be shown for that.
pub(super) fn gone_to(blocks: impl Fn() -> Rc<Vec<Block>> + 'static) -> impl Fn() -> Option<usize> + 'static {
    let finding = use_context::<Finding>();
    let marks = Marks::current();
    if let Some(finding) = finding {
        finding.follow(blocks);
    }
    move || {
        let found = finding.and_then(Finding::shown);
        let marked = marks.and_then(Marks::wanted);
        found.into_iter().chain(marked).min()
    }
}
