mod follow;
pub(crate) mod job;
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
use gannet_client::Client;
use gannet_proto::{
    Asker, Choice, ChoiceKind, Computer, Errand, ErrandState, HostId, RemoteJob, Request, Saying, SessionId,
    SessionSummary, THIS_COMPUTER,
};
use tokio::sync::{Notify, mpsc, watch};

pub(crate) use job::AskedJob;
pub(crate) use survey::survey;

use crate::host::{Host, MOST_HOPS};

const REACH: Duration = Duration::from_secs(20);
const USUAL: u64 = 50;
const LONGEST: u64 = 600;
const STEP: usize = 140;

const YES: &str = "ask";
const ALWAYS: &str = "always";
const NO: &str = "no";

fn over(state: ErrandState) -> bool {
    matches!(state, ErrandState::Done | ErrandState::Refused | ErrandState::Failed)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    pub computer: String,
    pub to: Option<SessionId>,
    pub folders: Vec<String>,
    pub agent: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
enum Place {
    Here,
    There(Computer),
}

#[derive(Debug, Clone)]
struct Aim {
    place: Place,
    computer: String,
    to: Option<SessionId>,
    title: String,
    folders: Vec<String>,
    agent: Option<String>,
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(path)
}

impl Aim {
    fn rule(&self) -> HostId {
        match &self.place {
            Place::Here => HostId(THIS_COMPUTER.to_owned()),
            Place::There(computer) => computer.id.clone(),
        }
    }

    fn called(&self) -> String {
        let title = format!("\u{201c}{}\u{201d}", brief(&self.title));
        match (&self.place, &self.to) {
            (Place::There(_), None) => self.computer.clone(),
            (Place::Here, None) => "a new session".to_owned(),
            (Place::Here, Some(_)) => title,
            (Place::There(_), Some(_)) => format!("{title} on {}", self.computer),
        }
    }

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

    fn question(&self) -> String {
        match (&self.place, &self.to) {
            (Place::Here, None) => format!("Start a session on this computer{} to do this?", self.within()),
            (Place::There(_), None) => format!("Ask {}{} to do this?", self.computer, self.within()),
            (_, Some(_)) => format!("Pass this to {}?", self.called()),
        }
    }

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

    fn asked(&self, text: &str) -> String {
        match (&self.place, &self.to) {
            (Place::There(_), None) => format!("Asked {}: {}", self.computer, brief(text)),
            (Place::Here, None) => format!("Started a session: {}", brief(text)),
            (_, Some(_)) => format!("Passed to {}: {}", self.called(), brief(text)),
        }
    }

    fn finished(&self, says: &str) -> String {
        let who = match (&self.place, &self.to) {
            (Place::Here, None) => "The new session".to_owned(),
            _ => self.called(),
        };
        format!("{who} finished: {}", brief(says))
    }

    fn door(&self, host: &Host) -> gannet_client::Host {
        match &self.place {
            Place::Here => gannet_client::Host::Here(host.home().to_path_buf()),
            Place::There(to) => door_of(host, to),
        }
    }
}

fn door_of(host: &Host, to: &Computer) -> gannet_client::Host {
    let folder = gannet_link::other(host.home(), &to.id);
    let name = host.name().unwrap_or_else(|| "Another computer".to_owned());
    gannet_client::Host::Linked { home: folder, code: None, name }
}

struct Entry {
    session: SessionId,
    here: bool,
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

#[derive(Default)]
pub(crate) struct Errands {
    all: Mutex<HashMap<String, Arc<Entry>>>,
    jobs: Mutex<HashMap<String, Arc<job::JobEntry>>>,
    made: AtomicU64,
}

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

fn place(own: Option<&str>, computers: Vec<Computer>, wanted: &str) -> Result<Place> {
    let wanted = wanted.trim();
    let is_own = own.is_some_and(|own| own.trim().eq_ignore_ascii_case(wanted));
    if wanted.is_empty() || wanted.eq_ignore_ascii_case("this computer") || is_own {
        return Ok(Place::Here);
    }
    named(computers, wanted).map(Place::There)
}

fn brief(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= STEP {
        return one;
    }
    let cut: String = one.chars().take(STEP).collect();
    format!("{}\u{2026}", cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept))
}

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
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
    }
}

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
            let _ = host.set_unasked(&rule, true);
            Ok(())
        }
        Ok(_) => Err(format!("The person said no: nothing was passed to {called}.")),
        Err(_) => Err(format!("The session ended before the person answered: nothing was passed to {called}.")),
    }
}

async fn run(host: Arc<Host>, entry: Arc<Entry>, mut aim: Aim, text: String, from: Asker) {
    let failed = |why: anyhow::Error| {
        let why = format!("{why:#}");
        host.step(&entry.session, &brief(&why));
        entry.stands(ErrandState::Failed, why);
    };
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
    pub(crate) fn ask(&self, host: &Arc<Host>, session: &SessionId, asked: Asked) -> Result<String> {
        let text = asked.text.trim();
        if text.is_empty() {
            bail!("There was nothing to ask: the request was empty.")
        }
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
        let here = matches!(place, Place::Here);
        let entry = Arc::new(Entry { session: session.clone(), here, now: watch::channel(first).0 });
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

    /// The sessions on this computer that `session` works for now: those whose errand to it, or to
    /// a session working for them, is still going.
    pub(crate) fn asking(&self, session: &SessionId) -> Vec<SessionId> {
        let all = self.lock();
        let mut found: Vec<SessionId> = Vec::new();
        let mut next = vec![session.clone()];
        while let Some(of) = next.pop() {
            for entry in all.values().filter(|entry| entry.here) {
                let now = entry.now.borrow();
                let to_it = !over(now.state) && now.session.as_ref() == Some(&of);
                if to_it && entry.session != *session && !found.contains(&entry.session) {
                    found.push(entry.session.clone());
                    next.push(entry.session.clone());
                }
            }
        }
        found
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Entry>>> {
        self.all.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) async fn standing(&self, id: &str, wait: u64) -> Result<Errand> {
        let entry = self.lock().get(id).cloned();
        let entry = entry.with_context(|| format!("There is no errand {id} on this host."))?;
        let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
        let mut now = entry.now.subscribe();
        let over = now.wait_for(|errand| over(errand.state));
        drop(tokio::time::timeout(wait, over).await);
        Ok(entry.now.borrow().clone())
    }

    pub(crate) fn ask_job(&self, host: &Arc<Host>, session: &SessionId, asked: AskedJob) -> Result<String> {
        if asked.command.trim().is_empty() {
            bail!("There was no command to run.");
        }
        if !host.attended(session) {
            bail!("Only the agent of a session that is running can run a command on another computer.")
        }
        let own = host.name();
        let place = place(own.as_deref(), host.computers(), &asked.computer)?;
        let computer = match &place {
            Place::Here => own.unwrap_or_else(|| "this computer".to_owned()),
            Place::There(to) => to.name.clone(),
        };
        let id = format!("j{}", self.made.fetch_add(1, Ordering::Relaxed) + 1);
        let first = RemoteJob {
            id: id.clone(),
            computer: computer.clone(),
            job: None,
            state: ErrandState::Asking,
            exit_code: None,
            says: String::new(),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
        };
        let entry =
            Arc::new(job::JobEntry { session: session.clone(), now: watch::channel(first).0, cancel: Notify::new() });
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), entry.clone());
        tokio::spawn(job::run(host.clone(), entry, place, computer, asked));
        Ok(id)
    }

    pub(crate) async fn job_standing(&self, id: &str, wait: u64) -> Result<RemoteJob> {
        let entry = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no remote job {id} on this host."))?;
        Ok(job::wait_for(entry, wait).await)
    }

    pub(crate) async fn stop_job(&self, id: &str) -> Result<RemoteJob> {
        let entry = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no remote job {id} on this host."))?;
        entry.cancel.notify_one();
        Ok(job::wait_for(entry, 5).await)
    }
}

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
        let mut new = aim(Place::Here, None);
        new.folders = vec!["/Users/me/Code/web/".into(), "C:\\src\\api".into()];
        new.agent = Some("Codex".into());
        assert_eq!(new.question(), "Start a session on this computer in web and api with Codex to do this?");
        assert!(new.always().contains("on this computer"));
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
