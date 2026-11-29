//! Following an errand on the host it reached: what is said there, the turn it begins there to its
//! end, and the files that session handed over.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tern_client::{Client, Link, Update};
use tern_proto::{Call, ErrandState, Event, Saying, SessionId, SessionState, SessionSummary};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    mpsc,
};

use super::{Aim, Entry, Latest, REACH};
use crate::host::{Change, Host};

/// How long its agent's last words are waited for once its turn is seen to be done. They are sent
/// before that is, and sent again to a device that began to follow the session late.
const LAST_WORDS: Duration = Duration::from_secs(3);

/// Until the host reached says which sessions it has, once it is connected. `Err` if it does not
/// in time, or will not.
pub(super) async fn reached(computer: &str, updates: &mut mpsc::UnboundedReceiver<Update>) -> Result<Latest> {
    let said = async {
        loop {
            match updates.recv().await.context("The connection to it went.")? {
                Update::Sessions(sessions) => return Ok(sessions),
                Update::Link(Link::Unpaired) => bail!("{computer} no longer shares its sessions with this computer."),
                _ => {}
            }
        }
    };
    let late = || anyhow!("{computer} did not answer. It may be asleep, switched off, or on another network.");
    tokio::time::timeout(REACH, said).await.unwrap_or_else(|_| Err(late()))
}

/// Which turn of the session there is the errand's: not known until that host says, then held
/// until the turn that runs there ends, or begun. A held one is known to be let go only once it
/// was seen held: that host's answer can come before what it says of its sessions at the time,
/// and a summary from before the holding does not show it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mine {
    Unknown,
    Held { id: String, seen: bool },
    Turn(u64),
}

/// Whether `change` is the session that asked being stopped.
fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped)
}

/// An errand being followed on the host it reached.
pub(super) struct Following<'a> {
    pub host: &'a Host,
    pub entry: &'a Entry,
    pub aim: &'a Aim,
    pub there: &'a Client,
    pub updates: &'a mut mpsc::UnboundedReceiver<Update>,
}

impl Following<'_> {
    /// Says `said` there and follows the turn it begins to its end: the session as that turn
    /// left it, with what its agent said last. `Err` is why it came to nothing. `here` is what
    /// this host says of its own sessions, listened to since before the session that asks was
    /// last seen going: a stop of it is heard whenever it comes. `latest` is what the host there
    /// said of its sessions before.
    pub(super) async fn carried(
        &mut self,
        said: Saying,
        here: &mut broadcast::Receiver<Change>,
        mut latest: Latest,
    ) -> Result<(SessionSummary, Option<String>)> {
        let computer = self.aim.computer.clone();
        if !self.there.ask(Call::Send(said)) {
            bail!("The connection to {computer} went.")
        }
        let reached = tokio::time::sleep(REACH);
        let last_words = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(reached, last_words);
        let (mut theirs, mut mine, mut answer) = (self.aim.to.clone(), Mine::Unknown, None);
        let mut done = None::<SessionSummary>;
        loop {
            tokio::select! {
                // A stop is heard before anything more is said to the other host.
                biased;
                change = here.recv() => {
                    let called_off = match change {
                        Ok(change) => stopped(&change, &self.entry.session),
                        // Some of what was said went unheard: the session is looked at itself.
                        Err(RecvError::Lagged(_)) => self.host.was_stopped(&self.entry.session),
                        Err(RecvError::Closed) => bail!("This computer\u{2019}s host is stopping."),
                    };
                    if called_off {
                        self.call_off(theirs, mine).await;
                        bail!("It was stopped with the session that asked.")
                    }
                },
                update = self.updates.recv() => match update.with_context(|| format!("The connection to {computer} went."))? {
                    Update::Link(Link::Unpaired) => bail!("{computer} no longer shares its sessions with this computer."),
                    Update::Refused(why) => bail!("{computer} would not take it: {why}"),
                    Update::Started(session) => {
                        // A host that does not say which turn is its: a new session's first.
                        if self.aim.to.is_none() && mine == Mine::Unknown {
                            mine = Mine::Turn(1);
                        }
                        self.entry.now.send_modify(|errand| errand.session = Some(session.clone()));
                        theirs = Some(session);
                    }
                    Update::Sent { turn: Some(turn), .. } => mine = Mine::Turn(turn),
                    Update::Sent { held: Some(held), .. } => mine = Mine::Held { id: held, seen: false },
                    Update::Sessions(sessions) => latest = sessions,
                    Update::Message { session, text, turn } if theirs.as_ref() == Some(&session) && mine == Mine::Turn(turn) => {
                        answer = Some(text)
                    }
                    _ => {}
                },
                () = &mut reached, if mine == Mine::Unknown => bail!("{computer} did not say whether it took it."),
                () = &mut last_words, if done.is_some() => break,
            }
            let Some(session) = theirs.as_ref().and_then(|id| latest.iter().find(|session| session.id == *id)) else {
                continue;
            };
            if let Mine::Held { id, seen } = &mut mine {
                if session.held.iter().any(|kept| kept.id == *id) {
                    *seen = true;
                    if session.state == SessionState::Stopped {
                        bail!(
                            "{} was stopped before it took this: it waits there until that session goes on.",
                            self.aim.called()
                        )
                    }
                    self.entry
                        .stands(ErrandState::Working, format!("Waiting for {} to finish its turn.", self.aim.called()));
                    continue;
                }
                // Let go, it is the turn that begins next.
                if !*seen || !matches!(session.state, SessionState::Running | SessionState::Waiting) {
                    continue;
                }
                mine = Mine::Turn(session.turns);
            }
            let Mine::Turn(turn) = mine else { continue };
            // A later turn has begun there: this one is over.
            let state = if session.turns > turn { SessionState::Done } else { session.state };
            if session.turns < turn {
                continue;
            }
            match state {
                SessionState::Running => self.entry.stands(ErrandState::Working, session.says.clone()),
                SessionState::Waiting => self.entry.stands(ErrandState::NeedsYou, session.says.clone()),
                SessionState::Stopped => bail!("{} stopped: {}", self.aim.called(), session.says),
                SessionState::Done if answer.is_some() => {
                    done = Some(session.clone());
                    break;
                }
                SessionState::Done if done.is_none() => {
                    done = Some(session.clone());
                    last_words.as_mut().reset(tokio::time::Instant::now() + LAST_WORDS);
                }
                SessionState::Done => {}
            }
        }
        Ok((done.context("it was seen to be done")?, answer))
    }

    /// The session that asked was stopped: what it passed on is stopped there too, or taken back
    /// where it waits. What was said may be a session there that this end has not heard of yet:
    /// it is waited for, so that it is stopped too.
    async fn call_off(&mut self, theirs: Option<SessionId>, mine: Mine) {
        let known = match (theirs, mine) {
            (Some(theirs), mine) if mine != Mine::Unknown => Some((theirs, mine)),
            _ => self.sent().await,
        };
        match known {
            Some((theirs, Mine::Held { id, .. })) => drop(self.there.ask(Call::Withdraw { session: theirs, held: id })),
            Some((theirs, _)) => self.halted(&theirs).await,
            None => {}
        }
    }

    /// What the host there made of what was said, once it says: the session, and its turn or
    /// what it is held as. `None` if it made nothing of it in time.
    async fn sent(&mut self) -> Option<(SessionId, Mine)> {
        let said = async {
            let mut theirs = None;
            loop {
                match self.updates.recv().await? {
                    Update::Started(session) => theirs = Some(session),
                    Update::Sent { session, turn: Some(turn), .. } => return Some((session, Mine::Turn(turn))),
                    Update::Sent { session, held: Some(id), .. } => {
                        return Some((session, Mine::Held { id, seen: false }));
                    }
                    // A host that does not say: the session is stopped as it is.
                    Update::Sessions(_) if theirs.is_some() => return theirs.map(|session| (session, Mine::Turn(0))),
                    Update::Refused(_) => return None,
                    _ => {}
                }
            }
        };
        tokio::time::timeout(REACH, said).await.ok().flatten()
    }

    /// Stops `session` there, and waits until that host says it has ended: the connection is let
    /// go after this, and a request still on its way would go with it.
    async fn halted(&mut self, session: &SessionId) {
        if !self.there.ask(Call::Stop { session: session.clone() }) {
            return;
        }
        let ended = |sessions: &[SessionSummary]| {
            sessions
                .iter()
                .any(|now| now.id == *session && matches!(now.state, SessionState::Stopped | SessionState::Done))
        };
        let said = async {
            loop {
                match self.updates.recv().await {
                    Some(Update::Sessions(sessions)) if ended(&sessions) => return,
                    // It had ended already, or the connection went: either way there is no more to wait for.
                    Some(Update::Refused(_)) | None => return,
                    Some(_) => {}
                }
            }
        };
        drop(tokio::time::timeout(REACH, said).await);
    }

    /// Brings what `session` there handed over to this computer, into the inbox of the session
    /// that asked: where each file now is.
    pub(super) async fn fetched(&mut self, session: &SessionId) -> Result<Vec<String>> {
        let computer = &self.aim.computer;
        if !self.there.ask(Call::Files { session: session.clone() }) {
            bail!("The connection to {computer} went.")
        }
        let said = async {
            loop {
                match self.updates.recv().await {
                    Some(Update::Files { from, files, .. }) => return Ok((from, files)),
                    Some(Update::Refused(why)) => bail!("{why}"),
                    Some(_) => {}
                    None => bail!("The connection to {computer} went."),
                }
            }
        };
        let (from, files) =
            tokio::time::timeout(REACH, said).await.context("It did not say which files it handed over.")??;
        let inbox = self.host.inbox(&self.entry.session)?;
        let mut kept = Vec::new();
        for file in files {
            let (from, folder) = (from.clone(), inbox.clone());
            // It waits on the other host, so it runs off the threads that answer devices.
            let saved = tokio::task::spawn_blocking(move || tern_client::save(&from, &file.name, &folder)).await?;
            kept.push(saved.map_err(anyhow::Error::msg)?.to_string_lossy().into_owned());
        }
        Ok(kept)
    }
}
