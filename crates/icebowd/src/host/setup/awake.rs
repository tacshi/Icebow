//! Keeping this computer awake: always, or for as long as its sessions have work under way.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use icebow_proto::{Event, KeepAwake, Seq, SessionId, SessionState, SessionSummary, TaskState};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

use super::{KEEP_AWAKE, KEEP_DISPLAY_AWAKE, now_ms};
use crate::{
    host::shared::{Change, Settings, Shared},
    machine::sleep::WakeLock,
    store::WakeKind,
};

/// How long a session that waits for the person keeps the computer awake: long enough to answer it from
/// a phone, and not all night.
const WAITS_MS: u64 = 15 * 60 * 1000;

pub(super) struct Awake {
    shared: Arc<Shared>,
    lock: WakeLock,
    followed: Mutex<Followed>,
}

/// What is known of the sessions.
enum Followed {
    /// Nothing, as the setting alone decides whether the computer is kept awake.
    Unasked,
    /// Nothing until they are looked through, at first or once a change of them was missed.
    Missed,
    Known(UnderWay),
}

impl Awake {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { shared, lock: WakeLock::new(), followed: Mutex::new(Followed::Missed) })
    }

    pub(super) fn wanted(&self) -> KeepAwake {
        self.setting(KEEP_AWAKE).and_then(|v| KeepAwake::parse(&v)).unwrap_or_default()
    }

    pub(super) fn wants_display(&self) -> bool {
        self.setting(KEEP_DISPLAY_AWAKE).is_some_and(|v| v == "true" || v == "1" || v == "on")
    }

    /// Whether the computer is kept awake now, and whether its display is.
    pub(super) fn now(&self) -> (bool, bool) {
        (self.lock.active(), self.lock.display_active())
    }

    fn setting(&self, key: &str) -> Option<String> {
        Settings::read(&self.shared, |settings| settings.get(key)).ok().flatten()
    }

    /// Keeps the computer awake or lets it sleep, by what is so now. Gives whether that changed
    /// anything, and how long it holds if nothing else happens.
    pub(super) fn settle(&self) -> (bool, Option<Duration>) {
        let wanted = self.wanted();
        let (want, until) = if wanted == KeepAwake::WhileBusy {
            self.is_under_way()
        } else {
            *self.followed() = Followed::Unasked;
            (wanted == KeepAwake::Always, None)
        };
        let changed = self.lock.set(want, self.wants_display());
        (changed, until.into_iter().chain(self.lock.display_recheck()).min())
    }

    fn followed(&self) -> MutexGuard<'_, Followed> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_under_way(&self) -> (bool, Option<Duration>) {
        let mut followed = self.followed();
        if !matches!(*followed, Followed::Known(_)) {
            *followed = match self.shared.store().open_wake_sessions() {
                Ok((from, open)) => Followed::Known(UnderWay::from_open(from, open)),
                Err(_) => Followed::Missed,
            };
        }
        match &*followed {
            Followed::Known(under_way) => under_way.holds(now_ms()),
            _ => (false, None),
        }
    }

    /// Notes what `event` tells of a session. Gives whether that can change what is wanted.
    fn note(&self, event: &Event) -> bool {
        match &mut *self.followed() {
            Followed::Unasked => false,
            Followed::Missed => true,
            Followed::Known(under_way) => under_way.note(event),
        }
    }

    /// Follows the sessions and the settings from now on.
    pub(super) fn watch(self: &Arc<Self>) {
        let mut heard = self.shared.listen();
        let awake = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(this) = awake.upgrade() else { return };
                let Ok((changed, holds)) = tokio::task::spawn_blocking(move || this.settle()).await else { return };
                // The next news of settings is then no more than this, or another comes after it.
                let mut own = changed;
                if changed && let Some(this) = awake.upgrade() {
                    this.shared.tell(Change::Settings);
                }
                let until = holds.map(|holds| Instant::now() + holds);
                loop {
                    let change = tokio::select! {
                        () = async {
                            match until {
                                Some(until) => tokio::time::sleep_until(until).await,
                                None => std::future::pending().await,
                            }
                        } => break,
                        change = heard.recv() => change,
                    };
                    let Some(this) = awake.upgrade() else { return };
                    match change {
                        Ok(Change::Shell(event)) if this.note(&event) => break,
                        Ok(Change::Settings) if !std::mem::take(&mut own) => break,
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => {
                            *this.followed() = Followed::Missed;
                            break;
                        }
                        Err(RecvError::Closed) => return,
                    }
                }
            }
        });
    }
}

/// Why a session keeps the computer awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeps {
    /// Something goes on in it by itself, or soon will.
    Working,
    /// It waits for the person, since then.
    Waiting { since_ms: u64 },
}

impl Keeps {
    fn of(session: &SessionSummary) -> Option<Self> {
        if session.settled || session.archived {
            return None;
        }
        let works = session.state == SessionState::Running
            || session.retrying()
            || session.tasks.iter().any(|task| task.state == TaskState::Running);
        if works {
            return Some(Self::Working);
        }
        (session.state == SessionState::Waiting).then_some(Self::Waiting { since_ms: session.updated_ms })
    }
}

/// The sessions that keep the computer awake, known from the changes of each: to look through them all at
/// every word an agent says takes longer than the word.
struct UnderWay {
    /// What is told up to here was in them already.
    from: Seq,
    sessions: HashMap<SessionId, Keeps>,
    /// The latest told of each since, as two changes of one that come close together may be told the
    /// other way round.
    latest: HashMap<SessionId, Seq>,
}

impl UnderWay {
    fn from_open(from: Seq, open: Vec<(SessionId, WakeKind)>) -> Self {
        let sessions = open
            .into_iter()
            .map(|(id, kind)| {
                let keeps = match kind {
                    WakeKind::Working => Keeps::Working,
                    WakeKind::Waiting { since_ms } => Keeps::Waiting { since_ms },
                };
                (id, keeps)
            })
            .collect();
        Self { from, sessions, latest: HashMap::new() }
    }

    /// Those of `all`, a snapshot.
    fn of(all: &Event) -> Self {
        let sessions = match all {
            Event::Snapshot { sessions, .. } => sessions.as_slice(),
            _ => &[],
        };
        let keep = sessions.iter().filter_map(|session| Some((session.id.clone(), Keeps::of(session)?)));
        Self { from: all.seq(), sessions: keep.collect(), latest: HashMap::new() }
    }

    /// Whether what `seq` tells of `session` is later than all that was told of it.
    fn is_news(&mut self, session: &SessionId, seq: Seq) -> bool {
        if self.latest.get(session).is_some_and(|latest| seq <= *latest) {
            return false;
        }
        self.latest.insert(session.clone(), seq);
        true
    }

    fn note(&mut self, event: &Event) -> bool {
        if event.seq() <= self.from {
            return false;
        }
        let of = match event {
            Event::Session { session, .. } => Some(&session.id),
            Event::Gone { id, .. } => Some(id),
            _ => None,
        };
        if of.is_some_and(|of| !self.is_news(of, event.seq())) {
            return false;
        }
        match event {
            Event::Snapshot { .. } => {
                *self = Self::of(event);
                true
            }
            Event::Session { session, .. } => match Keeps::of(session) {
                Some(keeps) => self.sessions.insert(session.id.clone(), keeps) != Some(keeps),
                None => self.sessions.remove(&session.id).is_some(),
            },
            Event::Gone { id, .. } => self.sessions.remove(id).is_some(),
            Event::Projects { .. } | Event::Devices { .. } => false,
        }
    }

    /// Whether any keeps the computer awake at `now_ms`, and for how long if nothing else happens.
    fn holds(&self, now_ms: u64) -> (bool, Option<Duration>) {
        let mut longest = None;
        for keeps in self.sessions.values() {
            match keeps {
                Keeps::Working => return (true, None),
                Keeps::Waiting { since_ms } => {
                    let left = WAITS_MS.saturating_sub(now_ms.saturating_sub(*since_ms));
                    longest = longest.max((left > 0).then_some(left));
                }
            }
        }
        (longest.is_some(), longest.map(|left| Duration::from_millis(left.max(1_000))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Store, Taken};

    /// A host with a session that runs, and a folder of its own.
    fn running(name: &str) -> (std::path::PathBuf, Arc<Shared>, Box<SessionSummary>, Seq) {
        let home = std::env::temp_dir().join(format!("icebow-awake-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let taken = Taken { agent: "Quill", choice: "quill-acp", hops: 0 };
        let begun = shared.store().start("Fix the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, seq } = begun else { panic!("a session begins") };
        (home, shared, session, seq)
    }

    #[test]
    fn what_was_told_the_other_way_round_keeps_nothing_awake() {
        let (home, shared, session, seq) = running("late");
        let under_way = || UnderWay::of(&shared.store().snapshot().unwrap());
        let (runs, ends) = (seq.next(), seq.next().next());
        let stands = |seq: Seq, state: SessionState| Event::Session {
            seq,
            session: Box::new(SessionSummary { state, ..(*session).clone() }),
        };
        let mut ended = under_way();
        assert!(ended.note(&stands(ends, SessionState::Done)));
        assert!(!ended.note(&stands(runs, SessionState::Running)), "it was told of its end already");
        assert_eq!(ended.holds(now_ms()), (false, None));

        let mut gone = under_way();
        assert!(gone.note(&Event::Gone { seq: ends, id: session.id.clone() }));
        assert!(!gone.note(&stands(runs, SessionState::Running)));
        assert_eq!(gone.holds(now_ms()), (false, None));
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn sessions_are_followed_only_while_they_decide() {
        let (home, shared, session, seq) = running("mode");
        let awake = Awake::new(shared.clone());
        let set = |mode: KeepAwake| {
            Settings::write(&shared, |settings| settings.set(KEEP_AWAKE, mode.as_str())).unwrap();
            awake.settle()
        };
        let mut next = seq;
        let mut says = || {
            next = next.next();
            Event::Session { seq: next, session: session.clone() }
        };
        for mode in [KeepAwake::Off, KeepAwake::Always] {
            set(mode);
            assert!(!awake.note(&says()), "{mode:?}: no word of an agent is worth a look");
            assert_eq!(awake.now().0, mode == KeepAwake::Always);
        }
        set(KeepAwake::WhileBusy);
        assert!(awake.now().0, "what began meanwhile is known");
        shared.store().settle(&session.id, SessionState::Done, "Fixed.").unwrap();
        set(KeepAwake::Off);
        set(KeepAwake::WhileBusy);
        assert!(!awake.now().0);
        drop((awake, shared));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn what_goes_on_in_a_session_is_known_from_its_changes() {
        let home = std::env::temp_dir().join(format!("icebow-awake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut store = Store::open(&home.join("state.sqlite")).unwrap();
        let taken = Taken { agent: "Quill", choice: "quill-acp", hops: 0 };
        let begun = store.start("Fix the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, seq } = begun else { panic!("a session begins") };
        let mut under_way = UnderWay::of(&store.snapshot().unwrap());
        drop(store);
        let _ = std::fs::remove_dir_all(&home);

        let now = 100 * WAITS_MS;
        let mut next = seq;
        let mut tell = |under_way: &mut UnderWay, state: SessionState, updated_ms: u64| {
            next = next.next();
            let session = Box::new(SessionSummary { state, updated_ms, ..(*session).clone() });
            under_way.note(&Event::Session { seq: next, session })
        };
        tell(&mut under_way, SessionState::Running, now);
        assert_eq!(under_way.holds(now), (true, None));
        assert!(!tell(&mut under_way, SessionState::Running, now + 5), "only its step changed");

        assert!(tell(&mut under_way, SessionState::Waiting, now));
        assert_eq!(under_way.holds(now), (true, Some(Duration::from_millis(WAITS_MS))));
        assert_eq!(under_way.holds(now + WAITS_MS), (false, None), "not all night");

        assert!(tell(&mut under_way, SessionState::Done, now));
        assert_eq!(under_way.holds(now), (false, None));
        assert!(tell(&mut under_way, SessionState::Running, now));
        let late = Event::Gone { seq: under_way.from, id: session.id.clone() };
        assert!(!under_way.note(&late), "the snapshot had that already");
        let gone = Event::Gone { seq: Seq(u64::MAX), id: session.id.clone() };
        assert!(under_way.note(&gone));
        assert_eq!(under_way.holds(now), (false, None));
    }
}
