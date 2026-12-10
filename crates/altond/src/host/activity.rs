//! Tracks whether this computer's screen/input or a session's `agent-browser` is actively being
//! driven right now, and notifies connected clients whenever that state changes.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use alton_proto::{DeviceId, HostActivity, SessionId};
use tokio::sync::broadcast;

use super::{
    devices::Devices,
    shared::{Change, Shared},
};
use crate::{agent::Browser, store::Holding};

/// How long a remote screen/input call keeps the computer-use indicator alive after the call so
/// rapid click/type bursts stay smooth instead of flickering.
const SCREEN_HOLD: Duration = Duration::from_secs(5);

/// How often to check for `agent-browser` namespace activity when a session or activity is live.
const POLL_ACTIVE: Duration = Duration::from_millis(1200);

/// How often to check when nothing appears active.
const POLL_IDLE: Duration = Duration::from_secs(3);

pub(super) struct Activity {
    shared: Arc<Shared>,
    devices: Devices,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    screen_until: Option<Instant>,
    screen_device: Option<DeviceId>,
    current: HostActivity,
}

impl Activity {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { devices: Devices::new(shared.clone()), shared, state: Mutex::new(State::default()) })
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
    }

    /// Watches claims, session changes, and `agent-browser` namespaces, broadcasting
    /// `Change::Activity` whenever the host's live computer/browser activity changes.
    pub(super) fn watch(self: &Arc<Self>) {
        self.refresh(Instant::now());
        let mut heard = self.shared.listen();
        let activity = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut next_poll = tokio::time::Instant::now() + POLL_ACTIVE;
            loop {
                let tick = tokio::select! {
                    _ = tokio::time::sleep_until(next_poll) => true,
                    res = heard.recv() => match res {
                        Ok(Change::Shell(_)) | Err(broadcast::error::RecvError::Lagged(_)) => true,
                        Ok(_) => false,
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                };
                if !tick {
                    continue;
                }
                let Some(activity) = activity.upgrade() else { return };
                activity.refresh(Instant::now());
                let active = {
                    let state = activity.state.lock().unwrap_or_else(|p| p.into_inner());
                    is_active(&state.current) || state.screen_until.is_some()
                };
                next_poll = tokio::time::Instant::now() + if active { POLL_ACTIVE } else { POLL_IDLE };
            }
        });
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
        let browsers = Browser::active_sessions();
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

fn is_active(activity: &HostActivity) -> bool {
    activity.computer || !activity.browser_sessions.is_empty()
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
    use alton_proto::Claim;

    use super::*;

    fn holding(session: &str, what: &str) -> Holding {
        Holding {
            session: SessionId(session.to_owned()),
            title: "Work".to_owned(),
            claim: Claim { what: what.to_owned(), why: String::new(), since_ms: 0 },
        }
    }

    #[test]
    fn classifies_computer_and_browser_claims() {
        assert!(is_computer_claim("the screen"));
        assert!(is_computer_claim("Computer mouse and keyboard"));
        assert!(!is_computer_claim("Alton's target folder"));
        assert!(!is_computer_claim("pushing main in Alton"));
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
            "alton-activity-test-{}-{}",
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
