use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use icebow_client::{Client, Link, Update};
use icebow_proto::{
    Call, Described, ErrandState, Event, HostSettings, Item, Saying, SessionId, SessionState, SessionSummary,
};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    mpsc,
};

use super::{Aim, Entry, Latest, Place, REACH};
use crate::host::{Change, Host};

const LAST_WORDS: Duration = Duration::from_secs(3);

pub(super) async fn reached(
    computer: &str,
    client: &Client,
    want_settings: bool,
    need_remote_overview: bool,
    updates: &mut mpsc::UnboundedReceiver<Update>,
) -> Result<(Latest, Option<HostSettings>, Option<Described>)> {
    let (latest, settings) = {
        let said = async {
            let mut sessions = None;
            let mut settings = None;
            let mut asked = false;
            let settings_call = |client: &Client| {
                if client.supports_light_errand() { Call::BriefSettings {} } else { Call::Settings {} }
            };
            loop {
                match updates.recv().await.context("The connection to it went.")? {
                    Update::Link(Link::Connected) if want_settings && !asked => {
                        asked = client.ask(settings_call(client));
                    }
                    Update::Sessions(now) => {
                        sessions = Some(now);
                        if !want_settings {
                            return Ok((sessions.unwrap(), None));
                        }
                        if !asked {
                            asked = client.ask(settings_call(client));
                        }
                        if settings.is_some() {
                            return Ok((sessions.unwrap(), settings));
                        }
                    }
                    Update::Settings(now) => {
                        settings = Some(*now);
                        if let Some(sessions) = sessions {
                            return Ok((sessions, settings));
                        }
                    }
                    Update::Link(Link::Unpaired) => {
                        bail!("{computer} no longer shares its sessions with this computer.")
                    }
                    _ => {}
                }
            }
        };
        let late = || anyhow!("{computer} did not answer. It may be asleep, switched off, or on another network.");
        tokio::time::timeout(REACH, said).await.unwrap_or_else(|_| Err(late()))?
    };
    let overview = if need_remote_overview && client.supports_light_errand() {
        let asker = client.asker();
        tokio::task::spawn_blocking(move || asker.ask(Call::PeerOverview {}, LAST_WORDS))
            .await
            .ok()
            .and_then(|res| res.ok())
            .and_then(|val| serde_json::from_value::<Described>(val["described"].clone()).ok())
    } else {
        None
    };
    Ok((latest, settings, overview))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mine {
    Unknown,
    Held { id: String, turn: Option<u64> },
    Turn(u64),
}

impl Mine {
    fn turn(&self) -> Option<u64> {
        match self {
            Self::Unknown => None,
            Self::Held { turn, .. } => *turn,
            Self::Turn(turn) => Some(*turn),
        }
    }
}

/// Whether the session that asked was stopped for good: not one that only waits for Icebow to retry
/// its turn, whose errands go on meanwhile.
fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped && !now.recovering())
}

pub(super) struct Following<'a> {
    pub host: &'a Host,
    pub entry: &'a Entry,
    pub aim: &'a Aim,
    pub there: &'a Client,
    pub updates: &'a mut mpsc::UnboundedReceiver<Update>,
}

impl Following<'_> {
    pub(super) async fn carried(
        &mut self,
        said: Saying,
        here: &mut broadcast::Receiver<Change>,
        mut latest: Latest,
        mut route_guard: Option<super::RouteGuard>,
    ) -> Result<(SessionSummary, Option<String>)> {
        let computer = self.aim.computer.clone();
        if !self.there.ask(Call::Send(said)) {
            bail!("The connection to {computer} went.")
        }
        let reached = tokio::time::sleep(REACH);
        let last_words = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(reached, last_words);
        let (mut theirs, mut mine) = (self.aim.to.clone(), Mine::Unknown);
        let mut origin_turn = None::<u64>;
        let mut messages = BTreeMap::<u64, String>::new();
        let mut done = None::<SessionSummary>;
        loop {
            tokio::select! {
                biased;
                change = here.recv() => {
                    let called_off = match change {
                        Ok(change) => stopped(&change, &self.entry.session),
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
                    Update::Refused(why) => {
                        route_guard.take();
                        bail!("{computer} would not take it: {why}")
                    }
                    Update::Started(session) => {
                        route_guard.take();
                        if self.aim.to.is_none() {
                            self.host.record_child(&self.entry.session, &self.aim.rule(), &session);
                            let child_title = super::brief(&self.aim.asked_text);
                            self.host.register_team_child(
                                &self.entry.session,
                                &self.aim.rule(),
                                &session,
                                &self.aim.computer,
                                &child_title,
                                self.aim.agent.as_deref().unwrap_or_default(),
                                &self.aim.resolved_agent_name(),
                                (!self.aim.model_name.is_empty()).then_some(self.aim.model_name.as_str()),
                                (!self.aim.effort_name.is_empty()).then_some(self.aim.effort_name.as_str()),
                                None,
                            );
                            self.host.record_spawned(
                                &self.entry.session,
                                Item::Spawned {
                                    child: session.clone(),
                                    computer: self.aim.computer.clone(),
                                    here: matches!(self.aim.place, Place::Here),
                                    agent: self.aim.resolved_agent_name(),
                                    model: self.aim.model_name.clone(),
                                    effort: self.aim.effort_name.clone(),
                                    swapped_from: self.aim.swapped_from.clone(),
                                    asked: self.aim.asked_text.clone(),
                                },
                            );
                            if mine == Mine::Unknown {
                                mine = Mine::Turn(1);
                                origin_turn = Some(1);
                                self.entry.awaited.answers_in(&session, 1);
                            }
                        }
                        self.entry.now.send_modify(|errand| errand.session = Some(session.clone()));
                        theirs = Some(session);
                    }
                    Update::Sent { turn: Some(turn), .. } => {
                        route_guard.take();
                        self.entry.awaited.taken();
                        if let Some(to) = &self.aim.to {
                            self.entry.awaited.answers_in(to, turn);
                        }
                        mine = Mine::Turn(turn);
                        origin_turn = Some(turn);
                    }
                    Update::Sent { held: Some(held), tracks_delivery, .. } => {
                        route_guard.take();
                        if !tracks_delivery {
                            bail!("The request was queued. Update the target host to track its result.")
                        }
                        self.entry.awaited.taken();
                        mine = Mine::Held { id: held, turn: None };
                        origin_turn = None;
                    }
                    Update::Delivery { session, held, turn } if theirs.as_ref() == Some(&session)
                        && matches!(&mine, Mine::Held { id, .. } if id == &held) => {
                        let turn = turn.context("The queued request was withdrawn before it ran.")?;
                        mine = Mine::Held { id: held, turn: Some(turn) };
                        origin_turn = Some(turn);
                    }
                    Update::Sessions(sessions) => latest = sessions,
                    Update::Message { session, text, turn } if theirs.as_ref() == Some(&session) => {
                        messages.insert(turn, text);
                    }
                    _ => {}
                },
                () = &mut reached, if mine == Mine::Unknown => bail!("{computer} did not say whether it took it."),
                () = &mut last_words, if done.is_some() => break,
            }
            let Some(session) = theirs.as_ref().and_then(|id| latest.iter().find(|session| session.id == *id)) else {
                continue;
            };
            if let Mine::Held { id, turn } = &mut mine
                && turn.is_none_or(|assigned| session.turns >= assigned)
                && let Some(held) = session.held.iter().find(|kept| kept.id == *id)
            {
                // A failed dispatch restores the same message to the queue for another attempt.
                *turn = None;
                origin_turn = None;
                if let Some(why) = &held.error {
                    self.entry.stands(ErrandState::NeedsYou, why.clone());
                    continue;
                }
                if session.state == SessionState::Stopped && !session.recovering() {
                    bail!(
                        "{} was stopped before it took this: it waits there until that session goes on.",
                        self.aim.called()
                    )
                }
                self.entry
                    .stands(ErrandState::Working, format!("Waiting for {} to finish its turn.", self.aim.called()));
                continue;
            }
            let Some(mut turn) = mine.turn() else { continue };
            // A turn of theirs that stopped by itself (or failed over automatically) goes on in
            // the turn Icebow retries/continues it in, and ends as that final turn did.
            if session.turns > turn && session.recovery.as_ref().is_some_and(|recovery| recovery.turn <= turn) {
                turn = session.turns;
                mine = Mine::Turn(turn);
            }
            let target_turn = if self.aim.to.is_none() { session.turns.max(turn) } else { turn };
            self.entry.awaited.answers_in(&session.id, target_turn);
            let current_answer = messages.get(&target_turn).cloned();
            let state = if session.turns > turn { SessionState::Done } else { session.state };
            if session.turns < turn {
                continue;
            }
            match state {
                SessionState::Running => self.entry.stands(ErrandState::Working, session.says.clone()),
                SessionState::Waiting => self.entry.stands(ErrandState::NeedsYou, session.says.clone()),
                SessionState::Stopped if session.recovering() => {
                    let why = session.recovery.as_ref().map_or("", |recovery| recovery.why.as_str());
                    self.entry.stands(ErrandState::Working, format!("Retrying where it stopped: {why}"));
                }
                SessionState::Stopped => bail!("{} stopped: {}", self.aim.called(), session.says),
                SessionState::Done if current_answer.is_some() => {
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
        let final_done = done.context("it was seen to be done")?;
        let answer = origin_turn.or_else(|| mine.turn()).and_then(|first| {
            let last = if self.aim.to.is_none() {
                final_done.turns.max(mine.turn().unwrap_or(first))
            } else {
                mine.turn().unwrap_or(first)
            };
            messages.range(first..=last).next_back().map(|(_, text)| text.clone())
        });
        Ok((final_done, answer))
    }

    async fn call_off(&mut self, theirs: Option<SessionId>, mine: Mine) {
        let known = match (theirs, mine) {
            (Some(theirs), mine) if mine != Mine::Unknown => Some((theirs, mine)),
            _ => self.sent().await,
        };
        match known {
            Some((theirs, Mine::Held { id, turn: None })) => {
                let _ = self.there.ask(Call::Withdraw { session: theirs, held: id });
            }
            Some((theirs, _)) => self.halted(&theirs).await,
            None => {}
        }
    }

    async fn sent(&mut self) -> Option<(SessionId, Mine)> {
        let said = async {
            let mut theirs = None;
            loop {
                match self.updates.recv().await? {
                    Update::Started(session) => {
                        if self.aim.to.is_none() {
                            self.host.record_child(&self.entry.session, &self.aim.rule(), &session);
                            let child_title = super::brief(&self.aim.asked_text);
                            self.host.register_team_child(
                                &self.entry.session,
                                &self.aim.rule(),
                                &session,
                                &self.aim.computer,
                                &child_title,
                                self.aim.agent.as_deref().unwrap_or_default(),
                                &self.aim.resolved_agent_name(),
                                (!self.aim.model_name.is_empty()).then_some(self.aim.model_name.as_str()),
                                (!self.aim.effort_name.is_empty()).then_some(self.aim.effort_name.as_str()),
                                None,
                            );
                        }
                        theirs = Some(session);
                    }
                    Update::Sent { session, turn: Some(turn), .. } => return Some((session, Mine::Turn(turn))),
                    Update::Sent { session, held: Some(id), .. } => {
                        return Some((session, Mine::Held { id, turn: None }));
                    }
                    Update::Sessions(_) if theirs.is_some() => return theirs.map(|session| (session, Mine::Turn(0))),
                    Update::Refused(_) => return None,
                    _ => {}
                }
            }
        };
        tokio::time::timeout(REACH, said).await.ok().flatten()
    }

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
                    Some(Update::Refused(_)) | None => return,
                    Some(_) => {}
                }
            }
        };
        drop(tokio::time::timeout(REACH, said).await);
    }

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
            let saved = tokio::task::spawn_blocking(move || icebow_client::save(&from, &file.name, &folder)).await?;
            kept.push(saved.map_err(anyhow::Error::msg)?.to_string_lossy().into_owned());
        }
        Ok(kept)
    }
}
