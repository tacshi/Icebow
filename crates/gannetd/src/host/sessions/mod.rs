//! The sessions on this host: a person's or an agent's request starts or goes on with one, its
//! agent is started and heard, and each turn is kept, settled, forked or rewound.

mod brought;
mod handover;
mod role_hooks;
mod roles;
mod waiting;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{
    AGENT_AUTO, Base, Branches, Branching, Call, Cells, Changes, ChoiceKind, Chosen, CiState, Event, FolderListing,
    Found, HandedFile, HostId, Item, Point, PrOffer, Project, ProjectId, QuestionAnswer, Quote, Ran, Request, Saying,
    Seq, SessionId, SessionState, SessionSummary, Shell, THIS_COMPUTER, Task, TaskState, active_option_name,
    is_model_option,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{
    asking::{Answer, Asking, CallerAnswer, CallerSink, Ended, Given},
    ci_watch::CiWatch,
    github_db,
    landings::Landings,
    results::Results,
    setup::{Has, Setup},
    shared::{Change, Screen, Shared},
};
use crate::{
    agent::{self, Ask, Did, Start},
    attached::{self, Pointed},
    files::{self, Worktree, ci},
    machine::{
        program::Program,
        terminals::{Terminals, run},
    },
    projects,
    store::{Begun, Left, Store, Taken, Timed},
};

const FOUND: usize = 6;
const REWINDING: Duration = Duration::from_secs(120);
const REMOTE_SETTLE_TIMEOUT: Duration = Duration::from_secs(10);
const MOST_DRAWN: usize = 256 * 1024;
/// How often, at most, a working agent's projects are compared again to show what it changed: each
/// look records the whole working tree, too slow in a large one to take at every step.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What an agent that asks for its plan only in words is told once the person approves it.
/// What a new session says while its worktree is made, before its agent starts.
const PREPARING: &str = "Preparing worktree\u{2026}";
const GO_AHEAD: &str = "Approved. Go ahead with the plan.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sent {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

struct QueueClaim<'a> {
    id: &'a str,
    begun: Option<Begun>,
}

impl Sent {
    pub(super) fn answer(&self) -> Value {
        let mut answer = json!({ "session": self.session });
        if let Some(turn) = self.turn {
            answer["turn"] = json!(turn);
        }
        if let Some(held) = &self.held {
            answer["held"] = json!(held);
            answer["tracks_delivery"] = json!(true);
        }
        answer
    }
}

fn first_repository(mut folders: Vec<PathBuf>, is_repository: impl Fn(&Path) -> bool) -> PathBuf {
    let at = folders.iter().position(|folder| is_repository(folder)).unwrap_or(0);
    folders.swap_remove(at)
}

fn is_pure_resting_helper(summary: &SessionSummary, has_human_said: bool) -> bool {
    if !matches!(summary.state, SessionState::Done | SessionState::Stopped) {
        return false;
    }
    if summary.paused.is_some() || !summary.held.is_empty() {
        return false;
    }
    if summary.tasks.iter().any(|task| matches!(task.state, TaskState::Running | TaskState::Paused)) {
        return false;
    }
    let ci_offered = summary.ci.as_ref().is_some_and(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered));
    let pr_offered = summary
        .pr_watch
        .as_ref()
        .and_then(|watch| watch.pending_offer.as_ref())
        .is_some_and(|offer| !matches!(offer, PrOffer::Unknown));
    if ci_offered || pr_offered {
        return false;
    }
    summary.from.is_some() && !has_human_said
}

/// Where a new session's work goes: as explicitly requested, or for a human-started session on a
/// new branch from the latest trunk so work never lands on a dirty checkout. Agent-spawned sessions
/// (`said.from.is_some()`) stay in the folder they were given so collaborating sessions share the
/// same working tree unless they explicitly ask for a worktree.
fn branching(said: &Saying) -> Branching {
    if let Some(branching) = &said.branching {
        return branching.clone();
    }
    if said.worktree {
        return Branching::New { from: Base::Current };
    }
    if said.from.is_some() {
        return Branching::Here;
    }
    Branching::New { from: Base::Trunk }
}

const LOOKING: Duration = Duration::from_secs(3);

pub(crate) const MOST_HOPS: u32 = 3;

struct Live {
    id: u64,
    name: String,
    asks: mpsc::UnboundedSender<Ask>,
    turn: u64,
    steers: bool,
    outputs: HashMap<String, Option<PathBuf>>,
    busy: Busy,
    words: agent::Words,
}

#[derive(Default)]
struct Busy {
    told: Option<String>,
    tool: Option<String>,
}

impl Busy {
    fn shown(&self) -> Option<String> {
        self.tool.clone().or_else(|| self.told.clone())
    }
}

struct PendingRewind {
    operation: u64,
    to: u64,
    done: oneshot::Sender<Result<(), String>>,
}

pub(super) struct Sessions {
    shared: Arc<Shared>,
    setup: Arc<Setup>,
    results: Arc<Results>,
    ci: Arc<CiWatch>,
    landings: Arc<Landings>,
    live: Mutex<HashMap<SessionId, Live>>,
    starts: AtomicU64,
    pace: Duration,
    tool: Option<Program>,
    asking: Asking,
    terminals: Arc<Terminals>,
    rewinds: Mutex<HashMap<SessionId, PendingRewind>>,
    worktrees: Mutex<()>,
    /// The agents sessions wait for, by name, each tried now and then until it works.
    waiting: Mutex<HashSet<String>>,
    /// Agents already tried in the current automatic failover chain for each session, so failover
    /// never loops back to an agent that just failed. Cleared when a turn completes normally.
    failover_tried: Mutex<HashMap<SessionId, HashSet<String>>>,
}

impl Sessions {
    pub(super) fn open(
        shared: Arc<Shared>,
        setup: Arc<Setup>,
        results: Arc<Results>,
        ci: Arc<CiWatch>,
        pace: Duration,
        tool: Option<Program>,
        terminals: Arc<Terminals>,
    ) -> Result<Arc<Self>> {
        shared.store().interrupt("Interrupted: the host stopped while this was running.")?;
        Ok(Arc::new(Self {
            asking: Asking::new(shared.clone()),
            landings: Landings::new(shared.clone()),
            shared,
            setup,
            results,
            ci,
            live: Mutex::new(HashMap::new()),
            starts: AtomicU64::new(0),
            pace,
            tool,
            terminals,
            rewinds: Mutex::new(HashMap::new()),
            worktrees: Mutex::new(()),
            waiting: Mutex::new(HashSet::new()),
            failover_tried: Mutex::new(HashMap::new()),
        }))
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    fn live(&self) -> MutexGuard<'_, HashMap<SessionId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn shell_folder(&self, session: Option<&SessionId>, chosen: &[ProjectId]) -> Result<PathBuf> {
        if let Some(session) = session {
            return Ok(first_repository(self.folders(session)?, |folder| folder.join(".git").exists()));
        }
        let known = self.store().projects()?;
        let picked: Vec<&Project> = known.iter().filter(|project| chosen.contains(&project.id)).collect();
        match picked.iter().find(|project| project.repository).or(picked.first()) {
            Some(project) => Ok(PathBuf::from(&project.path)),
            None => Ok(projects::home_dir().unwrap_or_else(|| self.shared.home().to_path_buf())),
        }
    }

    /// Where the host's gannetd is now.
    pub(super) fn program(&self) -> Option<PathBuf> {
        self.tool.as_ref()?.now()
    }

    /// What the person chose of the agent's own options for a session, which its agent is told at
    /// once if it is running, even in the middle of a turn.
    pub(super) fn prefer(&self, session: &SessionId, option: &str, value: &str) -> Result<()> {
        let agent = self.setup.taking_for(session).map(|(agent, _)| agent).unwrap_or_default();
        self.setup.offered(&agent, option, value)?;
        let value = Some(value).filter(|value| !value.is_empty());
        if let Some(event) = self.store().prefer(session, option, value)? {
            self.tell(Change::Shell(event));
        }
        let chosen = self.chosen(session, &agent)?;
        if let Some(live) = self.live().get(session).filter(|live| !live.name.is_empty()) {
            let _ = live.asks.send(Ask::Choose(chosen));
        }
        Ok(())
    }

    /// Each of the agent's options as the session has it: its own choice, else what Settings has.
    fn chosen(&self, session: &SessionId, agent: &str) -> Result<Vec<(String, String)>> {
        let own = self.store().preferred(session)?;
        let chosen = |option: gannet_proto::AgentOption| {
            let offers = |value: &String| option.choices.iter().any(|choice| choice.value == *value);
            let for_this = own.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
            let value = for_this.filter(offers).or(Some(option.chosen).filter(|value| !value.is_empty()))?;
            Some((option.id, value))
        };
        Ok(self.setup.options_of(agent).into_iter().filter_map(chosen).collect())
    }

    pub(super) fn snapshot(&self) -> Result<Event> {
        self.store().snapshot()
    }

    pub(super) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.store().summary(session)
    }

    pub(super) fn hops(&self, session: &SessionId) -> Result<u32> {
        self.store().hops(session)
    }

    pub(super) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        self.store().items_after(session, cursor)
    }

    pub(super) fn add_project(&self, path: &str) -> Result<()> {
        let folder = projects::look(path)?;
        let mut store = self.store();
        let taken: Vec<String> = store.projects()?.into_iter().map(|project| project.name).collect();
        let name = projects::name(&folder.path, &taken);
        let added = store.add_project(&name, &folder)?;
        drop(store);
        let Some(added) = added else { bail!("That folder is already a project.") };
        self.tell(Change::Shell(added));
        Ok(())
    }

    pub(super) async fn list_folders(&self, path: Option<String>) -> Result<FolderListing> {
        let projects: Vec<String> = self.store().projects()?.into_iter().map(|project| project.path).collect();
        let asked = path.clone();
        let looked = tokio::task::spawn_blocking(move || match asked {
            Some(path) => projects::listed(&path, &projects),
            None => Ok(projects::places(&projects)),
        });
        match tokio::time::timeout(LOOKING, looked).await {
            Ok(looked) => looked?,
            Err(_) => Ok(FolderListing {
                at: path,
                unreadable: Some(
                    "This computer is asking, on its own screen, whether Gannet may look in this folder. Answer it \
                     there, then try again."
                        .to_owned(),
                ),
                ..FolderListing::default()
            }),
        }
    }

    pub(super) fn remove_project(&self, project: &ProjectId) -> Result<()> {
        let Some(removed) = self.store().remove_project(project)? else { bail!("That project is not on this host.") };
        self.tell(Change::Shell(removed));
        Ok(())
    }

    fn pointed(&self, session: &SessionId) -> Result<Pointed> {
        let store = self.store();
        let Event::Snapshot { sessions, .. } = store.snapshot()? else { bail!("a snapshot is a snapshot") };
        let known = sessions.into_iter().find(|known| known.id == *session);
        let known = known.context("A session that was pointed at is not on this host.")?;
        let (mut more, mut last) = (Vec::new(), None);
        for timed in store.conversation(session)? {
            match timed.item {
                Item::Said { text, .. } => more.push(text),
                Item::Message { text, .. } => last = Some(text),
                Item::Step { .. }
                | Item::Mentions { .. }
                | Item::Note { .. }
                | Item::Visual { .. }
                | Item::Canvas { .. }
                | Item::Role { .. }
                | Item::Spawned { .. }
                | Item::RoleOffer { .. }
                | Item::Picture { .. }
                | Item::Todos { .. }
                | Item::Proposal { .. }
                | Item::Point { .. }
                | Item::Rewound { .. }
                | Item::Withdrawn { .. }
                | Item::Unknown => {}
            }
        }
        let unfinished = (known.state != SessionState::Done).then_some(known.says);
        Ok(Pointed {
            id: session.0.clone(),
            title: known.title,
            folders: store.folders(session)?,
            more,
            last,
            unfinished,
        })
    }

    pub(super) fn describe(&self, session: &SessionId) -> Result<Value> {
        let pointed = self.pointed(session)?;
        Ok(json!({ "title": pointed.title, "told": pointed.told() }))
    }

    pub(super) fn attach(&self, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
        attached::put(self.shared.home(), id, name, at, data)
    }

    pub(super) fn send(self: &Arc<Self>, said: &Saying, screen: Screen) -> Result<Sent> {
        self.send_inner(said, screen, None)
    }

    fn send_inner(
        self: &Arc<Self>,
        said: &Saying,
        screen: Screen,
        queued: Option<&mut QueueClaim<'_>>,
    ) -> Result<Sent> {
        let text = said.text.trim();
        let about: Vec<Quote> = said
            .about
            .iter()
            .map(|quote| Quote { words: quote.words.trim().to_owned(), reply: quote.reply.trim().to_owned() })
            .filter(|quote| !quote.words.is_empty())
            .collect();
        let replied = said.session.is_some() && about.iter().any(|quote| !quote.reply.is_empty());
        let has_files = said.files.iter().any(|file| !file.trim().is_empty());
        if text.is_empty() && !replied && !has_files {
            bail!("There was nothing to do: the request was empty.")
        }
        let hops = said.from.as_ref().map_or(0, |asker| asker.hops + 1);
        if hops > MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it \
                 goes no further. Say what is needed in your own answer instead."
            )
        }
        if said.session.is_some() && !said.folders.is_empty() {
            bail!("A session goes on in the folders it began in: other folders need a new session.")
        }
        let choice = match (&said.session, &said.agent) {
            (Some(_), Some(_)) => bail!("A session keeps the agent it began with: another agent needs a new session."),
            (Some(_), None) => None,
            (None, asked) => Some(self.setup.pin(asked.as_deref())?),
        };
        let agent = match (&said.session, &choice) {
            (Some(session), _) => self.setup.taking_for(session),
            (None, choice) => choice.as_deref().and_then(|choice| self.setup.taking_by(choice)),
        };
        let agent = agent.map(|(agent, _)| agent).unwrap_or_default();
        for chosen in &said.chosen {
            self.setup.offered(&agent, &chosen.id, &chosen.value)?;
        }
        let pointed: Vec<Pointed> = said.mentions.iter().map(|session| self.pointed(session)).collect::<Result<_>>()?;
        // What the person says while the agent waits on a card (a plan, permission, or question)
        // dismisses the card and goes to the agent as soon as that turn finishes.
        if queued.is_none()
            && said.from.is_none()
            && let Some(session) = &said.session
            && let Some((request, back)) = self.asking.dismiss_shown(session)
            && let Some(held) = self.hold(session, said, screen)?
        {
            let _ = self.choose(session, &request, &back, None, &[]);
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let is_queued = queued.is_some();
        let steering = said.session.as_ref().filter(|_| !is_queued).and_then(|session| self.steering(session));
        if queued.is_none()
            && steering.is_none()
            && let Some(session) = &said.session
            && let Some(held) = self.hold(session, said, screen)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let files = attached::taken(self.shared.home(), &said.files, screen == Screen::Own)?;
        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        let asker =
            said.from.as_ref().map(|asker| format!("\u{201c}{}\u{201d} on {}", asker.title.trim(), asker.on.trim()));
        let (session, of, prepare) = match (&said.session, &choice) {
            (Some(session), _) => {
                let sent = kept.clone();
                let (about, from) = (about.clone(), asker.clone());
                let said = Item::Said { delivery: None, text: text.to_owned(), about, from, files: sent };
                match steering {
                    Some(_) => self.steered(session, said, hops).map(|()| (session.clone(), None, None))?,
                    None => (session.clone(), Some(self.again(session, said, hops, queued)?), None),
                }
            }
            (None, choice) => {
                let mut projects = said.projects.clone();
                for folder in &said.folders {
                    projects.push(self.project_at(folder)?);
                }
                let choice = choice.as_deref().unwrap_or(AGENT_AUTO);
                let fallback = attached::listed(&names);
                let session = self.begin(text, &fallback, &projects, choice, hops, said.from.as_ref())?;
                let branching = branching(said);
                let prepare = match branching {
                    Branching::Here => None,
                    Branching::New { .. } | Branching::PullRequest { .. } => {
                        let has_repo =
                            self.store().places(&session)?.into_iter().any(|place| files::is_repository(&place.path));
                        has_repo.then_some(branching)
                    }
                    Branching::Existing { .. } => {
                        self.work_apart(&session, &branching)?;
                        None
                    }
                };
                if said.links.iter().any(|link| link.kind == gannet_proto::GitHubKind::PullRequest) {
                    let _ = self.store().keep_carried(&session);
                }
                for link in &said.links {
                    let linked_ev = github_db::link_item(&self.shared, &session, link).ok();
                    if let Some(ev) = linked_ev {
                        self.tell(Change::Shell(ev));
                    }
                    if link.kind == gannet_proto::GitHubKind::PullRequest {
                        let repo_folder = self
                            .store()
                            .folders(&session)
                            .ok()
                            .and_then(|folders| folders.into_iter().find(|f| files::is_repository(f)));
                        if let Some(folder) = repo_folder {
                            self.ci.attach_pr_for_session(
                                &session,
                                link.number,
                                &link.url,
                                link.head_sha.as_deref().unwrap_or_default(),
                                &folder,
                                None,
                            );
                        }
                    }
                }
                if let Some(asker) = &asker {
                    let options = self.setup.options_of(&agent);
                    let model = options
                        .iter()
                        .find(|o| is_model_option(o))
                        .map(|o| active_option_name(o, &said.chosen))
                        .unwrap_or_default();
                    let label = if !said.chosen.is_empty() && !agent.is_empty() && !model.is_empty() {
                        format!("Asked by the agent of {asker} ({agent} \u{00b7} {model})")
                    } else {
                        format!("Asked by the agent of {asker}")
                    };
                    self.moment(&session, &label);
                }
                (session, None, prepare)
            }
        };
        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            if steering.is_none() && !is_queued {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            }
            why
        };
        for chosen in &said.chosen {
            self.prefer(&session, &chosen.id, &chosen.value).map_err(fail_back)?;
        }
        let attached = self.store().attach(&session, &kept);
        if let Some(event) = attached.map_err(fail_back)? {
            self.tell(Change::Shell(event));
        }
        if !names.is_empty() {
            self.moment(&session, &format!("Attached {}", attached::listed(&names)));
        }
        let (told_about, quoted) = self.quoted_pictures(said.session.as_ref(), &about);
        let files: Vec<PathBuf> = files.into_iter().chain(quoted).collect();
        let mut asked = attached::asked_about(&told_about, text);
        if let Some(ran) = &said.ran {
            asked = format!("{asked}\n\n{}", run::told(ran));
        }
        for other in &pointed {
            asked = format!("{asked}\n\n{}", other.told());
        }
        if !said.roles.is_empty() {
            for role_output in self.role_context_for_main(&session, &said.roles).map_err(fail_back)? {
                asked = format!("{asked}\n\n{role_output}");
            }
        }
        for other in &said.brought {
            asked = format!("{asked}\n\n{}", attached::elsewhere(&other.text, &other.on));
        }
        if said.session.is_some()
            && let Ok(Some(failed)) = self.store().ci_to_tell(&session)
        {
            asked = format!("{asked}\n\n{}", ci::told(&failed));
        }
        if let Some(asker) = &said.from {
            asked = format!("{}\n\n{asked}", attached::asked_by(asker));
        }
        if let Some(turn) = steering {
            let steered = self.live().get(&session).is_some_and(|live| {
                live.asks.send(Ask::Steer { turn, text: asked.clone(), files: files.clone() }).is_ok()
            });
            if steered {
                return Ok(Sent { session, turn: Some(turn), held: None });
            }
            // The live agent closed before the steer reached it; start a fresh turn instead of
            // overwriting the finished turn's before-snapshot.
            let sent = kept.clone();
            let item = Item::Said { delivery: None, text: text.to_owned(), about, from: asker, files: sent };
            let of = self.again(&session, item, hops, None)?;
            let turn = self.store().turn(&session);
            let turn = turn.inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            self.ask(&session, &asked, files, Some(of)).inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            return Ok(Sent { session, turn: Some(turn), held: None });
        }
        let turn = self.store().turn(&session);
        let turn = turn.map_err(fail_back)?;
        let (turn_of, ask) = self.turn_ask(&session, &asked, files, of).map_err(fail_back)?;
        self.hand(&session, turn_of, ask, prepare).map_err(fail_back)?;
        Ok(Sent { session, turn: Some(turn), held: None })
    }

    pub(super) async fn run(
        self: &Arc<Self>,
        session: &SessionId,
        command: &str,
        size: Cells,
        screen: Screen,
    ) -> Result<Shell> {
        let command = command.trim().to_owned();
        if command.is_empty() {
            bail!("There was nothing to run.")
        }
        let folder = self.shell_folder(Some(session), &[])?;
        let (terminals, of) = (self.terminals.clone(), session.clone());
        let (shell, ran) =
            tokio::task::spawn_blocking(move || terminals.run(&folder, Some(of), size, &command)).await??;
        let (host, session) = (Arc::downgrade(self), session.clone());
        tokio::spawn(async move {
            let Ok(ran) = ran.await else { return };
            let Some(host) = host.upgrade() else { return };
            if let Err(why) = host.tell_ran(&session, ran, screen) {
                crate::host_log!("the agent of {} was not told what was run: {why:#}", session.0);
            }
        });
        Ok(shell)
    }

    fn tell_ran(self: &Arc<Self>, session: &SessionId, ran: Ran, screen: Screen) -> Result<()> {
        let said =
            Saying { text: run::said(&ran), session: Some(session.clone()), ran: Some(ran), ..Saying::default() };
        self.send(&said, screen).map(drop)
    }

    fn hold(&self, session: &SessionId, said: &Saying, screen: Screen) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({ "own": screen == Screen::Own, "call": sent });
        let replies = said.about.iter().map(|quote| quote.reply.trim()).filter(|reply| !reply.is_empty());
        let shown = match said.text.trim() {
            "" => {
                let replied = replies.collect::<Vec<_>>().join(" ");
                if !replied.is_empty() {
                    replied
                } else {
                    let names: Vec<String> = said
                        .files
                        .iter()
                        .filter_map(|file| Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()))
                        .collect();
                    attached::listed(&names)
                }
            }
            text => text.to_owned(),
        };
        let Some((held, event)) = self.store().hold(session, &shown, sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    pub(super) fn withdraw(&self, session: &SessionId, held: &str) -> Result<()> {
        let Some((timed, event)) = self.store().withdraw(session, held)? else {
            bail!("That is no longer waiting to be sent.")
        };
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        Ok(())
    }

    pub(super) fn release(self: &Arc<Self>, session: &SessionId) -> Result<bool> {
        let Some(entry) = self.store().next_held(session)? else { return Ok(false) };
        let queued = entry["id"].as_str().context("The queued message has no ID.")?;
        let mut claim = QueueClaim { id: queued, begun: None };
        let mut send = || {
            let sent = &entry["sent"];
            let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
            let call: Call = serde_json::from_value(sent["call"].clone())?;
            let Call::Send(said) = call else { bail!("The queued message could not be read.") };
            if said.session.as_ref() != Some(session) {
                bail!("The queued message belongs to another session.")
            }
            self.send_inner(&said, screen, Some(&mut claim))
        };
        match send() {
            Ok(_) => Ok(true),
            Err(why) => {
                if let Some((rewound, event)) =
                    self.store().held_error(session, &entry, claim.begun, &why.to_string())?
                {
                    if let Some(timed) = rewound {
                        self.tell(Change::Item { session: session.clone(), timed });
                    }
                    self.tell(Change::Shell(event));
                }
                Err(why)
            }
        }
    }

    /// Settles each done session once its work lands, and tidies any leftover worktrees or
    /// merged session branches left by already-settled sessions.
    pub(super) fn watch_landings(self: &Arc<Self>) {
        let settle_sessions = Arc::downgrade(self);
        let tidy_sessions = Arc::downgrade(self);
        self.landings.watch(
            move |session| {
                if let Some(sessions) = settle_sessions.upgrade() {
                    sessions.ci.landed(session);
                    let _ = sessions.settle_seen(session);
                }
            },
            move |ask_github| {
                if let Some(sessions) = tidy_sessions.upgrade() {
                    sessions.tidy_settled(ask_github);
                }
            },
        );
    }

    pub(super) fn in_front(&self) {
        self.landings.looked_at();
    }

    pub(super) fn busy_paths(&self) -> Vec<PathBuf> {
        self.store().active_folders().unwrap_or_default()
    }

    pub(super) fn settle_seen(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let (settled, should_clear) = {
            let mut store = self.store();
            let event = store.settled(session)?;
            let clear = event.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
            (event, clear)
        };
        if let Some(event) = settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event));
        }
        if should_clear {
            // Its role sidecars work in its worktree: they stop before the worktree goes.
            self.settle_role_children(session);
            self.clear_worktrees(session);
            self.cascade_settle_children(session);
        }
        Ok(())
    }

    /// Settles `session` only if it is a resting pure-helper session (no running background tasks,
    /// no pending CI/PR offers, and no human-authored turns), then cascades to its own children.
    pub(super) fn settle_helper(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let (settled, should_clear) = {
            let mut store = self.store();
            let Some(summary) = store.summary(session)? else {
                return Ok(());
            };
            let has_human = store.has_human_said(session)?;
            if !is_pure_resting_helper(&summary, has_human) {
                return Ok(());
            }
            let event = store.settled(session)?;
            let clear = event.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
            (event, clear)
        };
        if let Some(event) = &settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event.clone()));
        }
        if should_clear {
            self.clear_worktrees(session);
        }
        if settled.is_some() {
            self.cascade_settle_children(session);
        }
        Ok(())
    }

    fn cascade_settle_children(self: &Arc<Self>, root: &SessionId) {
        let mut visited = HashSet::new();
        visited.insert(root.clone());
        let mut queue = vec![root.clone()];
        let mut remote: Vec<(HostId, SessionId)> = Vec::new();

        while let Some(parent) = queue.pop() {
            let children = self.store().children(&parent).unwrap_or_default();
            for (host, child) in children {
                if host.0 != THIS_COMPUTER {
                    let pair = (host, child);
                    if !remote.contains(&pair) {
                        remote.push(pair);
                    }
                    continue;
                }
                if !visited.insert(child.clone()) {
                    continue;
                }
                let (eligible, settled, should_clear) = {
                    let mut store = self.store();
                    let Some(summary) = store.summary(&child).ok().flatten() else {
                        continue;
                    };
                    let has_human = store.has_human_said(&child).unwrap_or(true);
                    if !is_pure_resting_helper(&summary, has_human) {
                        (false, None, false)
                    } else {
                        let event = store.settled(&child).ok().flatten();
                        let clear = event.is_some() || store.is_settled_or_archived(&child).unwrap_or(false);
                        (true, event, clear)
                    }
                };
                if !eligible {
                    continue;
                }
                if let Some(event) = settled {
                    self.terminals.forget(&child);
                    self.tell(Change::Shell(event));
                }
                if should_clear {
                    self.clear_worktrees(&child);
                }
                queue.push(child);
            }
        }

        if !remote.is_empty() {
            let home = self.shared.home().to_path_buf();
            let name = self.shared.name().unwrap_or_else(|| "Another computer".to_owned());
            tokio::spawn(async move {
                for (host, child) in remote {
                    if !gannet_link::paired(&gannet_link::other(&home, &host)) {
                        continue;
                    }
                    let call = Call::SettleHelper { session: child };
                    let _ = tokio::time::timeout(
                        REMOTE_SETTLE_TIMEOUT,
                        crate::vouch::ask(&home, &host, name.clone(), call),
                    )
                    .await;
                }
            });
        }
    }

    /// Settles `sessions` and awaits their worktree and branch tidying so callers (such as merging
    /// a pull request in the GitHub view) see the updated repository and branch state right away.
    pub(super) async fn settle_and_tidy(self: &Arc<Self>, sessions: &[SessionId]) {
        let mut ready = Vec::new();
        for session in sessions {
            let (event, clear) = {
                let mut store = self.store();
                let ev = store.settled(session).ok().flatten();
                let is_done = ev.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
                (ev, is_done)
            };
            if let Some(event) = event {
                self.terminals.forget(session);
                self.tell(Change::Shell(event));
            }
            if clear {
                self.retire_settled(session);
                ready.push(session.clone());
            }
        }
        for session in &ready {
            self.cascade_settle_children(session);
        }
        for session in ready {
            for _ in 0..80 {
                if !self.live().contains_key(&session) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Self::tidy_session(self.clone(), session, true).await;
        }
    }

    /// Puts a new session in a folder of its own: in each repository it works in, on a new branch
    /// that starts from the trunk or from what the folder has checked out; or, in the first one, on
    /// a branch the person chose, the others staying as they are.
    fn work_apart(&self, session: &SessionId, branching: &Branching) -> Result<()> {
        let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let places = self.store().places(session)?;
        let mut moment = None;
        for (at, place) in places.into_iter().filter(|place| files::is_repository(&place.path)).enumerate() {
            let home = self.shared.home();
            let (worktree, named) = match branching {
                Branching::New { from } => {
                    if !files::has_commits(&place.path) {
                        continue;
                    }
                    let wt = Worktree::of(home, &session.0, &place.name, place.path);
                    let named = wt.make_from(*from);
                    (wt, named)
                }
                Branching::Existing { branch } if at == 0 => {
                    let wt = Worktree::on(home, &session.0, &place.name, place.path, branch.clone());
                    let named = wt.make_from(Base::Current);
                    (wt, named)
                }
                Branching::PullRequest { number, branch, fork } if at == 0 => {
                    let wt =
                        Worktree::for_pr(home, &session.0, &place.name, place.path, *number, branch.clone(), *fork);
                    let named = wt.make_for_pr(*number, *fork).map(|()| None);
                    (wt, named)
                }
                Branching::Existing { .. } | Branching::PullRequest { .. } | Branching::Here => continue,
            };
            let named = match named {
                Ok(named) => named,
                Err(why) => {
                    let detail = format!("{why:#}");
                    self.asking.end(session, SessionState::Stopped, &detail)?;
                    bail!("{detail}");
                }
            };
            let apart = self.store().work_apart(session, place.position, &worktree)?;
            self.tell(Change::Shell(apart));
            let branch = &worktree.branch;
            moment = Some(if worktree.made {
                let from = named.map(|named| format!(" from {named}")).unwrap_or_default();
                format!("Works on a new branch{from}, {branch}, in a folder of its own")
            } else {
                format!("Works on {branch} in a folder of its own")
            });
        }
        if let Some(moment) = moment {
            self.moment(session, &moment);
        }
        Ok(())
    }

    /// What a project's repository says about its branches, its trunk fetched and fast-forwarded
    /// first when it can be.
    pub(super) async fn branches(&self, project: &ProjectId) -> Result<Branches> {
        let known = self.store().projects()?.into_iter().find(|known| known.id == *project);
        let folder = PathBuf::from(known.context("That project is no longer on this host.")?.path);
        files::branches(project.clone(), &folder, self.busy_paths()).await
    }

    fn retire_settled(&self, session: &SessionId) -> bool {
        let mut live = self.live();
        if !self.store().is_settled_or_archived(session).unwrap_or(false) {
            return false;
        }
        let retired = live.remove(session).is_some();
        if retired {
            let _ = self.keep_tasks(session, &[]);
        }
        retired
    }

    fn clear_worktrees(self: &Arc<Self>, session: &SessionId) {
        let (has_wt, raw_made) = {
            let store = self.store();
            let wt = !store.worktrees_left(session).unwrap_or_default().is_empty();
            let made = store.made_places(session).unwrap_or_default();
            (wt, made)
        };
        let has_made = raw_made.iter().any(|place| files::is_repository(&place.folder));
        let links_merged = github_db::all_pull_links_merged(&self.shared, session);
        if !has_wt && !has_made && !links_merged {
            return;
        }
        if self.retire_settled(session) {
            return;
        }
        let (host, session) = (Arc::downgrade(self), session.clone());
        tokio::spawn(async move {
            if let Some(host) = host.upgrade() {
                Self::tidy_session(host, session, true).await;
            }
        });
    }

    /// Sweeps settled or archived sessions that still have worktrees on disk, uncleared worktree
    /// entries, or session-made branches waiting to be deleted once landed.
    fn tidy_settled(self: &Arc<Self>, ask_github: bool) {
        let weak = Arc::downgrade(self);
        tokio::task::spawn_blocking(move || {
            let Some(host) = weak.upgrade() else { return };
            let ids = host.store().settled_to_tidy().unwrap_or_default();
            let mut repo_is: HashMap<PathBuf, bool> = HashMap::new();
            let mut repo_slugs: HashMap<PathBuf, Option<String>> = HashMap::new();
            let mut repo_refs: HashMap<PathBuf, files::RepoRefs> = HashMap::new();
            let mut needed = Vec::new();
            for session in ids {
                if host.live().contains_key(&session) {
                    continue;
                }
                let (wts, raw_places) = {
                    let store = host.store();
                    (
                        store.worktrees_left(&session).unwrap_or_default(),
                        store.made_places(&session).unwrap_or_default(),
                    )
                };
                let places: Vec<crate::store::MadePlace> = raw_places
                    .into_iter()
                    .filter_map(|raw| {
                        raw.resolve(
                            |folder| *repo_is.entry(folder.to_path_buf()).or_insert_with(|| files::is_repository(folder)),
                            |folder| {
                                repo_slugs
                                    .entry(folder.to_path_buf())
                                    .or_insert_with(|| files::repo_slug(folder))
                                    .clone()
                            },
                        )
                    })
                    .collect();
                let wt_needs = wts.iter().any(|wt| wt.at.is_dir() || wt.made);
                let place_needs = places.iter().any(|p| {
                    let refs = repo_refs.entry(p.folder.clone()).or_insert_with(|| files::RepoRefs::of(&p.folder));
                    p.branches.iter().any(|b| refs.has_branch(b))
                        || p.merged_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                        || p.open_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                });
                if wt_needs || place_needs {
                    needed.push(session);
                }
            }
            drop(host);
            if needed.is_empty() {
                return;
            }
            tokio::runtime::Handle::current().spawn(async move {
                for session in needed {
                    let Some(host) = weak.upgrade() else { return };
                    Self::tidy_session(host, session, ask_github).await;
                }
            });
        });
    }

    async fn tidy_session(host: Arc<Self>, session: SessionId, ask_github: bool) {
        let (left, raw_places, folders) = {
            let store = host.store();
            if !store.is_settled_or_archived(&session).unwrap_or(false) {
                return;
            }
            (
                store.worktrees_left(&session).unwrap_or_default(),
                store.made_places(&session).unwrap_or_default(),
                store.folders(&session).unwrap_or_default(),
            )
        };
        let made_places: Vec<crate::store::MadePlace> = if raw_places.is_empty() {
            Vec::new()
        } else {
            tokio::task::spawn_blocking(move || {
                let mut slugs: HashMap<PathBuf, Option<String>> = HashMap::new();
                raw_places
                    .into_iter()
                    .filter_map(|raw| {
                        raw.resolve(files::is_repository, |folder| {
                            slugs.entry(folder.to_path_buf()).or_insert_with(|| files::repo_slug(folder)).clone()
                        })
                    })
                    .collect()
            })
            .await
            .unwrap_or_default()
        };
        let links_merged = github_db::all_pull_links_merged(&host.shared, &session);
        if left.is_empty() && made_places.is_empty() && !links_merged {
            return;
        }
        let ask_github = if ask_github {
            let sample = left
                .first()
                .map(|wt| wt.origin.as_path())
                .or_else(|| made_places.first().map(|p| p.folder.as_path()))
                .or_else(|| folders.iter().find(|f| files::is_repository(f)).map(PathBuf::as_path));
            match sample {
                Some(folder) => {
                    files::github::check_quota(host.shared.home(), folder).await.is_none_or(|q| !q.starved())
                }
                None => false,
            }
        } else {
            false
        };
        let mut merged_shas: Vec<String> = Vec::new();
        for p in &made_places {
            for (_, sha) in &p.merged_prs {
                if !sha.is_empty() && !merged_shas.contains(sha) {
                    merged_shas.push(sha.clone());
                }
            }
        }

        // What landed is asked before the worktrees lock is held, as GitHub and fetch may take seconds.
        let mut landed = HashMap::new();
        let mut sync_folders: Vec<PathBuf> = Vec::new();
        if links_merged {
            for wt in &left {
                if !sync_folders.contains(&wt.origin) {
                    sync_folders.push(wt.origin.clone());
                }
            }
            for folder in folders.into_iter().filter(|f| files::is_repository(f) && !f.join(".git").is_file()) {
                if !sync_folders.contains(&folder) {
                    sync_folders.push(folder);
                }
            }
        }
        for worktree in &left {
            if let Some(branch) = worktree.landed_branch(&merged_shas, ask_github).await {
                if ask_github {
                    let _ = files::BranchPr::delete_merged_ref(&worktree.origin, &branch.name).await;
                }
                if !sync_folders.contains(&worktree.origin) {
                    sync_folders.push(worktree.origin.clone());
                }
                landed.insert(worktree.at.clone(), branch);
            }
        }

        let mut landed_made: Vec<(PathBuf, String, Option<String>, bool)> = Vec::new();
        for place in made_places {
            let folder = place.folder.clone();
            let refs = tokio::task::spawn_blocking(move || files::RepoRefs::of(&folder)).await.unwrap_or_default();
            let any_branch = place.branches.iter().any(|b| refs.has_branch(b));
            let any_sha = place.merged_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                || place.open_prs.iter().any(|(_, sha)| refs.has_sha(sha));
            if !any_branch && !any_sha {
                continue;
            }
            let mut branches = place.branches;
            for (_, sha) in &place.open_prs {
                for branch in refs.local_branches_at(sha) {
                    if !place.held_elsewhere.contains(&branch) && !branches.contains(&branch) {
                        branches.push(branch);
                    }
                }
            }
            if ask_github {
                for (number, sha) in place.merged_prs.iter().chain(&place.open_prs) {
                    let relevant = refs.has_sha(sha) || branches.iter().any(|b| refs.remotes.contains_key(b));
                    if !relevant {
                        continue;
                    }
                    if let Ok(Some(merged)) = files::github::merged_branch(&place.folder, *number).await
                        && !merged.fork
                    {
                        if place.held_elsewhere.contains(&merged.name) {
                            continue;
                        }
                        let mut remote_gone = !merged.there;
                        if let Some(id) = &merged.deletable_there
                            && files::github::delete_ref(&place.folder, id).await.is_ok()
                        {
                            remote_gone = true;
                        }
                        if !sync_folders.contains(&place.folder) {
                            sync_folders.push(place.folder.clone());
                        }
                        if !landed_made.iter().any(|(f, n, _, _)| *f == place.folder && *n == merged.name) {
                            landed_made.push((place.folder.clone(), merged.name, Some(merged.head), remote_gone));
                        }
                    }
                }
            }
            for branch in &branches {
                if !refs.has_branch(branch) || landed_made.iter().any(|(f, n, _, _)| *f == place.folder && n == branch)
                {
                    continue;
                }
                if let Some(head) = refs.heads.get(branch).cloned() {
                    let candidate = files::Branch { name: branch.clone(), head: head.clone() };
                    let in_links = merged_shas.contains(&head);
                    let did_land = if in_links {
                        true
                    } else if ask_github {
                        candidate.landed(&place.folder).await
                    } else {
                        candidate.landed_here(&place.folder).await
                    };
                    if did_land {
                        let mut remote_gone = !refs.remotes.contains_key(branch);
                        if !remote_gone && ask_github && files::BranchPr::delete_merged_ref(&place.folder, branch).await
                        {
                            remote_gone = true;
                        }
                        if !sync_folders.contains(&place.folder) {
                            sync_folders.push(place.folder.clone());
                        }
                        landed_made.push((place.folder.clone(), branch.clone(), Some(head), remote_gone));
                    }
                } else if refs.remotes.contains_key(branch) {
                    let remote_gone = ask_github && files::BranchPr::delete_merged_ref(&place.folder, branch).await;
                    if !sync_folders.contains(&place.folder) {
                        sync_folders.push(place.folder.clone());
                    }
                    if remote_gone {
                        landed_made.push((place.folder.clone(), branch.clone(), None, true));
                    }
                }
            }
        }

        let bg_host = host.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _guard = host.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if host.live().contains_key(&session) {
                return;
            }
            let busy = host.busy_paths();
            let current = host.store().worktrees_left(&session).unwrap_or_default();
            for worktree in &current {
                if host.live().contains_key(&session) {
                    return;
                }
                let landed_branch = landed.get(&worktree.at);
                if !worktree.remove_settled(landed_branch.is_some()) {
                    continue;
                }
                let gone = worktree.forget_branch(landed_branch);
                if landed_branch.is_some() {
                    files::fast_forward_trunk(&worktree.origin, Some(&worktree.branch), &busy);
                }
                let told = host.store().cleared(worktree, gone).unwrap_or_default();
                for told in told {
                    host.tell(Change::Shell(told));
                }
            }
            if !landed_made.is_empty() && host.store().is_settled_or_archived(&session).unwrap_or(false) {
                for (folder, name, landed_head, remote_gone) in &landed_made {
                    if host.live().contains_key(&session) {
                        return;
                    }
                    files::tidy_landed_branch(folder, name, landed_head.as_deref(), *remote_gone, &busy);
                }
            }
        })
        .await;

        if !sync_folders.is_empty() {
            tokio::spawn(async move {
                for folder in &sync_folders {
                    files::sync_trunk(folder, None, bg_host.busy_paths()).await;
                }
            });
        }
    }

    pub(super) fn archive(self: &Arc<Self>, session: &SessionId, archived: bool) -> Result<()> {
        if archived {
            self.terminals.forget(session);
            self.results.close_doors(session);
            self.ci.forget(session);
        }
        if let Some(event) = self.store().archive(session, archived)? {
            self.tell(Change::Shell(event));
        }
        if archived {
            self.clear_worktrees(session);
        }
        Ok(())
    }

    pub(super) fn pin(self: &Arc<Self>, session: &SessionId, pinned: bool) -> Result<()> {
        if let Some(event) = self.store().pin(session, pinned)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn project_at(&self, path: &str) -> Result<ProjectId> {
        let folder = projects::look(path)?;
        let at = folder.path.to_string_lossy().into_owned();
        let found = || -> Result<Option<ProjectId>> {
            Ok(self.store().projects()?.into_iter().find(|project| project.path == at).map(|project| project.id))
        };
        if let Some(project) = found()? {
            return Ok(project);
        }
        self.add_project(&at)?;
        found()?.context("That folder became a project, and then was not one.")
    }

    fn begin(
        &self,
        text: &str,
        fallback: &str,
        projects: &[ProjectId],
        choice: &str,
        hops: u32,
        from: Option<&gannet_proto::Asker>,
    ) -> Result<SessionId> {
        let agent = self.setup.taking_by(choice).map(|(name, _)| name).unwrap_or_default();
        let mut store = self.store();
        let known = store.projects()?;
        let chosen: Vec<Project> = projects
            .iter()
            .map(|id| {
                known
                    .iter()
                    .find(|project| project.id == *id)
                    .cloned()
                    .context("That project is no longer on this host.")
            })
            .collect::<Result<_>>()?;
        let started = store.start(text, "Starting", &chosen, Taken { agent: &agent, choice, hops }, from)?;
        let Event::Session { session, .. } = &started else { bail!("a new session is a session") };
        let id = session.id.clone();
        // It keeps the words asked, and is called by them as a title reads them.
        let titled = if text.is_empty() { fallback.to_owned() } else { attached::titled(text) };
        let named = if titled == text { None } else { store.name(&id, &titled)? };
        drop(store);
        self.tell(Change::Shell(named.unwrap_or(started)));
        Ok(id)
    }

    fn again(&self, session: &SessionId, said: Item, hops: u32, queued: Option<&mut QueueClaim<'_>>) -> Result<u64> {
        {
            let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let worktrees = self.store().worktrees(session)?;
            for worktree in worktrees {
                worktree.make().map_err(|why| anyhow::anyhow!("{why:#}"))?;
            }
        }
        let live = self.live().get(session).map(|agent| agent.name.clone()).filter(|name| !name.is_empty());
        let agent = live.or_else(|| self.setup.taking_for(session).map(|(name, _)| name)).unwrap_or_default();
        let taken = Taken { agent: &agent, choice: "", hops };
        let begun = {
            let pending = self.rewinds();
            if pending.contains_key(session) {
                bail!("This session is going back to a message. Wait for it to finish.")
            }
            self.store().again(session, said, "Starting", taken, queued.as_ref().map(|claim| claim.id))?
        };
        let Some((timed, event)) = begun else {
            bail!("That session is still going. Stop it first, or wait for it to finish.")
        };
        let place = timed.seq.0;
        if let (Some(claim), Event::Session { session, .. }) = (queued, &event) {
            claim.begun = Some(Begun { turn: session.turns, said: place });
        }
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        self.ci.pass_over(session);
        Ok(place)
    }

    /// The folders a session works in. Sessions with no project all work in one folder, so what their
    /// agent keeps by folder, as its memory, rules and skills, carries from one to the next. One begun
    /// in a folder of its own, before they shared one, stays there: its agent finds its earlier session
    /// by that folder.
    fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(session)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let own = self.shared.home().join("scratch").join(&session.0);
        let folder = if own.is_dir() { own } else { self.shared.home().join("general") };
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        Ok(vec![folder])
    }

    /// `about` as the agent reads it, each picture quoted pointed at where it is on this computer,
    /// and those pictures, which go to the agent with what is said.
    fn quoted_pictures(&self, session: Option<&SessionId>, about: &[Quote]) -> (Vec<Quote>, Vec<PathBuf>) {
        let mut found = Vec::new();
        let told = about
            .iter()
            .map(|quote| {
                quote.picture_at(|address| {
                    let file = HandedFile::from_words(address)?;
                    let path = self.results.kept_for(session?, &file.at, &file.name)?;
                    if !found.contains(&path) {
                        found.push(path.clone());
                    }
                    Some(path.to_string_lossy().into_owned())
                })
            })
            .collect();
        (told, found)
    }

    fn ask(self: &Arc<Self>, session: &SessionId, text: &str, files: Vec<PathBuf>, of: Option<u64>) -> Result<()> {
        let (turn, ask) = self.turn_ask(session, text, files, of)?;
        self.hand(session, turn, ask, None)
    }

    fn turn_ask(&self, session: &SessionId, text: &str, files: Vec<PathBuf>, of: Option<u64>) -> Result<(u64, Ask)> {
        let turn = self.store().turn(session)?;
        let agent = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        let chosen = self.chosen(session, &agent)?;
        Ok((turn, Ask::Turn { turn, of, text: text.to_owned(), files, chosen }))
    }

    fn hand(self: &Arc<Self>, session: &SessionId, turn: u64, ask: Ask, prepare: Option<Branching>) -> Result<()> {
        self.busy(session, |busy| *busy = Busy::default());
        let taking = self.setup.taking_for(session);
        let agent = taking.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
        let mut live = self.live();
        // The stand-in that answered while no agent was there gives way to one found since.
        let stood_in = |running: &&mut Live| running.name.is_empty() && taking.is_some();
        if let Some(agent) = live.get_mut(session).filter(|running| !stood_in(running)) {
            agent.turn = turn;
            if agent.asks.send(ask.clone()).is_ok() {
                return Ok(());
            }
        }
        let home = self.shared.home().to_string_lossy().into_owned();
        let tool = self.program().map(|program| {
            let program = program.to_string_lossy().into_owned();
            [program, "tool".into(), "--home".into(), home, "--session".into(), session.0.clone()].into()
        });
        let (agent_session, allowed) = {
            let store = self.store();
            (store.agent_session(session)?, store.allowed(session)?)
        };
        let browser = agent::Browser::for_session(session);
        let (outbox, inbox) = (self.results.outbox(session)?, self.results.inbox(session)?);
        let folders = self.folders(session)?;
        let git = folders.iter().any(|folder| files::is_repository(folder));
        let github = self.setup.github() && folders.iter().any(|folder| files::repo_slug(folder).is_some());
        let has =
            Has { tools: tool.is_some(), browser: browser.is_some(), git, github, handed: &outbox, received: &inbox };
        let mut told = self.setup.told(&has);
        let role_meta = self.store().summary(session)?.and_then(|summary| summary.role);
        let read_only = role_meta.as_ref().is_some_and(|r| r.access == gannet_proto::RoleAccess::ReadOnly);
        let before = if turn > 1 {
            let now = match &ask {
                Ask::Turn { of, .. } => *of,
                _ => None,
            };
            let (opening, conversation) = {
                let store = self.store();
                let (text, files) = store.opening(session)?;
                (handover::Opening { text, files }, store.conversation(session)?)
            };
            handover::told(self.shared.home(), Some(opening), conversation, now)
        } else {
            None
        };
        let profile = self.setup.profile_for(session);
        let (env, mut disabled_tools) = profile.map(|p| (p.env, p.disabled_tools)).unwrap_or_default();
        if let Some(role) = &role_meta {
            let (role_extra, role_disabled) = self.role_system_prompt(role);
            told.push_str(&role_extra);
            for name in role_disabled {
                if !disabled_tools.contains(&name) {
                    disabled_tools.push(name);
                }
            }
        }
        let start = Start {
            folders,
            agent_session,
            outbox,
            inbox,
            attached: attached::folder(self.shared.home()),
            tool,
            allowed,
            browser: browser.clone(),
            told,
            before,
            guardian: self.setup.guardian(),
            read_only,
            env,
            disabled_tools,
            words: agent::Words::default(),
        };
        let words = start.words.clone();
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(ask);
        let command = taking.map(|(_, command)| command);
        let busy = match prepare {
            Some(_) => Busy { told: Some(PREPARING.into()), tool: None },
            None => Busy::default(),
        };
        live.insert(
            session.clone(),
            Live { id, name: agent, asks, turn, steers: false, outputs: HashMap::new(), busy, words },
        );
        drop(live);
        if prepare.is_some() {
            self.tell(Change::Busy { session: session.clone(), text: Some(PREPARING.into()) });
        }
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let mut start = start;
            let ready = match prepare {
                Some(branching) => host.prepare_apart(&session, branching, &mut start).await,
                None => true,
            };
            if ready {
                host.attend(&session, id, command, start, asked).await;
            }
            host.agent_exited(session, id, browser).await;
        });
        Ok(())
    }

    /// Makes the worktrees a new session works in, after its first message was answered, and points
    /// `start` at them. False when the session is not to start after all: it was stopped or
    /// archived meanwhile, or making them failed, which stops it with why.
    async fn prepare_apart(self: &Arc<Self>, session: &SessionId, branching: Branching, start: &mut Start) -> bool {
        let (host, apart) = (self.clone(), session.clone());
        let made = tokio::task::spawn_blocking(move || host.work_apart(&apart, &branching)).await;
        let folders = match made {
            Ok(Ok(())) => self.folders(session),
            Ok(Err(why)) => Err(why),
            Err(why) => Err(anyhow::anyhow!("{why}")),
        };
        let folders = match folders {
            Ok(folders) => folders,
            Err(why) => {
                let _ =
                    self.asking.end(session, SessionState::Stopped, &format!("Could not make its worktree: {why:#}"));
                return false;
            }
        };
        let summary = self.store().summary(session).ok().flatten();
        if !summary.is_some_and(|now| now.state == SessionState::Running) {
            return false;
        }
        let git = folders.iter().any(|folder| files::is_repository(folder));
        let github = self.setup.github() && folders.iter().any(|folder| files::repo_slug(folder).is_some());
        let has = Has {
            tools: start.tool.is_some(),
            browser: start.browser.is_some(),
            git,
            github,
            handed: &start.outbox,
            received: &start.inbox,
        };
        start.told = self.setup.told(&has);
        start.folders = folders;
        self.busy(session, |busy| busy.told = None);
        true
    }

    async fn agent_exited(self: &Arc<Self>, session: SessionId, id: u64, browser: Option<agent::Browser>) {
        let (own, replaced) = {
            let mut pending = self.rewinds();
            let mut live = self.live();
            let running = live.get(&session).map(|agent| agent.id);
            let own = running == Some(id);
            if own {
                pending.remove(&session);
                live.remove(&session);
            }
            (own, running.is_some_and(|running| running != id))
        };
        if own {
            let _ = self.keep_tasks(&session, &[]);
            self.ci.forget(&session);
        }
        // The browsers go with their agent, also when archiving ended the agent, but stay for a
        // newer agent of the session. They go before the worktrees: on Windows, a browser started
        // in one keeps it from being removed.
        if let Some(browser) = browser.filter(|_| !replaced) {
            browser.close().await;
        }
        if !replaced && self.store().is_settled_or_archived(&session).unwrap_or(false) {
            Self::tidy_session(self.clone(), session, true).await;
        }
    }

    async fn attend(
        self: &Arc<Self>,
        session: &SessionId,
        id: u64,
        command: Option<Vec<String>>,
        start: Start,
        mut asked: mpsc::UnboundedReceiver<Ask>,
    ) {
        let (to_agent, asks) = mpsc::unbounded_channel();
        let mut to_agent = Some(to_agent);
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::run(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        let (mut there, mut open) = (true, true);
        // The turn whose agent moved on since its files were last looked at: they are looked at
        // again a while after, so what it changed shows while it works, not only once it ends.
        let mut stepped: Option<u64> = None;
        let mut looks = tokio::time::interval(LOOK_AGAIN);
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                _ = looks.tick(), if stepped.is_some() => {
                    if let Some(turn) = stepped.take()
                        && self.live().get(session).is_some_and(|live| live.id == id && live.turn == turn)
                    {
                        self.keep_after(session, turn, false).await;
                    }
                }
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, of, text, files, chosen }) => {
                        self.keep_before(session, turn).await;
                        let _ = to_agent.as_ref().map(|to| to.send(Ask::Turn { turn, of, text, files, chosen }));
                    }
                    Some(other) => drop(to_agent.as_ref().map(|to| to.send(other))),
                    None => (open, to_agent) = (false, None),
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        let asked_any = matches!(did, Did::Asked(_) | Did::Allowed(_) | Did::Rewound { .. });
                        let current =
                            self.live().get(session).is_some_and(|live| live.id == id && (live.turn == turn || asked_any));
                        if !current {
                            continue;
                        }
                        let ended = matches!(did, Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed(_));
                        let finished = matches!(did, Did::Finished(_));
                        let pushes = if ended {
                            stepped = None;
                            self.keep_after(session, turn, true).await
                        } else {
                            if !matches!(did, Did::Saying(_)) {
                                stepped = Some(turn);
                            }
                            Vec::new()
                        };
                        // A file handed over is offered as it lands, while the turn goes on, not
                        // only once it ends: looked for as the agent moves on, not as it writes.
                        if !matches!(did, Did::Saying(_)) {
                            self.results.look_handed(session);
                        }
                        self.did(session, id, turn, did);
                        if ended {
                            self.ci.turn_ended(session, pushes);
                            self.landings.turn_ended();
                            if finished {
                                self.role_hooks_turn_ended(session, turn);
                            }
                        }
                    }
                    None => break,
                },
            }
        }
    }

    async fn keep_before(&self, session: &SessionId, turn: u64) {
        let places = self.store().places(session).unwrap_or_default();
        for mut place in places.into_iter().filter(|place| files::is_repository(&place.path)) {
            let (scratch, folder) = (self.shared.home().join("tmp"), place.path.clone());
            let name = format!("refs/gannet/turns/{}/{turn}/before", session.0);
            let kept = tokio::task::spawn_blocking(move || {
                files::record(&scratch, &folder, &name).map(|commit| (commit, files::Remotes::of(&folder)))
            });
            match kept.await {
                Ok(Ok((commit, remotes))) => {
                    place.before = commit;
                    self.ci.remember(session, &place.path, remotes);
                    let _ = self.store().keep_before(session, turn, &place);
                }
                Ok(Err(why)) => crate::host_log!("{} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
    }

    /// Compares each project with how it was as `turn` began and keeps what changed, so the session's
    /// Results list it. As the turn ends, it also says what was pushed meanwhile; while the turn goes
    /// on (`ended` false) it only looks, keeping the remotes for the end.
    async fn keep_after(&self, session: &SessionId, turn: u64, ended: bool) -> Vec<(PathBuf, files::Pushed)> {
        let kept = self.store().kept(session, Some(turn)).unwrap_or_default();
        let (mut files, mut projects, mut pushes) = (0, Vec::new(), Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) =
                (self.shared.home().join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/gannet/turns/{}/{turn}/after", session.0);
            let remotes = if ended { self.ci.remembered(session, &folder) } else { None };
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let files = files::changed(&folder, &before, &after)?.len() as u32;
                let own = files::Branch::of_its_own(&folder);
                let (branch, head) = own.map(|own| (own.name, own.head)).unzip();
                let pushed = remotes.and_then(|remotes| remotes.pushed_since(&folder));
                anyhow::Ok((Left { after, files, branch, head }, pushed))
            });
            match compared.await {
                Ok(Ok((left, pushed))) => {
                    pushes.extend(pushed.map(|pushed| (repository.path.clone(), pushed)));
                    let differ = left.files;
                    let _ = self.store().keep_after(session, turn, repository.position, &left);
                    if differ > 0 {
                        files += differ;
                        projects.push(repository.name);
                    }
                }
                Ok(Err(why)) => crate::host_log!("{} was not kept after a turn: {why:#}", repository.path.display()),
                Err(_) => {}
            }
        }
        if files > 0
            && let Ok(Some(event)) = self.store().changes(session, &Changes { turn, files, projects })
        {
            self.tell(Change::Shell(event));
        }
        pushes
    }

    fn did(self: &Arc<Self>, session: &SessionId, agent: u64, turn: u64, did: Did) {
        let asked = matches!(did, Did::Asked(_) | Did::Allowed(_) | Did::Rewound { .. });
        if !self.live().get(session).is_some_and(|live| live.id == agent && (live.turn == turn || asked)) {
            return;
        }
        if matches!(did, Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed(_)) {
            self.busy(session, |busy| *busy = Busy::default());
        }
        let outcome = match did {
            Did::Step(text) => self.record(session, Item::Step { text: text.clone(), moment: false }, Some(&text)),
            Did::Moment(text) => self.record(session, Item::Step { text, moment: true }, None),
            Did::Said(text) => {
                let text = self.pictures_kept(session, &text);
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::Picture(picture) => {
                let read = picture.read.as_deref();
                let kept = attached::keep_shown(self.shared.home(), session, &picture.kind, &picture.bytes, read);
                kept.and_then(|file| file.map_or(Ok(()), |file| self.record(session, Item::Picture { file }, None)))
            }
            Did::Todos(items) => self.record(session, Item::Todos { items }, None),
            Did::Proposal(text) => {
                self.role_hooks_planned(session, &text);
                self.record(session, Item::Proposal { text }, None)
            }
            Did::Planned { request, option } => self.put_plan(session, request, option),
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            Did::Allowed(allowed) => self.store().keep_allowed(session, &allowed),
            Did::Named(name) => self.store().name(session, &name).map(|named| {
                if let Some(event) = named {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Offers(options) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_options(&agent, &options))
            }
            Did::Switched { option, value } => self.store().prefer(session, &option, Some(&value)).map(|kept| {
                if let Some(event) = kept {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Commands(commands) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_commands(&agent, &commands))
            }
            Did::Finished(message) => {
                let message = self.pictures_kept(session, &message);
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                if let Err(why) = self.record(session, Item::Message { text: message.clone(), turn }, None) {
                    crate::host_log!("finished message for {} was not kept: {why:#}", session.0);
                }
                if let Some(name) = self.speaking(session) {
                    self.go_on_with(&name);
                }
                self.clear_failover_tried(session);
                let choice = self.setup.choice_for(session);
                self.setup.refresh_agent_quota(&choice);
                self.asking.end(session, SessionState::Done, says).and_then(|ended| match ended {
                    Ended::Asks => Ok(()),
                    Ended::Now | Ended::Before => self.release(session).map(drop),
                })
            }
            Did::Asked(request) => {
                // A plan put to the person for approval (as Claude Code's leaving plan mode) is a plan
                // put forward, for the roles hooked to plans.
                if let Some(plan) = &request.plan {
                    self.role_hooks_planned(session, plan);
                }
                self.asking.put(session, request.clone(), Answer::Agent).map(|asked| {
                    if !asked {
                        self.decline(session, &request);
                    }
                })
            }
            Did::Saying(text) => {
                self.tell(Change::Saying { session: session.clone(), text });
                Ok(())
            }
            Did::Busy(text) => {
                self.busy(session, |busy| busy.told = text);
                Ok(())
            }
            Did::Next(next) => self.store().predict(session, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Steers(steers) => {
                if let Some(live) = self.live().get_mut(session) {
                    live.steers = steers;
                }
                Ok(())
            }
            Did::Tasks(listed) => {
                let outputs = listed.iter().map(|known| (known.task.id.clone(), known.output.clone()));
                if let Some(live) = self.live().get_mut(session) {
                    live.outputs = outputs.collect();
                }
                let tasks: Vec<Task> = listed.into_iter().map(|known| known.task).collect();
                self.keep_tasks(session, &tasks)
            }
            Did::Woke(why) => {
                let says = if why.trim().is_empty() { "Going on" } else { why.trim() };
                self.asking.woke(session, &agent::opening(says))
            }
            Did::Ran(shown) => self.folders(session).map(|mut folders| {
                self.terminals.agent_ran(session, &folders.swap_remove(0), &shown);
            }),
            Did::Point { of, point } => self.mark(session, of, &point),
            Did::Replayed(said) => self.replayed(session, &said),
            Did::Forks(forks) => self
                .store()
                .keep_forks(session, forks)
                .map(|kept| kept.into_iter().for_each(|event| self.tell(Change::Shell(event)))),
            Did::Rewound { operation, outcome } => {
                let mut pending = self.rewinds();
                if pending.get(session).is_some_and(|p| p.operation == operation) {
                    let waiting = pending.remove(session).expect("the pending rewind holds this operation");
                    let recorded = outcome.and_then(|()| {
                        let (timed, event) = self.store().rewind(session, waiting.to).map_err(|e| e.to_string())?;
                        self.tell(Change::Item { session: session.clone(), timed });
                        self.tell(Change::Shell(event));
                        Ok(())
                    });
                    let _ = waiting.done.send(recorded);
                }
                Ok(())
            }
            Did::Stopped => Ok(()),
            Did::Out { out, said } => {
                self.out(session, out, said);
                Ok(())
            }
            Did::Failed(why) => self.asking.end(session, SessionState::Stopped, &why).map(drop),
        };
        if let Err(why) = outcome {
            crate::host_log!("an agent update for {} was not kept: {why:#}", session.0);
        }
    }

    /// The agent's words with the pictures they show from this computer's files kept beside the
    /// session, so that each device shows them.
    fn pictures_kept(&self, session: &SessionId, text: &str) -> String {
        let folders = self.folders(session).unwrap_or_default();
        let user_home = crate::projects::home_dir();
        let mut roots = folders.clone();
        roots.extend(super::results::extra_readable_roots(self.shared.home(), user_home.as_deref(), session));
        roots.push(self.shared.home().join("attached"));
        roots.push(std::env::temp_dir());
        attached::keep_pictures_in(self.shared.home(), session, folders.first().map(PathBuf::as_path), &roots, text)
    }

    fn busy(&self, session: &SessionId, change: impl FnOnce(&mut Busy)) {
        let told = self.live().get_mut(session).and_then(|live| {
            let before = live.busy.shown();
            change(&mut live.busy);
            let after = live.busy.shown();
            (after != before).then_some(after)
        });
        if let Some(text) = told {
            self.tell(Change::Busy { session: session.clone(), text });
        }
    }

    pub(super) fn tool_busy(&self, session: &SessionId, text: Option<String>, call: Option<String>) {
        if let (Some(busy), Some(call)) = (&text, call)
            && let Some(live) = self.live().get(session)
        {
            let _ = live.asks.send(Ask::Ours { call, busy: busy.clone() });
        }
        self.busy(session, |busy| busy.tool = text);
    }

    pub(super) fn busy_now(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).and_then(|live| live.busy.shown())
    }

    fn rewinds(&self) -> MutexGuard<'_, HashMap<SessionId, PendingRewind>> {
        self.rewinds.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn mark(&self, session: &SessionId, of: u64, point: &Point) -> Result<()> {
        if let Some((timed, event)) = self.store().mark_point(session, of, point)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn replayed(&self, session: &SessionId, said: &[(String, Point)]) -> Result<()> {
        let people: Vec<(u64, String)> = self
            .store()
            .conversation(session)?
            .into_iter()
            .filter_map(|timed| match timed.item {
                Item::Said { text, .. } => Some((timed.seq.0, text.trim().to_owned())),
                _ => None,
            })
            .collect();
        let mut from = 0;
        for (words, point) in said {
            let found = people[from..].iter().position(|(_, text)| !text.is_empty() && words.contains(text.as_str()));
            if let Some(found) = found {
                self.mark(session, people[from + found].0, point)?;
                from += found + 1;
            }
        }
        Ok(())
    }

    pub(super) async fn fork(self: &Arc<Self>, session: &SessionId, before: Option<u64>) -> Result<Value> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        if !known.forks {
            bail!("Its agent cannot fork a session.")
        }
        let cursor = match before {
            Some(before) => {
                let point = self.store().point(session, before)?.filter(|point| point.fork);
                Some(point.context("Its agent cannot go back to that message.")?.cursor)
            }
            None if matches!(known.state, SessionState::Running | SessionState::Waiting) => {
                bail!("It is still working. Fork from an earlier message, or wait for it to finish.")
            }
            None => None,
        };
        let agent_session = self.store().agent_session(session)?;
        let agent_session = agent_session.context("Its agent has not begun, so there is nothing to fork yet.")?;
        let (_, command) =
            self.setup.taking_for(session).context("The agent of that session is no longer on this host.")?;
        let folder = self.folders(session)?.into_iter().next().context("a session has a folder to work in")?;
        let forked = agent::fork(&command, &folder, &agent_session, cursor.as_deref()).await?;
        let mut store = self.store();
        if before.is_none()
            && store
                .summary(session)?
                .is_some_and(|now| matches!(now.state, SessionState::Running | SessionState::Waiting))
        {
            bail!("It started working again while forking. Fork from an earlier message, or wait for it to finish.")
        }
        let says = format!("Forked from \u{201c}{}\u{201d}", known.title);
        let made = store.fork(session, before, &forked, &says)?;
        drop(store);
        let Event::Session { session: fork, .. } = &made else { bail!("a fork is a session") };
        let fork = fork.id.clone();
        self.tell(Change::Shell(made));
        Ok(json!({ "session": fork }))
    }

    pub(super) async fn rewind(
        self: &Arc<Self>,
        session: &SessionId,
        to: u64,
        then: Option<Saying>,
        screen: Screen,
    ) -> Result<Value> {
        let (done, outcome) = oneshot::channel();
        let operation = self.starts.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.rewinds();
            if pending.contains_key(session) {
                bail!("This session is already going back to a message.")
            }
            let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
            if matches!(known.state, SessionState::Running | SessionState::Waiting) {
                bail!("It is still working. Stop it first, or wait for it to finish.")
            }
            let point = self.store().point(session, to)?.filter(|point| point.rewind);
            let cursor = point.context("Its agent cannot go back to that message.")?.cursor;
            let turn = known.turns;
            pending.insert(session.clone(), PendingRewind { operation, to, done });
            if let Err(why) = self.hand(session, turn, Ask::Rewind { turn, operation, cursor }, None) {
                pending.remove(session);
                return Err(why);
            }
        }
        struct ClearRewind<'a> {
            sessions: &'a Sessions,
            session: SessionId,
            operation: u64,
        }
        impl Drop for ClearRewind<'_> {
            fn drop(&mut self) {
                let mut pending = self.sessions.rewinds();
                if pending.get(&self.session).is_some_and(|p| p.operation == self.operation) {
                    pending.remove(&self.session);
                }
            }
        }
        let _clear = ClearRewind { sessions: self, session: session.clone(), operation };
        match tokio::time::timeout(REWINDING, outcome).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(why))) => bail!(why),
            Ok(Err(_)) => bail!("The agent stopped before it confirmed the rewind."),
            Err(_) => bail!("The agent has not confirmed the rewind yet."),
        }
        drop(_clear);
        match then {
            Some(said) => Ok(self.send(&Saying { session: Some(session.clone()), ..said }, screen)?.answer()),
            None => Ok(Value::Null),
        }
    }

    fn keep_tasks(&self, session: &SessionId, tasks: &[Task]) -> Result<()> {
        if let Some(event) = self.store().keep_tasks(session, tasks)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn steering(&self, session: &SessionId) -> Option<u64> {
        let turn = self.live().get(session).filter(|live| live.steers).map(|live| live.turn)?;
        let state = self.store().summary(session).ok()??.state;
        let going = matches!(state, SessionState::Running);
        going.then_some(turn)
    }

    fn steered(&self, session: &SessionId, said: Item, hops: u32) -> Result<()> {
        let before = self
            .live()
            .get(session)
            .and_then(|live| live.words.take())
            .map(|text| Item::Note { text: self.pictures_kept(session, &text) });
        let Some((recorded, event)) = self.store().steer(session, before.as_ref(), &said, hops)? else {
            bail!("That session's turn ended as this was said: say it again.")
        };
        for timed in recorded {
            self.tell(Change::Item { session: session.clone(), timed });
        }
        self.tell(Change::Shell(event));
        Ok(())
    }

    pub(super) async fn find(
        &self,
        session: Option<&SessionId>,
        projects: &[ProjectId],
        query: String,
    ) -> Result<Value> {
        let folders = match session {
            Some(session) => self.store().folders(session)?,
            None => {
                let known = self.store().projects()?;
                projects
                    .iter()
                    .filter_map(|id| known.iter().find(|project| project.id == *id).map(|project| project.path.clone()))
                    .map(PathBuf::from)
                    .collect()
            }
        };
        let asked = query.clone();
        let files = tokio::task::spawn_blocking(move || files::find(&folders, &asked, FOUND)).await?;
        Ok(json!({ "found": Found { query, files } }))
    }

    pub(super) fn draw(&self, session: &SessionId, title: &str, svg: &str) -> Result<Value> {
        let svg = svg.trim();
        if svg.len() > MOST_DRAWN {
            bail!("That picture is too big to show: keep the SVG under {} KB.", MOST_DRAWN / 1024)
        }
        let whole = svg.starts_with("<svg") && svg.ends_with("</svg>");
        if !whole {
            bail!("Give one whole SVG document, from <svg to </svg>.")
        }
        if unsafe_svg(svg) {
            bail!("A picture here does not run scripts or load outside links: draw it without them.")
        }
        let title = Some(title.trim()).filter(|title| !title.is_empty()).unwrap_or("A picture").to_owned();
        self.record(session, Item::Visual { title, svg: svg.to_owned() }, None)?;
        Ok(json!({ "told": "It shows in the session now, where the person reads your answer." }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn canvas_open(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        title: &str,
        html: &str,
        state: Value,
        focus: gannet_proto::CanvasFocus,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if !gannet_proto::valid_canvas_slug(producer) {
            bail!("Canvas producer `{producer}` must use lowercase letters, digits, `-`, or `_`.");
        }
        if !gannet_proto::valid_canvas_slug(id) {
            bail!("Canvas id `{id}` must use lowercase letters, digits, `-`, or `_`.");
        }
        if html.len() > gannet_proto::MAX_CANVAS_HTML {
            bail!("Canvas HTML is too large: keep it under {} KB.", gannet_proto::MAX_CANVAS_HTML / 1024);
        }
        let state_text = serde_json::to_string(&state)?;
        if state_text.len() > gannet_proto::MAX_CANVAS_STATE {
            bail!("Canvas state is too large: keep it under {} KB.", gannet_proto::MAX_CANVAS_STATE / 1024);
        }
        let title = Some(title.trim()).filter(|t| !t.is_empty()).unwrap_or(id).to_owned();
        let scope = gannet_proto::CanvasScope::session(session.clone());
        let (canvas, created) = self.store().upsert_canvas(&scope, producer, id, &title, html, &state, focus)?;
        if created {
            self.record(
                session,
                Item::Canvas {
                    producer: canvas.producer.clone(),
                    id: canvas.id.clone(),
                    title: canvas.title.clone(),
                    rev: canvas.rev,
                },
                None,
            )?;
        }
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
        Ok(json!({
            "canvas": {
                "id": canvas.id,
                "producer": canvas.producer,
                "title": canvas.title,
                "rev": canvas.rev,
                "created": created,
            },
            "told": format!("Canvas `{}` (rev {}) is open in Gannet's Stage.", canvas.title, canvas.rev),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn canvas_update(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        title: Option<&str>,
        html: Option<&str>,
        patches: &[gannet_proto::CanvasPatch],
        state: Option<Value>,
    ) -> Result<Value> {
        let producer = producer.trim();
        let id = id.trim();
        if !gannet_proto::valid_canvas_slug(producer) || !gannet_proto::valid_canvas_slug(id) {
            bail!("Canvas producer and id must use lowercase letters, digits, `-`, or `_`.");
        }
        let scope = gannet_proto::CanvasScope::session(session.clone());
        let canvas = self.store().update_canvas(&scope, producer, id, title, html, patches, state)?;
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
        Ok(json!({
            "canvas": {
                "id": canvas.id,
                "producer": canvas.producer,
                "title": canvas.title,
                "rev": canvas.rev,
            },
            "told": format!("Updated canvas `{}` to rev {}.", canvas.title, canvas.rev),
        }))
    }

    pub(super) fn canvas_read(
        &self,
        session: &SessionId,
        producer: &str,
        id: &str,
        include_html: bool,
    ) -> Result<Value> {
        let scope = gannet_proto::CanvasScope::session(session.clone());
        let store = self.store();
        let canvas = store
            .canvas(&scope, producer.trim(), id.trim())?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this session."))?;
        let events = store.canvas_events(&scope, &canvas.producer, &canvas.id, 50)?;
        let mut out = json!({
            "id": canvas.id,
            "producer": canvas.producer,
            "title": canvas.title,
            "rev": canvas.rev,
            "state": canvas.state,
            "events": events,
            "updated_at": canvas.updated_at,
        });
        if include_html {
            out["html"] = Value::String(canvas.html);
        }
        Ok(out)
    }

    pub(super) fn canvas_set_state(
        &self,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        patch: Value,
    ) -> Result<Value> {
        let scope = match session {
            Some(session) => gannet_proto::CanvasScope::session(session.clone()),
            None => gannet_proto::CanvasScope::Host,
        };
        let canvas = self.store().update_canvas(&scope, producer.trim(), id.trim(), None, None, &[], Some(patch))?;
        self.shared.tell(Change::Canvas(Box::new(canvas.clone())));
        Ok(json!({ "rev": canvas.rev }))
    }

    pub(super) fn canvas_event(
        self: &Arc<Self>,
        session: Option<&SessionId>,
        producer: &str,
        id: &str,
        action: &str,
        payload: Value,
        screen: Screen,
    ) -> Result<Value> {
        let scope = match session {
            Some(session) => gannet_proto::CanvasScope::session(session.clone()),
            None => gannet_proto::CanvasScope::Host,
        };
        let producer = producer.trim();
        let id = id.trim();
        let event = self.store().record_canvas_event(&scope, producer, id, action, &payload)?;
        if producer == gannet_proto::CANVAS_PRODUCER_AGENT
            && action == "send"
            && let Some(session) = session
        {
            let text = match &payload {
                Value::String(s) if !s.trim().is_empty() => s.trim().to_owned(),
                other => format!("[Canvas `{id}`]: {}", serde_json::to_string(other)?),
            };
            let _ = self.send(&Saying { text, session: Some(session.clone()), ..Saying::default() }, screen);
        }
        Ok(json!({ "event": event }))
    }

    pub(super) fn canvas_close(&self, session: Option<&SessionId>, producer: &str, id: &str) -> Result<Value> {
        let scope = match session {
            Some(session) => gannet_proto::CanvasScope::session(session.clone()),
            None => gannet_proto::CanvasScope::Host,
        };
        let producer = producer.trim().to_owned();
        let id = id.trim().to_owned();
        let removed = self.store().delete_canvas(&scope, &producer, &id)?;
        if removed {
            self.shared.tell(Change::CanvasRemoved { scope, producer, id });
        }
        Ok(json!({ "removed": removed }))
    }

    pub(super) fn canvases_for(&self, session: Option<&SessionId>) -> Result<Vec<gannet_proto::Canvas>> {
        self.store().canvases(session)
    }

    pub(super) fn task_output(&self, session: &SessionId, task: &str) -> Result<Value> {
        let kept = self.live().get(session).map(|live| live.outputs.get(task).cloned());
        let kept = kept.context("What that task printed is no longer kept: its agent has stopped.")?;
        let Some(kept) = kept.context("That task is no longer listed.")? else {
            return Ok(json!({ "printed": { "session": session, "task": task, "text": "", "unseen": true } }));
        };
        let (text, cut) = agent::printed(&kept)?;
        Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }))
    }

    pub(super) fn stop_task(&self, session: &SessionId, task: &str) -> Result<()> {
        let asked = self.live().get(session).map(|live| live.asks.send(Ask::StopTask(task.to_owned())).is_ok());
        if asked != Some(true) {
            bail!("That task's agent is no longer running.")
        }
        Ok(())
    }

    fn speaking(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty())
    }

    fn decline(&self, session: &SessionId, request: &Request) {
        let no = |kind| request.choices.iter().find(|offered| offered.kind == kind);
        let Some(no) = no(ChoiceKind::RejectOnce).or_else(|| no(ChoiceKind::RejectAlways)) else { return };
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Answer { request: request.id.clone(), choice: no.id.clone() });
        }
    }

    pub(super) fn was_stopped(&self, session: &SessionId) -> bool {
        self.store().summary(session).ok().flatten().is_some_and(|known| known.state == SessionState::Stopped)
    }

    pub(super) fn attended(&self, session: &SessionId) -> bool {
        self.live().contains_key(session)
    }

    /// Puts to the person the plan its agent asked, in words only, to have approved, once its turn
    /// has ended, as an agent that asks would put it. Their yes sets the agent's mode to the one they
    /// chose and tells it to go ahead; their no, or what they say instead, leaves it planning. A turn
    /// begun meanwhile, as one sending what they had said already, keeps the plan as written.
    fn put_plan(self: &Arc<Self>, session: &SessionId, request: Request, option: String) -> Result<()> {
        self.role_hooks_planned(session, request.plan.as_deref().unwrap_or_default());
        if self.summary(session)?.is_some_and(|known| known.state != SessionState::Done) {
            let text = request.plan.unwrap_or_default();
            return self.record(session, Item::Proposal { text }, None);
        }
        let offered = request.choices.clone();
        let answered = self.raise(session, request)?;
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::spawn(async move {
            let Ok(chose) = answered.await else { return };
            let allows = |kind| matches!(kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways);
            if !offered.iter().any(|offered| offered.id == chose && allows(offered.kind)) {
                let _ = host.release(&session);
                return;
            }
            let _ = host.prefer(&session, &option, &chose);
            let said = Saying { text: GO_AHEAD.to_owned(), session: Some(session.clone()), ..Saying::default() };
            let _ = host.send(&said, Screen::Own);
        });
        Ok(())
    }

    pub(super) fn raise(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let (answer, answered) = oneshot::channel();
        if !self.asking.put(session, request, Answer::Caller(CallerSink::Choice(answer)))? {
            bail!("That session was stopped.")
        }
        Ok(answered)
    }

    pub(super) fn raise_with_overrides(
        &self,
        session: &SessionId,
        request: Request,
    ) -> Result<oneshot::Receiver<CallerAnswer>> {
        let (answer, answered) = oneshot::channel();
        if !self.asking.put(session, request, Answer::Caller(CallerSink::WithOverrides(answer)))? {
            bail!("That session was stopped.")
        }
        Ok(answered)
    }

    pub(super) fn step(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: false }, Some(text));
    }

    pub(super) fn record_spawned(&self, session: &SessionId, item: Item) {
        if let Ok(Some((timed, event))) = self.store().append_any(session, &item) {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
    }

    fn moment(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: true }, None);
    }

    fn record(&self, session: &SessionId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((timed, event)) = self.store().append(session, &item, says)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(super) fn choose(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        choice: &str,
        override_agent: Option<&str>,
        override_chosen: &[Chosen],
    ) -> Result<()> {
        self.answer(session, request, Given::Choice { choice, override_agent, override_chosen })
    }

    /// The person's answers to the questions the agent asked as `request`.
    pub(super) fn reply(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        answers: &[QuestionAnswer],
    ) -> Result<()> {
        self.answer(session, request, Given::Answers(answers))
    }

    pub(super) fn expire_approval(self: &Arc<Self>, session: &SessionId, request: &str) -> Result<bool> {
        let Some(expired) = self.asking.expire(session, request)? else { return Ok(false) };
        if expired.rests {
            let _ = self.release(session);
        }
        Ok(true)
    }

    fn answer(self: &Arc<Self>, session: &SessionId, request: &str, given: Given<'_>) -> Result<()> {
        let answered = self.asking.answer(session, request, given)?;
        let (word, caller_answer) = match given {
            Given::Choice { choice, override_agent, override_chosen } => (
                choice.to_owned(),
                CallerAnswer {
                    choice: choice.to_owned(),
                    override_agent: override_agent.map(str::to_owned),
                    override_chosen: override_chosen.to_vec(),
                },
            ),
            Given::Expired => unreachable!(),
            Given::Answers(_) => (String::new(), CallerAnswer::default()),
        };
        for caller in answered.also {
            caller.send(CallerAnswer { choice: word.clone(), override_agent: None, override_chosen: Vec::new() });
        }
        let caller_handled = matches!(answered.to, Answer::Caller(_));
        match answered.to {
            Answer::Caller(caller) => caller.send(caller_answer),
            Answer::Agent => {
                let ask = |request: &str| match given {
                    Given::Expired => unreachable!(),
                    Given::Choice { choice, .. } => {
                        Ask::Answer { request: request.to_owned(), choice: choice.to_owned() }
                    }
                    Given::Answers(answers) => Ask::Reply { request: request.to_owned(), answers: answers.to_vec() },
                };
                let asked = self.live().get(session).map(|agent| agent.asks.clone());
                let all = std::iter::once(request).chain(answered.asked_too.iter().map(String::as_str));
                let heard = asked.is_some_and(|asks| all.map(ask).all(|ask| asks.send(ask).is_ok()));
                if !heard {
                    let gone = "The agent that asked is no longer there. Say more to go on.";
                    self.asking.end(session, SessionState::Stopped, gone)?;
                    return Ok(());
                }
            }
        }
        if answered.rests && !caller_handled {
            let _ = self.release(session);
        }
        Ok(())
    }

    pub(super) fn stop(&self, session: &SessionId) -> Result<()> {
        if !matches!(self.asking.end(session, SessionState::Stopped, "Stopped by you.")?, Ended::Now) {
            bail!("That session is not running.")
        }
        self.busy(session, |busy| *busy = Busy::default());
        self.results.look_handed(session);
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Stop);
        }
        Ok(())
    }
}

fn unsafe_svg(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    for bad in [
        "<script",
        ":script",
        "<foreignobject",
        ":foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<image",
        "javascript:",
        "vbscript:",
        "data:text/html",
    ] {
        if lower.contains(bad) {
            return true;
        }
    }
    for attr in ["href", "src"] {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(attr) {
            let after = rest[pos + attr.len()..].trim_start();
            if let Some(val) = after.strip_prefix('=') {
                let val = val.trim_start().trim_start_matches(['"', '\'']).trim_start();
                if val.starts_with("http://")
                    || val.starts_with("https://")
                    || val.starts_with("//")
                    || val.starts_with("data:")
                {
                    return true;
                }
            }
            rest = &rest[pos + attr.len()..];
        }
    }
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        if bytes[i].is_ascii_whitespace() && &bytes[i + 1..i + 3] == b"on" {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j > i + 3 {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod exit_tests {
    use super::*;

    #[tokio::test]
    async fn an_old_exit_preserves_the_new_agent_even_with_a_merged_pr() {
        let home = std::env::temp_dir().join(format!("gannet-old-exit-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let host =
            crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
                .unwrap();
        let sessions = &host.sessions;
        let session = sessions.begin("Cleanup race", "", &[], AGENT_AUTO, 0, None).unwrap();
        let link =
            serde_json::from_value(json!({"kind":"pull_request","number":12,"repo":"studio/repo","state":"merged"}))
                .unwrap();
        github_db::link_item(&sessions.shared, &session, &link).unwrap();
        let (asks, mut received) = mpsc::unbounded_channel();
        sessions.live().insert(
            session.clone(),
            Live {
                id: 2,
                name: "replacement".into(),
                asks,
                turn: 2,
                steers: false,
                outputs: HashMap::new(),
                busy: Busy::default(),
                words: agent::Words::default(),
            },
        );
        sessions.agent_exited(session.clone(), 1, None).await;
        sessions.live().get(&session).unwrap().asks.send(Ask::Stop).unwrap();
        assert!(matches!(received.try_recv(), Ok(Ask::Stop)));
        drop(host);
        std::fs::remove_dir_all(home).unwrap();
    }

    fn helper_summary() -> SessionSummary {
        SessionSummary {
            role_hooks_muted: false,
            pinned: false,
            id: SessionId("w2".into()),
            title: "Helper".into(),
            asked: None,
            projects: Vec::new(),
            state: SessionState::Done,
            says: "Done.".into(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: Some(gannet_proto::Asker {
                session: SessionId("w1".into()),
                title: "Parent".into(),
                on: "Mac".into(),
                hops: 1,
            }),
            role: None,
        }
    }

    #[test]
    fn pure_resting_helper_enforces_all_safety_rules() {
        let base = helper_summary();
        assert!(is_pure_resting_helper(&base, false));
        assert!(is_pure_resting_helper(&SessionSummary { state: SessionState::Stopped, ..base.clone() }, false));

        // Rule 1: Running, Waiting, paused, held, or running/paused background tasks.
        assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Running, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Waiting, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(
            &SessionSummary { paused: Some(gannet_proto::Paused::default()), ..base.clone() },
            false
        ));
        assert!(!is_pure_resting_helper(
            &SessionSummary {
                held: vec![gannet_proto::Held { id: "q1".into(), text: "Next".into(), error: None }],
                ..base.clone()
            },
            false
        ));
        let task = |state| Task {
            id: "t1".into(),
            name: "Build".into(),
            kind: String::new(),
            state,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: false,
        };
        assert!(!is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Running)], ..base.clone() },
            false
        ));
        assert!(!is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Paused)], ..base.clone() },
            false
        ));
        assert!(is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Completed)], ..base.clone() },
            false
        ));

        // Rule 2: Pending CI or PR offers.
        let ci = |state| gannet_proto::Ci {
            state,
            branch: "main".into(),
            commit: "abc".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 0,
            pr: None,
        };
        assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Offered)), ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::PrOffered)), ..base.clone() }, false));
        assert!(is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Passed)), ..base.clone() }, false));

        let pr_watch = |offer| gannet_proto::PrWatchState {
            number: 10,
            url: String::new(),
            auto_wake: false,
            head_sha: "abc".into(),
            wake_count: 0,
            wake_limit: 5,
            conflicts: false,
            mergeable: gannet_proto::Mergeability::Unknown,
            unaddressed_comments: 0,
            awaiting_approval: Vec::new(),
            ready_to_merge: false,
            pending_offer: offer,
        };
        assert!(!is_pure_resting_helper(
            &SessionSummary {
                pr_watch: Some(pr_watch(Some(PrOffer::ReadyToMerge { pr: 10, head_sha: "abc".into() }))),
                ..base.clone()
            },
            false
        ));
        assert!(is_pure_resting_helper(
            &SessionSummary { pr_watch: Some(pr_watch(Some(PrOffer::Unknown))), ..base.clone() },
            false
        ));

        // Rule 3: Must be created by an agent and have no human-authored turns.
        assert!(!is_pure_resting_helper(&SessionSummary { from: None, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&base, true));
    }

    #[test]
    fn default_branching_isolates_human_sessions_from_trunk_and_keeps_agent_helpers_here() {
        let human = Saying::default();
        assert_eq!(branching(&human), Branching::New { from: Base::Trunk });

        let explicit_here = Saying { branching: Some(Branching::Here), ..Saying::default() };
        assert_eq!(branching(&explicit_here), Branching::Here);

        let helper = Saying {
            from: Some(gannet_proto::Asker {
                session: SessionId("w1".into()),
                title: "Parent".into(),
                on: "Mac".into(),
                hops: 0,
            }),
            ..Saying::default()
        };
        assert_eq!(branching(&helper), Branching::Here);

        let helper_worktree = Saying { branching: Some(Branching::New { from: Base::Trunk }), ..helper };
        assert_eq!(branching(&helper_worktree), Branching::New { from: Base::Trunk });

        let legacy_ticked = Saying { worktree: true, ..Saying::default() };
        assert_eq!(branching(&legacy_ticked), Branching::New { from: Base::Current });
    }
}
