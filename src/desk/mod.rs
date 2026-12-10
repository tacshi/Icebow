#[cfg(target_os = "ios")]
mod ios;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use alton_client::Link;
use alton_proto::{
    AgentCommand, AgentOffer, Call, Computer, FoundFile, HostId, Instruction, Project, ProjectId, ProxySettings, Quote,
    RoleOffer, RoleSpec, RoleSyncEntry, SessionId, SessionSummary, SharedConfig, SyncedPiece, SyncedText,
    built_in_role_templates, is_effort_option, is_model_option, resolve_option_display_name, valid_role_handle,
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
/// The link the quota widgets open (packaging/ios/widgets): Alton shows the Quota sheet.
const QUOTA_LINK: &str = "alton1://quota";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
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
    if spec.agent.is_some() {
        spec.model = spec.model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        spec.effort = spec.effort.map(|e| e.trim().to_owned()).filter(|e| !e.is_empty());
    } else {
        spec.model = None;
        spec.effort = None;
    }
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
    format!("{}\n{}\n{}", session.id.0, session.projects.join("\n"), session.says)
}

/// Priority bucket for session mentions: working (including waiting or running background tasks)
/// before unsettled done, before settled.
fn session_offer_tier(session: &SessionSummary) -> u8 {
    let working = matches!(session.state, alton_proto::SessionState::Running | alton_proto::SessionState::Waiting)
        || crate::timeline::in_background(session) > 0;
    if working {
        0
    } else if !session.settled {
        1
    } else {
        2
    }
}

/// Match rank for a `@role` handle or `@prefix:` plugin source against `asked`: prefix matches rank
/// ahead of substring/label matches.
fn named_offer_rank(primary: &str, label: &str, asked: &str) -> Option<u8> {
    if asked.is_empty() {
        return Some(1);
    }
    let primary = primary.to_lowercase();
    if primary.starts_with(asked) {
        Some(0)
    } else if primary.contains(asked) || label.to_lowercase().contains(asked) {
        Some(1)
    } else {
        None
    }
}

/// Selects up to `limit` items from three priority-ordered buckets (`extras` = roles/plugins,
/// `files`, `sessions`) for an empty `@` popup: keeps priority order (`roles/plugins` -> `files`
/// -> `sessions`) while ensuring no single bucket starves the others when all have candidates.
fn pick_empty_offers<T>(extras: Vec<T>, files: Vec<T>, sessions: Vec<T>, limit: usize) -> Vec<T> {
    let counts = [extras.len(), files.len(), sessions.len()];
    let mut take = [0usize; 3];
    let mut left = limit;
    let active = counts.iter().filter(|&&n| n > 0).count();
    let fair = limit.checked_div(active).map_or(0, |q| q.max(1));
    for i in 0..3 {
        let give = counts[i].min(fair).min(left);
        take[i] = give;
        left -= give;
    }
    for i in 0..3 {
        if left == 0 {
            break;
        }
        let more = (counts[i] - take[i]).min(left);
        take[i] += more;
        left -= more;
    }
    let mut out = Vec::with_capacity(limit);
    out.extend(extras.into_iter().take(take[0]));
    out.extend(files.into_iter().take(take[1]));
    out.extend(sessions.into_iter().take(take[2]));
    out
}

/// Matches an `@` query against a session's id (`w1208`) only — never its title, since titles
/// often look alike. Accepts empty queries (listing recent sessions), `w` / `w<digits>`
/// (`@w1208`), and numeric shorthand (`@1208`). Exact matches rank ahead of prefix matches.
fn session_mention_rank(id: &str, asked: &str) -> Option<u8> {
    let id = id.to_ascii_lowercase();
    let digits = id.strip_prefix('w').filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))?;
    let asked = asked.trim().to_ascii_lowercase();
    if asked.is_empty() || asked == "w" {
        return Some(1);
    }
    let wanted = asked.strip_prefix('w').unwrap_or(&asked);
    if wanted.is_empty() || !wanted.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits == wanted {
        Some(0)
    } else if digits.starts_with(wanted) {
        Some(1)
    } else {
        None
    }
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

/// Strips whitespace-bounded `@<typed>` autocomplete tokens from `draft` so an in-progress `@w1`
/// query does not mark session `w1` as already taken before the person picks from the `@` menu.
fn without_active_at_query(draft: &str, typed: &str) -> String {
    if typed.is_empty() {
        return draft.to_owned();
    }
    let token = format!("@{typed}");
    let mut out = String::with_capacity(draft.len());
    let mut rest = draft;
    while let Some(pos) = rest.find(&token) {
        let before_ok = rest[..pos].chars().next_back().is_none_or(char::is_whitespace);
        let after = &rest[pos + token.len()..];
        let after_ok = after.chars().next().is_none_or(char::is_whitespace);
        if before_ok && after_ok {
            out.push_str(&rest[..pos]);
            rest = after;
        } else {
            out.push_str(&rest[..pos + token.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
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
    SourceTrigger(alton_proto::PluginSourceSpec),
    SourceItem(alton_proto::PluginSourceItem),
    Session(Box<Listed>),
    File(FoundFile),
}

/// Picks the best available agent for a role in Auto mode, preferring a signed-in agent different
/// from `main_agent` with healthy remaining quota.
fn auto_pick_role_agent(available: &[alton_proto::AgentOffer], main_agent: &str) -> Option<alton_proto::AgentOffer> {
    let mut ranked: Vec<&alton_proto::AgentOffer> = available.iter().collect();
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
        Some(own) if phone && std::env::var_os("ALTON_HOME").is_none() => own,
        _ => alton_link::home(),
    }
}

/// Where this device keeps its hosts, once a desk has started: what runs outside NSH's engine, as
/// a notice's answer does, cannot ask NSH for its data folder.
static KEPT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The folder this device keeps the host `id` in, once a desk has started.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn home_of(id: &HostId) -> Option<PathBuf> {
    let home = KEPT.get()?;
    let kept = std::iter::once(home.clone()).chain(alton_link::others(home));
    kept.into_iter().find(|folder| alton_link::host_of(folder).as_ref() == Some(id))
}

fn dev_daemon_candidates(
    manifest_dir: &Path,
    cargo_target_dir: Option<&Path>,
    own_exe: Option<&Path>,
    name: &str,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    };
    if let Some(target) = cargo_target_dir {
        push(target.join("debug").join(name));
        push(target.join("release").join(name));
    }
    push(manifest_dir.join("target").join("debug").join(name));
    push(manifest_dir.join("target").join("release").join(name));
    for arch in ["x64", "arm64", "x86_64", "aarch64"] {
        push(manifest_dir.join("build").join(format!("Alton-{arch}-debug")).join(name));
    }
    if let Some(exe) = own_exe {
        for ancestor in exe.ancestors().skip(1).take(4) {
            push(ancestor.join(name));
            push(ancestor.join("debug").join(name));
            push(ancestor.join("release").join(name));
        }
    }
    out
}

fn daemon() -> Option<PathBuf> {
    let name = if cfg!(windows) { "altond.exe" } else { "altond" };
    let there = |program: PathBuf| Some(program).filter(|program| program.is_file());
    if let Some(named) = std::env::var_os("ALTON_DAEMON") {
        return there(PathBuf::from(named));
    }
    let own = alton_link::own_program();
    let beside = own.as_ref().and_then(|app| there(app.parent()?.join(name)));
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).find_map(|folder| there(folder.join(name)));
    let built = || {
        if !cfg!(debug_assertions) {
            return None;
        }
        let target_dir = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
        dev_daemon_candidates(Path::new(env!("CARGO_MANIFEST_DIR")), target_dir.as_deref(), own.as_deref(), name)
            .into_iter()
            .find_map(there)
    };
    beside.or_else(on_path).or_else(built)
}

fn keep_host_running() -> Result<(), String> {
    let Some(program) = daemon() else {
        return Err("Alton could not find its host. Installing Alton again puts it back.".to_owned());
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
    let why = said.trim().trim_start_matches("altond: ");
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
const HOST_RETRY_INITIAL: Duration = Duration::from_secs(2);
const HOST_RETRY_MAX: Duration = Duration::from_secs(30);

fn host_retry_delay(attempts: u32) -> Duration {
    let factor = 1u32.checked_shl(attempts.min(4)).unwrap_or(16);
    HOST_RETRY_INITIAL.saturating_mul(factor).min(HOST_RETRY_MAX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Starting {
    Idle,
    Asked { attempts: u32 },
    Failed { why: String, retry_at: Instant, attempts: u32 },
}

const LOOKS: Duration = Duration::from_secs(2);
const MEET_RETRY_INITIAL: Duration = Duration::from_secs(10);
const MEET_RETRY_MAX: Duration = Duration::from_secs(300);
const COMPUTERS_REFRESH_IDLE: Duration = Duration::from_secs(60);
const COMPUTERS_REFRESH_OFFLINE: Duration = Duration::from_secs(15);

#[derive(Clone, PartialEq)]
pub(crate) struct OpenedGitHubItem {
    pub host: Host,
    pub project: ProjectId,
    pub kind: alton_proto::GitHubKind,
    pub number: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct OpenedPreview {
    pub host: Host,
    pub session: Option<SessionId>,
    /// Logical dev URL shown in the address bar (e.g. `http://localhost:5173/dashboard`).
    pub logical_url: String,
    /// Actual loopback URL loaded in the WebView (equals `logical_url` on local host,
    /// or `http://127.0.0.1:<local_port><rest>` when tunneled from a remote host).
    pub load_url: String,
    /// Remote loopback port on `host` (when tunneled).
    pub remote_port: Option<u16>,
    /// Local forwarded loopback port on this client (when tunneled).
    pub local_port: Option<u16>,
    /// Optional request id from an agent `preview_open` call waiting for initial load.
    pub pending_open_request: Option<String>,
    /// Monotonic counter so opening the same URL again triggers a clean load/reload.
    pub nonce: u64,
}

/// Picks the index of an online paired computer to fail over to when a client-only/mobile device's
/// current computer is offline and has no session open (unless the user explicitly selected it).
fn pick_failover_host_index(
    own: bool,
    current_idx: usize,
    current_has_open_session: bool,
    pinned_offline_idx: Option<usize>,
    connected: &[bool],
) -> Option<usize> {
    if own || current_has_open_session || connected.get(current_idx).copied().unwrap_or(false) {
        return None;
    }
    if pinned_offline_idx == Some(current_idx) {
        return None;
    }
    connected.iter().position(|&online| online).filter(|&idx| idx != current_idx)
}

#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    shown: Signal<PathBuf>,
    pinned_offline: Stored<Option<PathBuf>>,
    shared: Shared,
    drafts: Drafts,
    unfolded: Signal<Vec<Folds>>,
    side: Signal<bool>,
    glancing: Signal<bool>,
    searched: Signal<Option<String>>,
    home: Stored<PathBuf>,
    own: Signal<bool>,
    pairing: Signal<bool>,
    pairing_error: Signal<Option<String>>,
    met: Stored<MeetTracker>,
    synced_peer_reach: Stored<HashMap<HostId, Vec<String>>>,
    starting: Signal<Starting>,
    prefs: Prefs,
    stage: Stage,
    beside: Signal<Option<(Host, SessionId)>>,
    file_host: Signal<Option<Host>>,
    github_item: Signal<Option<OpenedGitHubItem>>,
    plan_host: Signal<Option<Host>>,
    changes_host: Signal<Option<Host>>,
    handed_host: Signal<Option<Host>>,
    opened_preview: Signal<Option<OpenedPreview>>,
    preview_nonce: Stored<u64>,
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
        } else {
            let mut paired = Vec::new();
            if alton_link::paired(&home) {
                paired.push(Host::start(Place::Elsewhere { home: home.clone(), code: None }, shared));
            }
            paired.extend(
                alton_link::others(&home)
                    .into_iter()
                    .filter(|folder| alton_link::paired(folder))
                    .map(|folder| Host::start(Place::Elsewhere { home: folder, code: None }, shared)),
            );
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
            pinned_offline: stored(None),
            shared,
            drafts: shared.drafts(),
            unfolded: signal(Vec::new()),
            side: signal(true),
            glancing: signal(false),
            searched: signal(None),
            home: stored(home.clone()),
            own: signal(own_now),
            pairing: signal(false),
            pairing_error: signal(None),
            met: stored(MeetTracker::default()),
            synced_peer_reach: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            stage,
            beside: signal(None),
            file_host: signal(None),
            github_item: signal(None),
            plan_host: signal(None),
            changes_host: signal(None),
            handed_host: signal(None),
            opened_preview: signal(None),
            preview_nonce: stored(0),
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
            let updates: Vec<_> = hosts.into_iter().map(|h| (h, h.place().home().clone(), h.role_invoked())).collect();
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
        drop(spawn(async move {
            let _ = off_thread(move || {
                clear_pasted(&pasted);
                let _ = crate::prefs::detected_remote_editors();
            })
            .await;
        }));
        // Cross-device LWW reconciliation for portable user config (roles + instructions).
        effect(move || {
            let hosts = desk.hosts();
            let snapshots: Vec<(Host, PathBuf, bool, Option<SharedConfig>)> =
                hosts.into_iter().map(|h| (h, h.place().home().clone(), h.connected(), h.shared_config())).collect();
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
                            host.ask(Call::SyncConfig { config: merged.clone() });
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
            let Some(own) = desk.own() else { return };
            let Some(settings) = own.settings() else { return };
            untracked(|| {
                if desk.prefs.set_proxy(settings.proxy) {
                    for host in desk.hosts.get_untracked() {
                        if host.elsewhere() {
                            host.reconnect();
                        }
                    }
                }
            });
        });
        effect(move || {
            let own = desk.own.get();
            let hosts = desk.hosts();
            let shown = desk.shown.get();
            let connected: Vec<bool> = hosts.iter().map(Host::connected).collect();
            let current_idx = hosts.iter().position(|h| *h.place().home() == shown).unwrap_or(0);
            let current_open = hosts.get(current_idx).is_some_and(|h| h.shown_session().is_some());
            if connected.get(current_idx).copied().unwrap_or(false) {
                desk.pinned_offline.replace(None);
                return;
            }
            let pinned_idx =
                desk.pinned_offline.get().and_then(|pinned| hosts.iter().position(|h| *h.place().home() == pinned));
            if let Some(next_idx) = pick_failover_host_index(own, current_idx, current_open, pinned_idx, &connected)
                && let Some(online) = hosts.get(next_idx).copied()
            {
                untracked(|| desk.show(&online));
            }
        });
        effect(move || {
            // Only a computer this one is paired with makes it one that looks in: the place held
            // for pairing says it has a host while it first tries to reach one.
            let paired = |host: &Host| host.elsewhere() && host.has_host() && alton_link::paired(host.place().home());
            if desk.prefs.local_host() == LocalHost::Ask && desk.hosts.with(|all| all.iter().any(paired)) {
                untracked(|| desk.prefs.set_local_host(false));
            }
        });
        desk.look();
        spawn(async move {
            loop {
                timer(LOOKS).await;
                desk.retry_host_if_due();
                desk.look_async().await;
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
        self.start_host_attempt(0);
    }

    fn retry_host_if_due(&self) {
        if !self.own().is_some_and(|own| own.link() == Link::NoHost) {
            return;
        }
        let due_attempts = self.starting.with_untracked(|starting| match starting {
            Starting::Failed { retry_at, attempts, .. } if Instant::now() >= *retry_at => Some(*attempts),
            _ => None,
        });
        if let Some(attempts) = due_attempts {
            self.start_host_attempt(attempts);
        }
    }

    fn start_host_attempt(&self, attempts: u32) {
        let Some(own) = self.own() else { return };
        let starting = self.starting;
        starting.set(Starting::Asked { attempts });
        let asks = async move {
            let cut_short = || Err("Starting it was cut short.".to_owned());
            let started = off_thread(keep_host_running).await.unwrap_or_else(cut_short);
            if let Err(why) = started {
                starting.set(Starting::Failed {
                    why,
                    retry_at: Instant::now() + host_retry_delay(attempts),
                    attempts: attempts.saturating_add(1),
                });
                return;
            }
            timer(HOST_ANSWERS).await;
            if starting.get_untracked() == (Starting::Asked { attempts }) && !own.connected() {
                starting.set(Starting::Failed {
                    why: "It was started, and has not answered.".to_owned(),
                    retry_at: Instant::now() + host_retry_delay(attempts),
                    attempts: attempts.saturating_add(1),
                });
            }
        };
        self.owner.run(|| drop(spawn(asks)));
    }

    pub(crate) fn start_failed(&self) -> Option<String> {
        self.starting.with(|starting| match starting {
            Starting::Failed { why, .. } => Some(why.clone()),
            Starting::Idle | Starting::Asked { .. } => None,
        })
    }

    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }

    pub(crate) fn proxy(&self) -> ProxySettings {
        self.own().and_then(|own| own.settings()).map(|settings| settings.proxy).unwrap_or_else(|| self.prefs.proxy())
    }

    pub(crate) fn set_proxy(&self, settings: ProxySettings) -> Result<(), String> {
        let clean = settings.normalized()?;
        let changed = self.prefs.set_proxy(clean.clone());
        if let Some(own) = self.own()
            && let Ok(encoded) = serde_json::to_string(&clean)
        {
            own.set("proxy", &encoded);
        }
        if changed {
            for host in self.hosts.get_untracked() {
                if host.elsewhere() {
                    host.reconnect();
                }
            }
        }
        Ok(())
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
            if let Some((left_host, left_id)) = left
                && (left_host != right_host || left_id != right_id)
            {
                left_host.follow(&left_id);
                self.beside.set(Some((left_host, left_id)));
                self.stage.open(crate::stage::SurfaceId::session());
            }
        });
    }

    /// The linked file currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_file(&self) -> Option<(Host, crate::host::OpenedFile)> {
        let host = self.file_host.get()?;
        host.opened_file().map(|file| (host, file))
    }

    /// Reads `path` (a linked file of `session` on `host`) and opens it in the Right Stage.
    pub(crate) fn open_file_in_stage(&self, host: Host, session: &SessionId, path: &str) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.file_host.get_untracked()
                && prev != host
            {
                prev.close_file();
            }
            host.read_file(session, path);
            if untracked(|| host.opened_file().is_some()) {
                self.file_host.set(Some(host));
                self.stage.open(crate::stage::SurfaceId::file());
            } else {
                self.file_host.set(None);
                self.stage.close_surface(&crate::stage::SurfaceId::file());
            }
        });
    }

    /// Clears the opened file without touching Stage (called when Stage closes the File surface on
    /// its own).
    pub(crate) fn clear_opened_file(&self) {
        if let Some(host) = self.file_host.get_untracked() {
            host.close_file();
            self.file_host.set(None);
        }
    }

    /// Closes the opened file and its Right Stage surface.
    #[allow(dead_code)]
    pub(crate) fn close_opened_file(&self) {
        batch(|| {
            self.clear_opened_file();
            self.stage.close_surface(&crate::stage::SurfaceId::file());
        });
    }

    /// The live loopback dev preview currently open in Right Stage, if any.
    pub(crate) fn opened_preview(&self) -> Option<OpenedPreview> {
        self.opened_preview.get()
    }

    /// Opens a loopback dev server URL (`http://localhost:<port>...`) owned by `host` in Right
    /// Stage Preview, tunneling automatically over `alton-link` when `host` is a paired remote
    /// computer.
    pub(crate) fn open_preview_in_stage(
        &self,
        host: Host,
        session: Option<SessionId>,
        raw_url: &str,
        open_stage: bool,
        pending_open_request: Option<String>,
    ) -> Result<OpenedPreview, String> {
        let Some((remote_port, rest)) = alton_proto::parse_loopback_http_url(raw_url) else {
            return Err(format!("Live dev preview only accepts loopback HTTP URLs on port 1024+ (got `{raw_url}`)."));
        };
        let logical_url = format!("http://localhost:{remote_port}{rest}");
        let (load_url, tunneled_remote, tunneled_local) = if host.elsewhere() {
            if !self.prefs.preview_tunnels() {
                return Err("Turn on \u{201c}Tunnel localhost previews\u{201d} in Settings \u{2192} General to \
                     preview remote servers here."
                    .to_owned());
            }
            if !host.settings().is_some_and(|settings| settings.allow_tunnels) {
                let name = host.computer_name();
                return Err(format!(
                    "Turn on \u{201c}Allow localhost previews\u{201d} in {name}\u{2019}s Settings \u{2192} General to \
                     preview its local servers here."
                ));
            }
            let local_port = host
                .forward_port(remote_port)
                .ok_or_else(|| format!("Could not tunnel port {remote_port} from {}.", host.computer_name()))?;
            (format!("http://127.0.0.1:{local_port}{rest}"), Some(remote_port), Some(local_port))
        } else {
            (logical_url.clone(), None, None)
        };
        let nonce = self.preview_nonce.with(|n| *n + 1);
        self.preview_nonce.replace(nonce);
        let opened = OpenedPreview {
            host,
            session: session.or_else(|| host.open_session().map(|s| s.id)),
            logical_url,
            load_url,
            remote_port: tunneled_remote,
            local_port: tunneled_local,
            pending_open_request,
            nonce,
        };
        batch(|| {
            if open_stage && self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            self.opened_preview.set(Some(opened.clone()));
            if open_stage {
                self.stage.open(crate::stage::SurfaceId::preview());
            }
        });
        Ok(opened)
    }

    /// Updates the current preview's logical/load URL after in-page navigation without triggering
    /// a reload loop.
    pub(crate) fn update_preview_navigation(&self, logical_url: String, load_url: String) {
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                open.logical_url = logical_url;
                open.load_url = load_url;
            }
        });
    }

    /// Clears any pending agent `preview_open` request id once answered.
    pub(crate) fn take_pending_preview_open_request(&self) -> Option<String> {
        let mut taken = None;
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                taken = open.pending_open_request.take();
            }
        });
        taken
    }

    /// Clears the opened preview without touching Stage (called when Stage closes Preview).
    pub(crate) fn clear_opened_preview(&self) {
        if let Some(prev) = self.opened_preview.get_untracked() {
            prev.host.report_preview_status(false, None);
            self.opened_preview.set(None);
        }
    }

    /// The GitHub pull request or issue currently displayed in the Right Stage, if any.
    pub(crate) fn opened_github_item(&self) -> Option<OpenedGitHubItem> {
        self.github_item.get()
    }

    /// Opens a GitHub pull request or issue in the Right Stage.
    pub(crate) fn open_github_item_in_stage(
        &self,
        host: Host,
        project: ProjectId,
        kind: alton_proto::GitHubKind,
        number: u64,
    ) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            self.github_item.set(Some(OpenedGitHubItem { host, project, kind, number }));
            self.stage.open(crate::stage::SurfaceId::github());
        });
    }

    /// Clears the opened GitHub item without touching Stage (called when Stage closes the GitHub
    /// surface on its own).
    pub(crate) fn clear_opened_github_item(&self) {
        if let Some(item) = self.github_item.get_untracked() {
            item.host.github().update(|g| {
                g.detail_loading = false;
                g.detail_request = None;
                g.detail_interrupted = false;
                g.detail_error = None;
                g.asked = None;
            });
            self.github_item.set(None);
        }
    }

    /// Closes the opened GitHub item and its Right Stage surface.
    pub(crate) fn close_opened_github_item(&self) {
        batch(|| {
            self.clear_opened_github_item();
            self.stage.close_surface(&crate::stage::SurfaceId::github());
        });
    }

    /// The plan currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_plan(&self) -> Option<(Host, crate::host::Reviewed)> {
        let host = self.plan_host.get()?;
        host.reviewed().map(|plan| (host, plan))
    }

    /// Opens the plan `session`'s agent asks to carry out in the Right Stage.
    pub(crate) fn open_plan_in_stage(&self, host: Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.open_plan(session);
            self.plan_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::plan());
        });
    }

    /// Opens a kept historical plan of `session` in the Right Stage for reading.
    pub(crate) fn read_plan_in_stage(&self, host: Host, session: &SessionId, plan: SharedString) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.read_plan(session, plan);
            self.plan_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::plan());
        });
    }

    /// Clears the opened plan without touching Stage (called when Stage closes the Plan surface on
    /// its own).
    pub(crate) fn clear_opened_plan(&self) {
        if let Some(host) = self.plan_host.get_untracked() {
            host.close_plan();
            self.plan_host.set(None);
        }
    }

    /// Closes the opened plan and its Right Stage surface.
    pub(crate) fn close_opened_plan(&self) {
        batch(|| {
            self.clear_opened_plan();
            self.stage.close_surface(&crate::stage::SurfaceId::plan());
        });
    }

    /// The host whose session Changes diff is currently displayed in the Right Stage, if any.
    pub(crate) fn opened_changes(&self) -> Option<(Host, crate::host::Shown)> {
        let host = self.changes_host.get()?;
        host.shown().map(|shown| (host, shown))
    }

    /// Syncs an active `host.shown()` Changes view into the Right Stage.
    pub(crate) fn sync_changes_in_stage(&self, host: Host) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.changes_host.get_untracked()
                && prev != host
            {
                prev.close_result();
            }
            self.changes_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::changes());
        });
    }

    /// Clears the opened Changes view without touching Stage (called when Stage closes the Changes
    /// surface on its own).
    pub(crate) fn clear_opened_changes(&self) {
        if let Some(host) = self.changes_host.get_untracked() {
            host.close_result();
            self.changes_host.set(None);
        }
    }

    /// The host whose handed or attached files list is currently displayed in the Right Stage.
    pub(crate) fn opened_handed_files(&self) -> Option<(Host, crate::host::Files)> {
        let host = self.handed_host.get()?;
        host.files().map(|files| (host, files))
    }

    /// Syncs an active `host.files()` handed/attached list into the Right Stage.
    pub(crate) fn sync_handed_files_in_stage(&self, host: Host) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.handed_host.get_untracked()
                && prev != host
            {
                prev.close_files();
            }
            self.handed_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::files());
        });
    }

    /// Clears the opened handed/attached files list without touching Stage (called when Stage
    /// closes the Files surface on its own).
    pub(crate) fn clear_opened_handed_files(&self) {
        if let Some(host) = self.handed_host.get_untracked() {
            host.close_files();
            self.handed_host.set(None);
        }
    }

    pub(crate) fn first(&self) -> Host {
        self.hosts.with_untracked(|all| all[0])
    }

    pub(crate) fn own(&self) -> Option<Host> {
        self.own
            .get()
            .then(|| self.hosts.with_untracked(|all| all.iter().copied().find(|host| !host.elsewhere())))
            .flatten()
    }

    /// True on a fresh desktop install before the user chooses client-only vs local host.
    pub(crate) fn asking_mode(&self) -> bool {
        self.prefs.local_host() == LocalHost::Ask && !self.hosts.with(|all| all.iter().any(Host::has_host))
    }

    /// Turns this computer's local `altond` host on or off at runtime.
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

    pub(crate) fn devices(&self) -> Vec<alton_proto::Device> {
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
    fn pointed_in(&self, words: &str, own: Host) -> Vec<Pointed> {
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
    pub(crate) fn resolved_role_agent(&self, role: &RoleOffer) -> Option<(alton_proto::AgentOffer, bool)> {
        let host = self.current();
        let available: Vec<alton_proto::AgentOffer> =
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
                if let Some((existing, where_at)) = by_id.iter_mut().find(|(existing, _)| existing.id == offer.id) {
                    if !where_at.contains(&computer) {
                        where_at.push(computer.clone());
                    }
                    if existing.options.is_empty() && !offer.options.is_empty() {
                        existing.options = offer.options;
                    } else {
                        for opt in offer.options {
                            match existing.options.iter_mut().find(|e| e.id == opt.id) {
                                Some(cur) if cur.choices.len() < opt.choices.len() => *cur = opt,
                                None => existing.options.push(opt),
                                _ => {}
                            }
                        }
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
                let (agent_name, ready, model_name, effort_name) = match spec
                    .agent
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                {
                    Some(choice) => {
                        match agents
                            .iter()
                            .find(|(offer, _)| offer.id == choice || offer.name.eq_ignore_ascii_case(choice))
                        {
                            Some((offer, _)) => (
                                offer.name.clone(),
                                true,
                                resolve_option_display_name(&offer.options, is_model_option, spec.model.as_deref()),
                                resolve_option_display_name(&offer.options, is_effort_option, spec.effort.as_deref()),
                            ),
                            None => (
                                choice.to_owned(),
                                false,
                                spec.model.clone().unwrap_or_default(),
                                spec.effort.clone().unwrap_or_default(),
                            ),
                        }
                    }
                    None => (String::new(), false, String::new(), String::new()),
                };
                Some(RoleOffer {
                    handle,
                    label: spec.label,
                    agent: spec.agent,
                    agent_name,
                    model: spec.model,
                    model_name,
                    effort: spec.effort,
                    effort_name,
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
    }

    /// Restores built-in role templates across all paired computers via LWW sync.
    pub(crate) fn restore_default_synced_roles(&self) {
        self.mutate_shared_config(|cfg| {
            for (handle, mut template) in built_in_role_templates() {
                if let Some(existing) = cfg.roles.get(&handle).and_then(|e| e.spec.as_ref())
                    && existing.agent.is_some()
                {
                    template.agent = existing.agent.clone();
                    template.model = existing.model.clone();
                    template.effort = existing.effort.clone();
                }
                let prev = cfg.roles.get(&handle).map_or(0, |e| e.updated_ms);
                cfg.roles.insert(handle, RoleSyncEntry { updated_ms: bump_ms(prev), spec: Some(template) });
            }
        });
    }

    /// Unified Alton instructions list across paired computers (changeable pieces overlaid with
    /// LWW synced state; fixed "How Alton works" pieces taken from the reference host).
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
                    piece.moved = synced.yours.is_some() && !synced.from.is_empty() && synced.from != piece.altons;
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

    /// Saves replacement words (or resets to Alton's words / off) for an instruction piece across computers.
    pub(crate) fn set_synced_instruction_words(&self, id: &str, words: String) {
        let altons = untracked(|| {
            self.synced_instructions()
                .into_iter()
                .find(|piece| piece.id == id)
                .map(|piece| piece.altons)
                .unwrap_or_default()
        });
        let trimmed = words.trim();
        self.mutate_shared_config(|cfg| {
            let prev = cfg.instructions.get(id).map_or(0, |p| p.updated_ms);
            let next = if trimmed.is_empty() {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: true, deleted: false }
            } else if trimmed == altons {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: false, deleted: false }
            } else {
                SyncedPiece {
                    updated_ms: bump_ms(prev),
                    yours: Some(words.clone()),
                    from: altons.clone(),
                    off: false,
                    deleted: false,
                }
            };
            cfg.instructions.insert(id.to_owned(), next);
        });
    }

    /// Turns an instruction piece on or off across computers.
    pub(crate) fn set_synced_instruction_off(&self, id: &str, off: bool) {
        self.mutate_shared_config(|cfg| {
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            entry.off = off;
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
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
    }

    /// Saves "Your own words" across computers.
    pub(crate) fn set_synced_own_words(&self, words: String) {
        self.mutate_shared_config(|cfg| {
            let prev = cfg.own_words.updated_ms;
            cfg.own_words = SyncedText { updated_ms: bump_ms(prev), text: words.clone() };
        });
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
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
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
            self.asked.set(asked.clone());
            if let Some(typed) = asked
                && let Some((prefix, sub_query)) = typed.split_once(':')
            {
                self.current().query_plugin_source(prefix, sub_query);
            }
        }
    }

    pub(crate) fn offers(&self) -> Vec<Offered> {
        let Some(typed) = self.asked.get() else { return Vec::new() };
        if let Some((prefix, sub_query)) = typed.split_once(':')
            && let Some(items) = self.current().read_plugin_source(prefix, sub_query)
        {
            return items.into_iter().take(OFFERED).map(Offered::SourceItem).collect();
        }
        let draft = self.draft().get();
        let asked = typed.to_lowercase();
        let roles = self
            .current()
            .roles()
            .into_iter()
            .filter_map(|role| Some((named_offer_rank(&role.handle, &role.label, &asked)?, Offered::Role(role))));
        let source_triggers = self
            .current()
            .settings()
            .into_iter()
            .flat_map(|s| s.plugins)
            .filter(|p| p.enabled)
            .flat_map(|p| p.sources)
            .filter_map(|src| Some((named_offer_rank(&src.prefix, &src.label, &asked)?, Offered::SourceTrigger(src))));
        let extras: Vec<(u8, Offered)> = roles.chain(source_triggers).collect();
        let current_home = self.current().place().home().clone();
        let committed_draft = without_active_at_query(&draft, &typed);
        let pointed = self.pointed_in(&committed_draft, self.current());
        let offered = |listed: &Listed| {
            let home = listed.host.place().home().clone();
            let taken = pointed.iter().any(|at| at.home == home && at.session == listed.session.id);
            let shown =
                !listed.session.archived && listed.session.role.is_none() && !listed.host.is_open(&listed.session.id);
            if taken || !shown {
                return None;
            }
            session_mention_rank(&listed.session.id.0, &asked)
        };
        // Order sessions by lifecycle tier (working -> done -> settled), preferring the current
        // computer when filtering by id, and most recently started first within each tier.
        let mut sessions = self.sessions();
        sessions.sort_by_key(|listed| {
            let tier = session_offer_tier(&listed.session);
            let elsewhere = !asked.is_empty() && listed.host.place().home() != &current_home;
            (tier, elsewhere, std::cmp::Reverse(listed.begun()))
        });
        let sessions = sessions.into_iter().filter_map(|listed| Some((offered(&listed)?, listed)));
        let files = self.current().found(&typed).into_iter();
        if asked.is_empty() {
            let extras: Vec<Offered> = extras.into_iter().map(|(_, offered)| offered).collect();
            let files: Vec<Offered> = files.map(Offered::File).collect();
            let sessions: Vec<Offered> = sessions.map(|(_, listed)| Offered::Session(Box::new(listed))).collect();
            return pick_empty_offers(extras, files, sessions, OFFERED);
        }
        // Within equal match quality, priority is: @roles & plugins -> files -> working -> done -> settled.
        let mut all: Vec<((u8, u8), Offered)> = extras
            .into_iter()
            .map(|(rank, offered)| ((rank, 0u8), offered))
            .chain(files.map(|file| ((file.rank, 1u8), Offered::File(file))))
            .chain(sessions.map(|(rank, listed)| {
                let kind = 2u8 + session_offer_tier(&listed.session);
                ((rank, kind), Offered::Session(Box::new(listed)))
            }))
            .collect();
        all.sort_by_key(|(priority, _)| *priority);
        all.into_iter().map(|(_, offered)| offered).take(OFFERED).collect()
    }

    pub(crate) fn take(&self, offered: &Offered) {
        match offered {
            Offered::Role(role) => self.write_in(&naming::role_written(&role.handle)),
            Offered::SourceTrigger(src) => self.write_in(&format!("@{}:", src.prefix)),
            Offered::SourceItem(item) => self.write_in(&naming::source_written(&item.prefix, &item.id)),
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
    fn point_at(&self, offered: &Listed) {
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

    fn request_quota(&self) {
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
        let paired_folders: Vec<PathBuf> = self
            .home
            .with(|home| alton_link::others(home))
            .into_iter()
            .filter(|folder| alton_link::paired(folder))
            .collect();
        self.apply_looked(paired_folders);
    }

    async fn look_async(&self) {
        let home = self.home.get();
        let Some(paired_folders) = off_thread(move || {
            alton_link::others(&home).into_iter().filter(|folder| alton_link::paired(folder)).collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        self.apply_looked(paired_folders);
    }

    fn apply_looked(&self, paired_folders: Vec<PathBuf>) {
        let mut added_first = None;
        for folder in paired_folders {
            if !self.has(&folder) {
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

    /// Re-queries `Call::Computers` on every connected host and clears introduction retry backoff
    /// so newly paired or previously failed transitive peers are picked up immediately.
    pub(crate) fn refresh_computers(&self) {
        self.met.with(MeetTracker::reset_retries);
        for host in self.hosts.get_untracked() {
            if host.connected() {
                host.ask(Call::Computers {});
            }
        }
    }

    fn meet(&self) {
        let now = Instant::now();
        let hosts = self.hosts.get_untracked();
        let own = self.own.get_untracked();
        let peer_slots: Vec<PeerReachSlot> = hosts
            .iter()
            .filter(|h| matches!(h.place(), Place::Elsewhere { .. }))
            .filter_map(|h| {
                let folder = h.place().home().clone();
                let connected = h.connected();
                let awaiting_vouch = !connected && alton_link::awaiting_vouch(&folder);
                Some(PeerReachSlot { folder, host: h.host_id()?, connected, awaiting_vouch })
            })
            .collect();
        let any_peer_offline = peer_slots.iter().any(|peer| !peer.connected);
        let mut seen: Vec<HostId> = hosts.iter().filter_map(Host::host_id).collect();
        seen.extend(self.home.with(|home| alton_link::own_host(home)));
        let mut scheduled_this_tick: HashSet<HostId> = HashSet::new();
        let mut reach_updates = Vec::new();
        for host in hosts {
            if !matches!(host.place(), Place::Elsewhere { .. }) {
                continue;
            }
            let connected = host.connected();
            let host_folder = host.place().home().clone();
            self.met.with(|met| met.on_host_connectivity(&host_folder, connected));
            if !connected {
                continue;
            }
            if self.met.with(|met| met.due_computers_refresh(&host_folder, any_peer_offline, now)) {
                host.ask(Call::Computers {});
            }
            let computers = host.computers();
            self.synced_peer_reach.with(|last_synced| {
                reach_updates.extend(stale_peer_reach_updates(&peer_slots, &computers, last_synced));
            });
            for computer in computers {
                let revouch_pending = !own
                    && peer_slots.iter().any(|peer| peer.host == computer.id && !peer.connected && peer.awaiting_vouch);
                if (seen.contains(&computer.id) && !revouch_pending) || scheduled_this_tick.contains(&computer.id) {
                    continue;
                }
                let first = self.met.with(|met| met.try_begin(&computer.id, now));
                let Some(first) = first else { continue };
                scheduled_this_tick.insert(computer.id.clone());
                self.introduce(host, computer, first && !revouch_pending);
            }
        }
        if !reach_updates.is_empty() {
            self.owner.run(|| {
                drop(spawn(async move {
                    let _ = off_thread(move || {
                        for (folder, id, reach) in reach_updates {
                            alton_link::keep_reach(&folder, &id, &reach);
                        }
                    })
                    .await;
                }));
            });
        }
    }

    fn introduce(&self, via: Host, computer: Computer, first: bool) {
        let (desk, home, own, asker, called) =
            (*self, self.home.get(), self.own.get_untracked(), via.asker(), device_name());
        let vouches = via.host_name_kept().unwrap_or_else(|| "The computer this device sees".into());
        let target_id = computer.id.clone();
        let meets = async move {
            let name = computer.name.clone();
            let met = off_thread(move || alton_client::introduce_via(&home, &asker, &computer, &called, own)).await;
            let (succeeded, pending) = match &met {
                Some(Ok(joined)) => (true, joined.pending),
                _ => (false, false),
            };
            desk.met.with(|tracker| tracker.finish(&target_id, succeeded, pending, Instant::now()));
            match met {
                Some(Ok(joined)) => {
                    desk.look_async().await;
                    if !joined.pending && first {
                        desk.current().say(format!("This device now sees {name} too."));
                    }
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
        if let Some(id) = host.host_id() {
            self.met.with(|met| met.forget(&id));
        }
        if let (Some(own), Some(screen)) = (self.own(), host.screen()) {
            own.command(Call::RemoveDevice { device: screen });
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
            if let Some(other) = self.hosts.get_untracked().into_iter().skip(1).find(|kept| kept.has_host()) {
                self.pinned_offline.replace(None);
                self.show(&other);
            }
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
        if self.pairing.get_untracked() {
            return;
        }
        let (desk, code, home, hosts, called) = (*self, code.trim().to_owned(), self.home.get(), own, device_name());
        self.pairing_error.set(None);
        self.pairing.set(true);
        let pairs = async move {
            let answer = off_thread(move || alton_client::join(&home, &code, &called, hosts)).await;
            desk.pairing.set(false);
            match answer {
                Some(Ok(paired)) => {
                    desk.look();
                    if !hosts && !untracked(|| desk.current().connected()) {
                        desk.pinned_offline.replace(None);
                        desk.shown.set(paired.folder.clone());
                    }
                    let name = paired.name.unwrap_or_else(|| "The other computer".to_owned());
                    let says = if hosts {
                        format!("{name} and this computer now see each other\u{2019}s sessions.")
                    } else {
                        format!("This device now sees {name}.")
                    };
                    desk.current().say(says);
                    joined();
                }
                Some(Err(why)) => {
                    desk.pairing_error.set(Some(why.clone()));
                    desk.current().say(why);
                }
                None => {
                    let why = "That computer could not be added.".to_owned();
                    desk.pairing_error.set(Some(why.clone()));
                    desk.current().say(why);
                }
            }
        };
        self.owner.run(|| drop(spawn(pairs)));
    }

    pub(crate) fn pairing(&self) -> bool {
        self.pairing.get() || (!self.own.get() && !self.first().has_host() && self.first().trying())
    }

    pub(crate) fn pairing_error(&self) -> Option<String> {
        self.pairing_error.get()
    }

    pub(crate) fn clear_pairing_error(&self) {
        if self.pairing_error.with_untracked(Option::is_some) {
            self.pairing_error.set(None);
        }
    }

    /// Tooltip/label describing how a file on `host` will open on this desktop.
    pub(crate) fn remote_open_label(&self, host: Host) -> SharedString {
        if !host.elsewhere() || !is_desktop() {
            return "Open in editor".into();
        }
        let editor = self.prefs.remote_editor();
        let has_ssh = host.host_id().and_then(|id| self.prefs.ssh_host(&id.0)).is_some();
        let can_ssh = has_ssh && (editor != RemoteEditor::Custom || !self.prefs.custom_editor_uri().trim().is_empty());
        match (editor, can_ssh) {
            (RemoteEditor::LocalCopy, _) | (_, false) => "Open local copy".into(),
            (_, true) => format!("Open in {} (SSH)", self.prefs.remote_editor_name()).into(),
        }
    }

    /// Opens a file on a paired remote `host` using the desktop's configured local IDE over SSH,
    /// falling back to a temporary local copy (when `fallback_text` is provided) or Alton's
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
            let cache_root = self.home.with(|home| home.join("remote-cache"));
            let computer = host.computer_name().to_string();
            let path = path.to_owned();
            let text = text.to_owned();
            self.owner.run(|| {
                drop(spawn(async move {
                    match off_thread(move || write_local_copy(&cache_root, &computer, &path, &text)).await {
                        Some(Ok(local)) => drop(open_path(local)),
                        Some(Err(why)) => host.say(format!("Could not save local copy: {why}")),
                        None => {}
                    }
                }));
            });
            return;
        }
        self.open_file_in_stage(host, session, raw_path);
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

fn write_local_copy(
    cache_root: &Path,
    computer: &str,
    remote_path: &str,
    text: &str,
) -> Result<PathBuf, std::io::Error> {
    let host_dir: String =
        computer.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let host_dir = if host_dir.is_empty() { "remote".to_owned() } else { host_dir };
    let name = remote_path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("file.txt");
    let safe_name: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let safe_name = if matches!(safe_name.as_str(), "" | "." | "..") { "file.txt".to_owned() } else { safe_name };
    let dir = cache_root.join(host_dir);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(cache_root, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let target = dir.join(safe_name);
    std::fs::write(&target, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
    }
    Ok(target)
}

#[derive(Debug, Default)]
struct MeetTracker {
    in_flight: HashSet<HostId>,
    attempts: HashMap<HostId, (Instant, u32)>,
    computers_asked: HashMap<PathBuf, Instant>,
    was_connected: HashMap<PathBuf, bool>,
}

fn meet_retry_delay(failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let shift = failures.saturating_sub(1).min(5);
    MEET_RETRY_INITIAL.saturating_mul(1u32 << shift).min(MEET_RETRY_MAX)
}

impl MeetTracker {
    fn on_host_connectivity(&mut self, folder: &PathBuf, connected: bool) {
        let was = self.was_connected.insert(folder.clone(), connected).unwrap_or(false);
        if connected && !was {
            self.attempts.clear();
            self.computers_asked.remove(folder);
        }
    }

    fn due_computers_refresh(&mut self, folder: &PathBuf, any_peer_offline: bool, now: Instant) -> bool {
        let interval = if any_peer_offline { COMPUTERS_REFRESH_OFFLINE } else { COMPUTERS_REFRESH_IDLE };
        match self.computers_asked.get_mut(folder) {
            Some(last) if now.saturating_duration_since(*last) >= interval => {
                *last = now;
                true
            }
            Some(_) => false,
            None => {
                self.computers_asked.insert(folder.clone(), now);
                false
            }
        }
    }

    /// Reserves an introduction attempt for `id`, returning `Some(is_first_attempt)` if eligible.
    fn try_begin(&mut self, id: &HostId, now: Instant) -> Option<bool> {
        if self.in_flight.contains(id) {
            return None;
        }
        if let Some(&(at, failures)) = self.attempts.get(id)
            && now.saturating_duration_since(at) < meet_retry_delay(failures)
        {
            return None;
        }
        let first = !self.attempts.contains_key(id);
        self.in_flight.insert(id.clone());
        Some(first)
    }

    fn finish(&mut self, id: &HostId, succeeded: bool, pending: bool, now: Instant) {
        self.in_flight.remove(id);
        if succeeded && !pending {
            self.attempts.remove(id);
        } else if succeeded && pending {
            // Re-vouch gently while the peer remains offline and `awaiting_vouch == true`.
            self.attempts.insert(id.clone(), (now, 2));
        } else {
            let next_failures = self.attempts.get(id).map_or(1, |&(_, prev)| prev.saturating_add(1));
            self.attempts.insert(id.clone(), (now, next_failures));
        }
    }

    fn forget(&mut self, id: &HostId) {
        self.in_flight.remove(id);
        self.attempts.remove(id);
    }

    fn reset_retries(&mut self) {
        self.attempts.clear();
        self.computers_asked.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PeerReachSlot {
    folder: PathBuf,
    host: HostId,
    connected: bool,
    awaiting_vouch: bool,
}

fn stale_peer_reach_updates(
    peers: &[PeerReachSlot],
    computers: &[Computer],
    last_synced: &mut HashMap<HostId, Vec<String>>,
) -> Vec<(PathBuf, HostId, Vec<String>)> {
    let mut updates = Vec::new();
    for computer in computers {
        if computer.reach.is_empty() {
            continue;
        }
        let Some(peer) = peers.iter().find(|peer| peer.host == computer.id) else {
            continue;
        };
        if peer.connected {
            last_synced.remove(&computer.id);
            continue;
        }
        if last_synced.get(&computer.id) == Some(&computer.reach) {
            continue;
        }
        last_synced.insert(computer.id.clone(), computer.reach.clone());
        updates.push((peer.folder.clone(), computer.id.clone(), computer.reach.clone()));
    }
    updates
}

fn is_quota_link(link: &str) -> bool {
    let link = link.trim().trim_end_matches('/');
    let Some(head) = link.get(..QUOTA_LINK.len()) else { return false };
    head.eq_ignore_ascii_case(QUOTA_LINK)
        && link.as_bytes().get(QUOTA_LINK.len()).is_none_or(|b| matches!(b, b'?' | b'/' | b'#'))
}

#[cfg(test)]
mod tests;
