//! How many hold each of some sessions: an errand on its way for one, or a place in a team.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use icebow_proto::SessionId;

/// Those that hold each session by their numbers, in the order in which they came.
#[derive(Clone, Default)]
pub(in crate::host) struct Tally(Arc<Mutex<HashMap<SessionId, Vec<u64>>>>);

/// One of those that hold a session. Dropped, it lets go of that.
pub(crate) struct Tallied {
    tally: Tally,
    session: SessionId,
    number: u64,
}

impl Tally {
    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Vec<u64>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many hold `session` now.
    pub(in crate::host) fn of(&self, session: &SessionId) -> usize {
        self.lock().get(session).map_or(0, Vec::len)
    }

    /// Holds `session` after all that hold it now.
    pub(in crate::host) fn hold(&self, session: &SessionId) -> Tallied {
        let mut all = self.lock();
        let held = all.entry(session.clone()).or_default();
        let number = held.last().map_or(0, |last| last + 1);
        held.push(number);
        Tallied { tally: self.clone(), session: session.clone(), number }
    }
}

impl Tallied {
    /// How many that came before this one hold the session still.
    pub(in crate::host) fn before(&self) -> usize {
        let all = self.tally.lock();
        all.get(&self.session).map_or(0, |held| held.partition_point(|number| *number < self.number))
    }
}

impl Drop for Tallied {
    fn drop(&mut self) {
        let mut all = self.tally.lock();
        if let Some(held) = all.get_mut(&self.session) {
            held.retain(|number| *number != self.number);
            if held.is_empty() {
                all.remove(&self.session);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_held_until_all_let_go() {
        let (tally, session) = (Tally::default(), SessionId("one".into()));
        let (first, second) = (tally.hold(&session), tally.hold(&session));
        assert_eq!([first.before(), second.before()], [0, 1]);
        drop(first);
        let third = tally.hold(&session);
        assert_eq!([second.before(), third.before()], [0, 1]);
        drop(third);
        assert_eq!(tally.of(&session), 1);
        drop(second);
        assert_eq!(tally.of(&session), 0);
        assert!(tally.lock().is_empty());
    }
}
