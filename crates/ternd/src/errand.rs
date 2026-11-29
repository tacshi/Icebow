//! Errands: what a session's agent asks another computer to do (`docs/across-hosts.md`,
//! "Errands"). The person is asked first, on the session that asks. Then this host reaches the
//! other computer as its own screen does, says the request there as a person would, follows
//! the session that starts, and brings back what its agent said and the files it handed over.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tern_client::{Client, Link, Update};
use tern_proto::{
    Call, Choice, ChoiceKind, Computer, Errand, ErrandState, Event, Request, SessionId, SessionState, SessionSummary,
};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    mpsc, watch,
};

use crate::host::{Change, Host};

/// How long another computer is given to be reached and to take the request, and to say
/// which files it handed over.
const REACH: Duration = Duration::from_secs(20);
/// How long its agent's last words are waited for once its session is seen to be done. They are
/// sent before that is, and sent again to a device that began to follow the session late.
const LAST_WORDS: Duration = Duration::from_secs(3);
/// How long one asking waits for an errand when it does not say, and the longest it may.
const USUAL: u64 = 50;
const LONGEST: u64 = 600;
/// The longest a request is shown at in a step.
const STEP: usize = 140;

/// The person's choices when they are asked, as the host knows them.
const ASK: &str = "ask";
const ALWAYS: &str = "always";
const NO: &str = "no";

/// One errand: the session that asked, and how it stands, for whoever waits to hear.
struct Entry {
    session: SessionId,
    now: watch::Sender<Errand>,
}

impl Entry {
    fn stands(&self, state: ErrandState, says: impl Into<String>) {
        let says = says.into();
        self.now.send_modify(|errand| {
            errand.state = state;
            errand.says = says;
        });
    }
}

/// The errands of one host, for as long as it runs.
#[derive(Default)]
pub(crate) struct Errands {
    all: Mutex<HashMap<String, Arc<Entry>>>,
    made: AtomicU64,
}

/// The computer `wanted` names, among those this host is paired with: by the name its owner
/// gave it, however it is capitalised, or by its id.
fn named(computers: Vec<Computer>, wanted: &str) -> Result<Computer> {
    let wanted = wanted.trim();
    let names: Vec<String> = computers.iter().map(|computer| computer.name.clone()).collect();
    let is = |computer: &Computer| computer.id.0 == wanted || computer.name.trim().eq_ignore_ascii_case(wanted);
    match computers.into_iter().find(is) {
        Some(found) => Ok(found),
        None if names.is_empty() => bail!("No other computer is paired with this one."),
        None => bail!("No computer called {wanted} is paired with this one. There is: {}.", names.join(", ")),
    }
}

/// One line of `text`, no longer than a step is.
fn brief(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= STEP {
        return one;
    }
    let cut: String = one.chars().take(STEP).collect();
    format!("{}\u{2026}", cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept))
}

/// What the person is asked before `to` is: the request in full, and whether to ask it this
/// once, from now on with no asking, or not at all.
fn request(errand: &str, to: &Computer, text: &str) -> Request {
    let choice = |id: &str, name: String, kind| Choice { id: id.to_owned(), name, kind };
    let always = format!("Ask, and let agents on this computer ask {} without asking you first", to.name);
    Request {
        id: format!("errand-{errand}"),
        title: format!("Ask {} to do this?", to.name),
        what: Some(text.to_owned()),
        choices: vec![
            choice(ASK, "Ask".to_owned(), ChoiceKind::AllowOnce),
            choice(ALWAYS, always, ChoiceKind::AllowAlways),
            choice(NO, "Don\u{2019}t ask".to_owned(), ChoiceKind::RejectOnce),
        ],
    }
}

/// Whether the person lets `to` be asked: at once if they said it may be asked unasked, or
/// else by their answer to being asked now, on the session that asks. `Err` is why not.
async fn allowed(host: &Host, entry: &Entry, to: &Computer, text: &str) -> Result<(), String> {
    if host.unasked(&to.id) {
        return Ok(());
    }
    let id = entry.now.borrow().id.clone();
    let answered = host
        .raise(&entry.session, request(&id, to, text))
        .map_err(|why| format!("The person could not be asked, so {} was not: {why}", to.name))?;
    match answered.await.as_deref() {
        Ok(ASK) => Ok(()),
        Ok(ALWAYS) => {
            // Not kept, it is asked again next time: nothing is lost by that.
            let _ = host.set_unasked(&to.id, true);
            Ok(())
        }
        Ok(_) => Err(format!("The person said no: {} was not asked.", to.name)),
        Err(_) => Err(format!("The session ended before the person answered: {} was not asked.", to.name)),
    }
}

/// Whether `change` is the session that asked being stopped.
fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped)
}

/// Stops `session` on the other computer, and waits until that computer says it has ended: the
/// connection is let go after this, and a request still on its way would go with it.
async fn halted(session: &SessionId, there: &Client, updates: &mut mpsc::UnboundedReceiver<Update>) {
    if !there.ask(Call::Stop { session: session.clone() }) {
        return;
    }
    let ended = |sessions: &[SessionSummary]| {
        sessions.iter().any(|now| now.id == *session && matches!(now.state, SessionState::Stopped | SessionState::Done))
    };
    let said = async {
        loop {
            match updates.recv().await {
                Some(Update::Sessions(sessions)) if ended(&sessions) => return,
                // It had ended already, or the connection went: either way there is no more to wait for.
                Some(Update::Refused(_)) | None => return,
                Some(_) => {}
            }
        }
    };
    drop(tokio::time::timeout(REACH, said).await);
}

/// The session the other computer made of what was just said to it, once it says which: asked
/// for when the asking is called off before this end has heard. `None` if it made none.
async fn started(updates: &mut mpsc::UnboundedReceiver<Update>) -> Option<SessionId> {
    let said = async {
        loop {
            match updates.recv().await? {
                Update::Started(session) => return Some(session),
                Update::Refused(_) => return None,
                _ => {}
            }
        }
    };
    tokio::time::timeout(REACH, said).await.ok().flatten()
}

/// Says the request on the other computer and follows the session it starts there to its end:
/// that session as it ended, with what its agent said last. `Err` is why it came to nothing.
/// `here` is what this host says of its own sessions, listened to since before the session that asks
/// was last seen going: a stop of it is heard whenever it comes.
async fn carried(
    host: &Host,
    entry: &Entry,
    to: &Computer,
    text: &str,
    there: &Client,
    updates: &mut mpsc::UnboundedReceiver<Update>,
    here: &mut broadcast::Receiver<Change>,
) -> Result<(SessionSummary, Option<String>)> {
    let reached = tokio::time::sleep(REACH);
    let last_words = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(reached, last_words);
    let (mut sent, mut theirs, mut latest, mut answer) = (false, None::<SessionId>, Vec::<SessionSummary>::new(), None);
    let mut done = None::<SessionSummary>;
    loop {
        tokio::select! {
            // A stop is heard before anything more is said to the other computer.
            biased;
            change = here.recv() => {
                let called_off = match change {
                    Ok(change) => stopped(&change, &entry.session),
                    // Some of what was said went unheard: the session is looked at itself.
                    Err(RecvError::Lagged(_)) => host.was_stopped(&entry.session),
                    Err(RecvError::Closed) => bail!("This computer\u{2019}s host is stopping."),
                };
                if called_off {
                    // What was said may already be a session there that this end has not heard
                    // of yet: it is waited for, so that it is stopped too.
                    let theirs = match theirs {
                        None if sent => started(updates).await,
                        known => known,
                    };
                    if let Some(theirs) = &theirs {
                        halted(theirs, there, updates).await;
                    }
                    bail!("It was stopped with the session that asked.")
                }
            },
            update = updates.recv() => match update.context("The connection to the other computer went.")? {
                Update::Link(Link::Connected) if !sent => {
                    sent = there.ask(Call::Send {
                        text: text.to_owned(),
                        projects: Vec::new(),
                        session: None,
                        about: None,
                        files: Vec::new(),
                        mentions: Vec::new(),
                        brought: Vec::new(),
                        chosen: Vec::new(),
                    });
                }
                Update::Link(Link::Unpaired) => bail!("{} no longer shares its sessions with this computer.", to.name),
                Update::Refused(why) => bail!("{} would not take it: {why}", to.name),
                Update::Started(session) => theirs = Some(session),
                Update::Sessions(sessions) => latest = sessions,
                Update::Message { session, text } if theirs.as_ref() == Some(&session) => answer = Some(text),
                _ => {}
            },
            () = &mut reached, if theirs.is_none() => {
                bail!("{} did not answer. It may be asleep, switched off, or on another network.", to.name)
            }
            () = &mut last_words, if done.is_some() => break,
        }
        let Some(session) = theirs.as_ref().and_then(|id| latest.iter().find(|session| session.id == *id)) else {
            continue;
        };
        match session.state {
            SessionState::Running => entry.stands(ErrandState::Working, session.says.clone()),
            SessionState::Waiting => entry.stands(ErrandState::NeedsYou, session.says.clone()),
            SessionState::Stopped => bail!("{} stopped: {}", to.name, session.says),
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

/// Brings what `session` on the other computer handed over to this one, into the inbox of the
/// Session that asked: where each file now is.
async fn fetched(
    host: &Host,
    entry: &Entry,
    session: &SessionId,
    there: &Client,
    updates: &mut mpsc::UnboundedReceiver<Update>,
) -> Result<Vec<String>> {
    if !there.ask(Call::Files { session: session.clone() }) {
        bail!("The connection to the other computer went.")
    }
    let said = async {
        loop {
            match updates.recv().await {
                Some(Update::Files { from, files, .. }) => return Ok((from, files)),
                Some(Update::Refused(why)) => bail!("{why}"),
                Some(_) => {}
                None => bail!("The connection to the other computer went."),
            }
        }
    };
    let (from, files) =
        tokio::time::timeout(REACH, said).await.context("It did not say which files it handed over.")??;
    let inbox = host.inbox(&entry.session)?;
    let mut kept = Vec::new();
    for file in files {
        let (from, folder) = (from.clone(), inbox.clone());
        // It waits on the other computer, so it runs off the threads that answer devices.
        let saved = tokio::task::spawn_blocking(move || tern_client::save(&from, &file.name, &folder)).await?;
        kept.push(saved.map_err(anyhow::Error::msg)?.to_string_lossy().into_owned());
    }
    Ok(kept)
}

/// One errand from its asking to its end.
async fn run(host: Arc<Host>, entry: Arc<Entry>, to: Computer, text: String) {
    if let Err(why) = allowed(&host, &entry, &to, &text).await {
        return entry.stands(ErrandState::Refused, why);
    }
    // Listened to first and then looked at: a stop of the session that asks is either seen now
    // or heard later, and never falls between the two.
    let mut here = host.listen();
    if host.was_stopped(&entry.session) {
        return entry
            .stands(ErrandState::Refused, format!("The session that asked was stopped: {} was not asked.", to.name));
    }
    host.step(&entry.session, &format!("Asked {}: {}", to.name, brief(&text)));
    entry.stands(ErrandState::Reaching, format!("Reaching {}.", to.name));
    let (heard, mut updates) = mpsc::unbounded_channel();
    // This host is to the other computer what its own screen is: the device that paired.
    let folder = tern_link::other(host.home(), &to.id);
    let name = host.name().unwrap_or_else(|| "Another computer".to_owned());
    let linked = tern_client::Host::Linked { home: folder, code: None, name };
    let there = Client::connect(linked, move |update| drop(heard.send(update)));
    let went = async {
        let (done, answer) = carried(&host, &entry, &to, &text, &there, &mut updates, &mut here).await?;
        let files = match done.handed {
            Some(_) => fetched(&host, &entry, &done.id, &there, &mut updates).await?,
            None => Vec::new(),
        };
        anyhow::Ok((done.says, answer, files))
    };
    match went.await {
        Ok((says, answer, files)) => {
            host.step(&entry.session, &format!("{} finished: {}", to.name, brief(&says)));
            if !files.is_empty() {
                let what = if files.len() == 1 { "a file".to_owned() } else { format!("{} files", files.len()) };
                host.step(&entry.session, &format!("Brought {what} back from {}", to.name));
            }
            entry.now.send_modify(|errand| {
                errand.answer = answer;
                errand.files = files;
            });
            entry.stands(ErrandState::Done, says);
        }
        Err(why) => {
            let why = format!("{why:#}");
            host.step(&entry.session, &brief(&why));
            entry.stands(ErrandState::Failed, why);
        }
    }
}

impl Errands {
    /// The agent of `session` asks the computer called `computer` to do `text`. The errand runs
    /// from here on by itself, and is waited for by the id that comes back.
    pub(crate) fn ask(&self, host: &Arc<Host>, session: &SessionId, computer: &str, text: &str) -> Result<String> {
        let text = text.trim();
        if text.is_empty() {
            bail!("There was nothing to ask: the request was empty.")
        }
        // Only an agent in a turn of a session asks: the request to the person stands on it.
        if !host.attended(session) {
            bail!("Only the agent of a session that is running can ask another computer.")
        }
        let to = named(host.computers(), computer)?;
        let id = format!("e{}", self.made.fetch_add(1, Ordering::Relaxed) + 1);
        let first = Errand {
            id: id.clone(),
            computer: to.name.clone(),
            state: ErrandState::Asking,
            says: String::new(),
            answer: None,
            files: Vec::new(),
        };
        let entry = Arc::new(Entry { session: session.clone(), now: watch::channel(first).0 });
        self.all.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.clone(), entry.clone());
        tokio::spawn(run(host.clone(), entry, to, text.to_owned()));
        Ok(id)
    }

    /// The errand `id` as it stands when it is over, or after `wait` seconds if it is not over
    /// by then: the usual wait with 0, and never longer than the longest.
    pub(crate) async fn standing(&self, id: &str, wait: u64) -> Result<Errand> {
        let entry = self.all.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(id).cloned();
        let entry = entry.with_context(|| format!("There is no errand {id} on this host."))?;
        let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
        let mut now = entry.now.subscribe();
        let over = now.wait_for(|errand| errand.state.is_over());
        // Not over by then, it is told as it stands.
        drop(tokio::time::timeout(wait, over).await);
        Ok(entry.now.borrow().clone())
    }
}

#[cfg(test)]
mod tests {
    use tern_proto::HostId;

    use super::*;

    fn computer(id: &str, name: &str) -> Computer {
        Computer { id: HostId(id.to_owned()), name: name.to_owned(), unasked: false, reach: Vec::new() }
    }

    #[test]
    fn a_computer_is_asked_by_its_name_however_it_is_written_or_by_its_id() {
        let both = || vec![computer("aa11", "The studio PC"), computer("bb22", "Mini")];
        assert_eq!(named(both(), " the Studio pc ").unwrap().id.0, "aa11");
        assert_eq!(named(both(), "bb22").unwrap().name, "Mini");
        let unknown = named(both(), "The laptop").unwrap_err().to_string();
        assert_eq!(unknown, "No computer called The laptop is paired with this one. There is: The studio PC, Mini.");
        assert_eq!(named(Vec::new(), "Mini").unwrap_err().to_string(), "No other computer is paired with this one.");
    }

    #[test]
    fn the_person_is_asked_with_the_request_in_full_and_three_answers() {
        let asked = request("e1", &computer("aa11", "The studio PC"), "Build the Windows version");
        assert_eq!(asked.title, "Ask The studio PC to do this?");
        assert_eq!(asked.what.as_deref(), Some("Build the Windows version"));
        let kinds: Vec<_> = asked.choices.iter().map(|choice| (choice.id.as_str(), choice.kind)).collect();
        assert_eq!(
            kinds,
            [(ASK, ChoiceKind::AllowOnce), (ALWAYS, ChoiceKind::AllowAlways), (NO, ChoiceKind::RejectOnce)]
        );
    }

    #[test]
    fn a_long_request_is_one_short_line_in_a_step() {
        assert_eq!(brief("Build it\nand hand it over"), "Build it and hand it over");
        let long = brief(&"word ".repeat(60));
        assert!(long.chars().count() <= STEP + 1 && long.ends_with('\u{2026}'), "{long}");
    }
}
