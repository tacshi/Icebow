//! What a session holds that only one session on this computer should use at a time: the
//! simulator, the screen, a build's target folder, a push. The store keeps who holds what, and lets
//! go of it when the holder's turn ends; this part waits while another session holds a claim, and
//! tells the agent how things stand, in words.

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use gannet_proto::{Event, SessionId};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time::Instant,
};

use super::{
    sessions::Sessions,
    shared::{Change, Shared},
};
use crate::store::{Claimed, Holding};

const USUAL: u64 = 50;
const LONGEST: u64 = 600;

pub(super) struct Claims {
    shared: Arc<Shared>,
    sessions: Arc<Sessions>,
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

/// Waits for a change to one of the sessions `of` until `until`: whether one came.
async fn changed(changes: &mut broadcast::Receiver<Change>, of: [&SessionId; 2], until: Instant) -> bool {
    loop {
        match tokio::time::timeout_at(until, changes.recv()).await {
            Err(_) | Ok(Err(RecvError::Closed)) => return false,
            Ok(Err(RecvError::Lagged(_))) => return true,
            Ok(Ok(Change::Shell(Event::Session { session, .. }))) if of.contains(&&session.id) => return true,
            Ok(Ok(_)) => {}
        }
    }
}

impl Claims {
    pub(super) fn new(shared: Arc<Shared>, sessions: Arc<Sessions>) -> Arc<Self> {
        Arc::new(Self { shared, sessions })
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
        let until = Instant::now() + Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
        let mut changes = self.shared.listen();
        let mut waiting = false;
        loop {
            let claimed = self.shared.store().claim(session, &what, why)?;
            let held = match claimed {
                Claimed::Taken(event) => {
                    self.shared.tell(Change::Shell(event));
                    self.sessions.step(session, &format!("Claimed {what}"));
                    let others = self.others(session)?;
                    return Ok(format!(
                        "{what} is yours until your turn ends, or until you release it with release_claim.{others}"
                    ));
                }
                Claimed::Kept => return Ok(format!("{what} is yours already.")),
                Claimed::By(held) if asking.contains(&held.session) => {
                    return Ok(format!(
                        "{what} is held by {}. That session asked you for the work you are doing, so it holds it \
                         for you too: go ahead without a claim of your own.",
                        holder(&held)
                    ));
                }
                Claimed::By(held) => held,
            };
            if !waiting {
                waiting = true;
                self.sessions.step(session, &format!("Waiting for {what}, held by \u{201c}{}\u{201d}", held.title));
            }
            if !changed(&mut changes, [session, &held.session], until).await {
                return Ok(format!(
                    "{what} is held by {}. Call claim again to go on waiting for it, or do something else first.",
                    holder(&held)
                ));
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
        let gone = gone.join(", ");
        self.sessions.step(session, &format!("Released {gone}"));
        Ok(format!("Released {gone}."))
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
