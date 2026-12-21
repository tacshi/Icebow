//! What an open session made, runs and was given. One button at the top right lists them (a
//! popover on a computer, a sheet on a touch screen), each opening the view that shows it; what
//! runs now also shows beside where the session runs, under the Line, until it ends.

use std::{rc::Rc, time::Duration};

use icebow_proto::{
    ArtifactFile, Canvas, CanvasScope, Ci, CiState, GitHubKind, GitHubLink, Mergeability, PrWatchState, SessionId,
    SessionState, SessionSummary, Shell, SidecarAccess, Task, TerminalId,
};
use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::{prelude::*, time::unix_ms};

use super::{github, panels::background, preview};
use crate::{
    desk::{BoundSidecar, Desk},
    host::Host,
    keybindings::{ActionId, NavMode, NavZone, focus_scope},
    stage::{Stage, SurfaceId},
    timeline,
    ui::{
        BarButton, Corner, Icon, Ink, NavFocusable, PullRequestChipStatus, Running, STRONG, SidecarChipTone, Size,
        Type, Variant, action_badge, bindable, button as ui_button, corner, dialog_frame, file_size, fingers,
        glyph_tile, icon, icon_of, ink, label, pull_request_chip, running_chip, sidecar_chip, tile_row,
    },
};

/// What the button, its list and its sheet are called.
const NAME: &str = "Results";
const TICKS: Duration = Duration::from_secs(1);
const WIDE: f32 = 330.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    DevServer { terminal: TerminalId, url: Option<String> },
    Sidecar { host_key: String, session: SessionId, handle: String, agent: String },
    Artifact { path: String, name: String },
    Handed,
    Attached,
    Checks,
    GitHubLink(GitHubKind, u64, String),
    PrAutoWake,
    Background,
    Canvas { scope: CanvasScope, producer: String, id: String },
    PluginLink { plugin: String, id: String, kind_label: String, url: String, canvas: String },
}

impl Kind {
    fn name(&self) -> SharedString {
        match self {
            Kind::DevServer { .. } => "Dev server".into(),
            Kind::Sidecar { handle, .. } => SharedString::from(format!("@{handle}")),
            Kind::Artifact { name, .. } => SharedString::from(name.clone()),
            Kind::Handed => "Handed".into(),
            Kind::Attached => "Attached".into(),
            Kind::Checks => "Checks".into(),
            Kind::GitHubLink(GitHubKind::Issue, ..) => "Issue".into(),
            Kind::GitHubLink(..) => "Pull request".into(),
            Kind::PrAutoWake => "PR auto-wake".into(),
            Kind::Background => "Background".into(),
            Kind::Canvas { .. } => "Canvas".into(),
            Kind::PluginLink { kind_label, plugin, .. } => {
                if kind_label.is_empty() {
                    SharedString::from(plugin.clone())
                } else {
                    SharedString::from(kind_label.clone())
                }
            }
        }
    }

    fn glyph(&self) -> Icon {
        match self {
            Kind::DevServer { .. } => Icon::Terminal,
            Kind::Sidecar { agent, .. } => {
                if agent.is_empty() {
                    Icon::At
                } else {
                    Icon::of_agent(agent)
                }
            }
            Kind::Artifact { name, .. } => Icon::of_file(name),
            Kind::Handed => Icon::File,
            Kind::Attached => Icon::Attach,
            Kind::Checks => Icon::Branch,
            Kind::GitHubLink(GitHubKind::Issue, ..) => Icon::Issue,
            Kind::GitHubLink(..) => Icon::PullRequest,
            Kind::PrAutoWake => Icon::Eye,
            Kind::Background => Icon::Terminal,
            Kind::Canvas { .. } => Icon::Canvas,
            Kind::PluginLink { canvas, .. } => {
                if canvas.is_empty() {
                    Icon::External
                } else {
                    Icon::Canvas
                }
            }
        }
    }

    /// Checks and external plugin links open in the browser; dev-server previews and the rest open in Icebow.
    fn leaves(&self) -> bool {
        matches!(self, Kind::Checks)
            || matches!(self, Kind::PluginLink { canvas, url, .. } if canvas.is_empty() && !url.is_empty())
    }
}

fn dev_server_says(shell: &Shell) -> String {
    let Some(server) = &shell.dev_server else { return shell.title.clone() };
    let name = server.display_name(shell.command.as_deref());
    if let Some(code) = shell.ended {
        return format!("{name} \u{b7} exited ({code})");
    }
    match server.port {
        Some(port) => format!("{name} \u{b7} localhost:{port}"),
        None => format!("{name} \u{b7} starting\u{2026}"),
    }
}

fn dev_server_chip_says(shell: &Shell) -> String {
    let Some(server) = &shell.dev_server else { return shell.title.clone() };
    let name = server.display_name(shell.command.as_deref());
    match server.port {
        Some(port) => format!("{name} \u{b7} :{port}"),
        None => name.to_owned(),
    }
}

fn open_dev_server(
    desk: Option<Desk>,
    host: Host,
    session: Option<SessionId>,
    terminal: &TerminalId,
    url: Option<&str>,
    live: bool,
) {
    if live
        && let Some(url) = url
        && preview::open_host_localhost_url(desk, host, session, url)
    {
        return;
    }
    host.shells().focus_terminal(terminal);
}

/// One line of the list: what it is, what it says of it, whether it is under way or waiting on
/// the person, and (checks) whether their pull request is merged.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    kind: Kind,
    says: String,
    live: bool,
    attention: bool,
    merged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarEntry {
    host_key: String,
    session: SessionId,
    handle: String,
    agent: String,
    access: SidecarAccess,
    state: SessionState,
    updated_ms: u64,
    connected: bool,
    computer: Option<String>,
    viewing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarChipSummary {
    host_key: String,
    session: SessionId,
    agent: String,
    says: String,
    detail: String,
    tone: SidecarChipTone,
    viewing: bool,
}

pub(super) fn sidecar_status_word(state: SessionState, connected: bool, viewing: bool) -> &'static str {
    if !connected {
        return "Offline";
    }
    match state {
        SessionState::Waiting => "Needs you",
        SessionState::Running => "Working",
        SessionState::Stopped => "Stopped",
        SessionState::Done if viewing => "Viewing",
        SessionState::Done => "Done",
    }
}

pub(super) fn sidecar_detail_line(
    handle: &str,
    agent: &str,
    access: SidecarAccess,
    state: SessionState,
    connected: bool,
    computer: Option<&str>,
    viewing: bool,
) -> String {
    let mut parts = Vec::with_capacity(4);
    parts.push(sidecar_status_word(state, connected, viewing));
    let agent = agent.trim();
    if !agent.is_empty() && !agent.eq_ignore_ascii_case(handle.trim()) {
        parts.push(agent);
    }
    parts.push(access.label());
    if let Some(computer) = computer.map(str::trim).filter(|c| !c.is_empty()) {
        parts.push(computer);
    }
    parts.join(" \u{b7} ")
}

fn sidecar_entry_from_bound(parent_host: Host, stage: Option<Stage>, bound: BoundSidecar) -> SidecarEntry {
    let connected = bound.host.connected();
    let computer = (bound.host != parent_host).then(|| bound.host.computer_name().to_string());
    let agent = if bound.session.agent.is_empty() { bound.sidecar.label.clone() } else { bound.session.agent.clone() };
    let viewing = stage
        .is_some_and(|st| st.is_beside(&bound.host, &bound.session.id) && st.is_surface_visible(&SurfaceId::session()));
    SidecarEntry {
        host_key: bound.host.key().to_string(),
        session: bound.session.id.clone(),
        handle: bound.sidecar.handle,
        agent,
        access: bound.sidecar.access,
        state: timeline::shown_state(&bound.session),
        updated_ms: bound.session.updated_ms,
        connected,
        computer,
        viewing,
    }
}

fn sidecar_rows(items: &[SidecarEntry]) -> Vec<Row> {
    items
        .iter()
        .map(|item| {
            let says = sidecar_detail_line(
                &item.handle,
                &item.agent,
                item.access,
                item.state,
                item.connected,
                item.computer.as_deref(),
                item.viewing,
            );
            Row {
                kind: Kind::Sidecar {
                    host_key: item.host_key.clone(),
                    session: item.session.clone(),
                    handle: item.handle.clone(),
                    agent: item.agent.clone(),
                },
                says,
                live: item.connected && item.state == SessionState::Running,
                attention: item.connected && item.state == SessionState::Waiting,
                merged: false,
            }
        })
        .collect()
}

fn sidecar_priority(item: &SidecarEntry) -> (u8, std::cmp::Reverse<u64>, &str, &str) {
    let rank = if item.viewing {
        0
    } else if item.connected && item.state == SessionState::Waiting {
        1
    } else if item.connected && item.state == SessionState::Running {
        2
    } else if item.connected {
        3
    } else {
        4
    };
    (rank, std::cmp::Reverse(item.updated_ms), item.handle.as_str(), item.session.0.as_str())
}

fn sidecar_chip_summary(items: &[SidecarEntry]) -> Option<SidecarChipSummary> {
    let primary = items.iter().min_by_key(|item| sidecar_priority(item))?;
    let viewing = items.iter().any(|item| item.viewing);
    let tone = if items.iter().any(|item| item.connected && item.state == SessionState::Waiting) {
        SidecarChipTone::Attention
    } else if items.iter().any(|item| item.connected && item.state == SessionState::Running) {
        SidecarChipTone::Live
    } else if items.iter().all(|item| !item.connected) {
        SidecarChipTone::Offline
    } else {
        SidecarChipTone::Quiet
    };
    let says = if items.len() == 1 {
        format!("@{}", primary.handle)
    } else {
        format!("@{} +{}", primary.handle, items.len() - 1)
    };
    let detail = if items.len() == 1 {
        sidecar_detail_line(
            &primary.handle,
            &primary.agent,
            primary.access,
            primary.state,
            primary.connected,
            primary.computer.as_deref(),
            primary.viewing,
        )
    } else {
        let listed: Vec<String> = items
            .iter()
            .map(|item| {
                let status = sidecar_status_word(item.state, item.connected, item.viewing);
                format!("@{} ({status})", item.handle)
            })
            .collect();
        listed.join(" \u{b7} ")
    };
    Some(SidecarChipSummary {
        host_key: primary.host_key.clone(),
        session: primary.session.clone(),
        agent: primary.agent.clone(),
        says,
        detail,
        tone,
        viewing,
    })
}

fn open_sidecar(desk: Option<Desk>, parent_host: Host, host_key: &str, session: &SessionId) {
    let Some(desk) = desk else { return };
    let target = untracked(|| desk.hosts().into_iter().find(|h| h.key() == host_key));
    let Some(target) = target else { return };
    if !untracked(|| target.connected()) {
        let name = untracked(|| target.computer_name());
        if name.is_empty() {
            parent_host.say("Computer is offline.");
        } else {
            parent_host.say(format!("{name} is offline."));
        }
        return;
    }
    desk.stage().open_beside(untracked(|| desk.current()), &target, session);
}

fn ci_status_word(state: CiState) -> Option<&'static str> {
    match state {
        CiState::Running => Some("Running"),
        CiState::Passed => Some("Passed"),
        CiState::Failed => Some("Failed"),
        CiState::Merged => Some("Merged"),
        CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => None,
    }
}

fn link_says(link: &GitHubLink, ci_state: Option<CiState>, repo_prefix: Option<&str>) -> String {
    let status = ci_state.and_then(ci_status_word);
    let num = match repo_prefix {
        Some(repo) => format!("{repo} #{}", link.number),
        None => format!("#{}", link.number),
    };
    match (status, link.title.is_empty()) {
        (Some(status), true) => format!("{num} \u{b7} {status}"),
        (Some(status), false) => format!("{num} \u{b7} {status} \u{b7} {}", link.title),
        (None, true) => format!("{num} \u{b7} {}", link.state),
        (None, false) => format!("{num} {}", link.title),
    }
}

fn pr_watch_says(watch: &PrWatchState) -> String {
    if watch.auto_wake { format!("On (PR #{})", watch.number) } else { format!("Off (PR #{})", watch.number) }
}

fn handed_says(handed: &icebow_proto::Handed) -> Option<String> {
    if handed.files == 0 {
        return None;
    }
    let noun = if handed.files == 1 { "file" } else { "files" };
    Some(if handed.bytes > 0 {
        format!("{} {noun} \u{b7} {}", handed.files, file_size(handed.bytes))
    } else {
        format!("{} {noun}", handed.files)
    })
}

/// The session's lines, in an order that stays; one only when there is something to say. What it
/// changed is not among them: the Files surface shows those. When CI checks belong to a linked
/// pull request, their status folds into that pull request's row instead of duplicating it.
fn rows(session: &SessionSummary) -> Vec<Row> {
    let row = |kind, says: String, live| Row { kind, says, live, attention: false, merged: false };
    let handed = session.handed.as_ref().and_then(handed_says).map(|says| row(Kind::Handed, says, false));
    let attached = session.attached.as_ref().and_then(handed_says).map(|says| row(Kind::Attached, says, false));
    let ci_pr = session.ci.as_ref().and_then(|ci| ci.pr.as_ref());
    let pr_linked = ci_pr.is_some_and(|pr| {
        session
            .links
            .iter()
            .any(|link| link.kind == GitHubKind::PullRequest && pr_matches_link(link, pr.number, &pr.url))
    });
    let checks = (!pr_linked)
        .then(|| {
            session.ci.as_ref().and_then(|ci| {
                let line = row(Kind::Checks, checks_say(ci)?, ci.state == CiState::Running);
                Some(Row { merged: ci.state == CiState::Merged, ..line })
            })
        })
        .flatten();
    let link_repos = distinct_repo_slugs(&session.links);
    let links: Vec<Row> = session
        .links
        .iter()
        .map(|link| {
            let matching_ci = (link.kind == GitHubKind::PullRequest
                && ci_pr.is_some_and(|pr| pr_matches_link(link, pr.number, &pr.url)))
            .then(|| session.ci.as_ref().map(|ci| ci.state))
            .flatten();
            let repo_prefix = disambiguated_repo_name(&link_repos, link);
            Row {
                kind: Kind::GitHubLink(link.kind, link.number, link.repo.clone()),
                says: link_says(link, matching_ci, repo_prefix.as_deref()),
                live: matching_ci == Some(CiState::Running),
                attention: false,
                merged: link.state.eq_ignore_ascii_case("merged") || matching_ci == Some(CiState::Merged),
            }
        })
        .collect();
    let plugin_links: Vec<Row> = session
        .plugin_links
        .iter()
        .map(|link| {
            let says = if link.title.contains(&link.id) {
                link.title.clone()
            } else {
                format!("{} \u{b7} {}", link.id, link.title)
            };
            row(
                Kind::PluginLink {
                    plugin: link.plugin.clone(),
                    id: link.id.clone(),
                    kind_label: link.kind_label.clone(),
                    url: link.url.clone(),
                    canvas: link.canvas.clone(),
                },
                says,
                false,
            )
        })
        .collect();
    let pr_watch = session.pr_watch.as_ref().map(|watch| row(Kind::PrAutoWake, pr_watch_says(watch), watch.auto_wake));
    let live = session.tasks.iter().any(timeline::live);
    let background = tasks_say(&session.tasks).map(|says| row(Kind::Background, says, live));
    let mut all: Vec<Row> = [handed, attached, checks].into_iter().flatten().collect();
    all.extend(links);
    all.extend(plugin_links);
    all.extend([pr_watch, background].into_iter().flatten());
    all
}

/// Agent-produced artifacts (`source == "artifact"`) for a session's Results tray. Handed-over
/// files (`source == "handed"`) are summarized in the Handed row rather than listed individually.
fn artifact_rows(artifacts: &[ArtifactFile]) -> Vec<Row> {
    artifacts
        .iter()
        .filter(|artifact| artifact.source == "artifact")
        .map(|artifact| {
            let says = if artifact.bytes > 0 {
                format!("Artifact \u{b7} {}", file_size(artifact.bytes))
            } else {
                "Artifact".to_owned()
            };
            Row {
                kind: Kind::Artifact { path: artifact.path.clone(), name: artifact.name.clone() },
                says,
                live: false,
                attention: false,
                merged: false,
            }
        })
        .collect()
}

/// Puts `artifacts` first in a session's Results list so what the session produced stays grouped
/// ahead of checks, links, and background tasks.
fn merge_session_rows(base: Vec<Row>, mut artifacts: Vec<Row>) -> Vec<Row> {
    artifacts.extend(base);
    artifacts
}

/// Only session-scoped canvases belong in a session's Results tray; host-scoped plugin canvases
/// live on the host Stage and Plugin Settings rather than cluttering every session.
fn canvas_rows(canvases: &[Canvas]) -> Vec<Row> {
    canvases
        .iter()
        .filter(|canvas| matches!(canvas.scope, CanvasScope::Session { .. }))
        .map(|canvas| {
            let says =
                if canvas.rev > 1 { format!("{} · rev {}", canvas.title, canvas.rev) } else { canvas.title.clone() };
            Row {
                kind: Kind::Canvas {
                    scope: canvas.scope.clone(),
                    producer: canvas.producer.clone(),
                    id: canvas.id.clone(),
                },
                says,
                live: false,
                attention: false,
                merged: false,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayTone {
    Quiet,
    Live,
    Attention,
    Failed,
}

fn tray_summary(session: &SessionSummary) -> (usize, TrayTone) {
    let count = rows(session).len();
    let failed = session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed);
    let live =
        session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Running) || session.tasks.iter().any(timeline::live);
    let tone = if failed {
        TrayTone::Failed
    } else if live {
        TrayTone::Live
    } else {
        TrayTone::Quiet
    };
    (count, tone)
}

fn session_tray_summary(
    desk: Option<Desk>,
    host: Host,
    id: &SessionId,
    session: Option<&SessionSummary>,
) -> (usize, TrayTone) {
    let (count, mut tone) = session.map(tray_summary).unwrap_or((0, TrayTone::Quiet));
    let artifacts = artifact_rows(&host.artifacts_of(id)).len();
    let canvases = host.session_canvases(id).len();
    let servers = host.shells().dev_servers_for(id);
    let sidecars = desk.map(|d| d.sidecars_for(host, id)).unwrap_or_default();
    if tone != TrayTone::Failed
        && sidecars.iter().any(|s| s.host.connected() && timeline::shown_state(&s.session) == SessionState::Waiting)
    {
        tone = TrayTone::Attention;
    } else if tone == TrayTone::Quiet
        && (servers.iter().any(|shell| shell.ended.is_none())
            || sidecars
                .iter()
                .any(|s| s.host.connected() && timeline::shown_state(&s.session) == SessionState::Running))
    {
        tone = TrayTone::Live;
    }
    (count + artifacts + canvases + servers.len() + sidecars.len(), tone)
}

fn checks_say(ci: &Ci) -> Option<String> {
    let state = match ci.state {
        CiState::Running => "Running",
        CiState::Passed => "Passed",
        CiState::Failed => "Failed",
        CiState::Merged => "Merged",
        CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => return None,
    };
    Some(match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} {state}", pr.number),
        None => state.to_owned(),
    })
}

fn tasks_say(tasks: &[Task]) -> Option<String> {
    match tasks {
        [] => None,
        [one] => Some(format!("{} \u{b7} {}", background::how(one), one.name)),
        several => {
            let running = several.iter().filter(|task| timeline::live(task)).count();
            let parts = [(running, "running"), (several.len() - running, "ended")];
            let said: Vec<String> =
                parts.iter().filter(|(count, _)| *count > 0).map(|(count, what)| format!("{count} {what}")).collect();
            Some(said.join(" \u{b7} "))
        }
    }
}

/// What the chip under the Line says while tasks run: the one by its name, several by how many.
fn running_says(tasks: &[Task]) -> Option<String> {
    let live: Vec<&Task> = tasks.iter().filter(|task| timeline::live(task)).collect();
    Some(match live.as_slice() {
        [] => return None,
        [one] if one.name.is_empty() => "Running".to_owned(),
        [one] => one.name.clone(),
        many => format!("{} running", many.len()),
    })
}

/// How long the chip under the Line says they have run: since the first of them began.
fn running_for(tasks: &[Task], now_ms: u64) -> Option<String> {
    let live = tasks.iter().filter(|task| timeline::live(task));
    let since = live.map(|task| task.since_ms).filter(|since| *since > 0).min()?;
    Some(timeline::lasted(now_ms.saturating_sub(since)))
}

fn checks_running(ci: &Ci) -> String {
    match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} Running", pr.number),
        None => "Checks running".to_owned(),
    }
}

fn address(ci: &Ci) -> String {
    ci.pr.as_ref().map_or_else(|| ci.url.clone(), |pr| pr.url.clone())
}

fn open_checks(ci: Option<&Ci>) {
    if let Some(url) = ci.map(address).filter(|url| !url.is_empty()) {
        drop(open_url(url));
    }
}

fn open(
    desk: Option<Desk>,
    host: Host,
    gh: github::Open,
    stage: Option<Stage>,
    session: &SessionSummary,
    kind: &Kind,
    live: bool,
) {
    match kind {
        Kind::DevServer { terminal, url } => {
            open_dev_server(desk, host, Some(session.id.clone()), terminal, url.as_deref(), live)
        }
        Kind::Sidecar { host_key, session: sidecar_session, .. } => open_sidecar(desk, host, host_key, sidecar_session),
        Kind::Artifact { path, .. } => {
            if let Some(stage) = stage {
                stage.open_file_in_stage(host, &session.id, path);
            } else {
                host.read_file(&session.id, path);
            }
        }
        Kind::Handed => host.open_files(&session.id, false),
        Kind::Attached => host.open_files(&session.id, true),
        Kind::Checks => open_checks(session.ci.as_ref()),
        Kind::GitHubLink(gh_kind, number, repo) => {
            if let Some(link) =
                session.links.iter().find(|l| l.kind == *gh_kind && l.number == *number && l.repo == *repo)
            {
                github::open_link(host, gh, link, session);
            }
        }
        Kind::PrAutoWake => {
            let currently = session.pr_watch.as_ref().is_some_and(|w| w.auto_wake);
            github::toggle_auto_wake(host, &session.id, !currently);
        }
        Kind::Background => host.open_background(&session.id),
        Kind::Canvas { scope, producer, id } => {
            if let Some(stage) = stage {
                stage.open(SurfaceId::canvas_scoped(scope, producer, id));
            }
        }
        Kind::PluginLink { plugin, url, canvas, .. } => {
            if !canvas.is_empty() {
                if let Some(stage) = stage {
                    stage.open(SurfaceId::canvas_scoped(&icebow_proto::CanvasScope::Host, plugin, canvas));
                }
            } else if !url.is_empty() {
                drop(open_url(url));
            }
        }
    }
}

fn primary_row(
    glyph: Icon,
    name: SharedString,
    says: impl Fn() -> SharedString + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    attention: impl Fn() -> bool + Copy + 'static,
    end: impl IntoElement,
) -> nsh_base::ButtonElement {
    let under = label(says, Type::Micro).number_of_lines(1).style_with(move |s| {
        if attention() {
            s.text_color(|| ink(Ink::AttentionText))
        } else if live() {
            s.text_color(|| ink(Ink::Live))
        } else {
            s.text_color(|| theme().muted_foreground)
        }
    });
    tile_row(glyph_tile(glyph), name, under, end).px_2()
}

/// The lines of the session `of`; `on_open` runs as one opens what it names.
fn lines(
    host: Host,
    gh: github::Open,
    of: impl Fn() -> Option<SessionId> + Copy + 'static,
    on_open: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let stage = use_context::<Stage>();
    let desk = use_context::<Desk>();
    let session = move || of().and_then(|id| host.session(&id));
    let all = move || {
        let Some(session) = session() else { return Vec::new() };
        let mut items: Vec<Row> = host
            .shells()
            .dev_servers_for(&session.id)
            .into_iter()
            .map(|shell| {
                let url = shell.dev_server.as_ref().and_then(|server| server.preview_url());
                let says = dev_server_says(&shell);
                let live = shell.ended.is_none();
                Row { kind: Kind::DevServer { terminal: shell.id, url }, says, live, attention: false, merged: false }
            })
            .collect();
        if let Some(desk) = desk {
            let sidecars: Vec<SidecarEntry> = desk
                .sidecars_for(host, &session.id)
                .into_iter()
                .map(|bound| sidecar_entry_from_bound(host, stage, bound))
                .collect();
            items.extend(sidecar_rows(&sidecars));
        }
        let session_rows = merge_session_rows(rows(&session), artifact_rows(&host.artifacts_of(&session.id)));
        items.extend(session_rows);
        items.extend(canvas_rows(&host.session_canvases(&session.id)));
        items
    };
    let line = move |row: ReadSignal<Row>, idx: ReadSignal<usize>| {
        let (kind, merged) = row.with_untracked(|row| (row.kind.clone(), row.merged));
        let says = move || SharedString::from(row.with(|row| row.says.clone()));
        let live = move || row.with(|row| row.live);
        let attention = move || row.with(|row| row.attention);
        let glyph = if kind.leaves() { Icon::External } else { Icon::ChevronRight };
        let end = view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(move || glyph, 14.0));
        let kind_label = kind.name();
        let a11y_label = kind_label.clone();
        let kind_glyph = kind.glyph();
        let kind_press = kind.clone();
        let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
        let activate_row = Rc::new(move || {
            if let Some(session) = untracked(session) {
                let is_live = row.with_untracked(|r| r.live);
                if kind_press != Kind::PrAutoWake {
                    on_open();
                }
                open(desk, host, gh, stage, &session, &kind_press, is_live);
            }
        });
        let activate_press = Rc::clone(&activate_row);
        let activate_remote = Rc::clone(&activate_row);
        let primary =
            primary_row(if merged { Icon::Merged } else { kind_glyph }, kind_label, says, live, attention, end)
                .accessibility_label(move || Some(SharedString::from(format!("{a11y_label}, {}", says()))))
                .on_press(move || activate_press())
                .nav_focus_scoped(NavZone::Session, row_num, 0, row_num == 0, move || {
                    activate_remote();
                    true
                });

        if let Kind::DevServer { terminal, url } = kind {
            let logs_id = terminal.clone();
            let stop_id = terminal.clone();
            let show_logs = url.is_some();
            let logs_btn = when(
                move || show_logs && live(),
                move || {
                    let logs_id = logs_id.clone();
                    let open_logs = Rc::new(move || {
                        on_open();
                        host.shells().focus_terminal(&logs_id);
                    });
                    let logs_press = Rc::clone(&open_logs);
                    let logs_remote = Rc::clone(&open_logs);
                    ui_button(Variant::Default, Size::Xs, "Logs")
                        .accessibility_label("Open dev server logs")
                        .on_press(move || logs_press())
                        .nav_focus_scoped(NavZone::Session, row_num, 10, false, move || {
                            logs_remote();
                            true
                        })
                },
            );
            let stop_btn = dynamic(move || {
                let stop_id = stop_id.clone();
                let do_close = Rc::new(move || host.shells().close_terminal(&stop_id));
                let close_press = Rc::clone(&do_close);
                let close_remote = Rc::clone(&do_close);
                if live() {
                    ui_button(Variant::Danger, Size::Xs, "Stop")
                        .accessibility_label("Stop dev server")
                        .on_press(move || close_press())
                        .nav_focus_scoped(NavZone::Session, row_num, 20, false, move || {
                            close_remote();
                            true
                        })
                        .into_element()
                } else {
                    ui_button(Variant::Ghost, Size::Xs, "Dismiss")
                        .accessibility_label("Dismiss ended dev server")
                        .on_press(move || close_press())
                        .nav_focus_scoped(NavZone::Session, row_num, 20, false, move || {
                            close_remote();
                            true
                        })
                        .into_element()
                }
            });
            return view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(primary)
                .child(view().flex_row().flex_shrink_0().items_center().gap_1().pr_2().child(logs_btn).child(stop_btn))
                .into_element();
        }
        primary.into_element()
    };
    view().gap_1().test_id("results").child(each(all, |row: &Row| (row.kind.clone(), row.merged), line))
}

/// The button in a computer's bar, while the open session has something to list: it opens the
/// list under it, as Icebow's other popovers do (the session stays uncovered and its Line keeps
/// the keyboard), and a line pressed closes it as its view opens.
pub(super) fn button(host: impl Fn() -> Host + Copy + 'static, gh: github::Open) -> impl IntoElement {
    let desk = use_context::<Desk>();
    let session = move || host().open_session();
    let summary = computed(move || {
        session()
            .map(|session| session_tray_summary(desk, host(), &session.id, Some(&session)))
            .unwrap_or((0, TrayTone::Quiet))
    });
    when(
        move || summary.get().0 > 0,
        move || {
            let open = signal(false);
            let of = move || session().map(|session| session.id);
            let list = move || {
                let count_text = move || {
                    let count = summary.get().0;
                    SharedString::from(if count == 1 { "1 item".to_owned() } else { format!("{count} items") })
                };
                focus_scope(
                    NavZone::Session,
                    move || open.get(),
                    true,
                    Some(Rc::new(move || {
                        open.set(false);
                        true
                    })),
                    move || {
                        let header = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px_3p5()
                            .py_2p5()
                            .border_b(px(1.0))
                            .border_color(|| theme().border)
                            .child(label(NAME, Type::Step).font_weight(STRONG))
                            .child(label(count_text, Type::Micro).text_color(|| theme().muted_foreground));
                        view()
                            .w(px(WIDE))
                            .overflow_hidden()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().popover)
                            .text_color(|| theme().popover_foreground)
                            .shadow_lg()
                            .child(header)
                            .child(scroll().max_h(px(380.0)).child(view().p_1p5().child(lines(
                                host(),
                                gh,
                                of,
                                move || open.set(false),
                            ))))
                    },
                )
            };
            let trigger = crate::ui::pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(26.0))
                .px_2()
                .rounded(|| corner(Corner::Small))
                .text_color(|| theme().muted_foreground)
                .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                .style_when(move || open.get(), |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                .test_id("open-results")
                .nav_focus_scoped(NavZone::Session, 0, 300, false, move || {
                    let next = !open.get_untracked();
                    open.set(next);
                    if next && let Some(id) = untracked(of) {
                        host().load_artifacts(&id);
                    }
                    true
                })
                .accessibility_label(move || {
                    let (count, tone) = summary.get();
                    let note = match tone {
                        TrayTone::Failed => "checks failed",
                        TrayTone::Attention => "needs attention",
                        TrayTone::Live => "running",
                        TrayTone::Quiet if count == 1 => "1 item",
                        TrayTone::Quiet => return Some(SharedString::from(format!("{NAME}: {count} items"))),
                    };
                    Some(SharedString::from(format!("{NAME}: {note}")))
                })
                .child(icon(Icon::Tray, 14.0))
                .child(when(
                    move || summary.get().1 != TrayTone::Quiet,
                    move || {
                        view().size(px(6.0)).rounded_full().bg(move || match summary.get().1 {
                            TrayTone::Failed => theme().destructive,
                            TrayTone::Attention => ink(Ink::Attention),
                            TrayTone::Live => ink(Ink::Live),
                            TrayTone::Quiet => theme().muted_foreground,
                        })
                    },
                ))
                .child(
                    label(move || SharedString::from(summary.get().0.to_string()), Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG),
                );
            crate::ui::animate_popover(
                popover()
                    .open(move || Some(open.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(opened, _) = event {
                            open.set(*opened);
                            if *opened && let Some(id) = untracked(of) {
                                host().load_artifacts(&id);
                            }
                        }
                    })
                    .placement(Placement::Bottom)
                    .align(Align::End)
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .trigger(trigger)
                    .child(dynamic(list)),
                Placement::Bottom,
                Align::End,
            )
        },
    )
}

/// The button in the system's bar over a session (phones and tablets), while `session` has
/// something to list.
pub(super) fn bar_button(desk: Desk, session: impl Fn() -> Option<(Host, SessionId)> + Copy + 'static) -> BarButton {
    let open = move || {
        if let Some((host, id)) = session() {
            host.open_tray(&id);
        }
    };
    let count = move || {
        session().map_or(0, |(host, id)| {
            let summary = host.session(&id);
            session_tray_summary(Some(desk), host, &id, summary.as_ref()).0
        })
    };
    BarButton::new("open-results", Icon::Tray, "tray.full", || NAME.into(), open).shown_when(move || count() > 0)
}

/// The list as a sheet (touch screens), which a line pressed closes as its view opens.
pub(super) fn sheet(host: Host, gh: github::Open) -> impl IntoElement {
    when(
        move || !is_desktop() && host.tray().is_some(),
        move || {
            let title = move || {
                let session = host.tray().and_then(|id| host.session(&id));
                SharedString::from(session.map(|session| session.title).unwrap_or_default())
            };
            let body =
                view().px_2().pt_3().pb_1().child(lines(host, gh, move || host.tray(), move || host.close_tray()));
            dialog_frame(NAME, title, move || host.close_tray(), body)
        },
    )
}

fn link_repo_slug(link: &GitHubLink) -> Option<String> {
    if !link.repo.is_empty() { Some(link.repo.clone()) } else { github::parse_github_repo_slug(&link.url) }
}

fn pr_matches_link(link: &GitHubLink, number: u64, url: &str) -> bool {
    if link.number != number {
        return false;
    }
    match (link_repo_slug(link).as_deref(), github::parse_github_repo_slug(url).as_deref()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => true,
    }
}

fn pr_dedup_key(link: &GitHubLink) -> (String, u64) {
    (link_repo_slug(link).unwrap_or_default().to_ascii_lowercase(), link.number)
}

fn distinct_repo_slugs(links: &[GitHubLink]) -> Vec<String> {
    let mut slugs: Vec<String> = Vec::new();
    for link in links {
        if let Some(slug) = link_repo_slug(link)
            && !slugs.iter().any(|seen| seen.eq_ignore_ascii_case(&slug))
        {
            slugs.push(slug);
        }
    }
    slugs
}

/// Returns the shortest unambiguous repository label for `link` when `distinct_repos` spans more
/// than one repository (`115Lab`, or `owner/repo` when two repos share the same short name).
fn disambiguated_repo_name(distinct_repos: &[String], link: &GitHubLink) -> Option<String> {
    if distinct_repos.len() <= 1 {
        return None;
    }
    let slug = link_repo_slug(link)?;
    let short = slug.rsplit_once('/').map_or(slug.as_str(), |(_, name)| name);
    let collides = distinct_repos.iter().any(|other| {
        !other.eq_ignore_ascii_case(&slug)
            && other.rsplit_once('/').map_or(other.as_str(), |(_, name)| name).eq_ignore_ascii_case(short)
    });
    Some(if collides { slug } else { short.to_owned() })
}

fn pr_label_prefix(prs: &[GitHubLink], pr: &GitHubLink) -> String {
    let repos = distinct_repo_slugs(prs);
    match disambiguated_repo_name(&repos, pr) {
        Some(repo) => format!("{repo} #{}", pr.number),
        None => format!("PR #{}", pr.number),
    }
}

/// What runs now, beside where the session runs: the tasks its agent left running in the
/// background, which open in Background Tasks, and the checks of a push, which open where they run.
/// All pull requests linked to the session, in order, plus any active checked or watched pull
/// request not yet linked.
fn pull_requests(session: &SessionSummary) -> Vec<GitHubLink> {
    let mut all: Vec<GitHubLink> = Vec::new();
    for link in session.links.iter().filter(|link| link.kind == GitHubKind::PullRequest) {
        let key = pr_dedup_key(link);
        if !all.iter().any(|seen| pr_dedup_key(seen) == key) {
            all.push(link.clone());
        }
    }
    if let Some(pr) = session.ci.as_ref().and_then(|ci| ci.pr.as_ref())
        && !all.iter().any(|seen| pr_matches_link(seen, pr.number, &pr.url))
    {
        all.push(GitHubLink {
            kind: GitHubKind::PullRequest,
            number: pr.number,
            title: String::new(),
            url: pr.url.clone(),
            state: String::new(),
            repo: github::parse_github_repo_slug(&pr.url).unwrap_or_default(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        });
    }
    if let Some(watch) = session.pr_watch.as_ref()
        && !all.iter().any(|seen| pr_matches_link(seen, watch.number, &watch.url))
    {
        all.push(GitHubLink {
            forge: watch.forge,
            forge_host: watch.forge_host.clone(),
            kind: GitHubKind::PullRequest,
            number: watch.number,
            title: String::new(),
            url: watch.url.clone(),
            state: "open".to_owned(),
            repo: github::parse_github_repo_slug(&watch.url).unwrap_or_default(),
            head_sha: (!watch.head_sha.is_empty()).then(|| watch.head_sha.clone()),
            draft: false,
        });
    }
    all
}

/// Primary pull request for a session — the one toggled by `ActionId::SessionPr` (`Tap TV`) and
/// shown with an inline shortcut badge when remote/shortcut badges are active. Prefers the latest
/// open pull request over already-merged or closed ones, falling back to the latest linked PR.
pub(super) fn primary_pull_request(session: &SessionSummary) -> Option<GitHubLink> {
    let prs = pull_requests(session);
    let is_inactive = |pr: &GitHubLink| {
        pr.state.eq_ignore_ascii_case("merged")
            || pr.state.eq_ignore_ascii_case("closed")
            || session
                .ci
                .as_ref()
                .filter(|ci| ci.pr.as_ref().is_some_and(|p| pr_matches_link(pr, p.number, &p.url)))
                .is_some_and(|ci| ci.state == CiState::Merged)
    };
    prs.iter().rev().find(|pr| !is_inactive(pr)).or_else(|| prs.last()).cloned()
}

fn pull_request_chip_state(session: &SessionSummary, pr: &GitHubLink) -> (PullRequestChipStatus, String) {
    let prs = pull_requests(session);
    let prefix = pr_label_prefix(&prs, pr);
    let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(pr, w.number, &w.url));
    let watch_offer = watch.and_then(|w| w.pending_offer.as_ref());
    let ci_state = session
        .ci
        .as_ref()
        .filter(|ci| ci.pr.as_ref().is_some_and(|p| pr_matches_link(pr, p.number, &p.url)))
        .map(|ci| ci.state);
    if pr.state.eq_ignore_ascii_case("merged") || ci_state == Some(CiState::Merged) {
        (PullRequestChipStatus::Merged, format!("{prefix} \u{b7} Merged"))
    } else if pr.state.eq_ignore_ascii_case("closed") {
        (PullRequestChipStatus::Closed, format!("{prefix} \u{b7} Closed"))
    } else if watch.is_some_and(|w| w.conflicts || w.mergeable == Mergeability::Conflicting) {
        (PullRequestChipStatus::Conflicts, format!("{prefix} \u{b7} Conflicts"))
    } else if ci_state == Some(CiState::Failed) || matches!(watch_offer, Some(icebow_proto::PrOffer::FixCi { .. })) {
        (PullRequestChipStatus::Failed, format!("{prefix} \u{b7} Failed"))
    } else if watch.is_some_and(|w| !w.awaiting_approval.is_empty())
        || matches!(watch_offer, Some(icebow_proto::PrOffer::ChecksAwaitingApproval { .. }))
    {
        (PullRequestChipStatus::AwaitingApproval, format!("{prefix} \u{b7} Awaiting approval"))
    } else if watch.is_some_and(|w| w.ready_to_merge)
        || matches!(watch_offer, Some(icebow_proto::PrOffer::ReadyToMerge { .. }))
    {
        (PullRequestChipStatus::Clear, format!("{prefix} \u{b7} Ready"))
    } else if ci_state == Some(CiState::Passed) {
        (PullRequestChipStatus::Clear, format!("{prefix} \u{b7} Passed"))
    } else if watch.is_some_and(|w| w.mergeable == Mergeability::Mergeable) {
        (PullRequestChipStatus::Clear, prefix)
    } else if pr.draft {
        (PullRequestChipStatus::Draft, format!("{prefix} \u{b7} Draft"))
    } else {
        (PullRequestChipStatus::Open, prefix)
    }
}

fn running_checks(session: &SessionSummary) -> Option<Ci> {
    let ci = session.ci.as_ref().filter(|ci| ci.state == CiState::Running)?;
    if let Some(ci_pr) = &ci.pr
        && let Some(pr) = pull_requests(session).into_iter().find(|pr| pr_matches_link(pr, ci_pr.number, &ci_pr.url))
    {
        let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(&pr, w.number, &w.url));
        let settled_offer = watch.and_then(|w| w.pending_offer.as_ref()).is_some_and(|offer| {
            matches!(
                offer,
                icebow_proto::PrOffer::FixCi { .. }
                    | icebow_proto::PrOffer::ChecksAwaitingApproval { .. }
                    | icebow_proto::PrOffer::ReadyToMerge { .. }
            )
        });
        if pr.state.eq_ignore_ascii_case("merged")
            || pr.state.eq_ignore_ascii_case("closed")
            || settled_offer
            || watch.is_some_and(|w| {
                w.conflicts
                    || w.mergeable == Mergeability::Conflicting
                    || w.ready_to_merge
                    || !w.awaiting_approval.is_empty()
            })
        {
            return None;
        }
    }
    Some(ci.clone())
}

pub(super) fn running(host: Host, gh: github::Open, id: SessionId, wrap: bool) -> impl IntoElement {
    let desk = use_context::<Desk>();
    let stage = use_context::<Stage>();
    let foot_aside = crate::ui::foot_aside_signal();
    let pane_focusable =
        move || desk.is_none_or(|d| !d.glancing() && !d.stage().is_full()) && foot_aside.is_none_or(|s| !s.get());
    let id = stored(id);
    let of = move || host.session(&id.get());
    let sidecar_chip_state = computed(move || {
        let desk = desk?;
        let entries: Vec<SidecarEntry> = desk
            .sidecars_for(host, &id.get())
            .into_iter()
            .map(|bound| sidecar_entry_from_bound(host, stage, bound))
            .collect();
        sidecar_chip_summary(&entries)
    });
    let sidecar_shortcut = when(
        move || sidecar_chip_state.with(Option::is_some),
        move || {
            let agent = move || {
                SharedString::from(sidecar_chip_state.with(|s| s.as_ref().map(|c| c.agent.clone()).unwrap_or_default()))
            };
            let says = move || {
                SharedString::from(sidecar_chip_state.with(|s| s.as_ref().map(|c| c.says.clone()).unwrap_or_default()))
            };
            let detail = move || {
                SharedString::from(
                    sidecar_chip_state.with(|s| s.as_ref().map(|c| c.detail.clone()).unwrap_or_default()),
                )
            };
            let tone = move || sidecar_chip_state.with(|s| s.as_ref().map_or(SidecarChipTone::Quiet, |c| c.tone));
            let viewing = move || sidecar_chip_state.with(|s| s.as_ref().is_some_and(|c| c.viewing));
            let toggle_sidecar = move || {
                let Some(summary) = sidecar_chip_state.get_untracked() else { return };
                if summary.viewing {
                    if let Some(stage) = stage {
                        stage.close_beside();
                    }
                    return;
                }
                open_sidecar(desk, host, &summary.host_key, &summary.session);
            };
            sidecar_chip(agent, says, detail, tone, viewing)
                .test_id("sidecar-shortcut-chip")
                .on_press(toggle_sidecar)
                .nav_focus_scoped_when(NavZone::Session, 2, 90, false, pane_focusable, move || {
                    let was_viewing = sidecar_chip_state.with_untracked(|s| s.as_ref().is_some_and(|c| c.viewing));
                    toggle_sidecar();
                    if !was_viewing && let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().focus_zone(NavZone::Stage);
                    }
                    true
                })
        },
    );
    let servers = computed(move || {
        host.shells().dev_servers_for(&id.get()).into_iter().filter(|shell| shell.ended.is_none()).collect::<Vec<_>>()
    });
    let dev_servers = each(
        move || servers.get(),
        |shell: &Shell| shell.id.clone(),
        move |entry, idx| {
            let says = move || SharedString::from(entry.with(dev_server_chip_says));
            let open_server = move || {
                entry.with_untracked(|shell| {
                    let url = shell.dev_server.as_ref().and_then(|s| s.preview_url());
                    open_dev_server(desk, host, Some(id.get()), &shell.id, url.as_deref(), shell.ended.is_none());
                });
            };
            let order = 100_u16.saturating_add(idx.get_untracked().min(99) as u16);
            running_chip(Running::Server, "Dev server", says, || None)
                .test_id("dev-server-chip")
                .on_press(open_server)
                .nav_focus_scoped_when(NavZone::Session, 2, order, false, pane_focusable, move || {
                    open_server();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().focus_zone(NavZone::Stage);
                    }
                    true
                })
        },
    );
    let tasks = computed(move || of().map(|session| session.tasks).unwrap_or_default());
    let background = when(
        move || tasks.with(|tasks| tasks.iter().any(timeline::live)),
        move || {
            let now = signal(unix_ms());
            spawn(async move {
                loop {
                    timer(TICKS).await;
                    now.set(unix_ms());
                }
            });
            let says = move || SharedString::from(tasks.with(|tasks| running_says(tasks)).unwrap_or_default());
            let lasted = move || tasks.with(|tasks| running_for(tasks, now.get() as u64)).map(SharedString::from);
            running_chip(Running::Task, "In the background", says, lasted)
                .test_id("in-background")
                .on_press(move || host.open_background(&id.get()))
                .nav_focus_scoped_when(NavZone::Session, 2, 200, false, pane_focusable, move || {
                    host.open_background(&id.get());
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
        },
    );
    let ci = computed(move || host.github_enabled().then(|| of().as_ref().and_then(running_checks)).flatten());
    let branch_ci = computed(move || ci.get().filter(|ci| ci.pr.is_none()));
    let prs =
        computed(
            move || {
                if host.github_enabled() { of().as_ref().map(pull_requests).unwrap_or_default() } else { Vec::new() }
            },
        );
    let primary_pr = computed(move || {
        if host.github_enabled() {
            of().as_ref().and_then(primary_pull_request).map(|pr| pr_dedup_key(&pr))
        } else {
            None
        }
    });
    let checks = when(
        move || branch_ci.with(Option::is_some),
        move || {
            let says =
                move || SharedString::from(branch_ci.with(|ci| ci.as_ref().map(checks_running)).unwrap_or_default());
            let open_this = move || {
                branch_ci.with_untracked(|ci| open_checks(ci.as_ref()));
            };
            running_chip(Running::Checks, "Checks", says, || None).on_press(open_this).nav_focus_scoped_when(
                NavZone::Session,
                2,
                300,
                false,
                pane_focusable,
                move || {
                    open_this();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                },
            )
        },
    );
    let pr_chips = each(
        move || prs.get(),
        pr_dedup_key,
        move |entry, idx| {
            let pr_key = stored(entry.with_untracked(pr_dedup_key));
            let is_primary =
                move || is_desktop() && pane_focusable() && primary_pr.with(|p| pr_key.with(|k| p.as_ref() == Some(k)));
            let is_running = computed(move || {
                let link = entry.get();
                ci.with(|ci| {
                    ci.as_ref().and_then(|c| c.pr.as_ref()).is_some_and(|p| pr_matches_link(&link, p.number, &p.url))
                })
            });
            let open_this = move || {
                if let Some(session) = untracked(of) {
                    let link = entry.get_untracked();
                    github::open_link(host, gh, &link, &session);
                }
            };
            let order = 400_u16.saturating_add(idx.get_untracked().min(99) as u16);
            dynamic(move || {
                let on_activate = move || {
                    open_this();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().focus_zone(NavZone::Stage);
                    }
                    true
                };
                if is_running.get() {
                    let says = move || {
                        let link = entry.get();
                        let prefix = prs.with(|all| pr_label_prefix(all, &link));
                        SharedString::from(format!("{prefix} \u{b7} Running"))
                    };
                    bindable(
                        ActionId::SessionPr,
                        running_chip(Running::Checks, "Checks", says, || None)
                            .test_id("open-pull-request")
                            .on_press(open_this)
                            .child(action_badge(ActionId::SessionPr, false, is_primary))
                            .nav_focus_scoped_when(NavZone::Session, 2, order, true, pane_focusable, on_activate),
                    )
                } else {
                    let chip = computed(move || {
                        let link = entry.get();
                        of().map(|session| pull_request_chip_state(&session, &link))
                            .unwrap_or_else(|| (PullRequestChipStatus::Open, format!("PR #{}", link.number)))
                    });
                    let status = move || chip.with(|(status, _)| *status);
                    let says = move || SharedString::from(chip.with(|(_, says)| says.clone()));
                    bindable(
                        ActionId::SessionPr,
                        pull_request_chip(status, says)
                            .test_id("open-pull-request")
                            .on_press(open_this)
                            .child(action_badge(ActionId::SessionPr, false, is_primary))
                            .nav_focus_scoped_when(NavZone::Session, 2, order, true, pane_focusable, on_activate),
                    )
                }
            })
        },
    );
    view()
        .flex_row()
        .when(wrap, |row| row.flex_wrap().gap_y_1())
        .style_when(|| !fingers(), |row| row.justify_end())
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_x_1p5()
        .child(sidecar_shortcut)
        .child(dev_servers)
        .child(background)
        .child(checks)
        .child(pr_chips)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Changes, Handed, PullRequest, SessionState, TaskState};

    use super::*;

    fn session() -> SessionSummary {
        SessionSummary {
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            project_paths: Vec::new(),
            locked_project_paths: Vec::new(),
            id: SessionId("w1".into()),
            title: "Tide parser".into(),
            asked: None,
            projects: vec!["tide-tables".into()],
            state: SessionState::Done,
            says: String::new(),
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
            turns: 0,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
        }
    }

    fn task(id: &str, name: &str, state: TaskState, since_ms: u64) -> Task {
        let (kind, says, ended_ms, can_stop) = (String::new(), String::new(), 0, true);
        Task { id: id.into(), name: name.into(), kind, state, says, since_ms, ended_ms, can_stop }
    }

    fn ci(state: CiState, pr: Option<u64>) -> Ci {
        let pr = pr.map(|number| PullRequest { number, url: format!("https://example.com/pull/{number}") });
        let (branch, commit, failed, url) = ("main".into(), "abc1234".into(), Vec::new(), String::new());
        Ci { state, branch, commit, failed, url, since_ms: 0, pr }
    }

    #[test]
    fn a_session_lists_what_it_made_ran_and_was_given_in_an_order_that_stays() {
        let mut session = session();
        assert!(rows(&session).is_empty(), "nothing to list, so no button");
        session.changes = Some(Changes { turn: 3, files: 4, projects: vec!["tide-tables".into()] });
        assert!(rows(&session).is_empty(), "what it changed belongs to Files");
        session.attached = Some(Handed { changed_turn: None, files: 1, bytes: 10 });
        session.handed = Some(Handed { changed_turn: None, files: 2, bytes: 10 });
        session.tasks =
            vec![task("b1", "npm run dev", TaskState::Running, 1), task("b2", "Build", TaskState::Completed, 1)];
        session.ci = Some(ci(CiState::Passed, Some(12)));
        let said: Vec<(String, String, bool)> =
            rows(&session).into_iter().map(|row| (row.kind.name().to_string(), row.says, row.live)).collect();
        assert_eq!(
            said,
            [
                ("Handed".to_owned(), "2 files \u{b7} 10 bytes".to_owned(), false),
                ("Attached".to_owned(), "1 file \u{b7} 10 bytes".to_owned(), false),
                ("Checks".to_owned(), "PR #12 \u{b7} Passed".to_owned(), false),
                ("Background".to_owned(), "1 running \u{b7} 1 ended".to_owned(), true),
            ]
        );
    }

    #[test]
    fn checks_are_listed_once_they_run_and_not_while_only_offered() {
        let mut session = session();
        session.ci = Some(ci(CiState::Offered, None));
        assert!(rows(&session).is_empty());
        session.ci = Some(ci(CiState::Running, None));
        assert_eq!(rows(&session)[0].says, "Running");
        assert!(rows(&session)[0].live);
        session.ci = Some(ci(CiState::Merged, Some(12)));
        assert_eq!((rows(&session)[0].says.as_str(), rows(&session)[0].merged), ("PR #12 \u{b7} Merged", true));
        assert_eq!(checks_running(&ci(CiState::Running, None)), "Checks running");
        assert_eq!(checks_running(&ci(CiState::Running, Some(7))), "PR #7 \u{b7} Running");
    }

    #[test]
    fn pull_requests_under_the_line_include_all_linked_prs_plus_unlinked_ci_or_watch_prs() {
        let mut session = session();
        assert!(pull_requests(&session).is_empty());
        session.ci = Some(ci(CiState::Passed, Some(7)));
        assert_eq!(
            pull_requests(&session).into_iter().map(|pr| (pr.number, pr.url)).collect::<Vec<_>>(),
            vec![(7, "https://example.com/pull/7".into())]
        );
        let link = |kind, number| GitHubLink {
            kind,
            number,
            title: String::new(),
            url: format!("https://example.com/pull/{number}"),
            state: "open".into(),
            repo: "o/r".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links =
            vec![link(GitHubKind::PullRequest, 388), link(GitHubKind::PullRequest, 391), link(GitHubKind::Issue, 9)];
        session.ci = Some(ci(CiState::Passed, Some(391)));
        session.pr_watch = Some(PrWatchState { number: 391, ..Default::default() });
        assert_eq!(
            pull_requests(&session).into_iter().map(|pr| pr.number).collect::<Vec<_>>(),
            vec![388, 391],
            "all linked PRs display in order without duplicating ci.pr or pr_watch or including issues"
        );

        // An unlinked watched PR is also included alongside linked PRs.
        session.pr_watch =
            Some(PrWatchState { number: 400, url: "https://example.com/pull/400".into(), ..Default::default() });
        assert_eq!(pull_requests(&session).into_iter().map(|pr| pr.number).collect::<Vec<_>>(), vec![388, 391, 400]);
    }

    #[test]
    fn one_task_is_named_with_how_it_stands_and_several_are_counted() {
        assert_eq!(
            tasks_say(&[task("b1", "Build the app", TaskState::Stopped, 1)]).as_deref(),
            Some("Stopped \u{b7} Build the app")
        );
        let ended = [task("b1", "a", TaskState::Failed, 1), task("b2", "b", TaskState::Completed, 1)];
        assert_eq!(tasks_say(&ended).as_deref(), Some("2 ended"));
        assert_eq!(tasks_say(&[]), None);
    }

    #[test]
    fn the_chip_under_the_line_names_what_runs_and_for_how_long() {
        let one =
            [task("b1", "npm run dev", TaskState::Running, 1_000), task("b2", "Build", TaskState::Completed, 500)];
        let said = |tasks: &[Task], now_ms| (running_says(tasks), running_for(tasks, now_ms));
        let both = |what: &str, lasted: Option<&str>| (Some(what.to_owned()), lasted.map(str::to_owned));
        assert_eq!(said(&one, 1_000 + 125_000), both("npm run dev", Some("2m 5s")));
        let two = [task("b1", "a", TaskState::Running, 4_000), task("b2", "b", TaskState::Paused, 1_000)];
        assert_eq!(said(&two, 61_000), both("2 running", Some("1m 0s")));
        assert_eq!(said(&[task("b1", "", TaskState::Running, 0)], 9), both("Running", None));
        assert_eq!(said(&[task("b1", "a", TaskState::Failed, 1)], 9), (None, None));
    }

    #[test]
    fn checks_fold_into_linked_pull_request_instead_of_duplicating_it() {
        let mut session = session();
        session.ci = Some(ci(CiState::Merged, Some(112)));
        session.links = vec![GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 112,
            title: "Rex-inspired UX improvements".into(),
            url: "https://example.com/pull/112".into(),
            state: "merged".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        }];
        let all = rows(&session);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].kind.name(), "Pull request");
        assert_eq!(all[0].says, "#112 \u{b7} Merged \u{b7} Rex-inspired UX improvements");
        assert!(all[0].merged);

        session.ci = Some(ci(CiState::Failed, Some(112)));
        assert_eq!(tray_summary(&session), (1, TrayTone::Failed));
        session.ci = Some(ci(CiState::Running, Some(112)));
        assert_eq!(tray_summary(&session), (1, TrayTone::Live));
        assert!(rows(&session)[0].live);
    }

    #[test]
    fn pull_request_chip_reflects_github_status_icons_and_labels() {
        let mut session = session();
        let mut pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 153,
            title: "Fix PR status".into(),
            url: "https://example.com/pull/153".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        assert_eq!(pull_request_chip_state(&session, &pr), (PullRequestChipStatus::Open, "PR #153".into()));

        pr.draft = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Draft, "PR #153 \u{b7} Draft".into())
        );
        pr.draft = false;

        session.pr_watch = Some(PrWatchState { number: 153, mergeable: Mergeability::Mergeable, ..Default::default() });
        assert_eq!(pull_request_chip_state(&session, &pr), (PullRequestChipStatus::Clear, "PR #153".into()));

        session.ci = Some(ci(CiState::Passed, Some(153)));
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Clear, "PR #153 \u{b7} Passed".into())
        );

        session.pr_watch.as_mut().unwrap().ready_to_merge = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Clear, "PR #153 \u{b7} Ready".into())
        );

        session.pr_watch.as_mut().unwrap().awaiting_approval = vec!["ci".into()];
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::AwaitingApproval, "PR #153 \u{b7} Awaiting approval".into())
        );

        session.ci = Some(ci(CiState::Failed, Some(153)));
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Failed, "PR #153 \u{b7} Failed".into())
        );

        session.pr_watch.as_mut().unwrap().conflicts = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Conflicts, "PR #153 \u{b7} Conflicts".into())
        );

        pr.state = "closed".into();
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Closed, "PR #153 \u{b7} Closed".into())
        );

        pr.state = "merged".into();
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Merged, "PR #153 \u{b7} Merged".into())
        );
    }

    #[test]
    fn running_checks_chip_yields_to_merged_closed_and_conflicting_pr_states() {
        let mut session = session();
        let pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 183,
            title: "Add MCP role config".into(),
            url: "https://example.com/pull/183".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr];
        session.ci = Some(ci(CiState::Running, Some(183)));
        assert!(running_checks(&session).is_some(), "open PR with active CI shows Running");

        session.pr_watch = Some(PrWatchState {
            number: 183,
            conflicts: true,
            mergeable: Mergeability::Conflicting,
            ..Default::default()
        });
        assert!(running_checks(&session).is_none(), "merge conflicts take priority over Running");

        session.pr_watch.as_mut().unwrap().conflicts = false;
        session.pr_watch.as_mut().unwrap().mergeable = Mergeability::Mergeable;
        assert!(running_checks(&session).is_some());

        session.links[0].state = "closed".into();
        assert!(running_checks(&session).is_none(), "closed PR never shows Running");

        session.links[0].state = "merged".into();
        assert!(running_checks(&session).is_none(), "merged PR never shows Running");
    }

    #[test]
    fn pr_watch_fix_ci_offer_stops_running_spinner_and_shows_failed_chip() {
        let mut session = session();
        let pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 144,
            title: "Fix W1174 Issues On RockyMac".into(),
            url: "https://github.com/tacshi/Leaflet/pull/144".into(),
            state: "open".into(),
            repo: "tacshi/Leaflet".into(),
            head_sha: Some("abc1234".into()),
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr.clone()];
        session.ci = Some(ci(CiState::Running, Some(144)));
        session.pr_watch = Some(PrWatchState {
            number: 144,
            pending_offer: Some(icebow_proto::PrOffer::FixCi {
                failed: vec!["Windows".into()],
                url: "https://github.com/tacshi/Leaflet/actions/runs/1".into(),
            }),
            ..Default::default()
        });

        assert!(running_checks(&session).is_none(), "FixCi offer must stop stale Running chip spinner");
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Failed, "PR #144 \u{b7} Failed".into())
        );
    }

    #[test]
    fn running_checks_tracks_the_matching_pr_among_multiple_linked_prs() {
        let mut session = session();
        let pr1 = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 388,
            title: "First PR".into(),
            url: "https://example.com/pull/388".into(),
            state: "merged".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        let pr2 = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 391,
            title: "Second PR".into(),
            url: "https://example.com/pull/391".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr1.clone(), pr2.clone()];

        // Running CI for already-merged older PR #388 must still yield to its merged state even
        // when PR #391 is linked after it.
        session.ci = Some(ci(CiState::Running, Some(388)));
        assert!(running_checks(&session).is_none(), "merged PR #388 must not stay Running behind PR #391");

        // Running CI for open PR #391 stays Running while PR #388 keeps its Merged chip state.
        session.ci = Some(ci(CiState::Running, Some(391)));
        assert_eq!(running_checks(&session).and_then(|c| c.pr).map(|p| p.number), Some(391));
        assert_eq!(
            pull_request_chip_state(&session, &pr1),
            (PullRequestChipStatus::Merged, "PR #388 \u{b7} Merged".into())
        );
    }

    #[test]
    fn multi_repo_pull_requests_disambiguate_labels_and_match_ci_per_repo() {
        let mut session = session();
        let lab = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 150,
            title: "Lab feature".into(),
            url: "https://github.com/tacshi/115Lab/pull/150".into(),
            state: "open".into(),
            repo: "tacshi/115Lab".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        let portkey = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 3,
            title: "Portkey fix".into(),
            url: "https://github.com/tacshi/Portkey/pull/3".into(),
            state: "open".into(),
            repo: "tacshi/Portkey".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![lab.clone(), portkey.clone()];
        session.pr_watch = Some(PrWatchState {
            number: 3,
            url: portkey.url.clone(),
            mergeable: Mergeability::Mergeable,
            ..Default::default()
        });

        assert_eq!(pull_requests(&session).len(), 2);
        assert_eq!(pull_request_chip_state(&session, &lab), (PullRequestChipStatus::Open, "115Lab #150".into()));
        assert_eq!(pull_request_chip_state(&session, &portkey), (PullRequestChipStatus::Clear, "Portkey #3".into()));

        // Same PR number across two different repos must stay distinct and never leak CI/watch state.
        let lab_same_num =
            GitHubLink { number: 3, url: "https://github.com/tacshi/115Lab/pull/3".into(), ..lab.clone() };
        session.links = vec![lab_same_num.clone(), portkey.clone()];
        session.ci = Some(Ci {
            state: CiState::Passed,
            branch: "w1412".into(),
            commit: "abc1234".into(),
            failed: Vec::new(),
            url: "https://github.com/tacshi/Portkey/actions/runs/1".into(),
            since_ms: 1,
            pr: Some(PullRequest { number: 3, url: portkey.url.clone() }),
        });
        assert_eq!(pull_requests(&session).len(), 2);
        assert_eq!(pull_request_chip_state(&session, &lab_same_num), (PullRequestChipStatus::Open, "115Lab #3".into()));
        assert_eq!(
            pull_request_chip_state(&session, &portkey),
            (PullRequestChipStatus::Clear, "Portkey #3 \u{b7} Passed".into())
        );

        // Colliding short repo names across owners fall back to full owner/repo slugs.
        let alice = GitHubLink {
            repo: "alice/app".into(),
            url: "https://github.com/alice/app/pull/1".into(),
            number: 1,
            ..lab.clone()
        };
        let bob = GitHubLink {
            repo: "bob/app".into(),
            url: "https://github.com/bob/app/pull/2".into(),
            number: 2,
            ..portkey.clone()
        };
        session.links = vec![alice.clone(), bob.clone()];
        session.ci = None;
        session.pr_watch = None;
        assert_eq!(pull_request_chip_state(&session, &alice), (PullRequestChipStatus::Open, "alice/app #1".into()));
        assert_eq!(pull_request_chip_state(&session, &bob), (PullRequestChipStatus::Open, "bob/app #2".into()));
    }

    #[test]
    fn dev_server_labels_show_name_port_starting_and_exited_states() {
        let make = |port, ended| Shell {
            id: TerminalId("t9".into()),
            title: "web".into(),
            folder: "/repo".into(),
            session: Some(SessionId("w1".into())),
            ended,
            cols: 120,
            rows: 36,
            agent: false,
            command: Some("npm run dev".into()),
            dev_server: Some(icebow_proto::DevServer { name: Some("web".into()), port, url: None }),
            program_status: None,
        };
        assert_eq!(dev_server_says(&make(Some(5173), None)), "web \u{b7} localhost:5173");
        assert_eq!(dev_server_chip_says(&make(Some(5173), None)), "web \u{b7} :5173");
        assert_eq!(dev_server_says(&make(None, None)), "web \u{b7} starting\u{2026}");
        assert_eq!(dev_server_chip_says(&make(None, None)), "web");
        assert_eq!(dev_server_says(&make(Some(5173), Some(1))), "web \u{b7} exited (1)");
    }

    #[test]
    fn canvas_rows_include_only_session_canvases_and_preserve_scope() {
        let session_id = SessionId("w1".into());
        let host_canvas = Canvas {
            id: "notes".into(),
            producer: "repo-memory".into(),
            scope: CanvasScope::Host,
            title: "Repo Memory".into(),
            rev: 321,
            html: String::new(),
            state: serde_json::Value::Null,
            updated_at: 0,
            focus: icebow_proto::CanvasFocus::Passive,
            display: icebow_proto::CanvasDisplay::Stage,
            height: None,
            mcp_app: None,
        };
        let session_canvas = Canvas {
            id: "pricing".into(),
            producer: icebow_proto::CANVAS_PRODUCER_AGENT.into(),
            scope: CanvasScope::session(session_id.clone()),
            title: "Pricing".into(),
            rev: 2,
            html: String::new(),
            state: serde_json::Value::Null,
            updated_at: 0,
            focus: icebow_proto::CanvasFocus::Auto,
            display: icebow_proto::CanvasDisplay::Stage,
            height: None,
            mcp_app: None,
        };

        let items = canvas_rows(&[host_canvas, session_canvas]);
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].kind,
            Kind::Canvas {
                scope: CanvasScope::session(session_id),
                producer: icebow_proto::CANVAS_PRODUCER_AGENT.into(),
                id: "pricing".into(),
            }
        );
        assert_eq!(items[0].says, "Pricing · rev 2");
    }

    #[test]
    fn artifact_rows_exclude_handed_files_and_come_first() {
        let mut s = session();
        s.changes = Some(Changes { files: 2, projects: vec!["Icebow".into()], turn: 0 });
        s.handed = Some(icebow_proto::Handed { files: 1, bytes: 512, changed_turn: None });
        s.attached = Some(icebow_proto::Handed { files: 2, bytes: 2048, changed_turn: None });
        s.tasks = vec![task("b1", "npm run dev", TaskState::Running, 1)];

        let artifacts = vec![
            ArtifactFile {
                name: "implementation_plan.md".into(),
                path: "/brain/c1/implementation_plan.md".into(),
                bytes: 2048,
                modified_ms: 200,
                source: "artifact".into(),
            },
            ArtifactFile {
                name: "export.md".into(),
                path: "/handed/w1/export.md".into(),
                bytes: 512,
                modified_ms: 150,
                source: "handed".into(),
            },
            ArtifactFile {
                name: "walkthrough.md".into(),
                path: "/brain/c1/walkthrough.md".into(),
                bytes: 0,
                modified_ms: 100,
                source: "artifact".into(),
            },
        ];

        let art_rows = artifact_rows(&artifacts);
        assert_eq!(art_rows.len(), 2, "handed files are summarized in the Handed row");
        assert_eq!(art_rows[0].kind.name().as_ref(), "implementation_plan.md");
        assert_eq!(art_rows[0].says, "Artifact \u{b7} 2.0 KB");
        assert!(!art_rows[0].kind.leaves());
        assert_eq!(art_rows[1].kind.name().as_ref(), "walkthrough.md");
        assert_eq!(art_rows[1].says, "Artifact");

        let merged = merge_session_rows(rows(&s), art_rows);
        let labels: Vec<String> = merged.iter().map(|r| r.kind.name().to_string()).collect();
        assert_eq!(labels, vec!["implementation_plan.md", "walkthrough.md", "Handed", "Attached", "Background"]);
    }

    #[test]
    fn primary_pull_request_prefers_latest_open_pr_and_falls_back_to_latest() {
        let mut s = session();
        assert!(primary_pull_request(&s).is_none());

        let mk = |number: u64, state: &str| GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/org/repo/pull/{number}"),
            state: state.to_owned(),
            repo: "org/repo".to_owned(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };

        // Older open PR is preferred over a newer merged or closed PR.
        s.links = vec![mk(101, "open"), mk(102, "merged"), mk(103, "closed")];
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(101));

        // Among multiple open PRs, pick the latest open one.
        s.links.push(mk(104, "open"));
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(104));

        // When all linked PRs are merged/closed, fall back to the latest one.
        s.links = vec![mk(201, "merged"), mk(202, "closed")];
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(202));

        // Also recognizes PRs tracked only via pr_watch.
        s.links.clear();
        s.pr_watch = Some(PrWatchState {
            number: 305,
            url: "https://github.com/org/repo/pull/305".to_owned(),
            auto_wake: true,
            head_sha: "abc123".to_owned(),
            mergeable: Mergeability::Mergeable,
            ready_to_merge: true,
            ..PrWatchState::default()
        });
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(305));
    }

    #[test]
    fn sidecar_rows_and_chip_summary_reflect_status_priority_and_remote_host() {
        let entry =
            |handle: &str, agent: &str, state, connected, computer: Option<&str>, viewing, updated_ms| SidecarEntry {
                host_key: computer.unwrap_or("local").to_owned(),
                session: SessionId(format!("s-{handle}")),
                handle: handle.to_owned(),
                agent: agent.to_owned(),
                access: SidecarAccess::ReadOnly,
                state,
                updated_ms,
                connected,
                computer: computer.map(str::to_owned),
                viewing,
            };

        let claude = entry("claude", "Claude Code", SessionState::Running, true, Some("ROCKYPC"), false, 100);
        let rows = sidecar_rows(std::slice::from_ref(&claude));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind.name(), "@claude");
        assert_eq!(rows[0].says, "Working \u{b7} Claude Code \u{b7} Read-only \u{b7} ROCKYPC");
        assert!(rows[0].live);
        assert!(!rows[0].attention);

        let single_chip = sidecar_chip_summary(std::slice::from_ref(&claude)).expect("single chip");
        assert_eq!(single_chip.says, "@claude");
        assert_eq!(single_chip.tone, SidecarChipTone::Live);
        assert!(!single_chip.viewing);

        // Waiting sidecar outranks Running and elevates chip tone to Attention.
        let codex = entry("codex", "Codex", SessionState::Waiting, true, None, false, 50);
        let multi = [claude.clone(), codex.clone()];
        let multi_chip = sidecar_chip_summary(&multi).expect("multi chip");
        assert_eq!(multi_chip.says, "@codex +1");
        assert_eq!(multi_chip.session, SessionId("s-codex".into()));
        assert_eq!(multi_chip.tone, SidecarChipTone::Attention);
        assert!(multi_chip.detail.contains("@claude (Working)"));
        assert!(multi_chip.detail.contains("@codex (Needs you)"));

        // Currently viewing sidecar wins display label while preserving Attention tone from sibling.
        let mut viewing_claude = claude;
        viewing_claude.state = SessionState::Done;
        viewing_claude.viewing = true;
        let viewed_chip = sidecar_chip_summary(&[viewing_claude, codex]).expect("viewed chip");
        assert_eq!(viewed_chip.says, "@claude +1");
        assert!(viewed_chip.viewing);
        assert_eq!(viewed_chip.tone, SidecarChipTone::Attention);

        // Offline sidecar renders Offline status and Offline chip tone.
        let offline = entry("gemini", "Gemini", SessionState::Running, false, Some("ROCKYPC"), false, 10);
        let offline_rows = sidecar_rows(std::slice::from_ref(&offline));
        assert_eq!(offline_rows[0].says, "Offline \u{b7} Read-only \u{b7} ROCKYPC");
        assert!(!offline_rows[0].live);
        let offline_chip = sidecar_chip_summary(&[offline]).expect("offline chip");
        assert_eq!(offline_chip.tone, SidecarChipTone::Offline);
    }
}
