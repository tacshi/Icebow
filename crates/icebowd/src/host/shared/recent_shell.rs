//! The shell events told lately, so a device that comes back with the cursor it last heard is told
//! only what changed since, not every session again.

use std::{collections::BTreeMap, sync::Mutex};

use icebow_proto::{Event, Seq};

/// How many events are remembered; a device that missed more is sent a whole snapshot.
const KEPT: usize = 512;

#[derive(Default)]
pub(super) struct RecentShell {
    told: Mutex<BTreeMap<Seq, Event>>,
}

impl RecentShell {
    pub(super) fn keep(&self, event: &Event) {
        if matches!(event, Event::Snapshot { .. }) {
            return;
        }
        let mut told = self.lock();
        told.insert(event.seq(), event.clone());
        while told.len() > KEPT {
            told.pop_first();
        }
    }

    /// Every event after `cursor` up to `top`, when none of them is missing.
    pub(super) fn since(&self, cursor: Seq, top: Seq) -> Option<Vec<Event>> {
        if cursor >= top {
            return (cursor == top).then(Vec::new);
        }
        let told = self.lock();
        let mut expected = cursor.next();
        let mut events = Vec::new();
        for (seq, event) in told.range(expected..=top) {
            if *seq != expected {
                return None;
            }
            events.push(event.clone());
            expected = expected.next();
        }
        (expected == top.next()).then_some(events)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Seq, Event>> {
        self.told.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::SessionId;

    use super::*;

    fn gone(seq: u64) -> Event {
        Event::Gone { seq: Seq(seq), id: SessionId(format!("w{seq}")) }
    }

    fn recent(seqs: impl IntoIterator<Item = u64>) -> RecentShell {
        let recent = RecentShell::default();
        for seq in seqs {
            recent.keep(&gone(seq));
        }
        recent
    }

    #[test]
    fn what_changed_since_a_cursor_is_told_in_order() {
        let recent = recent([3, 1, 2, 4]);
        assert_eq!(recent.since(Seq(1), Seq(4)), Some(vec![gone(2), gone(3), gone(4)]));
        assert_eq!(recent.since(Seq(4), Seq(4)), Some(Vec::new()));
    }

    #[test]
    fn a_missing_event_means_a_snapshot() {
        let recent = recent([1, 2, 4]);
        assert_eq!(recent.since(Seq(1), Seq(4)), None, "3 is missing");
        assert_eq!(recent.since(Seq(1), Seq(5)), None, "5 was not told yet");
        assert_eq!(recent.since(Seq(6), Seq(4)), None, "a cursor from another store");
    }

    #[test]
    fn only_the_latest_are_remembered() {
        let recent = recent(1..=(KEPT as u64 + 10));
        assert_eq!(recent.since(Seq(1), Seq(20)), None);
        let top = KEPT as u64 + 10;
        assert_eq!(recent.since(Seq(top - 2), Seq(top)).map(|events| events.len()), Some(2));
    }

    #[test]
    fn a_snapshot_is_not_kept() {
        let recent = RecentShell::default();
        recent.keep(&Event::Snapshot { seq: Seq(1), sessions: Vec::new(), projects: Vec::new() });
        assert_eq!(recent.since(Seq(0), Seq(1)), None);
    }
}
