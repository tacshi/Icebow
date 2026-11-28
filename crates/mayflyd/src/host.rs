//! The host's Works and projects: starting Works, what happens to them, and telling whoever
//! listens.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use mayfly_link::{Reached, Ticket};
use mayfly_proto::{
    Changes, Device, DeviceId, Event, HostId, Item, Opener, Project, ProjectId, Seq, WorkId, WorkState,
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::{
    acp,
    agent::{Ask, Did, Start},
    editors::Editor,
    files::{self, How, Line},
    projects, router, shape, stand_in,
    store::Store,
};

/// The most files handed to an editor at once: a turn that changed more opens these, in a
/// folder that has the rest.
const MOST_OPENED: usize = 12;
/// What the host remembers a person's choice of where to open results under.
const OPEN_IN: &str = "open_in";
/// The one place to open a result that is not the host's to start: the device opens it.
const BROWSER: &str = "browser";

/// The Changes page, as the router serves it. What it shows, it asks the host for.
const CHANGES: &str = include_str!("../../../apps-builtin/changes/index.html");

/// Whose screen something is shown on. What a host opens (the browser, an editor) opens on its
/// own screen, so only that screen is offered it: asked for from a device elsewhere, it would
/// open where nobody is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Screen {
    /// The host's own, at its socket.
    Own,
    /// A paired device's, over the link.
    Elsewhere,
}

/// Something a connected device may want to hear.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// The Works list or the projects changed.
    Shell(Event),
    /// A Work's timeline grew.
    Item { work: WorkId, seq: Seq, item: Item },
    /// A device is no longer trusted: its connections end.
    Untrusted(DeviceId),
}

/// How long a pairing code is good for.
const INVITE_LASTS: Duration = Duration::from_secs(5 * 60);

/// The longest name a device is given: one that fits its row in the list.
const DEVICE_NAME: usize = 40;

/// A pairing code that has been made and not yet used.
struct Invite {
    secret: String,
    until: Instant,
}

/// The host as the link knows it: its key, and where a device can reach it now.
struct Linked {
    id: HostId,
    reach: Box<dyn Fn() -> Reached + Send + Sync>,
}

/// What the host remembers a person's choice of relays under.
const RELAYS: &str = "relays";

/// A Work's agent while its process is there to be asked.
struct Live {
    /// Which start of an agent this is, so one that ends late does not take a later one's place.
    id: u64,
    asks: mpsc::UnboundedSender<Ask>,
    /// The turn in hand. What an agent reports about an earlier one is dropped.
    turn: u64,
}

pub(crate) struct Host {
    home: PathBuf,
    store: Mutex<Store>,
    changes: broadcast::Sender<Change>,
    live: Mutex<HashMap<WorkId, Live>>,
    starts: AtomicU64,
    /// The command that starts this host's agent, speaking ACP. With none, a stand-in takes turns.
    agent: Option<Vec<String>>,
    /// How long the stand-in takes over each step.
    pace: Duration,
    /// Where each Work's Changes page is served to each kind of screen, once one has opened it.
    doors: Mutex<HashMap<(WorkId, Screen), router::Door>>,
    /// The editors a result can be opened in on this host.
    editors: Vec<Editor>,
    /// Who this host is on the link, once it answers there.
    linked: OnceLock<Linked>,
    /// The pairing codes made and not yet used.
    invites: Mutex<Vec<Invite>>,
    /// The devices connected now, each with how many connections it has.
    here: Mutex<HashMap<DeviceId, u32>>,
}

impl Host {
    pub(crate) fn open(
        home: &Path,
        pace: Duration,
        agent: Option<Vec<String>>,
        editors: Vec<Editor>,
    ) -> Result<Arc<Self>> {
        let mut store = Store::open(&home.join("state.sqlite"))?;
        // Agents are children of the daemon: a Work that was running when it stopped is not now.
        store.interrupt("Interrupted: the host stopped while this was running.")?;
        Ok(Arc::new(Self {
            home: home.to_path_buf(),
            store: Mutex::new(store),
            changes: broadcast::channel(256).0,
            live: Mutex::new(HashMap::new()),
            starts: AtomicU64::new(0),
            agent,
            pace,
            doors: Mutex::new(HashMap::new()),
            editors,
            linked: OnceLock::new(),
            invites: Mutex::new(Vec::new()),
            here: Mutex::new(HashMap::new()),
        }))
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn live(&self) -> MutexGuard<'_, HashMap<WorkId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    /// The host answers on the link from now on, as `id`, where `reach` says.
    pub(crate) fn linked(&self, id: HostId, reach: Box<dyn Fn() -> Reached + Send + Sync>) {
        let _ = self.linked.set(Linked { id, reach });
    }

    /// Which relays a person chose for this host, as they wrote it, if they have.
    pub(crate) fn relays(&self) -> Option<String> {
        self.store().setting(RELAYS).ok().flatten()
    }

    /// Keeps a person's choice of relays for this host. It is used when the host next starts.
    pub(crate) fn set_relays(&self, relays: &str) -> Result<()> {
        let chosen = mayfly_link::Relays::named(relays).map_err(anyhow::Error::msg)?;
        self.store().set(RELAYS, chosen.name())
    }

    /// Makes a pairing code: who this host is, where it is, and a secret that works once, for
    /// five minutes. A new device that brings the secret is trusted from then on.
    pub(crate) async fn invite(&self) -> Result<String> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        // Asked first: a host just started waits a moment for its relay, and the code's five
        // minutes begin after that.
        let reach = (linked.reach)().await;
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a secret: {why}"))?;
        let secret: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut invites = self.invites.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        invites.retain(|invite| invite.until > Instant::now());
        invites.push(Invite { secret: secret.clone(), until: Instant::now() + INVITE_LASTS });
        Ok(Ticket { host: linked.id.clone(), reach, secret }.to_text())
    }

    pub(crate) fn trusts(&self, device: &DeviceId) -> bool {
        self.store().trusts(device).unwrap_or(false)
    }

    /// Whether `device` may speak to this host. One it trusts may. One it does not may if it
    /// brings the secret of a pairing code still good, which is then spent, and the device is
    /// trusted from now on by the name it gave.
    pub(crate) fn admit(&self, device: &DeviceId, name: &str, secret: Option<&str>) -> Result<bool> {
        if self.trusts(device) {
            return Ok(true);
        }
        let Some(secret) = secret else { return Ok(false) };
        let mut invites = self.invites.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        invites.retain(|invite| invite.until > Instant::now());
        let Some(at) = invites.iter().position(|invite| router::same(&invite.secret, secret)) else {
            return Ok(false);
        };
        invites.swap_remove(at);
        drop(invites);
        self.store().trust(device, name.trim())?;
        self.tell_devices();
        Ok(true)
    }

    /// The devices this host trusts, and which are connected now.
    pub(crate) fn devices(&self) -> Result<Vec<Device>> {
        let here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut devices = self.store().devices()?;
        for device in &mut devices {
            device.here = here.contains_key(&device.id);
        }
        Ok(devices)
    }

    /// Tells the host's own screen the devices as they now are.
    fn tell_devices(&self) {
        if let (Ok(devices), Ok(seq)) = (self.devices(), self.store().place()) {
            self.tell(Change::Shell(Event::Devices { seq, devices }));
        }
    }

    /// A trusted device connected (`came`) or one of its connections ended.
    pub(crate) fn present(&self, device: &DeviceId, came: bool) {
        let mut here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let connections = here.entry(device.clone()).or_default();
        *connections = if came { *connections + 1 } else { connections.saturating_sub(1) };
        if *connections == 0 {
            here.remove(device);
        }
        drop(here);
        self.tell_devices();
    }

    /// Gives a device the name its owner knows it by. An empty one gives back the name the
    /// device said for itself.
    pub(crate) fn name_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        let name = name.trim();
        if name.chars().count() > DEVICE_NAME {
            bail!("That name is too long: a device's name is {DEVICE_NAME} characters at most.")
        }
        if !self.store().name_device(device, Some(name).filter(|name| !name.is_empty()))? {
            bail!("That device is not paired with this host.")
        }
        self.tell_devices();
        Ok(())
    }

    /// Stops trusting a device: its connections end, and it must pair again to come back.
    pub(crate) fn remove_device(&self, device: &DeviceId) -> Result<()> {
        if !self.store().untrust(device)? {
            bail!("That device is not paired with this host.")
        }
        self.tell(Change::Untrusted(device.clone()));
        self.tell_devices();
        Ok(())
    }

    /// Whether `port` is one a result is served on: the only ports a device may reach.
    pub(crate) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        doors.values().any(|door| door.port() == port)
    }

    fn tell(&self, change: Change) {
        // Nobody listening is fine: a device that connects later asks for what it missed.
        let _ = self.changes.send(change);
    }

    /// Changes from now on. Take this before a snapshot, so nothing falls between the two.
    pub(crate) fn listen(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        self.store().snapshot()
    }

    pub(crate) fn items_after(&self, work: &WorkId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        self.store().items_after(work, cursor)
    }

    /// A folder on this host becomes a project. Nothing in it is read or changed.
    pub(crate) fn add_project(&self, path: &str) -> Result<()> {
        let folder = projects::look(path)?;
        let mut store = self.store();
        let taken: Vec<String> = store.projects()?.into_iter().map(|project| project.name).collect();
        let name = projects::name(&folder.path, &taken);
        let added = store.add_project(&name, &folder.path.to_string_lossy(), folder.repository)?;
        drop(store);
        let Some(added) = added else { bail!("That folder is already a project.") };
        self.tell(Change::Shell(added));
        Ok(())
    }

    pub(crate) fn remove_project(&self, project: &ProjectId) -> Result<()> {
        let Some(removed) = self.store().remove_project(project)? else { bail!("That project is not on this host.") };
        self.tell(Change::Shell(removed));
        Ok(())
    }

    /// The person said something. With `work`, that Work continues; with none, a Work starts in
    /// `projects`. Either way an agent takes the turn.
    /// `about` is words the Work showed that the person pointed at: the agent gets them too.
    pub(crate) fn send(
        self: &Arc<Self>,
        text: &str,
        projects: &[ProjectId],
        work: Option<&WorkId>,
        about: Option<&str>,
    ) -> Result<WorkId> {
        let text = text.trim();
        if text.is_empty() {
            bail!("There was nothing to do: the request was empty.")
        }
        let about = about.map(str::trim).filter(|words| !words.is_empty());
        let work = match work {
            Some(work) => self.again(work, text, about)?,
            None => self.begin(text, projects)?,
        };
        // The agent reads what was pointed at as a quotation, then what was said about it.
        let quoted = |words: &str| words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        let asked = match about {
            Some(words) => format!("About this, from what you showed me:\n\n{}\n\n{text}", quoted(words)),
            None => text.to_owned(),
        };
        self.ask(&work, &asked)?;
        Ok(work)
    }

    /// A person has looked at an ended Work and left it. Saying so twice is not a mistake.
    pub(crate) fn settle_seen(&self, work: &WorkId) -> Result<()> {
        if let Some(event) = self.store().settled(work)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn begin(&self, text: &str, projects: &[ProjectId]) -> Result<WorkId> {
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
        let started = store.start(text, "Starting", &chosen)?;
        drop(store);
        let Event::Work { work, .. } = &started else { bail!("a new Work is a Work") };
        let id = work.id.clone();
        self.tell(Change::Shell(started));
        Ok(id)
    }

    fn again(&self, work: &WorkId, said: &str, about: Option<&str>) -> Result<WorkId> {
        let Some((seq, item, event)) = self.store().again(work, said, about, "Starting")? else {
            bail!("That Work is still going. Stop it first, or wait for it to finish.")
        };
        self.tell(Change::Item { work: work.clone(), seq, item });
        self.tell(Change::Shell(event));
        Ok(work.clone())
    }

    /// Where a Work's agent works: its projects' folders, or a folder of its own if it has none.
    fn folders(&self, work: &WorkId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(work)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let own = self.home.join("scratch").join(&work.0);
        std::fs::create_dir_all(&own).with_context(|| format!("could not make {}", own.display()))?;
        Ok(vec![own])
    }

    /// Hands what was said to the Work's agent, starting one if none is there.
    fn ask(self: &Arc<Self>, work: &WorkId, text: &str) -> Result<()> {
        // A turn is known by its place in the Work, which outlasts any one agent's process.
        let turn = self.store().turn(work)?;
        let mut live = self.live();
        if let Some(agent) = live.get_mut(work) {
            agent.turn = turn;
            if agent.asks.send(Ask::Turn { turn, text: text.to_owned() }).is_ok() {
                return Ok(());
            }
        }
        let start = Start { folders: self.folders(work)?, session: self.store().session(work)? };
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(Ask::Turn { turn, text: text.to_owned() });
        live.insert(work.clone(), Live { id, asks, turn });
        drop(live);
        let (host, work) = (self.clone(), work.clone());
        tokio::spawn(async move {
            host.attend(&work, id, start, asked).await;
            // The agent's process has gone. The Work continues with a new one when asked.
            let mut live = host.live();
            if live.get(&work).is_some_and(|agent| agent.id == id) {
                live.remove(&work);
            }
        });
        Ok(())
    }

    /// Stands between a Work and its agent for as long as the agent's process lasts. What the
    /// person says reaches the agent once the Work's repositories have been kept as they are,
    /// and when the agent says a turn is over they are kept again and compared. So what a turn
    /// changed is known without the agent telling, and one thing at a time: a turn does not
    /// begin while the one before is still being looked at.
    async fn attend(&self, work: &WorkId, id: u64, start: Start, mut asked: mpsc::UnboundedReceiver<Ask>) {
        let (to_agent, asks) = mpsc::unbounded_channel();
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let (command, pace) = (self.agent.clone(), self.pace);
        let agent = async move {
            match command {
                Some(command) => acp::work(command, start, asks, report).await,
                None => stand_in::work(pace, asks, report).await,
            }
        };
        tokio::pin!(agent);
        // Whether the agent is still there to be asked, and whether anyone can still ask.
        let (mut there, mut open) = (true, true);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, text }) => {
                        self.keep_before(work, turn).await;
                        let _ = to_agent.send(Ask::Turn { turn, text });
                    }
                    Some(other) => drop(to_agent.send(other)),
                    None => open = false,
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        if matches!(did, Did::Finished(_) | Did::Stopped | Did::Failed(_)) {
                            self.keep_after(work, turn).await;
                        }
                        self.did(work, id, turn, did);
                    }
                    // The agent has gone, and all it said has been heard.
                    None => break,
                },
            }
        }
    }

    /// Keeps each of the Work's repositories as it is, before `turn` touches it. One that
    /// cannot be kept is left out of the turn's Changes, and the turn goes on.
    async fn keep_before(&self, work: &WorkId, turn: u64) {
        let places = self.store().places(work).unwrap_or_default();
        for mut place in places.into_iter().filter(|place| files::is_repository(&place.path)) {
            let (scratch, folder) = (self.home.join("tmp"), place.path.clone());
            let name = format!("refs/mayfly/turns/{}/{turn}/before", work.0);
            match tokio::task::spawn_blocking(move || files::record(&scratch, &folder, &name)).await {
                Ok(Ok(commit)) => {
                    place.before = commit;
                    let _ = self.store().keep_before(work, turn, &place);
                }
                Ok(Err(why)) => eprintln!("mayflyd: {} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
    }

    /// Keeps the same repositories as `turn` left them and compares. If files differ, the Work
    /// has Changes, and every device hears of it.
    async fn keep_after(&self, work: &WorkId, turn: u64) {
        let kept = self.store().kept(work, Some(turn)).unwrap_or_default();
        let (mut files, mut projects) = (0, Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) = (self.home.join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/mayfly/turns/{}/{turn}/after", work.0);
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let differ = files::changed(&folder, &before, &after)?.len() as u32;
                anyhow::Ok((after, differ))
            });
            match compared.await {
                Ok(Ok((after, differ))) => {
                    let _ = self.store().keep_after(work, turn, repository.position, &after, differ);
                    if differ > 0 {
                        files += differ;
                        projects.push(repository.name);
                    }
                }
                Ok(Err(why)) => eprintln!("mayflyd: {} was not kept after a turn: {why:#}", repository.path.display()),
                Err(_) => {}
            }
        }
        if files > 0
            && let Ok(Some(event)) = self.store().changes(work, &Changes { turn, files, projects })
        {
            self.tell(Change::Shell(event));
        }
    }

    /// Where this Work's Changes page is served to `screen`. The first asking opens a door for
    /// it, which stays for as long as the host runs. The two kinds of screen have a door each,
    /// since the page offers them different things.
    pub(crate) fn open_changes(self: &Arc<Self>, work: &WorkId, screen: Screen) -> Result<String> {
        if self.store().kept(work, None)?.is_empty() {
            bail!("That Work has changed no files.")
        }
        let mut doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let shown = (work.clone(), screen);
        if let Some(door) = doors.get(&shown) {
            return Ok(door.address());
        }
        let (host, of) = (Arc::downgrade(self), work.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| host.upgrade()?.told(&of, screen, path, asked);
        let door = router::open(CHANGES, Arc::new(told))?;
        let address = door.address();
        doors.insert(shown, door);
        Ok(address)
    }

    /// Where else a result can be opened from `screen`: on the host's own, the browser, then
    /// the editors found here.
    pub(crate) fn openers(&self, screen: Screen) -> Vec<Opener> {
        if screen == Screen::Elsewhere {
            return Vec::new();
        }
        let browser = Opener { id: BROWSER.to_owned(), name: "Browser".to_owned() };
        let editors = self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() });
        std::iter::once(browser).chain(editors).collect()
    }

    /// Which of them a person chose last, if it is still one of them.
    pub(crate) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = self.store().setting(OPEN_IN).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    /// The editor a file opens in from `screen`: the one chosen last, or else the first found.
    fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    /// Where `file` of a repository first differs after a turn, for an editor to land on.
    fn landing(repository: &crate::store::Kept, after: &str, file: &str) -> (PathBuf, Option<u32>) {
        let line = files::diff(&repository.path, &repository.before, after, file)
            .ok()
            .and_then(|(shown, _)| files::first_change(&shown));
        (repository.path.join(file), line)
    }

    /// Opens what the Work's latest turn changed in `opener`, and remembers that choice for the
    /// host. An editor is started here, on the files as they are now, each where it first
    /// differs. The browser is the device's own to open. It waits for git.
    pub(crate) fn open_in(&self, work: &WorkId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        self.store().set(OPEN_IN, opener)?;
        let Some(editor) = self.editors.iter().find(|editor| editor.id == opener) else { return Ok(()) };
        let kept = self.store().kept(work, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That Work has changed no files.") };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.after.as_deref() else { continue };
            let changed = files::changed(&repository.path, &repository.before, after)?;
            let still_there = changed.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| Self::landing(&repository, after, &file.path)).collect();
            editor.open(&repository.path, &landings)?;
        }
        Ok(())
    }

    /// What a Work's Changes page asks: which files each turn changed, and how one differs.
    /// Under `/api/do/` it asks for something to be done: a file opened in the person's editor.
    fn told(&self, work: &WorkId, screen: Screen, path: &str, asked: &HashMap<String, String>) -> Option<String> {
        match path {
            "/api/turns" => {
                let kept = self.store().kept(work, None).ok()?;
                let mut turns: Vec<(u64, Vec<Value>)> = Vec::new();
                for (turn, repository) in kept {
                    let Some(after) = repository.after.as_deref() else { continue };
                    let Ok(changed) = files::changed(&repository.path, &repository.before, after) else { continue };
                    let files: Vec<Value> = changed
                        .into_iter()
                        .map(|file| {
                            let how = match file.how {
                                How::Added => "added",
                                How::Changed => "changed",
                                How::Removed => "removed",
                            };
                            let (added, removed) = file.lines.unzip();
                            json!({ "path": file.path, "how": how, "added": added, "removed": removed })
                        })
                        .collect();
                    let project = json!({ "at": repository.position, "name": repository.name, "files": files });
                    match turns.last_mut().filter(|(last, _)| *last == turn) {
                        Some((_, projects)) => projects.push(project),
                        None => turns.push((turn, vec![project])),
                    }
                }
                let turns: Vec<Value> = turns
                    .into_iter()
                    .map(|(turn, projects)| {
                        let said = self.store().said(work, turn).unwrap_or_default();
                        json!({ "turn": turn, "said": said, "projects": projects })
                    })
                    .collect();
                // The editor a file would open in, for the page to offer it by name.
                let editor = self.editor(screen).map(|editor| json!({ "id": editor.id, "name": editor.name }));
                let title = self.store().said(work, 1).ok()?;
                Some(json!({ "title": title, "turns": turns, "editor": editor }).to_string())
            }
            "/api/do/open" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(work, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let after = repository.after.as_deref()?;
                // Only a file that turn changed, and that is still there to open.
                let changed = files::changed(&repository.path, &repository.before, after).ok()?;
                let file =
                    changed.iter().find(|file| file.how != How::Removed && Some(&file.path) == asked.get("path"))?;
                let editor = self.editor(screen)?;
                editor.open(&repository.path, &[Self::landing(&repository, after, &file.path)]).ok()?;
                Some(json!({ "opened": editor.name }).to_string())
            }
            "/api/diff" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(work, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let (shown, cut) =
                    files::diff(&repository.path, &repository.before, repository.after.as_deref()?, asked.get("path")?)
                        .ok()?;
                let lines = files::lines(&shown).map(|lines| {
                    let shaped = |line: &Line<'_>| match *line {
                        Line::Place(text) => json!(["place", text]),
                        Line::Added(text) => json!(["added", text]),
                        Line::Removed(text) => json!(["removed", text]),
                        Line::Around(text) => json!(["", text]),
                        Line::Note(text) => json!(["note", text]),
                    };
                    lines.iter().map(shaped).collect::<Vec<_>>()
                });
                Some(json!({ "lines": lines, "cut": cut }).to_string())
            }
            _ => None,
        }
    }

    /// What an agent reported about a turn becomes the Work's record.
    fn did(&self, work: &WorkId, agent: u64, turn: u64, did: Did) {
        if !self.live().get(work).is_some_and(|live| live.id == agent && live.turn == turn) {
            return;
        }
        // A Work that is over takes no more, so none of these can fail in a way worth telling.
        let _ = match did {
            Did::Step(text) => self.record(work, Item::Step { text: text.clone() }, Some(&text)),
            Did::Session(session) => self.store().keep_session(work, &session),
            Did::Finished(message) => {
                let says = shape::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                self.record(work, Item::Message { text: message.clone() }, None)
                    .and_then(|()| self.settle(work, WorkState::Done, says).map(drop))
            }
            // The Work waits, and every device shows what is asked.
            Did::Asked(request) => {
                let says = format!("Waiting for you. {}", request.title);
                self.store().ask(work, &request, &says).map(|asked| {
                    if let Some(event) = asked {
                        self.tell(Change::Shell(event));
                    }
                })
            }
            // An offer to the person, kept on the Work for whichever device they pick up.
            Did::Next(next) => self.store().predict(work, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Stopped => Ok(()),
            Did::Failed(why) => self.settle(work, WorkState::Stopped, &why).map(drop),
        };
    }

    /// Adds an item to a running Work's timeline, with the sentence it now shows if it has one.
    fn record(&self, work: &WorkId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((seq, event)) = self.store().append(work, &item, says)? {
            self.tell(Change::Item { work: work.clone(), seq, item });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// The Work is over, one way or another. False if it already was.
    fn settle(&self, work: &WorkId, state: WorkState, says: &str) -> Result<bool> {
        let ended = self.store().settle(work, state, says)?;
        Ok(ended.map(|event| self.tell(Change::Shell(event))).is_some())
    }

    /// A person answered what a Work's agent asked, with one of the agent's choices. The first
    /// answer is the answer: a later one, from any device, is told so.
    pub(crate) fn choose(&self, work: &WorkId, request: &str, choice: &str) -> Result<()> {
        let Some((chosen, event)) = self.store().answer(work, request, choice)? else {
            bail!("That has already been answered.")
        };
        self.tell(Change::Shell(event));
        self.record(work, Item::Step { text: format!("You chose \u{201c}{}\u{201d}", chosen.name) }, None)?;
        let asked = self.live().get(work).map(|agent| agent.asks.clone());
        let heard = asked.is_some_and(|asks| {
            asks.send(Ask::Answer { request: request.to_owned(), choice: choice.to_owned() }).is_ok()
        });
        if !heard {
            // Its agent went between the asking and the answer: there is nobody to tell.
            self.settle(work, WorkState::Stopped, "The agent that asked is no longer there. Say more to go on.")?;
        }
        Ok(())
    }

    /// The person stopped a Work.
    pub(crate) fn stop(&self, work: &WorkId) -> Result<()> {
        if !self.settle(work, WorkState::Stopped, "Stopped by you.")? {
            bail!("That Work is not running.")
        }
        if let Some(agent) = self.live().get(work) {
            let _ = agent.asks.send(Ask::Stop);
        }
        Ok(())
    }
}
