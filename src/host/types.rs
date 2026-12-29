use crate::i18n::{tr, tr_args_string, tr_string};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use icebow_client::Printed;
use icebow_proto::{
    AgentOffer, ArtifactFile, Call, Canvas, CanvasScope, HandedFile, Opener, Request, SessionId, ShownFile,
};
use nsh_core::{platform::Idiom, prelude::*};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    Here(PathBuf),
    Elsewhere { home: PathBuf, code: Option<String> },
}

/// What to call this device where the system does not say. It goes by the idiom, not by the room
/// there is: an unfolded iPhone Duo is as wide as a tablet, and an iPhone.
fn fallback_device_name() -> &'static str {
    let tablet = || idiom() == Idiom::Pad;
    if cfg!(target_os = "ios") {
        if tablet() { "iPad" } else { "iPhone" }
    } else if cfg!(target_os = "android") {
        if tablet() { "Android tablet" } else { "Android phone" }
    } else {
        "Another computer"
    }
}

pub(crate) fn device_name() -> String {
    icebow_link::machine_name().unwrap_or_else(|| fallback_device_name().to_owned())
}

pub(super) fn this_computer() -> SharedString {
    tr(if cfg!(target_os = "macos") {
        "app.host_types.this_mac"
    } else if cfg!(windows) {
        "app.host_types.this_pc"
    } else {
        "app.host_types.this_computer"
    })
}

/// The noun for this device in what Icebow says, by its idiom as in [`fallback_device_name`].
pub(crate) fn this_device() -> &'static str {
    match (idiom() == Idiom::Pad, cfg!(target_os = "ios")) {
        (false, _) => "phone",
        (true, true) => "iPad",
        (true, false) => "tablet",
    }
}

impl Place {
    pub(crate) fn home(&self) -> &PathBuf {
        match self {
            Place::Here(home) | Place::Elsewhere { home, .. } => home,
        }
    }

    pub(crate) fn host(&self) -> icebow_client::Host {
        match self {
            Place::Here(home) => icebow_client::Host::Here(home.clone()),
            Place::Elsewhere { home, code } => {
                icebow_client::Host::Linked { home: home.clone(), code: code.clone(), name: device_name() }
            }
        }
    }
}

pub(super) fn from_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    match path.strip_prefix(home).filter(|_| !home.is_empty()) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

pub(super) fn folder_name(file: &std::path::Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| tr_string("app.host_types.this_device"), |folder| folder.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub session: SessionId,
    pub loaded: bool,
    pub openers: Vec<Opener>,
    pub opener: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    pub session: SessionId,
    pub from: Option<String>,
    pub files: Vec<HandedFile>,
    pub attached: bool,
}

impl Files {
    pub(super) fn asks(&self) -> Call {
        let session = self.session.clone();
        if self.attached { Call::Attached { session } } else { Call::Files { session } }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Saved {
    Saving,
    At(PathBuf),
    Failed,
}

#[derive(Clone)]
struct DownloadsFolder(PathBuf);

pub(crate) fn provide_downloads_override(folder: Option<PathBuf>) {
    if let Some(folder) = folder {
        provide_context(DownloadsFolder(folder));
    }
}

pub(crate) fn downloads() -> PathBuf {
    if let Some(DownloadsFolder(folder)) = use_context::<DownloadsFolder>() {
        return folder;
    }
    if let Some(named) = std::env::var_os("ICEBOW_DOWNLOADS") {
        return PathBuf::from(named);
    }
    let phone = cfg!(any(target_os = "ios", target_os = "android"));
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    match (data_dir(), user) {
        (Some(own), _) if phone => own.join("Downloads"),
        (_, Some(user)) => user.join("Downloads"),
        (own, None) => own.unwrap_or_default().join("Downloads"),
    }
}

/// Whether `path` is safe to hand directly to the OS default-app opener (`open_path`).
/// Uses a strict allowlist of passive document, image, audio/video, archive, and non-executable
/// source/data formats so clicking Open never executes scripts, HTML/HTA/SCT payloads, installers,
/// macro-enabled office files, shortcuts, disk images, or binaries.
pub(crate) fn is_safe_os_open(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    let ext = ext.to_ascii_lowercase();
    matches!(
        ext.as_str(),
        // Images
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tiff"
            | "tif"
            | "ico"
            | "heic"
            | "heif"
            | "avif"
            // Audio & video
            | "mp3"
            | "m4a"
            | "wav"
            | "flac"
            | "ogg"
            | "opus"
            | "aac"
            | "mp4"
            | "m4v"
            | "mov"
            | "webm"
            | "mkv"
            | "avi"
            // Documents, notes, data & non-macro office formats
            | "pdf"
            | "txt"
            | "md"
            | "markdown"
            | "rst"
            | "rtf"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "log"
            | "tex"
            | "bib"
            | "epub"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "pages"
            | "numbers"
            | "key"
            // Standard archives (non-mounting)
            | "zip"
            | "tar"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "zst"
            | "7z"
            // Passive non-OS-executed source code files
            | "rs"
            | "go"
            | "c"
            | "cc"
            | "cpp"
            | "cxx"
            | "h"
            | "hh"
            | "hpp"
            | "java"
            | "kt"
            | "kts"
            | "swift"
            | "dart"
            | "zig"
            | "sql"
            | "graphql"
            | "proto"
            | "css"
            | "scss"
            | "less"
            | "ts"
            | "tsx"
            | "jsx"
    )
}

pub(super) fn where_they_are(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|file| file.to_string_lossy().into_owned()).collect()
}

fn first_new_agent_trouble<'a>(before: &[AgentOffer], now: &'a [AgentOffer]) -> Option<&'a str> {
    let was = |agent: &AgentOffer| before.iter().find(|was| was.id == agent.id);
    now.iter()
        .find(|agent| !agent.trouble.is_empty() && was(agent).is_none_or(|was| was.trouble != agent.trouble))
        .map(|agent| agent.trouble.as_str())
}

fn brought_agent_versions(before: &[AgentOffer], now: &[AgentOffer]) -> Vec<String> {
    let was = |agent: &AgentOffer| before.iter().find(|was| was.id == agent.id);
    now.iter()
        .filter(|agent| !agent.version.is_empty() && was(agent).is_none_or(|was| was.version != agent.version))
        .map(|agent| format!("{} to {}", agent.name, agent.version))
        .collect()
}

pub(super) fn updated(before: &[AgentOffer], now: &[AgentOffer]) -> String {
    if let Some(trouble) = first_new_agent_trouble(before, now) {
        return trouble.to_owned();
    }
    match brought_agent_versions(before, now).as_slice() {
        [] if now.iter().all(|agent| agent.version.is_empty()) => {
            tr_string("app.host_types.icebow_has_installed_no_agents_here_to_u")
        }
        [] => tr_string("app.host_types.the_agents_icebow_installed_are_up_to_da"),
        brought => tr_args_string(
            "app.host_types.updated_agents",
            &[("agents", &brought.join(&tr_string("app.host_types.and_separator")))],
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pictures {
    pub all: Vec<(SharedString, SharedString)>,
    pub first: usize,
    /// The session whose conversation shows them, where they can be quoted.
    pub said_in: Option<SessionId>,
}

/// A session the words sent name, to go along with them: the home of the host it is on, how that
/// host is reached, and what that computer is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub home: PathBuf,
    pub session: SessionId,
    pub host: icebow_client::Host,
    pub on: SharedString,
}

/// A plan open to read whole, with the request that asks to carry it out, while it asks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reviewed {
    pub session: SessionId,
    pub plan: SharedString,
    pub asks: Option<Request>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tunnel {
    pub remote: u16,
    pub local: u16,
}

/// A linked file (such as an Antigravity artifact or workspace file) open to display in Icebow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedFile {
    pub session: SessionId,
    pub path: String,
    pub name: SharedString,
    pub loaded: Option<ShownFile>,
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Background {
    pub session: SessionId,
    pub task: Option<String>,
    pub printed: Option<Printed>,
}

/// Cached state for the in-app Rex attention panel & quick-reply inspector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RexCache {
    pub list_loading: bool,
    pub list_error: Option<String>,
    pub pane: Option<icebow_proto::RexPaneSnapshot>,
    pub panes: HashMap<(String, String, String), icebow_proto::RexPaneSnapshot>,
    pub pane_errors: HashMap<(String, String, String), String>,
    pub pane_exited_keys: HashSet<(String, String, String)>,
    pub watched_keys: Vec<(String, String, String)>,
    pub pane_loading: bool,
    pub pane_error: Option<String>,
    pub pane_target: Option<(String, String, String)>,
    pub pane_live: bool,
    pub pane_exited: bool,
    /// Set when `Call::RexWatch { host: None }` could have been dropped (failed write or mobile
    /// backgrounding right before OS suspension), so the next watch forces a fresh snapshot
    /// instead of hitting a stale `Connection.rex_watches` entry on `icebowd`.
    pub unwatch_may_have_dropped: bool,
    pub sending: bool,
    pub last_sent: Option<icebow_proto::RexSendOutcome>,
    pub starting: bool,
    pub start_error: Option<String>,
    pub last_started: Option<icebow_proto::RexStartOutcome>,
    pub start_seq: u64,
    pub adding_pane: bool,
    pub last_added: Option<icebow_proto::RexStartOutcome>,
    pub added_seq: u64,
}

impl RexCache {
    pub(super) fn reset_on_disconnect(&mut self) {
        self.list_loading = false;
        self.pane_loading = false;
        self.pane_live = false;
        self.unwatch_may_have_dropped = false;
        self.watched_keys.clear();
        self.sending = false;
        self.starting = false;
        self.adding_pane = false;
    }
}

const MAX_PENDING_CANVASES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CanvasKey {
    pub scope: CanvasScope,
    pub producer: String,
    pub id: String,
}

impl CanvasKey {
    pub(crate) fn new(scope: CanvasScope, producer: String, id: String) -> Self {
        Self { scope, producer, id }
    }

    fn matches(&self, canvas: &Canvas) -> bool {
        canvas.scope == self.scope && canvas.producer == self.producer && canvas.id == self.id
    }

    fn in_scope(&self, open_session: Option<&SessionId>) -> bool {
        match &self.scope {
            CanvasScope::Host => true,
            CanvasScope::Session { session } => open_session == Some(session),
        }
    }

    pub(super) fn is_ready(&self, open_session: Option<&SessionId>, canvases: &[Canvas]) -> bool {
        self.in_scope(open_session) && canvases.iter().any(|c| self.matches(c))
    }
}

/// A Canvas waiting to open in the Stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingCanvas {
    pub key: CanvasKey,
    /// Whether the person asked for it, rather than it opening by itself.
    pub asked: bool,
}

pub(super) fn queue_pending_canvas(pending: &mut Vec<PendingCanvas>, key: CanvasKey, asked: bool) {
    let asked = asked || pending.iter().any(|existing| existing.key == key && existing.asked);
    pending.retain(|existing| existing.key != key);
    pending.push(PendingCanvas { key, asked });
    if pending.len() > MAX_PENDING_CANVASES {
        let excess = pending.len() - MAX_PENDING_CANVASES;
        pending.drain(..excess);
    }
}

pub(super) fn remove_pending_canvas_key(pending: &mut Vec<PendingCanvas>, key: &CanvasKey) -> bool {
    let before = pending.len();
    pending.retain(|existing| existing.key != *key);
    pending.len() != before
}

/// Takes the Canvases to open now from `pending`. While the person is `quoting`, those that would
/// open by themselves are dropped, and only what they asked for opens.
pub(super) fn take_ready_canvases(
    pending: &mut Vec<PendingCanvas>,
    open_session: Option<&SessionId>,
    canvases: &[Canvas],
    quoting: bool,
) -> Vec<CanvasKey> {
    let mut ready = Vec::new();
    let mut keep = Vec::with_capacity(pending.len());
    for waiting in pending.drain(..) {
        if !waiting.key.is_ready(open_session, canvases) {
            keep.push(waiting);
        } else if waiting.asked || !quoting {
            ready.push(waiting.key);
        }
    }
    *pending = keep;
    ready
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginAnswerEntry {
    pub seq: u64,
    pub scope: CanvasScope,
    pub plugin: String,
    pub canvas: String,
    pub call_id: String,
    pub result: Result<serde_json::Value, String>,
}

/// Match rank for a session artifact against a lowercased/trimmed query: exact filename (0),
/// exact stem without extension (1), filename prefix (2), filename substring (3), path substring (4).
pub(crate) fn artifact_match_rank(artifact: &ArtifactFile, query: &str) -> Option<u8> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let name = artifact.name.to_ascii_lowercase();
    if name == q {
        return Some(0);
    }
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    if stem == q {
        return Some(1);
    }
    if name.starts_with(&q) {
        return Some(2);
    }
    if name.contains(&q) {
        return Some(3);
    }
    if artifact.path.to_ascii_lowercase().contains(&q) {
        return Some(4);
    }
    None
}

/// Picks the best artifact matching `query` from a list already ordered most recently modified first.
pub(crate) fn pick_artifact<'a>(artifacts: &'a [ArtifactFile], query: Option<&str>) -> Option<&'a ArtifactFile> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    let Some(q) = query else {
        return artifacts.first();
    };
    artifacts
        .iter()
        .filter_map(|artifact| Some((artifact_match_rank(artifact, q)?, artifact)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, artifact)| artifact)
}

/// An incoming host-initiated live dev preview command waiting to be handled by `PreviewSurface`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IncomingPreviewCommand {
    pub seq: u64,
    pub request_id: String,
    pub session: SessionId,
    pub command: icebow_proto::PreviewCommand,
}

/// Cached connected-forge repositories for a host, used by `WherePicker` and Command Palette.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ForgeReposCacheState {
    pub repos: Vec<icebow_proto::ForgeRepo>,
    pub loading: bool,
    pub searching_remote: bool,
    pub loaded: bool,
    pub stale: bool,
    pub updated_ms: u64,
    pub error: Option<SharedString>,
}

/// Canonical lowercase `<host>/<owner/repo>` identity key matching `Project::canonical_repo_key`.
pub(crate) fn canonical_remote_key(host: &str, repo: &str) -> String {
    let host = host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let repo = repo.trim().trim_matches('/').to_ascii_lowercase();
    let repo = repo.strip_suffix(".git").unwrap_or(&repo).trim_end_matches('/');
    format!("{host}/{repo}")
}

/// Short human-facing repository name (last segment of `owner/repo` or `group/sub/repo`).
pub(crate) fn remote_short_name(repo: &str) -> String {
    let trimmed = repo.trim().trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    trimmed.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_owned()
}
