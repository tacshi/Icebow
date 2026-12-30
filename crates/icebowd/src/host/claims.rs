//! What a session holds that only one session on this computer should use at a time: the
//! simulator, the screen, a build's target folder, a push. The store keeps who holds what, and lets
//! go of it when the holder's turn ends; this part waits while another session holds a claim, and
//! tells the agent how things stand, in words.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use icebow_proto::{Event, SessionId, claimed_devices, format_device_claim};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time::Instant,
};

use super::{
    devices::Simulators,
    sessions::Sessions,
    shared::{Change, Shared},
};
use crate::store::{Claimed, Holding};

const USUAL: u64 = 50;
const LONGEST: u64 = 600;
const RESOLVE_BUDGET: Duration = Duration::from_secs(2);

pub(super) struct Claims {
    shared: Arc<Shared>,
    sessions: Arc<Sessions>,
    simulators: Arc<Simulators>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64)
}

fn for_how_long(since_ms: u64) -> String {
    match now_ms().saturating_sub(since_ms) / 60_000 {
        0 => "for under a minute".to_owned(),
        1 => "for a minute".to_owned(),
        minutes => format!("for {minutes} minutes"),
    }
}

fn holder(held: &Holding) -> String {
    let Holding { session, title, claim } = held;
    let why = if claim.why.is_empty() { String::new() } else { format!(": {}", claim.why) };
    format!("session {} \u{201c}{title}\u{201d}, {}{why}", session.0, for_how_long(claim.since_ms))
}

enum ClaimWait {
    Changed,
    TimedOut,
    UserSteered,
}

/// Waits for a change to `session` or `holder`, or a mid-turn user steer on `session`, until `until`.
async fn changed(
    changes: &mut broadcast::Receiver<Change>,
    session: &SessionId,
    holder: &SessionId,
    until: Instant,
) -> ClaimWait {
    loop {
        match tokio::time::timeout_at(until, changes.recv()).await {
            Err(_) | Ok(Err(RecvError::Closed)) => return ClaimWait::TimedOut,
            Ok(Err(RecvError::Lagged(_))) => return ClaimWait::Changed,
            Ok(Ok(Change::UserSteered { session: of })) if of == *session => return ClaimWait::UserSteered,
            Ok(Ok(Change::Shell(Event::Session { session: changed, .. })))
                if changed.id == *session || changed.id == *holder =>
            {
                return ClaimWait::Changed;
            }
            Ok(Ok(_)) => {}
        }
    }
}

impl Claims {
    pub(super) fn new(shared: Arc<Shared>, sessions: Arc<Sessions>, simulators: Arc<Simulators>) -> Arc<Self> {
        Arc::new(Self { shared, sessions, simulators })
    }

    /// Watches simulator changes so active device claims get their friendly names filled in or
    /// updated when an emulator boots late or restarts on the same port as a different device.
    pub(in crate::host) fn watch(self: &Arc<Self>) {
        let claims = Arc::downgrade(self);
        let mut heard = self.shared.listen();
        tokio::spawn(async move {
            loop {
                match heard.recv().await {
                    Ok(Change::Simulators) | Err(RecvError::Lagged(_)) => {
                        let Some(claims) = claims.upgrade() else { return };
                        claims.refresh_labels().await;
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        });
    }

    fn resolve_cached_label(&self, what: &str) -> (Option<String>, bool) {
        let devices = claimed_devices(what);
        if devices.is_empty() {
            return (None, true);
        }
        let mut all_resolved = true;
        let label = format_device_claim(what, |device| {
            let found = self.simulators.cached_name_of(device);
            if found.is_none() {
                all_resolved = false;
            }
            found
        });
        (label, all_resolved)
    }

    async fn resolve_label(&self, what: &str) -> Option<String> {
        let devices = claimed_devices(what);
        if devices.is_empty() {
            return None;
        }
        let mut names = Vec::with_capacity(devices.len());
        for device in devices {
            names.push((device, self.simulators.name_of(device).await));
        }
        let mut next = names.into_iter();
        format_device_claim(what, |_| next.next().and_then(|(_, name)| name))
    }

    async fn resolve_label_bounded(&self, what: &str) -> Option<String> {
        tokio::time::timeout(RESOLVE_BUDGET, self.resolve_label(what)).await.ok().flatten()
    }

    async fn finish_claim_label(&self, session: &SessionId, what: &str, existing: Option<&str>) -> String {
        if let Some(label) = self.resolve_label_bounded(what).await {
            if existing != Some(label.as_str())
                && let Ok(Some(event)) = self.shared.store().update_claim_label(session, what, &label)
            {
                self.shared.tell(Change::Shell(event));
            }
            return label;
        }
        existing.unwrap_or(what).to_owned()
    }

    async fn refresh_labels(&self) {
        let Ok(held) = self.shared.store().claims() else { return };
        for holding in held {
            if claimed_devices(&holding.claim.what).is_empty() {
                continue;
            }
            let Some(label) = self.resolve_label(&holding.claim.what).await else { continue };
            if holding.claim.resolved_label() == Some(label.as_str()) {
                continue;
            }
            if let Ok(Some(event)) =
                self.shared.store().update_claim_label(&holding.session, &holding.claim.what, &label)
            {
                self.shared.tell(Change::Shell(event));
            }
        }
    }

    /// Gives `what` to the session, waiting up to `wait` seconds while another session holds it.
    /// What the sessions in `asking` hold counts as its own: it works for them now.
    pub(super) async fn claim(
        &self,
        session: &SessionId,
        what: &str,
        why: &str,
        wait: u64,
        asking: &[SessionId],
    ) -> Result<String> {
        let what = what.split_whitespace().collect::<Vec<_>>().join(" ");
        if what.is_empty() {
            bail!("claim needs `what`: the thing to claim, in a few plain words.")
        }
        let (cached_label, mut label_complete) = self.resolve_cached_label(&what);
        let until = Instant::now() + Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
        let mut changes = self.shared.listen();
        let mut waiting = false;
        loop {
            let claimed = self.shared.store().claim(session, &what, cached_label.as_deref(), why)?;
            let held = match claimed {
                Claimed::Taken(event) => {
                    self.shared.tell(Change::Shell(event));
                    let shown = if label_complete {
                        cached_label.as_deref().unwrap_or(&what).to_owned()
                    } else {
                        self.finish_claim_label(session, &what, cached_label.as_deref()).await
                    };
                    self.sessions.step(session, &format!("Claimed {shown}"));
                    let others = self.others(session)?;
                    return Ok(format!(
                        "{what} is yours until your turn ends, or until you release it with release_claim.{others}"
                    ));
                }
                Claimed::Kept(held) => {
                    if !claimed_devices(&what).is_empty() {
                        self.finish_claim_label(session, &what, held.claim.resolved_label()).await;
                    }
                    return Ok(format!("{what} is yours already."));
                }
                Claimed::By(held) if asking.contains(&held.session) => {
                    return Ok(format!(
                        "{what} is held by {}. That session asked you for the work you are doing, so it holds it \
                         for you too: go ahead without a claim of your own.",
                        holder(&held)
                    ));
                }
                Claimed::By(held) => held,
            };
            if self.shared.store().has_pending_user_steer(session).unwrap_or(false) {
                return Ok(format!(
                    "{what} is still held by {}. Paused waiting because the person sent a new message; \
                     respond to them first, then call claim again if you still need it.",
                    holder(&held)
                ));
            }
            if !waiting {
                waiting = true;
                let waiting_for = match held.claim.resolved_label().or(cached_label.as_deref()) {
                    Some(label) => label.to_owned(),
                    None if !label_complete => {
                        label_complete = true;
                        self.resolve_label_bounded(&what).await.unwrap_or_else(|| what.clone())
                    }
                    None => what.clone(),
                };
                self.sessions
                    .step(session, &format!("Waiting for {waiting_for}, held by \u{201c}{}\u{201d}", held.title));
            }
            match changed(&mut changes, session, &held.session, until).await {
                ClaimWait::Changed => {}
                ClaimWait::TimedOut => {
                    return Ok(format!(
                        "{what} is held by {}. Call claim again to go on waiting for it, or do something else first.",
                        holder(&held)
                    ));
                }
                ClaimWait::UserSteered => {
                    return Ok(format!(
                        "{what} is still held by {}. Paused waiting because the person sent a new message; \
                         respond to them first, then call claim again if you still need it.",
                        holder(&held)
                    ));
                }
            }
        }
    }

    /// Lets go of what the session claimed: `what`, or else everything it holds.
    pub(super) fn release(&self, session: &SessionId, what: Option<&str>) -> Result<String> {
        let what = what.map(str::trim).filter(|what| !what.is_empty());
        let (gone, event) = self.shared.store().release(session, what)?;
        if let Some(event) = event {
            self.shared.tell(Change::Shell(event));
        }
        if gone.is_empty() {
            return Ok(match what {
                Some(what) => format!("You hold nothing called {what}.{}", self.own(session)?),
                None => "You held nothing.".to_owned(),
            });
        }
        let shown: Vec<&str> = gone.iter().map(|claim| claim.display()).collect();
        self.sessions.step(session, &format!("Released {}", shown.join(", ")));
        let released: Vec<&str> = gone.iter().map(|claim| claim.what.as_str()).collect();
        Ok(format!("Released {}.", released.join(", ")))
    }

    /// What other sessions on this computer hold, for an agent that has just claimed something: it
    /// may be the same thing under another name.
    fn others(&self, session: &SessionId) -> Result<String> {
        let others: Vec<String> = self
            .shared
            .store()
            .claims()?
            .iter()
            .filter(|held| held.session != *session)
            .map(|held| format!("\n- {}, by {}", held.claim.what, holder(held)))
            .collect();
        if others.is_empty() {
            return Ok(String::new());
        }
        Ok(format!(
            "\n\nOther sessions on this computer hold:{}\nIf one of those is the same thing under another name, \
             release yours and claim it by that name.",
            others.concat()
        ))
    }

    fn own(&self, session: &SessionId) -> Result<String> {
        let own: Vec<String> = self
            .shared
            .store()
            .claims()?
            .into_iter()
            .filter(|held| held.session == *session)
            .map(|held| held.claim.what)
            .collect();
        Ok(if own.is_empty() { String::new() } else { format!(" You hold: {}.", own.join(", ")) })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;
    use crate::{host::Host, machine::terminals::Terminals, store::Taken};

    async fn mutable_adb() -> (u16, Arc<Mutex<(String, String)>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new((String::new(), String::new())));
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let mut len = [0_u8; 4];
                    while stream.read_exact(&mut len).await.is_ok() {
                        let Ok(n) = usize::from_str_radix(std::str::from_utf8(&len).unwrap_or_default(), 16) else {
                            return;
                        };
                        let mut buf = vec![0_u8; n];
                        if stream.read_exact(&mut buf).await.is_err() {
                            return;
                        }
                        let service = String::from_utf8_lossy(&buf);
                        let (devices, avd) = shared.lock().unwrap().clone();
                        let answer = if service == "host:devices-l" {
                            format!("{:04x}{devices}", devices.len()).into_bytes()
                        } else if service.contains("avd_name") {
                            avd.into_bytes()
                        } else {
                            let _ = stream.write_all(b"OKAY").await;
                            continue;
                        };
                        let _ = stream.write_all(b"OKAY").await;
                        let _ = stream.write_all(&answer).await;
                        return;
                    }
                });
            }
        });
        (port, state)
    }

    #[tokio::test]
    async fn reclaiming_fills_missing_label_and_release_step_uses_friendly_name() {
        let (port, state) = mutable_adb().await;
        let home = std::env::temp_dir().join(format!("icebow-claims-reclaim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut overrides = crate::HostOverrides::new();
        overrides.isolate_process_proxy = true;
        overrides.no_node_download = true;
        overrides.adb_server_port = Some(port);
        crate::install_host_overrides(Some(Arc::new(overrides)));
        let host =
            Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default())).unwrap();
        crate::install_host_overrides(None);
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let Event::Session { session: started, .. } =
            host.shared.store().start("Reclaim label", "Starting", &[], taken, None).unwrap()
        else {
            panic!("session should start")
        };
        let session = started.id;

        let raw = "simulator emulator-5554";
        let first = host.claim(&session, raw, "UI check", 1, &[]).await.unwrap();
        assert!(first.contains("is yours"), "{first}");
        assert_eq!(host.shared.store().claims().unwrap()[0].claim.label, None);

        // Emulator comes up after the initial claim: re-claiming fills the label in.
        *state.lock().unwrap() = (
            "emulator-5554 device product:sdk model:sdk_gphone64 transport_id:1\n".to_owned(),
            "Pixel_8_API_35\n".to_owned(),
        );
        let kept = host.claim(&session, raw, "UI check", 1, &[]).await.unwrap();
        assert!(kept.contains("is yours already"), "{kept}");
        assert_eq!(host.shared.store().claims().unwrap()[0].claim.label.as_deref(), Some("Pixel 8 API 35"));

        // Emulator restarts on the same port as a different AVD: refresh updates the label before release.
        *state.lock().unwrap() = (
            "emulator-5554 device product:sdk model:sdk_gphone64 transport_id:2\n".to_owned(),
            "Pixel_9_API_36\n".to_owned(),
        );
        host.claims.refresh_labels().await;
        assert_eq!(host.shared.store().claims().unwrap()[0].claim.label.as_deref(), Some("Pixel 9 API 36"));

        let released = host.release_claim(&session, Some(raw)).unwrap();
        assert_eq!(released, format!("Released {raw}."));
        let summary = host.shared.store().summary(&session).unwrap().unwrap();
        assert_eq!(summary.says, "Released Pixel 9 API 36");

        drop(host);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn waiting_claim_yields_immediately_when_the_person_steers() {
        let session = SessionId("w-claim-waiter".into());
        let holder = SessionId("w-claim-holder".into());
        let (tx, mut rx) = broadcast::channel::<Change>(8);
        let until = Instant::now() + Duration::from_secs(30);
        let _ = tx.send(Change::UserSteered { session: holder.clone() });
        let _ = tx.send(Change::UserSteered { session: session.clone() });
        let outcome = tokio::time::timeout(Duration::from_secs(1), changed(&mut rx, &session, &holder, until))
            .await
            .expect("must wake immediately on user steer");
        assert!(matches!(outcome, ClaimWait::UserSteered));
    }

    #[tokio::test]
    async fn claim_yields_immediately_when_user_steer_is_already_pending_on_entry() {
        let home = std::env::temp_dir().join(format!("icebow-claims-pending-steer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host =
            Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default())).unwrap();
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let Event::Session { session: holder, .. } =
            host.shared.store().start("Holder", "Starting", &[], taken, None).unwrap()
        else {
            panic!("holder should start")
        };
        let Event::Session { session: waiter, .. } =
            host.shared.store().start("Waiter", "Starting", &[], taken, None).unwrap()
        else {
            panic!("waiter should start")
        };
        let held = host.claim(&holder.id, "screen", "UI test", 1, &[]).await.unwrap();
        assert!(held.contains("is yours"), "{held}");

        // Person steers the waiting session before it calls `claim`: `claim` must yield immediately.
        let steered = icebow_proto::Item::Said {
            delivery: None,
            text: "stop waiting and answer me".into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        host.shared.store().steer(&waiter.id, None, &steered, 0).unwrap().expect("steer recorded");
        let answer =
            tokio::time::timeout(Duration::from_secs(1), host.claim(&waiter.id, "screen", "UI check", 30, &[]))
                .await
                .expect("claim must yield immediately on pending user steer")
                .unwrap();
        assert!(answer.contains("Paused waiting because the person sent a new message"), "{answer}");

        drop(host);
        let _ = std::fs::remove_dir_all(&home);
    }
}
