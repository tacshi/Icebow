#[cfg(target_os = "ios")]
mod ios;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use gannet_client::Link;
use gannet_proto::{
    AgentCommand, AgentOffer, Computer, FoundFile, HostId, Instruction, Project, ProjectId, Quote, RoleOffer, RoleSpec,
    RoleSyncEntry, SessionId, SessionSummary, SharedConfig, SyncedPiece, SyncedText, built_in_role_templates,
    valid_role_handle,
};
#[cfg(not(target_os = "ios"))]
use nsh_core::file_dialog::FileFilter;
use nsh_core::{file_dialog::OpenDialog, platform::Appearance, prelude::*};

use crate::{
    drafts::Drafts,
    host::{Host, Place, Pointed, Shared, device_name, off_thread},
    prefs::{LocalHost, Prefs, RemoteEditor},
    stage::{Stage, should_park_side},
    timeline::naming,
};

const OFFERED: usize = 6;
const PASTED: &str = "pasted";
const PASTED_LASTS: Duration = Duration::from_secs(24 * 60 * 60);
const SHARED_CONFIG_FILE: &str = "shared_config.json";
/// The link the quota widgets open (packaging/ios/widgets): Gannet shows the Quota sheet.
const QUOTA_LINK: &str = "gannet1://quota";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(1, |since| (since.as_millis() as u64).max(1))
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

fn load_shared_config(home: &Path) -> SharedConfig {
    std::fs::read_to_string(home.join(SHARED_CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<SharedConfig>(&text).ok())
        .unwrap_or_default()
}

fn save_shared_config(home: &Path, config: &SharedConfig) {
    let _ = std::fs::create_dir_all(home);
    if let Ok(body) = serde_json::to_string_pretty(config) {
        let tmp = home.join(format!("{SHARED_CONFIG_FILE}.tmp"));
        if std::fs::write(&tmp, format!("{body}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, home.join(SHARED_CONFIG_FILE));
        }
    }
}

fn normalize_role_spec(handle: &str, mut spec: RoleSpec) -> RoleSpec {
    if spec.label.trim().is_empty() {
        let mut chars = handle.chars();
        spec.label = match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => handle.to_owned(),
        };
    } else {
        spec.label = spec.label.trim().to_owned();
    }
    spec.agent = spec.agent.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
    spec
}

fn numbered(name: String, taken: &[String]) -> String {
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem, format!(".{ending}")),
        _ => (name.as_str(), String::new()),
    };
    let mut count = 2;
    let mut made = name.clone();
    while taken.contains(&made) {
        made = format!("{stem} {count}{ending}");
        count += 1;
    }
    made
}

fn clean_piece(raw: &str) -> Option<&str> {
    let piece = raw.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    (!piece.is_empty() && piece != "." && piece != "..").then_some(piece)
}

fn pasted_name(file: &PastedFile, taken: &[String]) -> String {
    let picture = file.mime.starts_with("image/");
    let video = file.mime.starts_with("video/");
    let own = clean_piece(&file.name).map(str::to_owned);
    let unnamed = |name: &str, default_stem: &str| {
        name.rsplit_once('.').map_or(name, |(stem, _)| stem).eq_ignore_ascii_case(default_stem)
    };
    let generated = picture && own.as_deref().is_some_and(|own| unnamed(own, "image"))
        || video && own.as_deref().is_some_and(|own| unnamed(own, "video"));
    let name = match own {
        Some(own) if !generated => own,
        own => {
            let ending = own.as_deref().and_then(|own| own.rsplit_once('.')).map(|(_, ending)| format!(".{ending}"));
            let kind = if picture {
                "image"
            } else if video {
                "video"
            } else {
                "file"
            };
            format!("Pasted {kind}{}", ending.unwrap_or_default())
        }
    };
    numbered(name, taken)
}

fn now_nanos() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_nanos())
}

fn fresh_slot(folder: &Path, stamp: u128, count: &mut usize, name: &str) -> Result<PathBuf, String> {
    let unkept = |why: std::io::Error| format!("{name} could not be kept to attach it: {why}");
    std::fs::create_dir_all(folder).map_err(unkept)?;
    loop {
        *count += 1;
        let made = folder.join(format!("{stamp}-{count}"));
        match std::fs::create_dir(&made) {
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => continue,
            done => return done.map(|()| made).map_err(unkept),
        }
    }
}

fn keep_pasted(folder: &Path, named: Vec<(String, Vec<u8>)>) -> Result<Vec<PathBuf>, String> {
    let stamp = now_nanos();
    let mut count = 0;
    let mut kept = Vec::new();
    for (name, data) in named {
        let made = fresh_slot(folder, stamp, &mut count, &name)?;
        let file = made.join(&name);
        std::fs::write(&file, data).map_err(|why| format!("{name} could not be kept to attach it: {why}"))?;
        kept.push(file);
    }
    Ok(kept)
}

fn clear_pasted(folder: &Path) {
    let Ok(all) = std::fs::read_dir(folder) else { return };
    for made in all.flatten() {
        let old = made
            .metadata()
            .and_then(|made| made.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > PASTED_LASTS));
        if old {
            let _ = std::fs::remove_dir_all(made.path());
        }
    }
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
fn picked_name(suggested: &str, url_path: &str, fallback: &str) -> String {
    let from_url = clean_piece(url_path);
    let ext = from_url
        .and_then(|name| name.rsplit_once('.'))
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext);
    match clean_piece(suggested) {
        Some(own) => match ext {
            Some(ext) => {
                let has_ext =
                    own.rsplit_once('.').is_some_and(|(stem, cur)| !stem.is_empty() && cur.eq_ignore_ascii_case(ext));
                if has_ext { own.to_owned() } else { format!("{own}.{ext}") }
            }
            None => own.to_owned(),
        },
        None => match (from_url, ext) {
            (Some(name), _) => name.to_owned(),
            (None, Some(ext)) => format!("{fallback}.{ext}"),
            (None, None) => fallback.to_owned(),
        },
    }
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
fn finish_staged(staged: Vec<(PathBuf, String)>, mut taken: Vec<String>) -> Result<Vec<PathBuf>, String> {
    let mut kept = Vec::with_capacity(staged.len());
    for (slot, raw_name) in staged {
        let name = numbered(raw_name, &taken);
        let temp = slot.join(".picked");
        let dest = slot.join(&name);
        if let Err(why) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_dir_all(&slot);
            return Err(format!("{name} could not be kept to attach it: {why}"));
        }
        taken.push(name);
        kept.push(dest);
    }
    Ok(kept)
}

#[cfg(not(target_os = "ios"))]
async fn choose_gallery(
    _folder: PathBuf,
    _taken: Vec<String>,
    _look: Appearance,
) -> Result<Option<Vec<PathBuf>>, String> {
    const TYPES: [&str; 10] = ["jpg", "jpeg", "png", "gif", "webp", "heic", "mp4", "mov", "m4v", "webm"];
    let asks = OpenDialog::files()
        .multiple(true)
        .title("Attach photos and videos")
        .button_label("Attach")
        .filter(FileFilter::new("Photos and videos", TYPES));
    pick_paths(asks).await.map_err(|why| format!("The photo library could not open: {why}"))
}

#[cfg(target_os = "ios")]
use self::ios::choose as choose_gallery;

fn command_asked(draft: &str) -> Option<&str> {
    draft.strip_prefix('/').filter(|typed| !typed.contains(char::is_whitespace))
}

fn found_by(command: &AgentCommand, asked: &str) -> Option<u8> {
    let name = command.name.to_lowercase();
    if name.starts_with(asked) {
        Some(0)
    } else if name.contains(asked) {
        Some(1)
    } else {
        command.about.to_lowercase().contains(asked).then_some(2)
    }
}

fn search_words(typed: &str) -> Vec<String> {
    typed.split_whitespace().map(str::to_lowercase).collect()
}

fn found_in(title: &str, about: &str, words: &[String]) -> Option<u8> {
    let (title, about) = (title.to_lowercase(), about.to_lowercase());
    let titled = words.iter().all(|word| title.contains(word));
    let found = titled || words.iter().all(|word| title.contains(word) || about.contains(word));
    found.then_some(if titled { 0 } else { 1 })
}

fn about(session: &SessionSummary) -> String {
    format!("{}\n{}", session.projects.join("\n"), session.says)
}

/// `draft` with `named` in place of the `@` that asks for something at its end, or after it, and
/// a space to go on from.
fn written_in(draft: &str, named: &str) -> String {
    let kept = match asked_for(draft) {
        Some(asked) => &draft[..draft.len() - asked.len() - 1],
        None => draft,
    };
    let space = if kept.is_empty() || kept.ends_with(char::is_whitespace) { "" } else { " " };
    format!("{kept}{space}{named} ")
}

fn asked_for(draft: &str) -> Option<&str> {
    let at = draft.rfind('@')?;
    let (before, after) = (&draft[..at], &draft[at + 1..]);
    let begins = before.chars().next_back().is_none_or(char::is_whitespace);
    (begins && !after.contains(char::is_whitespace)).then_some(after)
}

/// Projects as their computers list them, put in the order they were added, the first first. Those
/// added before hosts kept when come before the rest, as listed: computer by computer, each in the
/// order it added them.
fn in_order_added<T>(mut all: Vec<(T, Project)>) -> Vec<(T, Project)> {
    all.sort_by_key(|(_, project)| project.added_ms);
    all
}

/// When `project` was last worked in: the latest a session in it changed, or else when it was
/// added, so that a folder just added counts as just used.
fn last_used(project: &Project, sessions: &[SessionSummary]) -> u64 {
    let worked = sessions.iter().filter(|session| session.projects.contains(&project.name));
    worked.map(|session| session.updated_ms).fold(project.added_ms, u64::max)
}

/// Projects with when each was last used, the latest first; those used at once keep their order.
fn most_recent_first<T>(mut all: Vec<(T, Project, u64)>) -> Vec<(T, Project, u64)> {
    all.sort_by_key(|(_, _, used)| std::cmp::Reverse(*used));
    all
}

#[derive(Clone, PartialEq)]
pub(crate) enum Offered {
    Role(RoleOffer),
    Session(Box<Listed>),
    File(FoundFile),
}

/// Picks the best available agent for a role in Auto mode, preferring a signed-in agent different
/// from `main_agent` with healthy remaining quota.
pub(crate) fn auto_pick_role_agent(
    available: &[gannet_proto::AgentOffer],
    main_agent: &str,
) -> Option<gannet_proto::AgentOffer> {
    let mut ranked: Vec<&gannet_proto::AgentOffer> = available.iter().collect();
    ranked.sort_by_key(|a| {
        let signed_out = usize::from(a.signed_in == Some(false));
        let same_as_main = usize::from(
            !main_agent.is_empty()
                && (a.name.eq_ignore_ascii_case(main_agent) || a.id.eq_ignore_ascii_case(main_agent)),
        );
        let spent = usize::from(a.quota.as_ref().is_some_and(|q| q.is_spent()));
        let used_pct = a.quota.as_ref().and_then(|q| q.binding_window().map(|w| 100 - w.remaining_pct)).unwrap_or(50);
        (signed_out, same_as_main, spent, used_pct)
    });
    ranked.into_iter().next().cloned()
}

/// A file attached to go along with what is sent next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Along(pub PathBuf);

impl Along {
    pub(crate) fn key(&self) -> String {
        format!("file {}", self.0.display())
    }

    pub(crate) fn name(&self) -> SharedString {
        let file = &self.0;
        file.file_name().map_or_else(|| file.to_string_lossy(), |name| name.to_string_lossy()).into_owned().into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Folds {
    Settled,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    pub host: Host,
    pub session: SessionSummary,
}

impl Listed {
    pub(crate) fn key(&self) -> (PathBuf, SessionId) {
        (self.host.place().home().clone(), self.session.id.clone())
    }

    pub(crate) fn begun(&self) -> u64 {
        begun(&self.session)
    }
}

/// When a session began, which nothing it does later moves; from a host that does not say, when
/// its present turn began.
pub(crate) fn begun(session: &SessionSummary) -> u64 {
    if session.created_ms > 0 { session.created_ms } else { session.since_ms }
}

fn session_pref_key(host: &Host, session: &SessionId) -> String {
    format!("{}\t{}", host.place().home().display(), session.0)
}

fn keeps(phone: bool) -> PathBuf {
    match data_dir() {
        Some(own) if phone && std::env::var_os("GANNET_HOME").is_none() => own,
        _ => gannet_link::home(),
    }
}

/// Where this device keeps its hosts, once a desk has started: what runs outside NSH's engine, as
/// a notice's answer does, cannot ask NSH for its data folder.
static KEPT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The folder this device keeps the host `id` in, once a desk has started.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn home_of(id: &HostId) -> Option<PathBuf> {
    let home = KEPT.get()?;
    let kept = std::iter::once(home.clone()).chain(gannet_link::others(home));
    kept.into_iter().find(|folder| gannet_link::host_of(folder).as_ref() == Some(id))
}

fn daemon() -> Option<PathBuf> {
    let name = if cfg!(windows) { "gannetd.exe" } else { "gannetd" };
    let there = |program: PathBuf| Some(program).filter(|program| program.is_file());
    if let Some(named) = std::env::var_os("GANNET_DAEMON") {
        return there(PathBuf::from(named));
    }
    let beside = gannet_link::own_program().and_then(|app| there(app.parent()?.join(name)));
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).find_map(|folder| there(folder.join(name)));
    let built = || {
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("debug").join(name);
        there(checkout).filter(|_| cfg!(debug_assertions))
    };
    beside.or_else(on_path).or_else(built)
}

fn keep_host_running() -> Result<(), String> {
    let Some(program) = daemon() else {
        return Err("Gannet could not find its host. Installing Gannet again puts it back.".to_owned());
    };
    let mut start = std::process::Command::new(&program);
    start.arg("start").stdin(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut start, CREATE_NO_WINDOW);
    let told = start.output().map_err(|why| format!("Its program could not be run: {why}."))?;
    if told.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&told.stderr);
    let why = said.trim().trim_start_matches("gannetd: ");
    Err(if why.is_empty() { "It stopped as soon as it started.".to_owned() } else { why.to_owned() })
}

fn stop_host_running() {
    let Some(program) = daemon() else { return };
    let mut stop = std::process::Command::new(&program);
    stop.arg("stop").stdin(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut stop, CREATE_NO_WINDOW);
    let _ = stop.output();
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const HOST_ANSWERS: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Starting {
    Idle,
    Asked,
    Failed(String),
}

const LOOKS: Duration = Duration::from_secs(2);
const MEET_AGAIN: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    shown: Signal<PathBuf>,
    shared: Shared,
    drafts: Drafts,
    unfolded: Signal<Vec<Folds>>,
    side: Signal<bool>,
    glancing: Signal<bool>,
    searched: Signal<Option<String>>,
    home: Stored<PathBuf>,
    own: Signal<bool>,
    pairing: Signal<bool>,
    met: Stored<HashMap<HostId, Instant>>,
    starting: Signal<Starting>,
    prefs: Prefs,
    stage: Stage,
    beside: Signal<Option<(Host, SessionId)>>,
    role_agent_override: Signal<Option<(String, String)>>,
    asked: Signal<Option<String>>,
    offered: Signal<usize>,
    open_settings: Signal<Option<Option<&'static str>>>,
    open_quota: Signal<bool>,
    shared_config: Signal<SharedConfig>,
    last_pushed_config: Stored<HashMap<PathBuf, SharedConfig>>,
    owner: Owner,
}

impl Desk {
    pub(crate) fn start() -> Self {
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let home = keeps(phone);
        drop(KEPT.set(home.clone()));
        let shared = Shared::new();
        let prefs = Prefs::start(home.clone());
        let own_now = prefs.local_host() == LocalHost::On;
        let initial_hosts = if own_now {
            vec![Host::start(Place::Here(home.clone()), shared)]
        } else if gannet_link::paired(&home) {
            vec![Host::start(Place::Elsewhere { home: home.clone(), code: None }, shared)]
        } else {
            let paired: Vec<Host> = gannet_link::others(&home)
                .into_iter()
                .filter(|folder| gannet_link::paired(folder))
                .map(|folder| Host::start(Place::Elsewhere { home: folder, code: None }, shared))
                .collect();
            if paired.is_empty() {
                vec![Host::start(Place::Elsewhere { home: home.clone(), code: None }, shared)]
            } else {
                paired
            }
        };
        let shown = initial_hosts[0].place().home().clone();
        let stage = Stage::new(prefs);
        let initial_shared_config = load_shared_config(&home);
        let desk = Self {
            hosts: signal(initial_hosts),
            shown: signal(shown),
            shared,
            drafts: shared.drafts(),
            unfolded: signal(Vec::new()),
            side: signal(true),
            glancing: signal(false),
            searched: signal(None),
            home: stored(home.clone()),
            own: signal(own_now),
            pairing: signal(false),
            met: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            stage,
            beside: signal(None),
            role_agent_override: signal(None),
            asked: signal(None),
            offered: signal(0),
            open_settings: signal(None),
            open_quota: signal(false),
            shared_config: signal(initial_shared_config),
            last_pushed_config: stored(HashMap::new()),
            owner: Owner::current(),
        };
        effect(move || {
            let to = desk.current().line_of();
            untracked(|| desk.drafts.speak_to(to));
        });
        effect(move || {
            let asked = desk.asked.get();
            desk.offered.set(0);
            if let Some(asked) = asked {
                untracked(|| desk.current().find(&asked));
            }
        });
        let seen_roles = stored(HashMap::<PathBuf, u64>::new());
        effect(move || {
            let hosts = desk.hosts();
            let updates: Vec<(Host, PathBuf, Option<(SessionId, SessionId, String, u64)>)> =
                hosts.into_iter().map(|h| (h, h.place().home().clone(), h.role_invoked())).collect();
            untracked(|| {
                for (host, home, invoked) in updates {
                    let Some((parent, child, _, tick)) = invoked else { continue };
                    let fresh = seen_roles.with(|map| {
                        let prev = map.get(&home).copied().unwrap_or(0);
                        if tick > prev {
                            map.insert(home, tick);
                            true
                        } else {
                            false
                        }
                    });
                    if fresh {
                        if !host.is_open(&parent) {
                            desk.open_on(&host, &parent);
                        }
                        desk.open_beside(&host, &child);
                    }
                }
            });
        });
        let pasted = home.join(PASTED);
        drop(spawn(async move { off_thread(move || clear_pasted(&pasted)).await }));
        // Cross-device LWW reconciliation for portable user config (roles + instructions).
        effect(move || {
            let hosts = desk.hosts();
            let snapshots: Vec<(Host, PathBuf, bool, Option<SharedConfig>)> = hosts
                .into_iter()
                .map(|h| (h, h.place().home().clone(), h.connected(), h.shared_config()))
                .collect();
            let local_now = desk.shared_config.get();
            untracked(|| {
                let mut merged = local_now.clone();
                let mut changed = false;
                for (_, _, connected, cfg) in &snapshots {
                    if *connected
                        && let Some(cfg) = cfg
                        && merged.merge(cfg)
                    {
                        changed = true;
                    }
                }
                if changed {
                    desk.shared_config.set(merged.clone());
                    desk.persist_shared_config(merged.clone());
                }
                for (host, home, connected, cfg) in snapshots {
                    if !connected {
                        desk.last_pushed_config.with(|map| {
                            map.remove(&home);
                        });
                        continue;
                    }
                    let Some(mut host_cfg) = cfg else { continue };
                    if host_cfg.merge(&merged) {
                        let should_push = desk.last_pushed_config.with(|map| {
                            if map.get(&home) == Some(&merged) {
                                false
                            } else {
                                map.insert(home.clone(), merged.clone());
                                true
                            }
                        });
                        if should_push {
                            host.sync_config(merged.clone());
                        }
                    } else {
                        desk.last_pushed_config.with(|map| {
                            map.remove(&home);
                        });
                    }
                }
            });
        });
        effect(move || {
            let Some(own) = desk.own() else { return };
            match own.link() {
                Link::NoHost if desk.starting.get_untracked() == Starting::Idle => desk.start_host(),
                Link::Connected if desk.starting.get_untracked() != Starting::Idle => desk.starting.set(Starting::Idle),
                _ => {}
            }
        });
        effect(move || {
            // Only a computer this one is paired with makes it one that looks in: the place held
            // for pairing says it has a host while it first tries to reach one.
            let paired = |host: &Host| host.elsewhere() && host.has_host() && gannet_link::paired(host.place().home());
            if desk.prefs.local_host() == LocalHost::Ask && desk.hosts.with(|all| all.iter().any(paired)) {
                untracked(|| desk.prefs.set_local_host(false));
            }
        });
        desk.look();
        spawn(async move {
            loop {
                timer(LOOKS).await;
                desk.look();
                desk.meet();
            }
        });
        spawn(async move {
            loop {
                let link = next_url_scheme_open().await;
                if is_quota_link(&link) {
                    desk.request_quota();
                } else {
                    desk.first().opened(link);
                }
            }
        });
        desk
    }

    pub(crate) fn start_host(&self) {
        let Some(own) = self.own() else { return };
        let starting = self.starting;
        starting.set(Starting::Asked);
        let asks = async move {
            let cut_short = || Err("Starting it was cut short.".to_owned());
            let started = off_thread(keep_host_running).await.unwrap_or_else(cut_short);
            if let Err(why) = started {
                starting.set(Starting::Failed(why));
                return;
            }
            timer(HOST_ANSWERS).await;
            if starting.get_untracked() == Starting::Asked && !own.connected() {
                starting.set(Starting::Failed("It was started, and has not answered.".to_owned()));
            }
        };
        self.owner.run(|| drop(spawn(asks)));
    }

    pub(crate) fn start_failed(&self) -> Option<String> {
        self.starting.with(|starting| match starting {
            Starting::Failed(why) => Some(why.clone()),
            Starting::Idle | Starting::Asked => None,
        })
    }

    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }

    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    /// The companion session currently shown in the Right Stage, if any.
    pub(crate) fn beside(&self) -> Option<(Host, SessionId)> {
        self.beside.get()
    }

    /// Whether `(host, session)` is currently visible as the companion session in the Right Stage.
    pub(crate) fn is_beside(&self, host: &Host, session: &SessionId) -> bool {
        self.stage.is_surface_open(&crate::stage::SurfaceId::session())
            && self.beside.with(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session))
    }

    /// Opens `session` on `host` beside the main conversation in the Right Stage.
    pub(crate) fn open_beside(&self, host: &Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if untracked(|| self.current() == *host && host.is_open(session)) {
                return;
            }
            host.follow(session);
            self.beside.set(Some((*host, session.clone())));
            self.stage.open(crate::stage::SurfaceId::session());
        });
    }

    /// Clears the companion session target without touching Stage (called when Stage closes the
    /// Session surface on its own).
    pub(crate) fn clear_beside(&self) {
        if self.beside.with_untracked(Option::is_some) {
            self.beside.set(None);
        }
    }

    /// Closes the companion session in the Right Stage.
    pub(crate) fn close_beside(&self) {
        batch(|| {
            self.beside.set(None);
            self.stage.close_surface(&crate::stage::SurfaceId::session());
        });
    }

    /// Swaps the main open session and the Right Stage companion session. If no main session is
    /// open, promotes the companion session to main and closes the Session surface.
    pub(crate) fn swap_beside(&self) {
        let Some((right_host, right_id)) = self.beside.get_untracked() else {
            return;
        };
        let left = untracked(|| {
            let current = self.current();
            current.open_session().map(|s| (current, s.id))
        });
        batch(|| {
            self.open_on(&right_host, &right_id);
            if let Some((left_host, left_id)) = left {
                if left_host != right_host || left_id != right_id {
                    left_host.follow(&left_id);
                    self.beside.set(Some((left_host, left_id)));
                    self.stage.open(crate::stage::SurfaceId::session());
                }
            }
        });
    }

    pub(crate) fn first(&self) -> Host {
        self.hosts.with_untracked(|all| all[0])
    }

    pub(crate) fn own(&self) -> Option<Host> {
        self.own.get().then(|| self.hosts.with(|all| all.iter().copied().find(|host| !host.elsewhere()))).flatten()
    }

    /// True on a fresh desktop install before the user chooses client-only vs local host.
    pub(crate) fn asking_mode(&self) -> bool {
        self.prefs.local_host() == LocalHost::Ask && !self.hosts.with(|all| all.iter().any(Host::has_host))
    }

    /// Turns this computer's local `gannetd` host on or off at runtime.
    pub(crate) fn set_local_host(&self, on: bool) {
        self.prefs.set_local_host(on);
        let was = self.own.get_untracked();
        if on == was {
            return;
        }
        let home = self.home.get();
        if on {
            let current_empty = untracked(|| !self.current().has_host());
            let local = self.owner.run(|| Host::start(Place::Here(home.clone()), self.shared));
            let mut dropped = Vec::new();
            self.hosts.update(|all| {
                all.retain(|host| {
                    let placeholder = host.elsewhere() && !host.has_host();
                    if placeholder {
                        dropped.push(*host);
                    }
                    !placeholder
                });
                all.insert(0, local);
            });
            for host in dropped {
                host.end();
            }
            self.own.set(true);
            if current_empty {
                self.shown.set(home);
            }
        } else {
            let mut removed = Vec::new();
            self.hosts.update(|all| {
                all.retain(|host| {
                    if !host.elsewhere() {
                        removed.push(*host);
                        false
                    } else {
                        true
                    }
                });
                if all.is_empty() {
                    all.push(
                        self.owner
                            .run(|| Host::start(Place::Elsewhere { home: home.clone(), code: None }, self.shared)),
                    );
                }
            });
            for host in removed {
                host.end();
            }
            self.own.set(false);
            self.starting.set(Starting::Idle);
            let next = self.hosts.with_untracked(|all| all[0].place().home().clone());
            if self.shown.get_untracked() == home {
                self.shown.set(next);
            }
            self.owner.run(|| drop(spawn(async move { off_thread(stop_host_running).await })));
        }
    }

    pub(crate) fn devices(&self) -> Vec<gannet_proto::Device> {
        let Some(own) = self.own() else { return Vec::new() };
        let computers: Vec<_> = self.hosts.with(|all| all.iter().filter_map(Host::screen).collect());
        own.devices().into_iter().filter(|device| !computers.contains(&device.id)).collect()
    }

    pub(crate) fn hosts(&self) -> Vec<Host> {
        self.hosts.get()
    }

    /// Every name words call the computers here by.
    pub(crate) fn computers(&self) -> Vec<SharedString> {
        self.hosts.get().iter().flat_map(|host| [host.computer_name(), host.called()]).collect()
    }

    /// The computer words call `name`.
    pub(crate) fn host_called(&self, name: &str) -> Option<Host> {
        self.hosts.get().into_iter().find(|host| host.answers_to(name))
    }

    /// The sessions `words` written on `own` name by their ids (`w4`, `w7 on The studio PC`), each
    /// once, but the session open there: those its agent is told about with them.
    pub(crate) fn pointed_in(&self, words: &str, own: Host) -> Vec<Pointed> {
        let mut pointed: Vec<Pointed> = Vec::new();
        for name in naming::names_in(words, &self.computers()) {
            let Some(host) = name.on.as_deref().map_or(Some(own), |on| self.host_called(on)) else { continue };
            let session = SessionId(name.id);
            let itself = host.place().home() == own.place().home() && own.is_open(&session);
            if itself || host.session(&session).is_none() {
                continue;
            }
            let place = host.place();
            let at = Pointed { home: place.home().clone(), session, host: place.host(), on: host.called() };
            if !pointed.contains(&at) {
                pointed.push(at);
            }
        }
        pointed
    }

    /// Sends what the Line says to the computer it speaks to, routing leading `@role` directly to
    /// its Right Stage sidecar (auto-picking another installed agent when the role has none pinned)
    /// and injecting inline `@role` references into Main.
    pub(crate) fn send(&self, text: String) {
        let host = self.current();
        let roles = untracked(|| host.roles());
        let handles: Vec<&str> = roles.iter().map(|r| r.handle.as_str()).collect();
        if let Some((handle, body)) = naming::leading_role(&text, &handles)
            && let Some(offer) = roles.iter().find(|r| r.handle == handle).cloned()
        {
            let chosen = untracked(|| self.resolved_role_agent(&offer)).map(|(agent, _)| agent.id);
            self.role_agent_override.set(None);
            host.invoke_role(&offer.handle, body.to_owned(), chosen);
            return;
        }
        let inline = naming::inline_roles(&text, &handles);
        let pointed = untracked(|| self.pointed_in(&text, host));
        host.send(text, pointed, inline);
    }

    /// Overrides the agent for the leading `@role` in the current draft (or clears back to its
    /// configured/auto provider when `agent_id` is `None`).
    pub(crate) fn set_role_agent_override(&self, handle: &str, agent_id: Option<&str>) {
        match agent_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => self.role_agent_override.set(Some((handle.to_owned(), id.to_owned()))),
            None => self.role_agent_override.set(None),
        }
    }

    /// Resolves which installed agent will power `role` right now, returning `(agent, is_auto)`.
    /// Prefers an explicit composer override, then the role's configured agent, then auto-picks a
    /// different signed-in agent than the main session for a second opinion.
    pub(crate) fn resolved_role_agent(&self, role: &RoleOffer) -> Option<(gannet_proto::AgentOffer, bool)> {
        let host = self.current();
        let available: Vec<gannet_proto::AgentOffer> =
            host.agents().into_iter().filter(|a| a.found && !a.disabled).collect();
        if available.is_empty() {
            return None;
        }
        if let Some((h, id)) = self.role_agent_override.get()
            && h == role.handle
            && let Some(agent) = available.iter().find(|a| a.id == id)
        {
            return Some((agent.clone(), false));
        }
        if let Some(id) = role.agent.as_deref().map(str::trim).filter(|id| !id.is_empty())
            && let Some(agent) = available.iter().find(|a| a.id == id)
        {
            return Some((agent.clone(), false));
        }
        let main_agent = host.open_session().map(|s| s.agent).unwrap_or_default();
        auto_pick_role_agent(&available, &main_agent).map(|agent| (agent, true))
    }

    /// Leading `@role` currently typed in the draft (used to display the inline role switcher).
    pub(crate) fn leading_role_in_draft(&self) -> Option<RoleOffer> {
        let draft = self.draft().get();
        let roles = self.current().roles();
        let handles: Vec<&str> = roles.iter().map(|r| r.handle.as_str()).collect();
        let handle = naming::leading_role(&draft, &handles)?.0.to_owned();
        roles.into_iter().find(|r| r.handle == handle)
    }

    fn persist_shared_config(&self, config: SharedConfig) {
        let home = self.home.with(|home| home.clone());
        self.owner.run(|| drop(spawn(async move { off_thread(move || save_shared_config(&home, &config)).await })));
    }

    fn mutate_shared_config(&self, edit: impl FnOnce(&mut SharedConfig)) {
        let mut next = self.shared_config.get_untracked();
        edit(&mut next);
        self.shared_config.set(next.clone());
        self.persist_shared_config(next);
    }

    /// Hosts that are connected and running an older daemon without `shared_config` LWW support.
    fn legacy_hosts(&self) -> Vec<Host> {
        self.hosts
            .get_untracked()
            .into_iter()
            .filter(|h| h.connected() && h.settings().is_some() && h.shared_config().is_none())
            .collect()
    }

    /// Asks every known host for its latest settings so cross-device config can reconcile.
    pub(crate) fn look_all_settings(&self) {
        for host in self.hosts.get_untracked() {
            host.look_settings();
        }
    }

    /// Names of paired remote computers that are currently offline (will catch up on reconnect).
    pub(crate) fn offline_computers(&self) -> Vec<SharedString> {
        self.hosts()
            .into_iter()
            .filter(|host| host.elsewhere() && host.has_host() && !host.connected())
            .map(|host| host.computer_name())
            .collect()
    }

    /// Union of installed, enabled agents across all connected computers, paired with the names of
    /// computers that have each agent available and total connected computers.
    pub(crate) fn synced_agents(&self) -> (Vec<(AgentOffer, Vec<SharedString>)>, usize) {
        let connected: Vec<Host> = self.hosts().into_iter().filter(Host::connected).collect();
        let total = connected.len();
        let mut by_id: Vec<(AgentOffer, Vec<SharedString>)> = Vec::new();
        for host in connected {
            let computer = host.computer_name();
            for offer in host.agents().into_iter().filter(|a| a.found && !a.disabled) {
                if let Some((_, where_at)) = by_id.iter_mut().find(|(existing, _)| existing.id == offer.id) {
                    if !where_at.contains(&computer) {
                        where_at.push(computer.clone());
                    }
                } else {
                    by_id.push((offer, vec![computer.clone()]));
                }
            }
        }
        (by_id, total)
    }

    /// Unified `@role` list across paired computers, resolved against available agents.
    pub(crate) fn synced_roles(&self) -> Vec<RoleOffer> {
        let cfg = self.shared_config.get();
        let has_synced = !cfg.roles.is_empty() || self.hosts().iter().any(|h| h.shared_config().is_some());
        if !has_synced {
            return self.current().roles();
        }
        let (agents, _) = self.synced_agents();
        cfg.roles
            .into_iter()
            .filter_map(|(handle, entry)| {
                let spec = entry.spec?;
                let (agent_name, ready) = match spec.agent.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                    Some(choice) => {
                        match agents
                            .iter()
                            .find(|(offer, _)| offer.id == choice || offer.name.eq_ignore_ascii_case(choice))
                        {
                            Some((offer, _)) => (offer.name.clone(), true),
                            None => (choice.to_owned(), false),
                        }
                    }
                    None => (String::new(), false),
                };
                Some(RoleOffer {
                    handle,
                    label: spec.label,
                    agent: spec.agent,
                    agent_name,
                    ready,
                    access: spec.access,
                    context_mode: spec.context_mode,
                    system_prompt: spec.system_prompt,
                    default_ask: spec.default_ask,
                    disabled_tools: spec.disabled_tools,
                    hooks: spec.hooks,
                })
            })
            .collect()
    }

    /// Saves or deletes (`spec: None`) a `@role` across all paired computers via LWW sync.
    pub(crate) fn save_synced_role(&self, handle: &str, spec: Option<RoleSpec>) {
        let handle = handle.trim().to_ascii_lowercase();
        if !valid_role_handle(&handle) {
            return;
        }
        let normalized = spec.map(|s| normalize_role_spec(&handle, s));
        self.mutate_shared_config(|cfg| {
            let prev = cfg.roles.get(&handle).map_or(0, |e| e.updated_ms);
            cfg.roles.insert(handle.clone(), RoleSyncEntry { updated_ms: bump_ms(prev), spec: normalized.clone() });
        });
        for host in self.legacy_hosts() {
            host.save_role(&handle, normalized.clone());
        }
    }

    /// Restores built-in role templates across all paired computers via LWW sync.
    pub(crate) fn restore_default_synced_roles(&self) {
        self.mutate_shared_config(|cfg| {
            for (handle, mut template) in built_in_role_templates() {
                if let Some(existing) = cfg.roles.get(&handle).and_then(|e| e.spec.as_ref())
                    && existing.agent.is_some()
                {
                    template.agent = existing.agent.clone();
                }
                let prev = cfg.roles.get(&handle).map_or(0, |e| e.updated_ms);
                cfg.roles.insert(handle, RoleSyncEntry { updated_ms: bump_ms(prev), spec: Some(template) });
            }
        });
        for host in self.legacy_hosts() {
            host.restore_default_roles();
        }
    }

    /// Unified Gannet instructions list across paired computers (changeable pieces overlaid with
    /// LWW synced state; fixed "How Gannet works" pieces taken from the reference host).
    pub(crate) fn synced_instructions(&self) -> Vec<Instruction> {
        let base = self
            .current()
            .settings()
            .map(|s| s.instructions)
            .filter(|list| !list.is_empty())
            .or_else(|| {
                self.hosts()
                    .into_iter()
                    .find_map(|h| h.settings().map(|s| s.instructions).filter(|list| !list.is_empty()))
            })
            .unwrap_or_default();
        if base.is_empty() {
            return base;
        }
        let cfg = self.shared_config.get();
        base.into_iter()
            .map(|mut piece| {
                if piece.changeable
                    && let Some(synced) = cfg.instructions.get(&piece.id)
                {
                    piece.yours = synced.yours.clone();
                    piece.moved =
                        synced.yours.is_some() && !synced.from.is_empty() && synced.from != piece.gannets;
                    piece.off = synced.off;
                    piece.deleted = synced.deleted;
                }
                piece
            })
            .collect()
    }

    /// Unified "Your own words" across paired computers.
    pub(crate) fn synced_own_words(&self) -> String {
        let cfg = self.shared_config.get();
        let has_synced = cfg.own_words.updated_ms > 0
            || !cfg.own_words.text.is_empty()
            || self.hosts().iter().any(|h| h.shared_config().is_some());
        if has_synced {
            return cfg.own_words.text;
        }
        self.current().settings().map(|s| s.own_words).unwrap_or_default()
    }

    /// Saves replacement words (or resets to Gannet's words / off) for an instruction piece across computers.
    pub(crate) fn set_synced_instruction_words(&self, id: &str, words: String) {
        let gannets = untracked(|| {
            self.synced_instructions()
                .into_iter()
                .find(|piece| piece.id == id)
                .map(|piece| piece.gannets)
                .unwrap_or_default()
        });
        let trimmed = words.trim();
        self.mutate_shared_config(|cfg| {
            let prev = cfg.instructions.get(id).map_or(0, |p| p.updated_ms);
            let next = if trimmed.is_empty() {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: true, deleted: false }
            } else if trimmed == gannets {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: false, deleted: false }
            } else {
                SyncedPiece {
                    updated_ms: bump_ms(prev),
                    yours: Some(words.clone()),
                    from: gannets.clone(),
                    off: false,
                    deleted: false,
                }
            };
            cfg.instructions.insert(id.to_owned(), next);
        });
        let key = format!("instruction:{id}");
        for host in self.legacy_hosts() {
            host.set(&key, &words);
        }
    }

    /// Turns an instruction piece on or off across computers.
    pub(crate) fn set_synced_instruction_off(&self, id: &str, off: bool) {
        self.mutate_shared_config(|cfg| {
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            entry.off = off;
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
        let key = format!("instruction-off:{id}");
        let val = if off { "true" } else { "" };
        for host in self.legacy_hosts() {
            host.set(&key, val);
        }
    }

    /// Removes or restores an instruction template (`"*"` restores all removed templates) across computers.
    pub(crate) fn set_synced_instruction_deleted(&self, id: &str, deleted: bool) {
        self.mutate_shared_config(|cfg| {
            if !deleted && id == "*" {
                for entry in cfg.instructions.values_mut() {
                    if entry.deleted {
                        entry.deleted = false;
                        entry.off = false;
                        entry.yours = None;
                        entry.from.clear();
                        entry.updated_ms = bump_ms(entry.updated_ms);
                    }
                }
                return;
            }
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            if deleted {
                entry.deleted = true;
            } else {
                entry.deleted = false;
                entry.off = false;
                entry.yours = None;
                entry.from.clear();
            }
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
        let key = format!("instruction-deleted:{id}");
        let val = if deleted { "true" } else { "" };
        for host in self.legacy_hosts() {
            host.set(&key, val);
        }
    }

    /// Saves "Your own words" across computers.
    pub(crate) fn set_synced_own_words(&self, words: String) {
        self.mutate_shared_config(|cfg| {
            let prev = cfg.own_words.updated_ms;
            cfg.own_words = SyncedText { updated_ms: bump_ms(prev), text: words.clone() };
        });
        for host in self.legacy_hosts() {
            host.set("own-words", &words);
        }
    }

    pub(crate) fn several(&self) -> bool {
        self.hosts.with(|all| all.len() > 1)
    }

    pub(crate) fn current(&self) -> Host {
        let shown = self.shown.get();
        self.hosts.with(|all| all.iter().copied().find(|host| *host.place().home() == shown).unwrap_or(all[0]))
    }

    pub(crate) fn show(&self, host: &Host) {
        let before = untracked(|| self.current());
        if before != *host {
            before.stop_looking();
        }
        self.shown.set(host.place().home().clone());
    }

    pub(crate) fn work_on(&self, host: &Host) {
        if untracked(|| self.current()) != *host {
            batch(|| {
                host.work_in_no_folder();
                self.show(host);
            });
        }
    }

    /// Readies the Line for a new session in `project` on `host`, closing whatever was open there.
    pub(crate) fn start_in(&self, host: &Host, project: &ProjectId) {
        batch(|| {
            host.close_session();
            host.work_in(project);
            self.show(host);
        });
    }

    /// Every computer's projects, in the order they were added, so that using one moves none.
    pub(crate) fn projects(&self) -> Vec<(Host, Project)> {
        let added = |host: Host| host.projects_added().into_iter().map(move |project| (host, project));
        in_order_added(self.hosts.get().into_iter().flat_map(added).collect())
    }

    /// Every computer's projects, the one worked in last first, with when that was.
    pub(crate) fn recent_projects(&self) -> Vec<(Host, Project, u64)> {
        let used = |host: Host| {
            let sessions = host.sessions();
            let projects = host.projects_added();
            projects.into_iter().map(move |project| (host, last_used(&project, &sessions), project)).collect::<Vec<_>>()
        };
        let all = self.hosts.get().into_iter().flat_map(used).map(|(host, used, project)| (host, project, used));
        most_recent_first(all.collect())
    }

    pub(crate) fn along(&self) -> Vec<Along> {
        self.drafts.attached().into_iter().map(Along).collect()
    }

    pub(crate) fn has_along(&self) -> bool {
        self.drafts.has_attached()
    }

    pub(crate) fn take_off(&self, key: &str) {
        for Along(file) in self.along().into_iter().filter(|thing| thing.key() == key) {
            self.drafts.detach(&file);
            self.forget_pasted(&file);
        }
    }

    pub(crate) fn attach(&self, files: Vec<PathBuf>) {
        self.drafts.attach(files);
    }

    fn forget_pasted(&self, file: &Path) {
        let folder = self.home.with(|home| home.join(PASTED));
        if let Some(made) = file.parent().filter(|made| made.parent() == Some(folder.as_path())) {
            let _ = std::fs::remove_dir_all(made);
        }
    }

    fn names_taken(&self) -> Vec<String> {
        let named = |file: &PathBuf| file.file_name().map(|name| name.to_string_lossy().into_owned());
        self.drafts.attached().iter().filter_map(named).collect()
    }

    pub(crate) fn paste(&self, made: Vec<PastedFile>, too_large: Vec<PastedFile>) {
        if let Some(file) = too_large.first() {
            let name = pasted_name(file, &self.names_taken());
            self.current().say(format!("{name} is too large to paste. Attach it as a file from +."));
        }
        self.keep(made);
    }

    fn keep(&self, made: Vec<PastedFile>) {
        if made.is_empty() {
            return;
        }
        let mut taken = self.names_taken();
        let mut named = Vec::new();
        for file in made {
            let name = pasted_name(&file, &taken);
            taken.push(name.clone());
            named.push((name, file.data));
        }
        let (desk, folder) = (*self, self.home.with(|home| home.join(PASTED)));
        let keeps = async move {
            match off_thread(move || keep_pasted(&folder, named)).await {
                Some(Ok(files)) => desk.attach(files),
                Some(Err(why)) => desk.current().say(why),
                None => desk.current().say("What was added could not be kept to attach it."),
            }
        };
        self.owner.run(|| drop(spawn(keeps)));
    }

    fn choose(&self, asks: OpenDialog) {
        let desk = *self;
        let chooses = async move {
            match pick_paths(asks.multiple(true).button_label("Attach")).await {
                Ok(Some(files)) => desk.attach(files),
                Ok(None) => {}
                Err(why) => desk.current().say(format!("The file chooser could not open: {why}")),
            }
        };
        self.owner.run(|| drop(spawn(chooses)));
    }

    pub(crate) fn choose_files(&self) {
        self.choose(OpenDialog::files().title("Attach files"));
    }

    pub(crate) fn choose_folder(&self) {
        self.choose(OpenDialog::folders().title("Attach folders"));
    }

    pub(crate) fn choose_photos(&self) {
        let desk = *self;
        let folder = self.home.with(|home| home.join(PASTED));
        let taken = self.names_taken();
        let look = self.prefs.look();
        let chooses = async move {
            match choose_gallery(folder, taken, look).await {
                Ok(Some(files)) => desk.attach(files),
                Ok(None) => {}
                Err(why) => desk.current().say(why),
            }
        };
        self.owner.run(|| drop(spawn(chooses)));
    }

    pub(crate) fn set_asked(&self, asked: Option<String>) {
        if self.asked.get_untracked() != asked {
            self.asked.set(asked);
        }
    }

    pub(crate) fn offers(&self) -> Vec<Offered> {
        let Some(typed) = self.asked.get() else { return Vec::new() };
        let draft = self.draft().get();
        let asked = typed.to_lowercase();
        let roles: Vec<Offered> = self
            .current()
            .roles()
            .into_iter()
            .filter(|role| {
                asked.is_empty()
                    || role.handle.to_lowercase().contains(&asked)
                    || role.label.to_lowercase().contains(&asked)
            })
            .map(Offered::Role)
            .collect();
        let pointed = self.pointed_in(&draft, self.current());
        let offered = |listed: &Listed| {
            let home = listed.host.place().home().clone();
            let taken = pointed.iter().any(|at| at.home == home && at.session == listed.session.id);
            let shown =
                !listed.session.archived && listed.session.role.is_none() && !listed.host.is_open(&listed.session.id);
            let title = listed.session.title.to_lowercase();
            let rank = if title.starts_with(&asked) { 0 } else { 1 };
            (!taken && shown && title.contains(&asked)).then_some(rank)
        };
        // The last begun first, so that sessions at work do not move while one is being chosen.
        let mut sessions = self.sessions();
        sessions.sort_by_key(|listed| std::cmp::Reverse(listed.begun()));
        let sessions = sessions.into_iter().filter_map(|listed| Some((offered(&listed)?, listed)));
        let files = self.current().found(&typed).into_iter();
        let room = OFFERED.saturating_sub(roles.len());
        if asked.is_empty() {
            let files: Vec<Offered> = files.take(room / 2).map(Offered::File).collect();
            let sessions =
                sessions.take(room.saturating_sub(files.len())).map(|(_, listed)| Offered::Session(Box::new(listed)));
            return roles.into_iter().chain(sessions).chain(files).collect();
        }
        let mut all: Vec<(u8, Offered)> = sessions
            .map(|(rank, listed)| (rank, Offered::Session(Box::new(listed))))
            .chain(files.map(|file| (file.rank, Offered::File(file))))
            .collect();
        all.sort_by_key(|(rank, _)| *rank);
        roles.into_iter().chain(all.into_iter().map(|(_, offered)| offered).take(room)).collect()
    }

    pub(crate) fn take(&self, offered: &Offered) {
        match offered {
            Offered::Role(role) => self.write_in(&naming::role_written(&role.handle)),
            Offered::Session(listed) => self.point_at(listed),
            Offered::File(file) => self.write_in(&naming::file_written(&file.name, &file.path)),
        }
    }

    /// The computer name to qualify `offered` with when it runs on a different computer than the
    /// Line speaks to.
    pub(crate) fn session_on(&self, offered: &Listed) -> Option<SharedString> {
        let elsewhere = offered.host.place().home() != self.current().place().home();
        elsewhere.then(|| untracked(|| offered.host.called()))
    }

    /// Names session `offered` in the draft by its id, and its computer's name when that is not the
    /// computer the Line speaks to.
    pub(crate) fn point_at(&self, offered: &Listed) {
        let on = self.session_on(offered);
        self.write_in(&naming::session_written(&offered.session.id.0, on.as_deref()));
    }

    /// The draft with `named` written where its `@` asks for something, or at its end.
    fn write_in(&self, named: &str) {
        let draft = self.draft().get_untracked();
        self.draft().set(written_in(&draft, named));
    }

    pub(crate) fn commands(&self) -> Vec<AgentCommand> {
        let draft = self.draft().get();
        let Some(asked) = command_asked(&draft).map(str::to_lowercase) else { return Vec::new() };
        let mut found: Vec<(u8, AgentCommand)> = self
            .current()
            .agent_commands()
            .into_iter()
            .filter_map(|command| Some((found_by(&command, &asked)?, command)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().map(|(_, command)| command).take(OFFERED).collect()
    }

    pub(crate) fn use_command(&self, name: &str) {
        self.draft().set(format!("/{name} "));
    }

    pub(crate) fn offered(&self) -> usize {
        self.offered.get()
    }

    pub(crate) fn step_offered(&self, by: isize) {
        let shown = untracked(|| self.commands().len().max(self.offers().len()));
        if shown > 0 {
            let at = self.offered.get_untracked() as isize + by;
            self.offered.set(at.rem_euclid(shown as isize) as usize);
        }
    }

    pub(crate) fn take_offered(&self, take: impl FnOnce(&Offered)) -> bool {
        let at = self.offered.get_untracked();
        let commands = untracked(|| self.commands());
        if let Some(command) = commands.get(at).or(commands.first()) {
            self.use_command(&command.name);
            return true;
        }
        let offers = untracked(|| self.offers());
        offers.get(at).or(offers.first()).map(take).is_some()
    }

    pub(crate) fn sessions(&self) -> Vec<Listed> {
        let of = |host: Host| host.sessions().into_iter().map(move |session| Listed { host, session });
        let mut all: Vec<Listed> = self.hosts.get().into_iter().flat_map(of).collect();
        all.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_ms));
        all
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.hosts.get().iter().any(Host::has_sessions)
    }

    /// The names of the projects on every computer, and of those their sessions work in.
    pub(crate) fn project_names(&self) -> Vec<String> {
        self.hosts.get().iter().flat_map(Host::project_names).collect()
    }

    pub(crate) fn open(&self, home: &std::path::Path, session: &SessionId) {
        if let Some(host) = self.hosts.get_untracked().into_iter().find(|host| host.place().home() == home) {
            self.open_on(&host, session);
        }
    }

    pub(crate) fn is_muted(&self, host: &Host, session: &SessionId) -> bool {
        self.prefs.is_muted(&session_pref_key(host, session))
    }

    pub(crate) fn toggle_mute(&self, host: &Host, session: &SessionId) {
        self.prefs.toggle_mute(&session_pref_key(host, session));
    }

    /// Opens `session` on `host`, ending Glance if it is showing, and keeping `session` open if it
    /// is already shown.
    pub(crate) fn open_on(&self, host: &Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if untracked(|| self.current() == *host && host.is_open(session)) {
                return;
            }
            for other in self.hosts.get_untracked() {
                if other != *host {
                    other.close_session();
                }
            }
            if self.beside.with_untracked(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session)) {
                self.close_beside();
            }
            self.show(host);
            host.open(session);
        });
    }

    pub(crate) fn go_home(&self) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            for host in self.hosts.get_untracked() {
                host.close_session();
            }
        });
    }

    pub(crate) fn request_settings(&self, section: Option<&'static str>) {
        self.open_settings.set(Some(section));
    }

    pub(crate) fn take_settings_request(&self) -> Option<Option<&'static str>> {
        let requested = self.open_settings.get();
        if requested.is_some() {
            self.open_settings.set(None);
        }
        requested
    }

    pub(crate) fn request_quota(&self) {
        self.open_quota.set(true);
    }

    pub(crate) fn take_quota_request(&self) -> bool {
        if self.open_quota.get() {
            self.open_quota.set(false);
            true
        } else {
            false
        }
    }

    pub(crate) fn draft(&self) -> Signal<String> {
        self.drafts.draft()
    }

    pub(crate) fn quotes(&self) -> Signal<Vec<Quote>> {
        self.drafts.quotes()
    }

    pub(crate) fn quote(&self, quote: Quote) {
        self.drafts.quote(quote);
    }

    pub(crate) fn editing(&self) -> Signal<Option<u64>> {
        self.drafts.editing()
    }

    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.shared.trouble()
    }

    pub(crate) fn unfolded(&self, group: Folds) -> bool {
        self.unfolded.with(|unfolded| unfolded.contains(&group))
    }

    pub(crate) fn fold(&self, group: Folds) {
        self.unfolded.update(|unfolded| match unfolded.iter().position(|open| *open == group) {
            Some(at) => drop(unfolded.remove(at)),
            None => unfolded.push(group),
        });
    }

    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    pub(crate) fn park_side(&self) {
        batch(|| {
            if self.side.get_untracked() {
                self.side.set(false);
                self.stage.set_parked_side(true);
            }
        });
    }

    pub(crate) fn unpark_side(&self) {
        batch(|| {
            if self.stage.parked_side() {
                self.stage.set_parked_side(false);
                self.side.set(true);
            }
        });
    }

    pub(crate) fn toggle_side(&self) {
        let opening = !self.side.get_untracked();
        batch(|| {
            self.stage.set_parked_side(false);
            if opening
                && should_park_side(crate::ui::across_width(), crate::ui::panes(), untracked(|| self.stage.is_docked()))
            {
                self.stage.close();
            }
            self.side.set(opening);
        });
    }

    /// Whether the pane shows the sessions at work as tiles (Glance).
    pub(crate) fn glancing(&self) -> bool {
        self.glancing.get()
    }

    /// Shows the sessions at work as tiles over the pane, or goes back to what it showed.
    pub(crate) fn glance(&self) {
        self.glancing.update(|on| *on = !*on);
    }

    pub(crate) fn end_glance(&self) {
        if self.glancing.get_untracked() {
            self.glancing.set(false);
        }
    }

    pub(crate) fn searching(&self) -> Option<String> {
        self.searched.get()
    }

    pub(crate) fn search(&self) {
        batch(|| {
            self.stage.set_parked_side(false);
            if should_park_side(crate::ui::across_width(), crate::ui::panes(), untracked(|| self.stage.is_docked())) {
                self.stage.close();
            }
            self.side.set(true);
            if self.searched.with_untracked(Option::is_none) {
                self.searched.set(Some(String::new()));
            }
        });
    }

    pub(crate) fn search_for(&self, typed: String) {
        self.searched.set(Some(typed));
    }

    pub(crate) fn end_search(&self) {
        self.searched.set(None);
    }

    pub(crate) fn found(&self) -> Option<Vec<Listed>> {
        let words = self.searched.with(|typed| typed.as_deref().map(search_words))?;
        if words.is_empty() {
            return None;
        }
        let mut found: Vec<(u8, Listed)> = self
            .sessions()
            .into_iter()
            .filter_map(|listed| Some((found_in(&listed.session.title, &about(&listed.session), &words)?, listed)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        Some(found.into_iter().map(|(_, listed)| listed).collect())
    }

    fn has(&self, folder: &PathBuf) -> bool {
        self.hosts.with_untracked(|all| all.iter().any(|host| host.place().home() == folder))
    }

    fn look(&self) {
        let mut added_first = None;
        for folder in self.home.with(|home| gannet_link::others(home)) {
            if gannet_link::paired(&folder) && !self.has(&folder) {
                let shared = self.shared;
                let host =
                    self.owner.run(|| Host::start(Place::Elsewhere { home: folder.clone(), code: None }, shared));
                self.hosts.update(|all| all.push(host));
                if added_first.is_none() {
                    added_first = Some(folder);
                }
            }
        }
        if let Some(first_added) = added_first {
            let mut dropped = Vec::new();
            self.hosts.update(|all| {
                if all.len() > 1 {
                    all.retain(|host| {
                        let placeholder = host.elsewhere() && !host.has_host();
                        if placeholder {
                            dropped.push(*host);
                        }
                        !placeholder
                    });
                }
            });
            for host in dropped {
                host.end();
            }
            if untracked(|| !self.current().has_host()) {
                self.shown.set(first_added);
            }
        }
        let let_go: Vec<Host> = self
            .hosts
            .with_untracked(|all| all.iter().skip(1).copied().filter(|host| host.paired() == Some(false)).collect());
        for host in let_go {
            let name = host.host_name_kept().unwrap_or_else(|| "A computer".into());
            self.remove(&host);
            self.current().say(format!("{name} no longer shares its sessions with this device."));
        }
    }

    fn meet(&self) {
        let hosts = self.hosts.get_untracked();
        let mut seen: Vec<HostId> = hosts.iter().filter_map(Host::host_id).collect();
        seen.extend(self.home.with(|home| gannet_link::own_host(home)));
        for host in hosts {
            if !matches!(host.place(), Place::Elsewhere { .. }) {
                continue;
            }
            for computer in host.computers() {
                let asked = self.met.with(|met| met.get(&computer.id).copied());
                if seen.contains(&computer.id) || asked.is_some_and(|asked| asked.elapsed() < MEET_AGAIN) {
                    continue;
                }
                seen.push(computer.id.clone());
                self.met.with(|met| met.insert(computer.id.clone(), Instant::now()));
                self.introduce(host, computer, asked.is_none());
            }
        }
    }

    fn introduce(&self, via: Host, computer: Computer, first: bool) {
        let (desk, home, own, by, called) =
            (*self, self.home.get(), self.own.get_untracked(), via.place().host(), device_name());
        let vouches = via.host_name_kept().unwrap_or_else(|| "The computer this device sees".into());
        let meets = async move {
            let name = computer.name.clone();
            let met = off_thread(move || gannet_client::introduce(&home, &by, &computer, &called, own)).await;
            match met {
                Some(Ok(_)) => {
                    desk.look();
                    desk.current().say(format!("This device now sees {name} too."));
                }
                Some(Err(why)) if first => {
                    desk.current().say(format!("{vouches} could not add {name} to this device: {why}"))
                }
                _ => {}
            }
        };
        self.owner.run(|| drop(spawn(meets)));
    }

    pub(crate) fn remove(&self, host: &Host) {
        let folder = host.place().home().clone();
        if *self.first().place().home() == folder {
            return;
        }
        if let (Some(own), Some(screen)) = (self.own(), host.screen()) {
            own.remove_device(&screen);
        }
        host.end();
        self.hosts.update(|all| all.retain(|kept| *kept.place().home() != folder));
        if self.home.with(|home| folder.starts_with(home.join("hosts"))) {
            let _ = std::fs::remove_dir_all(&folder);
        }
        if self.shown.get_untracked() == folder {
            self.shown.set(self.first().place().home().clone());
        }
    }

    pub(crate) fn forget(&self, host: &Host) {
        if *host == self.first() {
            host.unpair();
        } else {
            self.remove(host);
        }
    }

    pub(crate) fn add(&self, code: &str, joined: impl FnOnce() + 'static) {
        let first = self.first();
        let own = self.own.get_untracked();
        if !own && !first.has_host() {
            self.show(&first);
            return first.try_code(code);
        }
        let (desk, code, home, hosts, called) = (*self, code.trim().to_owned(), self.home.get(), own, device_name());
        self.pairing.set(true);
        let pairs = async move {
            let answer = off_thread(move || gannet_client::join(&home, &code, &called, hosts)).await;
            desk.pairing.set(false);
            match answer {
                Some(Ok(paired)) => {
                    desk.look();
                    let name = paired.name.unwrap_or_else(|| "The other computer".to_owned());
                    let says = if hosts {
                        format!("{name} and this computer now see each other\u{2019}s sessions.")
                    } else {
                        format!("This device now sees {name}.")
                    };
                    desk.current().say(says);
                    joined();
                }
                Some(Err(why)) => desk.current().say(why),
                None => desk.current().say("That computer could not be added."),
            }
        };
        self.owner.run(|| drop(spawn(pairs)));
    }

    pub(crate) fn pairing(&self) -> bool {
        self.pairing.get() || (!self.own.get() && !self.first().has_host() && self.first().trying())
    }

    /// Tooltip/label describing how a file on `host` will open on this desktop.
    pub(crate) fn remote_open_label(&self, host: Host) -> SharedString {
        if !host.elsewhere() || !is_desktop() {
            return "Open in editor".into();
        }
        let editor = self.prefs.remote_editor();
        let has_ssh = host.host_id().and_then(|id| self.prefs.ssh_host(&id.0)).is_some();
        let can_ssh = has_ssh
            && (editor != RemoteEditor::Custom || !self.prefs.custom_editor_uri().trim().is_empty());
        match (editor, can_ssh) {
            (RemoteEditor::LocalCopy, _) | (_, false) => "Open local copy".into(),
            (_, true) => format!("Open in {} (SSH)", self.prefs.remote_editor_name()).into(),
        }
    }

    /// Opens a file on a paired remote `host` using the desktop's configured local IDE over SSH,
    /// falling back to a temporary local copy (when `fallback_text` is provided) or Gannet's
    /// in-app file viewer.
    pub(crate) fn open_remote_path(
        &self,
        host: Host,
        session: &SessionId,
        raw_path: &str,
        line: Option<u32>,
        fallback_text: Option<&str>,
    ) {
        if !host.elsewhere() || !is_desktop() {
            host.open_file(session, raw_path);
            return;
        }
        let (path, parsed_line) = split_remote_target(raw_path);
        let line = line.or(parsed_line);
        let ssh = host.host_id().and_then(|id| self.prefs.ssh_host(&id.0));
        if let Some(ssh) = ssh
            && let Some(uri) = self.prefs.remote_editor_ssh_uri(&ssh, path, line)
        {
            drop(open_url(&uri));
            return;
        }
        if let Some(text) = fallback_text {
            match write_local_copy(&host.computer_name(), path, text) {
                Ok(local) => drop(open_path(local)),
                Err(why) => host.say(format!("Could not save local copy: {why}")),
            }
            return;
        }
        host.read_file(session, raw_path);
    }
}

fn split_remote_target(raw: &str) -> (&str, Option<u32>) {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let (path, frag) = match trimmed.split_once('#') {
        Some((path, frag)) => (path, Some(frag)),
        None => (trimmed, None),
    };
    let line = frag.and_then(|frag| {
        let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok().filter(|&n| n > 0)
    });
    (path, line)
}

fn write_local_copy(computer: &str, remote_path: &str, text: &str) -> Result<PathBuf, std::io::Error> {
    let host_dir: String =
        computer.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let host_dir = if host_dir.is_empty() { "remote".to_owned() } else { host_dir };
    let name = remote_path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("file.txt");
    let safe_name: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let dir = std::env::temp_dir().join("gannet-remote").join(host_dir);
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(safe_name);
    std::fs::write(&target, text)?;
    Ok(target)
}

fn is_quota_link(link: &str) -> bool {
    let link = link.trim().trim_end_matches('/');
    let Some(head) = link.get(..QUOTA_LINK.len()) else { return false };
    head.eq_ignore_ascii_case(QUOTA_LINK)
        && link.as_bytes().get(QUOTA_LINK.len()).is_none_or(|b| matches!(b, b'?' | b'/' | b'#'))
}

#[cfg(test)]
mod tests {
    use nsh_core::prelude::PastedFile;

    use gannet_proto::{AgentCommand, Project, ProjectId};

    use super::{
        asked_for, finish_staged, found_by, found_in, fresh_slot, in_order_added, last_used, most_recent_first,
        pasted_name, picked_name, search_words, written_in,
    };

    fn project(name: &str, added_ms: u64) -> Project {
        Project {
            id: ProjectId(name.into()),
            name: name.into(),
            path: format!("/code/{name}"),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            added_ms,
        }
    }

    #[test]
    fn quota_link_opens_the_quota_sheet() {
        assert!(super::is_quota_link("gannet1://quota"));
        assert!(super::is_quota_link("gannet1://quota/"));
        assert!(super::is_quota_link("GANNET1://QUOTA?source=widget"));
        assert!(!super::is_quota_link("gannet1://quotas"));
        assert!(!super::is_quota_link("gannet1://pair/abc"));
    }

    #[test]
    fn a_project_was_last_used_when_a_session_in_it_last_changed_or_else_when_it_was_added() {
        let session = |projects: &[&str], updated_ms| gannet_proto::SessionSummary {
            role_hooks_muted: false,
            pinned: false,
            id: gannet_proto::SessionId(format!("w{updated_ms}")),
            title: String::new(),
            asked: None,
            projects: projects.iter().map(|name| (*name).to_owned()).collect(),
            state: gannet_proto::SessionState::Done,
            says: String::new(),
            updated_ms,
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
            turns: 0,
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
            from: None,
            role: None,
        };
        let sessions = [session(&["tides"], 500), session(&["tides", "harbour"], 900), session(&[], 950)];
        assert_eq!(last_used(&project("tides", 100), &sessions), 900, "its latest session");
        assert_eq!(last_used(&project("harbour", 100), &sessions), 900, "one of several folders a session works in");
        assert_eq!(last_used(&project("build", 300), &sessions), 300, "no session yet: when it was added");
        assert_eq!(last_used(&project("gannet", 1000), &sessions), 1000, "added after its last session");
        let ranked = most_recent_first(vec![
            ("mac", project("build", 300), 300),
            ("mac", project("tides", 100), 900),
            ("pc", project("harbour", 100), 900),
            ("pc", project("gannet", 1000), 1000),
        ]);
        let names: Vec<String> = ranked.into_iter().map(|(_, project, _)| project.name).collect();
        assert_eq!(names, ["gannet", "tides", "harbour", "build"], "used at once, they keep their order");
    }

    #[test]
    fn projects_keep_the_order_they_were_added_in_whichever_computer_added_them() {
        // As the computers list them: this Mac's, then the PC's. Gannet and build came before
        // hosts kept when a project was added.
        let listed = vec![
            ("mac", project("gannet", 0)),
            ("mac", project("tides", 300)),
            ("pc", project("build", 0)),
            ("pc", project("harbour", 200)),
        ];
        let names: Vec<String> = in_order_added(listed).into_iter().map(|(_, project)| project.name).collect();
        assert_eq!(names, ["gannet", "build", "harbour", "tides"]);
    }

    #[test]
    fn a_command_is_found_by_how_its_name_begins_then_by_its_name_then_by_what_it_does() {
        let command =
            |name: &str, about: &str| AgentCommand { name: name.into(), about: about.into(), hint: String::new() };
        let review = command("code-review", "Review the changes since a fixed point");
        assert_eq!(found_by(&review, "code"), Some(0));
        assert_eq!(found_by(&review, "review"), Some(1));
        assert_eq!(found_by(&review, "fixed point"), Some(2));
        assert_eq!(found_by(&review, "deploy"), None);
    }

    #[test]
    fn a_pasted_picture_or_video_with_no_name_of_its_own_is_numbered_beside_the_others() {
        let shot = PastedFile::image(vec![0x89, b'P', b'N', b'G']);
        assert_eq!(pasted_name(&shot, &[]), "Pasted image.png");
        let taken = ["Pasted image.png".to_owned(), "Pasted image 2.png".to_owned()];
        assert_eq!(pasted_name(&shot, &taken[..1]), "Pasted image 2.png");
        assert_eq!(pasted_name(&shot, &taken), "Pasted image 3.png");
        let clip = PastedFile::new("video.mov", "video/quicktime", Vec::new());
        assert_eq!(pasted_name(&clip, &[]), "Pasted video.mov");
        assert_eq!(pasted_name(&clip, &["Pasted video.mov".to_owned()]), "Pasted video 2.mov");
        let named_clip = PastedFile::new("demo.mp4", "video/mp4", Vec::new());
        assert_eq!(pasted_name(&named_clip, &[]), "demo.mp4");
        let chart = PastedFile::new("tide chart.png", "image/png", Vec::new());
        assert_eq!(pasted_name(&chart, &[]), "tide chart.png");
        let document = PastedFile::new("tides.pdf", "application/pdf", Vec::new());
        assert_eq!(pasted_name(&document, &["tides.pdf".to_owned()]), "tides 2.pdf");
        let nameless = PastedFile::new("", "application/octet-stream", Vec::new());
        assert_eq!(pasted_name(&nameless, &[]), "Pasted file");
    }

    #[test]
    fn a_gallery_pick_keeps_its_suggested_name_and_extension_without_doubling_it() {
        assert_eq!(picked_name("IMG_0349", "/tmp/item/IMG_0349.MOV", "Video"), "IMG_0349.MOV");
        assert_eq!(picked_name("clip.mov", "/tmp/item/clip.mov", "Video"), "clip.mov");
        assert_eq!(picked_name("clip.MOV", "/tmp/item/clip.mov", "Video"), "clip.MOV");
        assert_eq!(picked_name("screen.recording", "/tmp/item/out.mp4", "Video"), "screen.recording.mp4");
        assert_eq!(picked_name("", "/tmp/item/RPReplay_Final.mp4", "Video"), "RPReplay_Final.mp4");
        assert_eq!(picked_name("../clip", "/tmp/item/temp.mov", "Video"), "clip.mov");
        assert_eq!(picked_name("..", "/tmp/item/temp.mov", "Video"), "temp.mov");
        assert_eq!(picked_name("", "", "Video"), "Video");
    }

    #[test]
    fn staged_gallery_picks_keep_their_order_and_number_duplicates() {
        let root = std::env::temp_dir().join(format!("mf-gallery-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut count = 0;
        let first = fresh_slot(&root, 42, &mut count, "IMG_0001.MOV").unwrap();
        let second = fresh_slot(&root, 42, &mut count, "IMG_0001.MOV").unwrap();
        std::fs::write(first.join(".picked"), b"one").unwrap();
        std::fs::write(second.join(".picked"), b"two").unwrap();
        let kept = finish_staged(
            vec![(first, "IMG_0001.MOV".into()), (second, "IMG_0001.MOV".into())],
            vec!["IMG_0001.MOV".into()],
        )
        .unwrap();
        let names: Vec<_> = kept.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["IMG_0001 2.MOV", "IMG_0001 3.MOV"]);
        assert_eq!(std::fs::read(&kept[0]).unwrap(), b"one");
        assert_eq!(std::fs::read(&kept[1]).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_search_finds_a_session_by_every_word_typed_its_title_first() {
        let (title, about) = ("Fix the tide table", "tide-tables\nHigh water at Whitby is now right.");
        let found = |typed: &str| found_in(title, about, &search_words(typed));
        assert_eq!(found("TIDE"), Some(0));
        assert_eq!(found("  fix   table "), Some(0));
        assert_eq!(found("whitby"), Some(1));
        assert_eq!(found("tide whitby"), Some(1));
        assert_eq!(found("tide harbour"), None);
    }

    #[test]
    fn an_at_that_begins_a_word_and_ends_what_is_typed_asks_for_a_session() {
        assert_eq!(asked_for("@"), Some(""));
        assert_eq!(asked_for("Do the same as @Buil"), Some("Buil"));
        assert_eq!(asked_for("line one\n@ti"), Some("ti"));
        assert_eq!(asked_for("write to ada@example.com"), None);
        assert_eq!(asked_for("@Build the"), None);
        assert_eq!(asked_for("no at here"), None);
    }

    #[test]
    fn what_is_picked_is_written_in_place_of_the_at_that_asked_for_it() {
        assert_eq!(written_in("Check @sta", "w12"), "Check w12 ");
        assert_eq!(written_in("@", "[@moon.rs](src/moon.rs)"), "[@moon.rs](src/moon.rs) ");
        assert_eq!(written_in("Check", "w7 on The studio PC"), "Check w7 on The studio PC ");
        assert_eq!(written_in("mail ada@example.com ", "w4"), "mail ada@example.com w4 ");
    }

    #[test]
    fn auto_pick_role_agent_prefers_different_signed_in_agent_with_quota() {
        let make = |id: &str, name: &str, signed_in: Option<bool>, remaining: u8| gannet_proto::AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            signed_in,
            quota: Some(gannet_proto::AgentQuota {
                windows: vec![gannet_proto::QuotaWindow {
                    id: "5h".into(),
                    label: "5-hour".into(),
                    remaining_pct: remaining,
                    window_mins: 300,
                    ..Default::default()
                }],
                spent: remaining == 0,
                ..Default::default()
            }),
            ..Default::default()
        };
        let agents = vec![
            make("agy", "Antigravity", Some(true), 80),
            make("claude-agent-acp", "Claude Code", Some(true), 25),
            make("codex-acp", "Codex", Some(true), 70),
        ];
        // Main session is Antigravity -> picks Codex (different provider, healthier quota than Claude).
        assert_eq!(super::auto_pick_role_agent(&agents, "Antigravity").unwrap().id, "codex-acp");
        // Main session is Codex -> picks Antigravity.
        assert_eq!(super::auto_pick_role_agent(&agents, "Codex").unwrap().id, "agy");
        // Only one agent -> falls back to it.
        assert_eq!(super::auto_pick_role_agent(&agents[..1], "Antigravity").unwrap().id, "agy");
    }
}
