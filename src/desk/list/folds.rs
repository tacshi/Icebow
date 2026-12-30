//! Which rows of the session list are unfolded, to list the sessions started from them.

use super::order::{SessionKey, at_work, needs_you};
use crate::desk::{Desk, Listed};

impl Desk {
    /// Whether the row of `root` lists `children`, the sessions started from it: as the person last
    /// left it, or else while one of them works, needs them, or is on screen.
    pub(crate) fn is_unfolded<'a>(&self, root: &SessionKey, children: impl IntoIterator<Item = &'a Listed>) -> bool {
        let mut children = children.into_iter().peekable();
        if children.peek().is_none() {
            return false;
        }
        let wanted = |Listed { host, session }: &Listed| {
            needs_you(session)
                || at_work(session)
                || self.has_active_sidecars(*host, &session.id)
                || self.is_open(host, &session.id)
                || self.stage.is_beside(host, &session.id)
        };
        self.thread_folds.with(|folds| folds.get(root).copied()).unwrap_or_else(|| children.any(wanted))
    }

    /// Lightweight variant of [`Self::is_unfolded`] using precomputed `any_child_active` so callers
    /// do not need to retain full cloned [`Listed`] summaries on each sidebar thread.
    pub(crate) fn is_unfolded_light<'a>(
        &self,
        root: &SessionKey,
        any_child_active: bool,
        children: impl IntoIterator<Item = (crate::host::Host, &'a icebow_proto::SessionId)>,
    ) -> bool {
        let mut children = children.into_iter().peekable();
        if children.peek().is_none() {
            return false;
        }
        self.thread_folds.with(|folds| folds.get(root).copied()).unwrap_or_else(|| {
            any_child_active || children.any(|(host, id)| self.is_open(&host, id) || self.stage.is_beside(&host, id))
        })
    }

    /// Unfolds the row of `root`, or folds it, and keeps it so.
    pub(crate) fn set_unfolded(&self, root: SessionKey, unfolded: bool) {
        self.thread_folds.update(|folds| {
            folds.insert(root, unfolded);
        });
    }
}
