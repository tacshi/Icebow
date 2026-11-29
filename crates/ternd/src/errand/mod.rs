//! Errands: work a session's agent asks to have done in another session (`docs/across-hosts.md`,
//! "Errands"). That is a new session, on this computer or another, in the folders and with the
//! agent it names, or a session that is there already, which goes on with it. This host reaches
//! that computer's host as a screen does, at its own door or over the link, and asks the person,
//! on the session that asks. Then it says the work there as a person would, follows the turn it
//! begins to its end, and brings back what that agent said and the files it handed over. On
//! macOS, Windows or Linux alike: all of it is the protocol every screen speaks.

mod follow;
mod survey;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tern_client::Client;
use tern_proto::{
    Asker, Choice, ChoiceKind, Computer, Errand, ErrandState, HostId, Request, Saying, SessionId, SessionSummary,
    THIS_COMPUTER,
};
use tokio::sync::{mpsc, watch};

pub(crate) use survey::survey;

use crate::host::{Host, MOST_HOPS};

/// How long a computer is given to be reached and to take what is said, and to say which files
/// it handed over.
const REACH: Duration = Duration::from_secs(20);
/// How long one asking waits for an errand when it does not say, and the longest it may.
const USUAL: u64 = 50;
const LONGEST: u64 = 600;
/// The longest a request is shown at in a step.
const STEP: usize = 140;
/// The most errands one session's agent may have going at once.
const MOST_GOING: usize = 4;

/// The person's choices when they are asked, as the host knows them.
const YES: &str = "ask";
const ALWAYS: &str = "always";
const NO: &str = "no";

/// What a session's agent asks for: on which computer, in which session, and what.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    /// The computer, by its name or its id: this one when it is empty or named as this one is.
    pub computer: String,
    /// The session there to go on with; with none, a new one.
    pub to: Option<SessionId>,
    /// The folders a new session runs in there, by their paths there, the first its working
    /// folder; and the agent it has, by its name or id.
    pub folders: Vec<String>,
    pub agent: Option<String>,
    pub text: String,
}

/// Which computer an errand is done on.
#[derive(Debug, Clone)]
enum Place {
    Here,
    There(Computer),
}

/// Where an errand goes, as the person and the steps say it.
#[derive(Debug, Clone)]
struct Aim {
    place: Place,
    /// What that computer is called.
    computer: String,
    /// The session it goes on with, and the request that session began with once it is known.
    to: Option<SessionId>,
    title: String,
    folders: Vec<String>,
    agent: Option<String>,
}

/// A folder's own name, from its path on whichever system it is on.
fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(path)
}

impl Aim {
    /// What the person's "always" is kept under: the computer's id, or `here` for this one.
    fn rule(&self) -> HostId {
        match &self.place {
            Place::Here => HostId(THIS_COMPUTER.to_owned()),
            Place::There(computer) => computer.id.clone(),
        }
    }

    /// The session it goes to, as a sentence names it.
    fn called(&self) -> String {
        let title = format!("\u{201c}{}\u{201d}", brief(&self.title));
        match (&self.place, &self.to) {
            (Place::There(_), None) => self.computer.clone(),
            (Place::Here, None) => "a new session".to_owned(),
            (Place::Here, Some(_)) => title,
            (Place::There(_), Some(_)) => format!("{title} on {}", self.computer),
        }
    }

    /// Where a new session runs and with which agent, as the person is asked: " in web and api
    /// with Codex", or nothing where neither is named.
    fn within(&self) -> String {
        let mut within = String::new();
        if !self.folders.is_empty() {
            let names: Vec<String> = self.folders.iter().map(|folder| folder_name(folder).to_owned()).collect();
            within.push_str(&format!(" in {}", crate::attached::listed(&names)));
        }
        if let Some(agent) = &self.agent {
            within.push_str(&format!(" with {}", agent.trim()));
        }
        within
    }

    /// What the person is asked.
    fn question(&self) -> String {
        match (&self.place, &self.to) {
            (Place::Here, None) => format!("Start a session on this computer{} to do this?", self.within()),
            (Place::There(_), None) => format!("Ask {}{} to do this?", self.computer, self.within()),
            (_, Some(_)) => format!("Pass this to {}?", self.called()),
        }
    }

    /// What the person's "always" lets agents do from then on.
    fn always(&self) -> String {
        match &self.place {
            Place::Here => {
                "Yes, and let agents here start and message sessions on this computer without asking you".to_owned()
            }
            Place::There(to) => {
                format!("Yes, and let agents on this computer ask {} without asking you first", to.name)
            }
        }
    }

    /// The step on the session that asks, once it is passed on.
    fn asked(&self, text: &str) -> String {
        match (&self.place, &self.to) {
            (Place::There(_), None) => format!("Asked {}: {}", self.computer, brief(text)),
            (Place::Here, None) => format!("Started a session: {}", brief(text)),
            (_, Some(_)) => format!("Passed to {}: {}", self.called(), brief(text)),
        }
    }

    /// The step on the session that asks, once that session's turn is done.
    fn finished(&self, says: &str) -> String {
        let who = match (&self.place, &self.to) {
            (Place::Here, None) => "The new session".to_owned(),
            _ => self.called(),
        };
        format!("{who} finished: {}", brief(says))
    }

    /// The host there, reached as a screen reaches it: this host at its own door, or another over
    /// the link, as the device that paired with it.
    fn door(&self, host: &Host) -> tern_client::Host {
        match &self.place {
            Place::Here => tern_client::Host::Here(host.home().to_path_buf()),
            Place::There(to) => door_of(host, to),
        }
    }
}

/// The host of `to`, reached over the link as this host's own screen paired with it.
fn door_of(host: &Host, to: &Computer) -> tern_client::Host {
    let folder = tern_link::other(host.home(), &to.id);
    let name = host.name().unwrap_or_else(|| "Another computer".to_owned());
    tern_client::Host::Linked { home: folder, code: None, name }
}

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

/// The computer `wanted` names: this one when it is empty, "this computer", or this one's own
/// name; else one this host is paired with.
fn place(own: Option<&str>, computers: Vec<Computer>, wanted: &str) -> Result<Place> {
    let wanted = wanted.trim();
    let is_own = own.is_some_and(|own| own.trim().eq_ignore_ascii_case(wanted));
    if wanted.is_empty() || wanted.eq_ignore_ascii_case("this computer") || is_own {
        return Ok(Place::Here);
    }
    named(computers, wanted).map(Place::There)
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

/// What the person is asked before the errand goes on: the request in full, and whether to let
/// it go this once, from now on with no asking, or not at all.
fn request(errand: &str, aim: &Aim, text: &str) -> Request {
    let choice = |id: &str, name: String, kind| Choice { id: id.to_owned(), name, kind };
    Request {
        id: format!("errand-{errand}"),
        title: aim.question(),
        what: Some(text.to_owned()),
        choices: vec![
            choice(YES, "Yes".to_owned(), ChoiceKind::AllowOnce),
            choice(ALWAYS, aim.always(), ChoiceKind::AllowAlways),
            choice(NO, "No".to_owned(), ChoiceKind::RejectOnce),
        ],
    }
}

/// Whether the person lets the errand go on: at once if they said agents here may do so there
/// unasked, or else by their answer to being asked now, on the session that asks. `Err` is why
/// not.
async fn allowed(host: &Host, entry: &Entry, aim: &Aim, text: &str) -> Result<(), String> {
    let rule = aim.rule();
    if host.unasked(&rule) {
        return Ok(());
    }
    let id = entry.now.borrow().id.clone();
    let called = aim.called();
    let answered = host
        .raise(&entry.session, request(&id, aim, text))
        .map_err(|why| format!("The person could not be asked, so nothing was passed to {called}: {why}"))?;
    match answered.await.as_deref() {
        Ok(YES) => Ok(()),
        Ok(ALWAYS) => {
            // Not kept, it is asked again next time: nothing is lost by that.
            let _ = host.set_unasked(&rule, true);
            Ok(())
        }
        Ok(_) => Err(format!("The person said no: nothing was passed to {called}.")),
        Err(_) => Err(format!("The session ended before the person answered: nothing was passed to {called}.")),
    }
}

/// One errand from its asking to its end.
async fn run(host: Arc<Host>, entry: Arc<Entry>, mut aim: Aim, text: String, from: Asker) {
    let failed = |why: anyhow::Error| {
        let why = format!("{why:#}");
        host.step(&entry.session, &brief(&why));
        entry.stands(ErrandState::Failed, why);
    };
    // The host there is reached first: nothing is said to it until the person has answered,
    // and a computer that cannot be reached is no question for them.
    entry.stands(ErrandState::Reaching, format!("Reaching {}.", aim.computer));
    let (heard, mut updates) = mpsc::unbounded_channel();
    let there = Client::connect(aim.door(&host), move |update| drop(heard.send(update)));
    let latest = match follow::reached(&aim.computer, &mut updates).await {
        Ok(latest) => latest,
        Err(why) => return failed(why),
    };
    if let Some(to) = &aim.to {
        let Some(session) = latest.iter().find(|session| session.id == *to) else {
            let none = anyhow::anyhow!(
                "There is no session {} on {}. list_computers lists the sessions of each computer.",
                to.0,
                aim.computer
            );
            return failed(none);
        };
        aim.title = session.title.clone();
    }
    entry.stands(ErrandState::Asking, String::new());
    if let Err(why) = allowed(&host, &entry, &aim, &text).await {
        return entry.stands(ErrandState::Refused, why);
    }
    // Listened to first and then looked at: a stop of the session that asks is either seen now
    // or heard later, and never falls between the two.
    let mut here = host.listen();
    if host.was_stopped(&entry.session) {
        let called = aim.called();
        return entry.stands(
            ErrandState::Refused,
            format!("The session that asked was stopped: nothing was passed to {called}."),
        );
    }
    host.step(&entry.session, &aim.asked(&text));
    let said = Saying {
        text,
        session: aim.to.clone(),
        folders: aim.folders.clone(),
        agent: aim.agent.clone(),
        from: Some(from),
        ..Saying::default()
    };
    let mut following =
        follow::Following { host: &host, entry: &entry, aim: &aim, there: &there, updates: &mut updates };
    let went = async {
        let (done, answer) = following.carried(said, &mut here, latest).await?;
        let files = match done.handed {
            Some(_) => following.fetched(&done.id).await?,
            None => Vec::new(),
        };
        anyhow::Ok((done.says, answer, files))
    };
    match went.await {
        Ok((says, answer, files)) => {
            host.step(&entry.session, &aim.finished(&says));
            if !files.is_empty() {
                let what = if files.len() == 1 { "a file".to_owned() } else { format!("{} files", files.len()) };
                host.step(&entry.session, &format!("Brought {what} back from {}", aim.computer));
            }
            entry.now.send_modify(|errand| {
                errand.answer = answer;
                errand.files = files;
            });
            entry.stands(ErrandState::Done, says);
        }
        Err(why) => failed(why),
    }
}

impl Errands {
    /// The agent of `session` asks for work to be done in another session. The errand runs from
    /// here on by itself, and is waited for by the id that comes back.
    pub(crate) fn ask(&self, host: &Arc<Host>, session: &SessionId, asked: Asked) -> Result<String> {
        let text = asked.text.trim();
        if text.is_empty() {
            bail!("There was nothing to ask: the request was empty.")
        }
        // Only an agent in a turn of a session asks: the request to the person stands on it.
        if !host.attended(session) {
            bail!("Only the agent of a session that is running can pass work to another session.")
        }
        if asked.to.is_some() && (!asked.folders.is_empty() || asked.agent.is_some()) {
            bail!("A session goes on in its own folders, with its own agent: name those for a new session only.")
        }
        let hops = host.hops(session)?;
        if hops >= MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it goes \
                 no further from here. Say what is needed in your own answer instead."
            )
        }
        let going = self
            .lock()
            .values()
            .filter(|entry| entry.session == *session && !entry.now.borrow().state.is_over())
            .count();
        if going >= MOST_GOING {
            bail!(
                "This session has {MOST_GOING} pieces of work going in other sessions already: wait for one with \
                 wait_for_session first."
            )
        }
        let own = host.name();
        let place = place(own.as_deref(), host.computers(), &asked.computer)?;
        let computer = match &place {
            Place::Here => own.clone().unwrap_or_else(|| "this computer".to_owned()),
            Place::There(to) => to.name.clone(),
        };
        let asking = host.summary(session)?.context("The session that asks is not on this host.")?;
        let from = Asker {
            session: session.clone(),
            title: asking.title,
            on: own.unwrap_or_else(|| "another computer".to_owned()),
            hops,
        };
        let id = format!("e{}", self.made.fetch_add(1, Ordering::Relaxed) + 1);
        let first = Errand {
            id: id.clone(),
            computer: computer.clone(),
            session: asked.to.clone(),
            state: ErrandState::Reaching,
            says: String::new(),
            answer: None,
            files: Vec::new(),
        };
        let entry = Arc::new(Entry { session: session.clone(), now: watch::channel(first).0 });
        self.lock().insert(id.clone(), entry.clone());
        let aim = Aim {
            place,
            computer,
            to: asked.to,
            title: String::new(),
            folders: asked
                .folders
                .into_iter()
                .map(|folder| folder.trim().to_owned())
                .filter(|f| !f.is_empty())
                .collect(),
            agent: asked.agent.map(|agent| agent.trim().to_owned()).filter(|agent| !agent.is_empty()),
        };
        tokio::spawn(run(host.clone(), entry, aim, text.to_owned(), from));
        Ok(id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Entry>>> {
        self.all.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The errand `id` as it stands when it is over, or after `wait` seconds if it is not over
    /// by then: the usual wait with 0, and never longer than the longest.
    pub(crate) async fn standing(&self, id: &str, wait: u64) -> Result<Errand> {
        let entry = self.lock().get(id).cloned();
        let entry = entry.with_context(|| format!("There is no errand {id} on this host."))?;
        let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
        let mut now = entry.now.subscribe();
        let over = now.wait_for(|errand| errand.state.is_over());
        // Not over by then, it is told as it stands.
        drop(tokio::time::timeout(wait, over).await);
        Ok(entry.now.borrow().clone())
    }
}

/// The sessions a host's list shows, as an errand last heard them there.
type Latest = Vec<SessionSummary>;

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(id: &str, name: &str) -> Computer {
        Computer { id: HostId(id.to_owned()), name: name.to_owned(), unasked: false, reach: Vec::new() }
    }

    fn aim(place: Place, to: Option<&str>) -> Aim {
        let computer = match &place {
            Place::Here => "The Mac".to_owned(),
            Place::There(to) => to.name.clone(),
        };
        Aim {
            place,
            computer,
            to: to.map(|to| SessionId(to.to_owned())),
            title: "Fix the tax totals".to_owned(),
            folders: Vec::new(),
            agent: None,
        }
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
    fn this_computer_is_named_by_nothing_by_its_own_name_or_as_this_computer() {
        let both = || vec![computer("aa11", "The studio PC")];
        for here in ["", "  ", "this computer", "The MAC"] {
            assert!(matches!(place(Some("The Mac"), both(), here).unwrap(), Place::Here), "{here:?}");
        }
        assert!(matches!(place(Some("The Mac"), both(), "the studio pc").unwrap(), Place::There(_)));
        assert!(place(None, both(), "The Mac").is_err());
    }

    #[test]
    fn the_person_is_asked_with_the_request_in_full_where_it_goes_and_three_answers() {
        let pc = || Place::There(computer("aa11", "The studio PC"));
        let asked = request("e1", &aim(pc(), None), "Build the Windows version");
        assert_eq!(asked.title, "Ask The studio PC to do this?");
        assert_eq!(asked.what.as_deref(), Some("Build the Windows version"));
        let kinds: Vec<_> = asked.choices.iter().map(|choice| (choice.id.as_str(), choice.kind)).collect();
        assert_eq!(
            kinds,
            [(YES, ChoiceKind::AllowOnce), (ALWAYS, ChoiceKind::AllowAlways), (NO, ChoiceKind::RejectOnce)]
        );
        // A new session here, in two folders and with an agent named.
        let mut new = aim(Place::Here, None);
        new.folders = vec!["/Users/me/Code/web/".into(), "C:\\src\\api".into()];
        new.agent = Some("Codex".into());
        assert_eq!(new.question(), "Start a session on this computer in web and api with Codex to do this?");
        assert!(new.always().contains("on this computer"));
        // A session that is there.
        assert_eq!(aim(Place::Here, Some("w2")).question(), "Pass this to \u{201c}Fix the tax totals\u{201d}?");
        assert_eq!(
            aim(pc(), Some("w2")).question(),
            "Pass this to \u{201c}Fix the tax totals\u{201d} on The studio PC?"
        );
        assert_eq!(aim(pc(), None).rule().0, "aa11");
        assert_eq!(aim(Place::Here, None).rule().0, THIS_COMPUTER);
    }

    #[test]
    fn a_long_request_is_one_short_line_in_a_step() {
        assert_eq!(brief("Build it\nand hand it over"), "Build it and hand it over");
        let long = brief(&"word ".repeat(60));
        assert!(long.chars().count() <= STEP + 1 && long.ends_with('\u{2026}'), "{long}");
    }

    #[test]
    fn a_folder_is_named_by_its_own_name_on_any_system() {
        assert_eq!(folder_name("/Users/me/Code/web"), "web");
        assert_eq!(folder_name("C:\\src\\api\\"), "api");
        assert_eq!(folder_name("web"), "web");
    }
}
