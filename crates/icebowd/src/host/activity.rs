use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use icebow_proto::{DeviceId, HostActivity, SessionId};
use tokio::sync::{Notify, broadcast};

use super::{
    devices::Devices,
    shared::{Change, Shared},
};
use crate::{agent::Browser, store::Holding};

/// How long a remote screen/input call keeps the computer-use indicator alive after the call so
/// rapid click/type bursts stay smooth instead of flickering.
const SCREEN_HOLD: Duration = Duration::from_secs(5);

const POLL_ACTIVE: Duration = Duration::from_millis(1200);

/// How often to check when nothing appears active (a change of a session brings it forward).
const POLL_IDLE: Duration = Duration::from_secs(15);

/// How long what the folders of the agents' browsers told holds: to read it walks through them.
const BROWSERS_HOLD: Duration = Duration::from_secs(3);

pub(super) struct Activity {
    shared: Arc<Shared>,
    devices: Devices,
    state: Mutex<State>,
    wake: Notify,
}

#[derive(Default)]
struct State {
    screen_until: Option<Instant>,
    screen_device: Option<DeviceId>,
    /// The sessions with a browser open, and when that was looked up.
    browsers: Option<(Instant, Vec<SessionId>)>,
    current: HostActivity,
}

impl Activity {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            devices: Devices::new(shared.clone()),
            shared,
            state: Mutex::new(State::default()),
            wake: Notify::new(),
        })
    }

    /// Current live activity on this host.
    pub(super) fn current(&self) -> HostActivity {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).current.clone()
    }

    /// Recomputes live activity immediately and broadcasts if anything changed.
    pub(super) fn refresh_now(&self) {
        self.refresh(Instant::now());
    }

    /// Records a remote screen look/click/type/key action on this computer from `device`.
    /// This only updates live activity visibility and never acquires a claim on the screen resource.
    pub(super) fn note_screen(&self, device: Option<&DeviceId>) {
        let now = Instant::now();
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.screen_until = Some(now + SCREEN_HOLD);
            state.screen_device = device.cloned();
        }
        self.refresh(now);
        self.wake.notify_one();
    }

    pub(super) fn watch(self: &Arc<Self>) {
        self.refresh(Instant::now());
        let mut heard = self.shared.listen();
        let activity = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut polled = tokio::time::Instant::now();
            let mut next_poll = polled + POLL_IDLE;
            loop {
                let Some(act_ref) = activity.upgrade() else { return };
                let tick = tokio::select! {
                    _ = tokio::time::sleep_until(next_poll) => true,
                    _ = act_ref.wake.notified() => true,
                    res = heard.recv() => match res {
                        // Many come in a row, which one look answers.
                        Ok(Change::Shell(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            next_poll = next_poll.min(polled + POLL_ACTIVE);
                            false
                        }
                        Ok(_) => false,
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                };
                if !tick {
                    drop(act_ref);
                    continue;
                }
                let now = Instant::now();
                let refreshed = act_ref.clone();
                if tokio::task::spawn_blocking(move || refreshed.refresh(now)).await.is_err() {
                    return;
                }
                let delay = {
                    let state = act_ref.state.lock().unwrap_or_else(|p| p.into_inner());
                    if !state.current.browser_sessions.is_empty() || state.current.computer_session.is_some() {
                        POLL_ACTIVE
                    } else if let Some(until) = state.screen_until {
                        until.saturating_duration_since(now).max(Duration::from_millis(50)).min(POLL_IDLE)
                    } else {
                        POLL_IDLE
                    }
                };
                drop(act_ref);
                polled = tokio::time::Instant::now();
                next_poll = polled + delay;
            }
        });
    }

    fn browsers(&self, now: Instant) -> Vec<SessionId> {
        let known = self.state.lock().unwrap_or_else(|p| p.into_inner()).browsers.clone();
        if let Some((at, open)) = known
            && now.saturating_duration_since(at) < BROWSERS_HOLD
        {
            return open;
        }
        let open = Browser::active_sessions();
        self.state.lock().unwrap_or_else(|p| p.into_inner()).browsers = Some((now, open.clone()));
        open
    }

    fn refresh(&self, now: Instant) {
        let device_id = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match state.screen_until {
                Some(until) if now < until => state.screen_device.clone(),
                Some(_) => {
                    state.screen_until = None;
                    state.screen_device = None;
                    None
                }
                None => None,
            }
        };
        let claims = self.shared.store().claims().unwrap_or_default();
        let resolved_device = device_id.as_ref().and_then(|id| self.devices.name_of(id));
        let browsers = self.browsers(now);
        let changed = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let (screen_active, screen_device) = match state.screen_until {
                Some(until) if now < until => {
                    let name = if state.screen_device == device_id {
                        resolved_device
                    } else {
                        state.current.computer_device.clone()
                    };
                    (true, name)
                }
                Some(_) => {
                    state.screen_until = None;
                    state.screen_device = None;
                    (false, None)
                }
                None => (false, None),
            };
            let next = compute(screen_active, screen_device, &claims, browsers);
            if state.current != next {
                state.current = next;
                true
            } else {
                false
            }
        };
        if changed {
            self.shared.tell(Change::Activity);
        }
    }
}

fn compute(
    screen_active: bool,
    screen_device: Option<String>,
    claims: &[Holding],
    mut browser_sessions: Vec<SessionId>,
) -> HostActivity {
    let computer_session = claims.iter().find(|held| is_computer_claim(&held.claim.what)).map(|h| h.session.clone());
    let computer_device = if screen_active { screen_device } else { None };
    let computer = screen_active || computer_session.is_some();
    for held in claims {
        if is_browser_claim(&held.claim.what) && !browser_sessions.contains(&held.session) {
            browser_sessions.push(held.session.clone());
        }
    }
    browser_sessions.sort_by(|a, b| a.0.cmp(&b.0));
    HostActivity { computer, computer_session, computer_device, browser_sessions }
}

fn has_word(what: &str, needle: &str) -> bool {
    what.split(|c: char| !c.is_alphanumeric()).any(|word| word.eq_ignore_ascii_case(needle))
}

fn is_computer_claim(what: &str) -> bool {
    const WORDS: &[&str] = &["screen", "computer", "display", "desktop", "mouse", "keyboard"];
    WORDS.iter().any(|word| has_word(what, word))
}

fn is_browser_claim(what: &str) -> bool {
    const WORDS: &[&str] = &["browser", "chrome", "chromium", "safari", "firefox", "edge", "playwright"];
    WORDS.iter().any(|word| has_word(what, word))
}

#[cfg(test)]
mod tests {
    use icebow_proto::Claim;

    use super::*;

    fn holding(session: &str, what: &str) -> Holding {
        Holding {
            session: SessionId(session.to_owned()),
            title: "Work".to_owned(),
            claim: Claim { what: what.to_owned(), label: None, why: String::new(), since_ms: 0 },
        }
    }

    #[test]
    fn classifies_computer_and_browser_claims() {
        assert!(is_computer_claim("the screen"));
        assert!(is_computer_claim("Computer mouse and keyboard"));
        assert!(!is_computer_claim("Icebow's target folder"));
        assert!(!is_computer_claim("pushing main in Icebow"));
        assert!(is_browser_claim("the browser"));
        assert!(is_browser_claim("Chrome"));
        assert!(!is_browser_claim("the screen"));
    }

    #[test]
    fn compute_merges_screen_claims_and_browser_namespaces() {
        let claims = vec![holding("w3", "the screen"), holding("w5", "Chrome browser")];
        let act = compute(false, None, &claims, vec![SessionId("w2".into()), SessionId("w5".into())]);
        assert!(act.computer);
        assert_eq!(act.computer_session, Some(SessionId("w3".into())));
        assert_eq!(act.computer_device, None);
        assert_eq!(act.browser_sessions, vec![SessionId("w2".into()), SessionId("w5".into())]);

        let screen_only = compute(true, Some("iPad".into()), &[], vec![]);
        assert!(screen_only.computer);
        assert_eq!(screen_only.computer_session, None);
        assert_eq!(screen_only.computer_device.as_deref(), Some("iPad"));
        assert!(screen_only.browser_sessions.is_empty());
    }

    #[test]
    fn note_screen_reports_device_name_without_claiming_screen_resource() {
        let dir = std::env::temp_dir().join(format!(
            "icebow-activity-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::open(&dir).unwrap();
        let device = DeviceId("ipad-device-1".into());
        Devices::new(shared.clone()).trust(&device, "iPad").unwrap();

        let activity = Activity::new(shared.clone());
        activity.note_screen(Some(&device));

        let current = activity.current();
        assert!(current.computer);
        assert_eq!(current.computer_device.as_deref(), Some("iPad"));
        assert_eq!(current.computer_session, None);
        assert!(shared.store().claims().unwrap().is_empty(), "remote screen usage must not acquire a claim");

        Devices::new(shared.clone()).rename(&device, Some("Ada's iPad")).unwrap();
        activity.refresh(Instant::now());
        assert_eq!(activity.current().computer_device.as_deref(), Some("Ada's iPad"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
