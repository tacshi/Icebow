//! Which results a session that asked for them already has, so each reaches it once.
//!
//! What a team member's turn came to can reach its parent in three ways: as the answer of the
//! errand the parent waits for, as a message the member sent it, or by the team's board waking it.
//! The first two are noted here, and the board wakes the parent only when neither did it.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};

use icebow_proto::{Item, SessionId, TurnReport};
use tokio::sync::watch;

use crate::store::{Timed, now_ms};

/// How long an errand may take to end after the turn it waits for did: it brings files back first.
const ENDS_WITHIN: Duration = Duration::from_secs(8);
/// How long a session that works may take to ask for a finished errand's answer: agents wait for
/// one in short spells, and think between them.
const ASKS_WITHIN: Duration = Duration::from_secs(12);

/// An errand's answer, on its way to the session that asked for it.
pub(crate) struct Awaited {
    asker: SessionId,
    /// The session it sends a message to, rather than starting one.
    to: Option<SessionId>,
    now: watch::Sender<Stand>,
    /// When the message to `to` was sent, once it was.
    sent: Mutex<Option<u64>>,
    told: Arc<Mutex<HashMap<SessionId, Told>>>,
}

#[derive(Default)]
struct Stand {
    /// The session that answers, and the turn it answers in.
    from: Option<(SessionId, u64)>,
    /// Once it ended: whether it brought an answer.
    ended: Option<bool>,
    /// The agent that asked was given how it ended.
    given: bool,
}

impl Awaited {
    /// What was asked reached the other session, or waits in its queue, which it goes through even
    /// after it was stopped: a message is told from here on.
    pub(crate) fn taken(&self) {
        if let Some(to) = &self.to {
            let at = now_ms() as u64;
            *lock(&self.sent) = Some(at);
            lock(&self.told).insert(self.asker.clone(), Told { to: to.clone(), at });
        }
    }

    pub(crate) fn answers_in(&self, session: &SessionId, turn: u64) {
        self.now.send_if_modified(|stand| {
            let from = Some((session.clone(), turn));
            let moved = stand.from != from;
            stand.from = from;
            moved
        });
    }

    /// It ended, with the other session's `answer` unless it failed.
    pub(crate) fn ended(&self, answer: Option<&str>) {
        if let Some(to) = &self.to {
            let sent = *lock(&self.sent);
            let untold = |last: &Told| match answer {
                // Asked something back: what the asker says next is news to the other.
                Some(answer) => last.to == *to && answer.contains('?'),
                // Never heard. What the asker told it since then, it was told.
                None => last.to == *to && sent == Some(last.at),
            };
            let mut told = lock(&self.told);
            if told.get(&self.asker).is_some_and(untold) {
                told.remove(&self.asker);
            }
        }
        self.now.send_modify(|stand| stand.ended = Some(answer.is_some()));
    }

    pub(crate) fn given(&self) {
        self.now.send_modify(|stand| stand.given = true);
    }

    fn is_for(&self, asker: &SessionId, report: &TurnReport) -> bool {
        let now = self.now.borrow();
        self.asker == *asker
            && now.from.as_ref().is_some_and(|(session, turn)| *session == report.session && *turn == report.turn)
    }

    /// Whether the asker was given what `report` tells, or is within a moment.
    async fn gave(&self, report: &TurnReport, asker_works: bool) -> bool {
        let mut now = self.now.subscribe();
        drop(tokio::time::timeout(ENDS_WITHIN, now.wait_for(|stand| stand.ended.is_some())).await);
        let patience = if asker_works { ASKS_WITHIN } else { Duration::ZERO };
        drop(tokio::time::timeout(patience, now.wait_for(|stand| stand.given)).await);
        let now = self.now.borrow();
        // An errand that failed says so, which is all there is to tell of a turn that failed.
        now.given && (now.ended == Some(true) || report.failed)
    }
}

/// The last message a session sent another, and when.
struct Told {
    to: SessionId,
    at: u64,
}

#[derive(Default)]
pub(in crate::host) struct Returns {
    awaited: Mutex<Vec<Weak<Awaited>>>,
    told: Arc<Mutex<HashMap<SessionId, Told>>>,
    /// The last turn of each team member that was reported.
    reported: Mutex<HashMap<SessionId, u64>>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Returns {
    /// Follows an errand of `asker`: a message `to` a session, or one that starts another.
    pub(in crate::host) fn awaits(&self, asker: &SessionId, to: Option<&SessionId>) -> Arc<Awaited> {
        let made = Arc::new(Awaited {
            asker: asker.clone(),
            to: to.cloned(),
            now: watch::channel(Stand::default()).0,
            sent: Mutex::default(),
            told: self.told.clone(),
        });
        let mut awaited = lock(&self.awaited);
        awaited.retain(|known| known.strong_count() > 0);
        awaited.push(Arc::downgrade(&made));
        made
    }

    /// Whether an errand of `asker` gave it what `report` tells.
    pub(in crate::host) async fn gave(&self, asker: &SessionId, report: &TurnReport, asker_works: bool) -> bool {
        let those: Vec<Arc<Awaited>> =
            lock(&self.awaited).iter().filter_map(Weak::upgrade).filter(|one| one.is_for(asker, report)).collect();
        for one in those {
            if one.gave(report, asker_works).await {
                return true;
            }
        }
        false
    }

    /// The agent of `from` just told `to` something.
    pub(in crate::host) fn told(&self, from: &SessionId, to: &SessionId) {
        lock(&self.told).insert(from.clone(), Told { to: to.clone(), at: now_ms() as u64 });
    }

    /// Whether telling `to` was the last work `from` did in the turn that `timeline` ends with:
    /// what it did after that, `to` does not know of.
    pub(in crate::host) fn told_last(&self, from: &SessionId, to: &SessionId, timeline: &[Timed]) -> bool {
        let told_at = match lock(&self.told).get(from) {
            Some(told) if told.to == *to => told.at,
            _ => return false,
        };
        let step = |timed: &Timed| match &timed.item {
            Item::Step { detail: Some(detail), .. } if !detail.id.is_empty() => Some(detail.id.clone()),
            _ => None,
        };
        let (before, since): (Vec<&Timed>, Vec<&Timed>) = timeline.iter().partition(|timed| timed.at <= told_at);
        let begun: HashSet<String> = before.into_iter().filter_map(step).collect();
        !since.into_iter().any(|timed| {
            matches!(timed.item, Item::Said { .. } | Item::Spawned { .. })
                || step(timed).is_some_and(|step| !begun.contains(&step))
        })
    }

    /// Whether `turn` of `member` is still to be reported; it counts as reported from here on.
    pub(in crate::host) fn claim(&self, member: &SessionId, turn: u64) -> bool {
        let mut reported = lock(&self.reported);
        let last = reported.entry(member.clone()).or_insert(0);
        let new = turn > *last;
        *last = turn.max(*last);
        new
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Seq, StepDetail};

    use super::*;

    fn id(name: &str) -> SessionId {
        SessionId(name.into())
    }

    fn report(turn: u64) -> TurnReport {
        TurnReport { session: id("child"), turn, failed: false }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_the_parent_was_given_is_not_told_again() {
        let returns = Returns::default();
        let errand = returns.awaits(&id("parent"), None);
        errand.answers_in(&id("child"), 2);
        errand.ended(Some("Done"));
        assert!(!returns.gave(&id("parent"), &report(2), false).await, "nobody asked for it yet");
        errand.given();
        assert!(returns.gave(&id("parent"), &report(2), false).await);
        assert!(!returns.gave(&id("parent"), &report(3), true).await, "another turn's result is news");
        assert!(!returns.gave(&id("someone"), &report(2), true).await, "another session was not told");
    }

    #[tokio::test(start_paused = true)]
    async fn a_parent_between_two_waits_is_given_the_time_to_ask_again() {
        let returns = Returns::default();
        let errand = returns.awaits(&id("parent"), None);
        errand.answers_in(&id("child"), 1);
        let asks = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            errand.ended(Some("Done"));
            tokio::time::sleep(Duration::from_secs(5)).await;
            errand.given();
        };
        let (parent, report) = (id("parent"), report(1));
        assert!(tokio::join!(returns.gave(&parent, &report, true), asks).0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_errand_that_lost_its_answer_told_only_of_a_failure() {
        let returns = Returns::default();
        let errand = returns.awaits(&id("parent"), None);
        errand.answers_in(&id("child"), 1);
        errand.ended(None);
        errand.given();
        assert!(!returns.gave(&id("parent"), &report(1), true).await);
        assert!(returns.gave(&id("parent"), &TurnReport { failed: true, ..report(1) }, true).await);
    }

    #[test]
    fn telling_the_parent_counts_only_as_the_last_thing_done() {
        let step = |after: i64, call: &str| {
            let detail = StepDetail { id: call.into(), ..StepDetail::default() };
            let item = Item::Step { text: call.into(), moment: false, detail: Some(detail) };
            Timed { seq: Seq(1), at: (now_ms() + after * 1000) as u64, item }
        };
        let returns = Returns::default();
        let told = |timeline: &[Timed]| returns.told_last(&id("child"), &id("parent"), timeline);
        let worked = [step(-2, "edit"), step(-1, "tell"), step(1, "tell")];
        assert!(!told(&worked), "it told nobody yet");

        let message = returns.awaits(&id("child"), Some(&id("parent")));
        message.taken();
        assert!(told(&worked), "the call that told it ends after it");
        assert!(!told(&[step(-1, "tell"), step(1, "test")]), "it worked on after that");
        assert!(!returns.told_last(&id("child"), &id("someone"), &worked));
        message.ended(Some("Thanks."));
        assert!(told(&worked));
        message.ended(Some("Which branch is it on?"));
        assert!(!told(&worked), "its next words answer that");

        message.taken();
        message.ended(None);
        assert!(!told(&worked), "it never got there");

        returns.told(&id("child"), &id("parent"));
        assert!(told(&worked));
        let spawned = Item::Spawned {
            child: id("grandchild"),
            computer: String::new(),
            here: true,
            agent: String::new(),
            model: String::new(),
            effort: String::new(),
            swapped_from: String::new(),
            asked: String::new(),
        };
        let spawned = Timed { seq: Seq(1), at: (now_ms() + 1000) as u64, item: spawned };
        assert!(!told(&[step(-1, "tell"), spawned]), "it handed on more work after that");
    }

    #[test]
    fn an_older_message_that_failed_does_not_undo_a_newer_one() {
        let returns = Returns::default();
        let told = || returns.told_last(&id("child"), &id("parent"), &[]);
        let older = returns.awaits(&id("child"), Some(&id("parent")));
        older.taken();
        std::thread::sleep(Duration::from_millis(5));
        let newer = returns.awaits(&id("child"), Some(&id("parent")));
        newer.taken();
        older.ended(None);
        assert!(told());
        newer.ended(None);
        assert!(!told());

        let aside = returns.awaits(&id("child"), Some(&id("someone")));
        aside.taken();
        returns.told(&id("child"), &id("parent"));
        aside.ended(Some("Who are you?"));
        assert!(told(), "another session asked that");
    }

    #[test]
    fn each_turn_is_reported_once() {
        let returns = Returns::default();
        assert!(returns.claim(&id("child"), 1));
        assert!(!returns.claim(&id("child"), 1));
        assert!(returns.claim(&id("child"), 3));
        assert!(!returns.claim(&id("child"), 2));
    }
}
