//! Asks the person to unlock this computer, for an agent whose work needs its screen. The session
//! waits for the person, which notifies their phone, until the computer is unlocked or they say not
//! now. An agent that waits no longer by then is woken once it is unlocked.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{Choice, ChoiceKind, Request, Saying, SessionId, UNLOCK_REQUEST};
use tokio::sync::{oneshot, watch};

use crate::{
    agent::waits_for,
    host::{
        sessions::Sessions,
        shared::{Settings, Shared},
    },
};

const LOOK_AGAIN: Duration = Duration::from_secs(1);

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// What a request to unlock the computer came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CameTo {
    Unlocked,
    NotNow,
    /// The session was stopped.
    Nothing,
}

type Heard = watch::Receiver<Option<CameTo>>;

pub(in crate::host) struct Unlocks {
    shared: Arc<Shared>,
    sessions: Arc<Sessions>,
    /// Whether this computer is locked, where its system tells.
    locked: fn() -> Option<bool>,
    /// The sessions that ask now, with where each tells what it came to.
    asking: Mutex<HashMap<SessionId, watch::Sender<Option<CameTo>>>>,
}

fn request(name: &str, why: &str) -> Request {
    Request {
        id: format!("{UNLOCK_REQUEST}{}", NEXT_REQUEST.fetch_add(1, Ordering::Relaxed)),
        title: format!("Unlock {name} to go on"),
        what: Some(why.trim().to_owned()).filter(|why| !why.is_empty()),
        choices: vec![Choice { id: "not-now".into(), name: "Not now".into(), kind: ChoiceKind::RejectOnce }],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

impl Unlocks {
    pub(in crate::host) fn new(
        shared: Arc<Shared>,
        sessions: Arc<Sessions>,
        locked: fn() -> Option<bool>,
    ) -> Arc<Self> {
        Arc::new(Self { shared, sessions, locked, asking: Mutex::default() })
    }

    /// Asks the person to unlock this computer, unless `session` asks already, and waits up to
    /// `wait` seconds until they have. Says how it stands, in words for the agent.
    pub(in crate::host) async fn need(self: &Arc<Self>, session: &SessionId, why: &str, wait: u64) -> Result<String> {
        let name = self.name();
        match (self.locked)() {
            Some(true) => {}
            Some(false) => return Ok(format!("{name} is not locked. Go on.")),
            None => bail!("Icebow cannot tell whether this computer is locked."),
        }
        let mut heard = self.ask(session, &name, why)?;
        let waited =
            tokio::time::timeout(waits_for(wait), async { heard.wait_for(Option::is_some).await.map(|_| ()) }).await;
        let came_to = match waited {
            Ok(Ok(())) => *heard.borrow(),
            Ok(Err(_)) => Some(CameTo::Nothing),
            Err(_) => self.stop_hearing(heard),
        };
        Ok(match came_to {
            Some(CameTo::Unlocked) => format!("{name} is unlocked now. Go on."),
            Some(CameTo::NotNow) => format!(
                "The person chose not to unlock {name} now. Do what does not need its screen, and say in your answer \
                 what is left."
            ),
            Some(CameTo::Nothing) => bail!("The session was stopped before {name} was unlocked."),
            None => format!(
                "{name} is still locked. The person stays asked, and a message wakes you once it is unlocked: until \
                 then do what does not need its screen, or end your turn."
            ),
        })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, watch::Sender<Option<CameTo>>>> {
        self.asking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn name(&self) -> String {
        Settings::host_name(&self.shared).unwrap_or_else(|| "this computer".to_owned())
    }

    fn ask(self: &Arc<Self>, session: &SessionId, name: &str, why: &str) -> Result<Heard> {
        let mut asking = self.lock();
        if let Some(tells) = asking.get(session) {
            return Ok(tells.subscribe());
        }
        let request = request(name, why);
        let id = request.id.clone();
        let answered = self.sessions.raise(session, request)?;
        let (tells, heard) = watch::channel(None);
        asking.insert(session.clone(), tells);
        tokio::spawn(Self::follow(Arc::downgrade(self), session.clone(), id, answered));
        Ok(heard)
    }

    /// Hears no more of what a request comes to. What it came to already is still said: whoever
    /// told it counted on that.
    fn stop_hearing(&self, heard: Heard) -> Option<CameTo> {
        let _asking = self.lock();
        let came_to = *heard.borrow();
        drop(heard);
        came_to
    }

    /// Follows `request` until the person answers it or the computer is unlocked.
    async fn follow(unlocks: Weak<Self>, session: SessionId, request: String, mut answered: oneshot::Receiver<String>) {
        let came_to = loop {
            tokio::select! {
                answer = &mut answered => break if answer.is_ok() { CameTo::NotNow } else { CameTo::Nothing },
                () = tokio::time::sleep(LOOK_AGAIN) => {}
            }
            let Some(unlocks) = unlocks.upgrade() else { return };
            // Whatever was answered just before that is heard next time round.
            if (unlocks.locked)() == Some(false) && unlocks.unlocked(&session, &request) {
                return;
            }
        };
        if let Some(unlocks) = unlocks.upgrade()
            && let Some(tells) = unlocks.lock().remove(&session)
        {
            tells.send_replace(Some(came_to));
        }
    }

    /// Takes `request` back, as the computer is unlocked, and has its agent go on: woken, if it waits
    /// for that no longer. False if the request was answered already.
    fn unlocked(&self, session: &SessionId, request: &str) -> bool {
        let mut asking = self.lock();
        let name = self.name();
        let hears = asking.get(session).is_some_and(|tells| tells.receiver_count() > 0);
        let wakes = (!hears).then(|| Saying {
            text: format!("(Icebow Unlock)\n{name} is unlocked now. Go on with what needed its screen."),
            session: Some(session.clone()),
            ..Saying::default()
        });
        let said = format!("You unlocked {name}");
        let taken = self.sessions.came_about(session, request, &said, wakes.as_ref()).unwrap_or(false);
        if taken && let Some(tells) = asking.remove(session) {
            tells.send_replace(Some(CameTo::Unlocked));
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::atomic::AtomicBool};

    use icebow_proto::{Event, SessionState, SessionSummary};

    use super::*;
    use crate::{host::Host, machine::terminals::Terminals, store::Taken};

    struct Locked {
        host: Arc<Host>,
        home: PathBuf,
        session: SessionId,
    }

    impl Locked {
        /// A host with a session whose agent works.
        fn new(name: &str) -> Self {
            let home = std::env::temp_dir().join(format!("icebow-unlocks-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let terminals = Arc::new(Terminals::default());
            let host = Host::open(&home, Duration::ZERO, None, vec![], vec![], None, terminals).unwrap();
            let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
            let Event::Session { session, .. } =
                host.shared.store().start("Check the app", "Starting", &[], taken, None).unwrap()
            else {
                panic!("a session should start")
            };
            Self { host, home, session: session.id }
        }

        fn unlocks(&self, locked: fn() -> Option<bool>) -> Arc<Unlocks> {
            Unlocks::new(self.host.shared.clone(), self.host.sessions.clone(), locked)
        }

        fn summary(&self) -> SessionSummary {
            self.host.shared.store().summary(&self.session).unwrap().unwrap()
        }

        fn wakes(&self) -> Option<String> {
            self.summary().held.first().map(|held| held.text.clone())
        }

        async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
            for _ in 0..100 {
                if holds(self) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("{what}: {:?}", self.summary());
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    #[tokio::test]
    async fn an_unlocked_computer_asks_nothing_of_the_person() {
        let at = Locked::new("open");
        let told = at.unlocks(|| Some(false)).need(&at.session, "To see it", 1).await.unwrap();
        assert!(told.contains("is not locked"), "{told}");
        assert!(at.unlocks(|| None).need(&at.session, "To see it", 1).await.is_err());
        assert_eq!(at.summary().request, None);
    }

    #[tokio::test]
    async fn the_person_is_asked_once_until_the_computer_is_unlocked() {
        static LOCKED: AtomicBool = AtomicBool::new(true);
        let at = Locked::new("asked");
        let unlocks = at.unlocks(|| Some(LOCKED.load(Ordering::Relaxed)));

        let told = unlocks.need(&at.session, "The app is checked on the screen.", 1).await.unwrap();
        assert!(told.contains("is still locked"), "{told}");
        let asked = at.summary();
        assert_eq!(asked.state, SessionState::Waiting);
        let request = asked.request.unwrap();
        assert!(request.asks_to_unlock());
        assert_eq!(request.what.as_deref(), Some("The app is checked on the screen."));

        let (told, ()) = tokio::join!(unlocks.need(&at.session, "Again", 30), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(at.summary().request.map(|asked| asked.id), Some(request.id.clone()), "it asks no second time");
            LOCKED.store(false, Ordering::Relaxed);
        });
        let told = told.unwrap();
        assert!(told.contains("is unlocked now"), "{told}");
        let after = at.summary();
        assert_eq!((after.state, after.request), (SessionState::Running, None));
        assert_eq!(at.wakes(), None, "the agent was told already");
    }

    #[tokio::test]
    async fn an_agent_that_waits_no_longer_is_woken_once_it_is_unlocked() {
        static LOCKED: AtomicBool = AtomicBool::new(true);
        let at = Locked::new("woken");
        let unlocks = at.unlocks(|| Some(LOCKED.load(Ordering::Relaxed)));
        let told = unlocks.need(&at.session, "To see it", 1).await.unwrap();
        assert!(told.contains("is still locked"), "{told}");
        LOCKED.store(false, Ordering::Relaxed);
        at.until("no message woke it", |at| at.wakes().is_some_and(|text| text.contains("is unlocked now"))).await;
        assert_eq!(at.summary().request, None);
    }

    #[tokio::test]
    async fn the_person_may_say_not_now() {
        let at = Locked::new("not-now");
        let unlocks = at.unlocks(|| Some(true));
        let (told, ()) = tokio::join!(unlocks.need(&at.session, "To see it", 30), async {
            at.until("it did not ask", |at| at.summary().request.is_some()).await;
            let request = at.summary().request.unwrap();
            at.host.sessions.choose(&at.session, &request.id, &request.choices[0].id, None, &[]).unwrap();
        });
        let told = told.unwrap();
        assert!(told.contains("chose not to unlock"), "{told}");
        assert!(unlocks.lock().is_empty(), "it may be asked again later");
    }
}
