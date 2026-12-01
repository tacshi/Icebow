//! Done sessions whose work waits to land. A session settles by itself once all it left on a
//! branch of its own is in its trunk, here or merged on GitHub. Its trunk here is looked at every
//! minute; GitHub is asked every half minute while a pull request of the work is open and new,
//! every ten minutes otherwise, and at once when a turn ends or the person comes to Gannet.

use std::{
    collections::HashMap,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gannet_proto::SessionId;
use tokio::{sync::Notify, time::Instant};

use super::shared::Shared;
use crate::{
    agent,
    files::{Branch, BranchPr},
    store::Landing,
};

const HERE_EVERY: Duration = Duration::from_secs(60);
const GITHUB_EVERY: Duration = Duration::from_secs(10 * 60);
const OPEN_EVERY: Duration = Duration::from_secs(30);
const OPEN_FOR: Duration = Duration::from_secs(60 * 60);
const LOOKED_EVERY: Duration = Duration::from_secs(10);

/// The watch over done sessions' work, and what wakes it before its time. It tells when work
/// landed; settling the session is its host's.
pub(super) struct Landings {
    shared: Arc<Shared>,
    wake: Arc<Notify>,
    looked: AtomicBool,
}

impl Landings {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { shared, wake: Arc::new(Notify::new()), looked: AtomicBool::new(false) })
    }

    /// A turn ended: what it left may have landed already, merged by its agent.
    pub(super) fn turn_ended(&self) {
        self.wake.notify_one();
    }

    /// The person came to Gannet on a device, perhaps from merging on GitHub: it is asked again now.
    pub(super) fn looked_at(&self) {
        self.looked.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    /// Has each done session settled, with `settle`, once its work lands, for as long as the host
    /// keeps this watch.
    pub(super) fn watch(self: &Arc<Self>, settle: impl Fn(&SessionId) + Send + 'static) {
        let landings: Weak<Self> = Arc::downgrade(self);
        let wake = Arc::clone(&self.wake);
        tokio::spawn(async move {
            let mut watched: HashMap<SessionId, Watched> = HashMap::new();
            loop {
                let (looked, waiting) = {
                    let Some(landings) = landings.upgrade() else { return };
                    (landings.looked.swap(false, Ordering::AcqRel), landings.waiting())
                };
                watched.retain(|session, _| waiting.iter().any(|(known, _)| known == session));
                for (session, left) in waiting {
                    let now = Instant::now();
                    let Some(github) = watched.get(&session).map_or(Some(true), |known| known.due(now, looked)) else {
                        continue;
                    };
                    match look(&left, github).await {
                        Looked::Landed => {
                            watched.remove(&session);
                            settle(&session);
                        }
                        Looked::Waiting { open } => {
                            watched.entry(session).or_insert_with(|| Watched::new(now)).looked(now, open);
                        }
                    }
                }
                let latest = Instant::now() + HERE_EVERY;
                let next = watched.values().map(Watched::next).min().map_or(latest, |next| next.min(latest));
                tokio::select! {
                    () = tokio::time::sleep_until(next) => {}
                    () = wake.notified() => {}
                }
            }
        });
    }

    /// The done sessions whose work waits to land, none running in their background, each with
    /// what it left on a branch of its own.
    fn waiting(&self) -> Vec<(SessionId, Vec<Landing>)> {
        let store = self.shared.store();
        let waiting = store.unsettled().unwrap_or_default().into_iter().filter(|session| {
            let summary = store.summary(session).ok().flatten();
            summary.is_some_and(|known| !known.tasks.iter().any(|task| agent::live(task.state)))
        });
        let landings = |session: SessionId| Some((session.clone(), store.landings(&session).ok()?));
        waiting.filter_map(landings).filter(|(_, landings)| !landings.is_empty()).collect()
    }
}

/// What one look found of a session's work: all of it landed, or some still waiting, with a pull
/// request of it open on GitHub or not (known only when GitHub answered).
enum Looked {
    Landed,
    Waiting { open: Option<bool> },
}

async fn look(left: &[Landing], github: bool) -> Looked {
    for landing in left {
        let branch = Branch { name: landing.branch.clone(), head: landing.head.clone() };
        if branch.landed_here(&landing.path).await {
            continue;
        }
        let pr = if github { BranchPr::of(&landing.path, &landing.branch).await } else { None };
        match pr {
            Some(pr) if branch.merged_in(&landing.path, &pr).await => {}
            Some(BranchPr::Open { .. }) => return Looked::Waiting { open: Some(true) },
            Some(_) => return Looked::Waiting { open: Some(false) },
            None => return Looked::Waiting { open: None },
        }
    }
    if left.is_empty() { Looked::Waiting { open: None } } else { Looked::Landed }
}

/// When a session's work was last looked for here and on GitHub, and since when GitHub has said a
/// pull request of it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Watched {
    here: Instant,
    github: Instant,
    open_since: Option<Instant>,
}

impl Watched {
    fn new(now: Instant) -> Watched {
        Watched { here: now, github: now, open_since: None }
    }

    /// What is due at `now`: nothing, or a look here with GitHub asked too or not. The person
    /// coming to Gannet has GitHub asked unless it was moments ago.
    fn due(&self, now: Instant, looked: bool) -> Option<bool> {
        let github = now >= self.next_github() || (looked && now >= self.github + LOOKED_EVERY);
        (github || now >= self.here + HERE_EVERY).then_some(github)
    }

    fn next_github(&self) -> Instant {
        let fresh = self.open_since.is_some_and(|since| self.github < since + OPEN_FOR);
        self.github + if fresh { OPEN_EVERY } else { GITHUB_EVERY }
    }

    fn next(&self) -> Instant {
        (self.here + HERE_EVERY).min(self.next_github())
    }

    /// A look at `now`, which asked GitHub when `open` says whether a pull request is open.
    fn looked(&mut self, now: Instant, open: Option<bool>) {
        self.here = now;
        if let Some(open) = open {
            self.github = now;
            self.open_since = if open { self.open_since.or(Some(now)) } else { None };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn an_open_pull_request_is_asked_about_every_half_minute_for_an_hour_and_rarely_after() {
        let start = Instant::now();
        let mut watched = Watched::new(start);
        watched.looked(start, Some(true));
        assert_eq!(watched.due(start + 29 * SECOND, false), None);
        assert_eq!(watched.due(start + OPEN_EVERY, false), Some(true));
        let mut at = start;
        while at < start + OPEN_FOR {
            at += OPEN_EVERY;
            watched.looked(at, Some(true));
        }
        assert_eq!(watched.due(at + OPEN_EVERY, false), None, "after an hour GitHub is asked rarely");
        assert_eq!(watched.due(at + HERE_EVERY, false), Some(false), "while here is looked at each minute");
        assert_eq!(watched.due(at + GITHUB_EVERY, false), Some(true));
        watched.looked(at, Some(false));
        assert_eq!(watched.next(), at + HERE_EVERY);
        assert_eq!(watched.due(at + HERE_EVERY, false), Some(false), "with none open, GitHub waits ten minutes");
    }

    #[test]
    fn coming_to_gannet_asks_github_at_once_unless_it_was_asked_moments_ago() {
        let start = Instant::now();
        let mut watched = Watched::new(start);
        watched.looked(start, Some(false));
        assert_eq!(watched.due(start + 2 * SECOND, true), None, "asked moments ago");
        assert_eq!(watched.due(start + LOOKED_EVERY, true), Some(true));
        assert_eq!(watched.due(start + LOOKED_EVERY, false), None);
    }
}
