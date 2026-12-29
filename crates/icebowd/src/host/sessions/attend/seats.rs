//! One agent at a time in a session: an agent has the session's seat until its process is gone, and
//! the next one waits for that, so that no two work in the same folders side by side.

use std::{
    collections::HashMap,
    future::Future,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use icebow_proto::SessionId;
use tokio::{
    sync::oneshot::{self, error::TryRecvError},
    time::timeout,
};

use crate::agent::CANCEL_GRACE;

/// How long an agent keeps the next one waiting at most: as long as it has to stop by itself, and a
/// moment to be gone. Then it is ended.
const LEAVES_WITHIN: Duration = CANCEL_GRACE.saturating_add(Duration::from_secs(2));
/// How long one that is ended is waited for: it is gone at once, unless it blocks its thread.
const ENDS_WITHIN: Duration = Duration::from_secs(2);

/// The seats of the sessions, each as its last agent has it.
#[derive(Default)]
pub(in crate::host::sessions) struct Seats(Mutex<HashMap<SessionId, Seated>>);

/// An agent in a session's seat, as the next one sees it. Dropping this ends the agent.
struct Seated {
    gone: oneshot::Receiver<()>,
    stays: oneshot::Sender<()>,
}

/// The seat of a session, for the agent that is started in it.
pub(in crate::host::sessions) struct Seat {
    before: Option<Seated>,
    leaves: oneshot::Sender<()>,
    ended: oneshot::Receiver<()>,
}

impl Seats {
    /// The seat of `session` for its next agent, which has it once the one before is gone.
    pub(in crate::host::sessions) fn next(&self, session: &SessionId) -> Seat {
        let (leaves, gone) = oneshot::channel();
        let (stays, ended) = oneshot::channel();
        let mut seats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        seats.retain(|_, seated| matches!(seated.gone.try_recv(), Err(TryRecvError::Empty)));
        let before = seats.insert(session.clone(), Seated { gone, stays });
        Seat { before, leaves, ended }
    }
}

impl Seat {
    /// Whether another agent has it still.
    pub(in crate::host::sessions) fn is_taken(&self) -> bool {
        self.before.is_some()
    }

    /// Waits for the agent before to be gone, then does `work`: all this agent does in the session.
    /// The next agent ends it when it is overdue.
    pub(in crate::host::sessions) async fn hold(self, work: impl Future<Output = ()>) {
        let Self { before, leaves, ended } = self;
        let turn = async {
            if let Some(before) = before {
                before.leave().await;
            }
            work.await;
        };
        tokio::select! {
            () = turn => {}
            _ = ended => {}
        }
        // Only now, with all it ran dropped, is it gone.
        drop(leaves);
    }
}

impl Seated {
    async fn leave(mut self) {
        if timeout(LEAVES_WITHIN, &mut self.gone).await.is_err() {
            drop(self.stays);
            let _ = timeout(ENDS_WITHIN, self.gone).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::time::{Instant, sleep};

    use super::*;

    /// What the agents did, and how many seconds after the first began.
    #[derive(Clone)]
    struct Log(Instant, Arc<Mutex<Vec<(&'static str, u64)>>>);

    impl Log {
        fn new() -> Self {
            Self(Instant::now(), Arc::default())
        }

        fn note(&self, what: &'static str) {
            self.1.lock().unwrap().push((what, self.0.elapsed().as_secs()));
        }

        fn all(&self) -> Vec<(&'static str, u64)> {
            self.1.lock().unwrap().clone()
        }
    }

    /// Notes that an agent is gone, as its process is once what ran it is dropped.
    struct Process(Log, &'static str);

    impl Drop for Process {
        fn drop(&mut self) {
            self.0.note(self.1);
        }
    }

    fn agent(log: &Log, begins: &'static str, goes: &'static str, secs: u64) -> impl Future<Output = ()> + use<> {
        let log = log.clone();
        async move {
            log.note(begins);
            let _process = Process(log.clone(), goes);
            sleep(Duration::from_secs(secs)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_next_agent_begins_once_the_one_before_is_gone() {
        let (seats, session, log) = (Seats::default(), SessionId("s".into()), Log::new());
        let first = seats.next(&session);
        assert!(!first.is_taken());
        let first = tokio::spawn(first.hold(agent(&log, "first", "first gone", 4)));
        let second = seats.next(&session);
        assert!(second.is_taken());
        assert!(!seats.next(&SessionId("other".into())).is_taken(), "each session has a seat of its own");
        second.hold(agent(&log, "second", "second gone", 1)).await;
        first.await.unwrap();
        assert_eq!(log.all(), [("first", 0), ("first gone", 4), ("second", 4), ("second gone", 5)]);
        assert!(!seats.next(&session).is_taken(), "an agent that is gone keeps no one waiting");
    }

    #[tokio::test(start_paused = true)]
    async fn an_agent_that_does_not_go_is_ended_for_the_next_one_and_the_one_after_waits_for_both() {
        let (seats, session, log) = (Seats::default(), SessionId("s".into()), Log::new());
        let first = tokio::spawn(seats.next(&session).hold(agent(&log, "first", "first gone", 3600)));
        let second = tokio::spawn(seats.next(&session).hold(agent(&log, "second", "second gone", 1)));
        sleep(Duration::from_secs(3)).await;
        seats.next(&session).hold(agent(&log, "third", "third gone", 0)).await;
        first.await.unwrap();
        second.await.unwrap();
        let late = LEAVES_WITHIN.as_secs();
        let expected = [
            ("first", 0),
            ("first gone", late),
            ("second", late),
            ("second gone", late + 1),
            ("third", late + 1),
            ("third gone", late + 1),
        ];
        assert_eq!(log.all(), expected);
    }
}
