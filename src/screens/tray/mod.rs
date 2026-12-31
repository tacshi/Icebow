//! What an open session made, runs and was given. One button at the top right lists them (a
//! popover on a computer, a sheet on a touch screen), each opening the view that shows it; what
//! runs now also shows beside where the session runs, under the Line, until it ends.

mod running;
pub(super) use running::{running, running_under_line};

use crate::i18n::said;
use crate::i18n::{tr, tr_args_string, tr_string};
use std::{rc::Rc, time::Duration};

use icebow_proto::{
    ArtifactFile, Canvas, CanvasScope, Ci, CiState, GitHubKind, GitHubLink, PrWatchState, SessionId, SessionState,
    SessionSummary, Shell, SidecarAccess, Task, TerminalId,
};
use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::{
    github::{self, disambiguated_repo_name, distinct_repo_slugs, pr_matches_link},
    panels::background,
    preview,
};
use crate::{
    desk::{BoundSidecar, Desk},
    host::Host,
    keybindings::{NavZone, focus_scope},
    stage::{Stage, SurfaceId},
    timeline,
    ui::{
        BarButton, Icon, Ink, NavFocusable, STRONG, SidecarChipTone, Size, Type, Variant, button as ui_button,
        dialog_frame, file_size, glyph_tile, icon, icon_of, ink, label, tile_row,
    },
};

/// What the button, its list and its sheet are called.
const NAME: &str = "app.screens_tray.results";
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
            Kind::DevServer { .. } => crate::i18n::tr("results.dev_server"),
            Kind::Sidecar { handle, .. } => SharedString::from(format!("@{handle}")),
            Kind::Artifact { name, .. } => SharedString::from(name.clone()),
            Kind::Handed => crate::i18n::tr("results.handed"),
            Kind::Attached => crate::i18n::tr("results.attached"),
            Kind::Checks => crate::i18n::tr("results.checks"),
            Kind::GitHubLink(GitHubKind::Issue, ..) => crate::i18n::tr("results.issue"),
            Kind::GitHubLink(..) => crate::i18n::tr("results.pull_request"),
            Kind::PrAutoWake => crate::i18n::tr("results.pr_auto_wake"),
            Kind::Background => crate::i18n::tr("results.background"),
            Kind::Canvas { .. } => crate::i18n::tr("results.canvas"),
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
        None => tr_args_string("app.screens_tray.name_starting", &[("name", &name)]),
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
    unread: bool,
    focused: bool,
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

pub(super) fn sidecar_status_word(state: SessionState, connected: bool, viewing: bool, unread: bool) -> SharedString {
    if !connected {
        return tr("common.offline");
    }
    match state {
        SessionState::Waiting => tr("app.screens_tray.needs_you"),
        SessionState::Running => tr("app.screens_tray.working"),
        SessionState::Stopped => tr("common.stopped"),
        SessionState::Done if viewing => tr("app.screens_tray.viewing"),
        SessionState::Done if unread => tr("app.screens_tray.new_reply"),
        SessionState::Done => tr("common.done"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sidecar_detail_line(
    handle: &str,
    agent: &str,
    access: SidecarAccess,
    state: SessionState,
    connected: bool,
    computer: Option<&str>,
    viewing: bool,
    unread: bool,
) -> String {
    let mut parts = Vec::with_capacity(4);
    parts.push(sidecar_status_word(state, connected, viewing, unread).to_string());
    let agent = agent.trim();
    if !agent.is_empty() && !agent.eq_ignore_ascii_case(handle.trim()) {
        parts.push(agent.to_owned());
    }
    if access == SidecarAccess::ReadOnly {
        parts.push(said(access.label()).to_string());
    }
    if let Some(computer) = computer.map(str::trim).filter(|c| !c.is_empty()) {
        parts.push(computer.to_owned());
    }
    parts.join(" \u{b7} ")
}

fn sidecar_entry_from_bound(
    desk: Desk,
    parent_host: Host,
    parent_id: &SessionId,
    stage: Option<Stage>,
    bound: BoundSidecar,
) -> SidecarEntry {
    let connected = bound.host.connected();
    let computer = (bound.host != parent_host).then(|| bound.host.computer_name().to_string());
    let agent = if bound.session.agent.is_empty() { bound.sidecar.label.clone() } else { bound.session.agent.clone() };
    let viewing = stage
        .is_some_and(|st| st.is_beside(&bound.host, &bound.session.id) && st.is_surface_visible(&SurfaceId::session()));
    let unread = desk.is_sidecar_unread(&bound.host, &bound.session.id);
    let focused = desk
        .focused_sidecar_for(parent_host, parent_id)
        .is_some_and(|(h, id)| h == *bound.host.place().home() && id == bound.session.id);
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
        unread,
        focused,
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
                item.unread,
            );
            Row {
                kind: Kind::Sidecar {
                    host_key: item.host_key.clone(),
                    session: item.session.clone(),
                    handle: item.handle.clone(),
                    agent: item.agent.clone(),
                },
                says,
                live: item.connected && (item.state == SessionState::Running || item.unread),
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
    } else if item.connected && item.unread {
        3
    } else if item.connected && item.focused {
        4
    } else if item.connected {
        5
    } else {
        6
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
    } else if items.iter().any(|item| item.connected && item.unread) {
        SidecarChipTone::Unread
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
            primary.unread,
        )
    } else {
        let listed: Vec<String> = items
            .iter()
            .map(|item| {
                let status = sidecar_status_word(item.state, item.connected, item.viewing, item.unread);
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
            parent_host.say(tr("app.screens_tray.computer_is_offline"));
        } else {
            parent_host.say(tr_args_string("app.screens_tray.name_is_offline", &[("name", &name)]));
        }
        return;
    }
    desk.open_sidecar(&target, session);
}

fn ci_status_word(state: CiState) -> Option<SharedString> {
    match state {
        CiState::Running => Some(tr("common.running")),
        CiState::Passed => Some(tr("app.screens_tray.passed")),
        CiState::Failed => Some(tr("app.screens_tray.failed")),
        CiState::Merged => Some(tr("app.screens_tray.merged")),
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
    if watch.auto_wake {
        tr_args_string("app.screens_tray.on_pr_n", &[("n", &watch.number)])
    } else {
        tr_args_string("app.screens_tray.off_pr_n", &[("n", &watch.number)])
    }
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
                tr_args_string("app.screens_tray.artifact_name", &[("name", &file_size(artifact.bytes))])
            } else {
                tr_string("app.screens_tray.artifact")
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
        CiState::Running => tr("common.running"),
        CiState::Passed => tr("app.screens_tray.passed"),
        CiState::Failed => tr("app.screens_tray.failed"),
        CiState::Merged => tr("app.screens_tray.merged"),
        CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => return None,
    };
    Some(match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} {state}", pr.number),
        None => state.to_string(),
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
        Kind::PluginLink { plugin, id, url, canvas, .. } => {
            if !canvas.is_empty() {
                if let Some(stage) = stage {
                    stage.open(SurfaceId::canvas_scoped(&icebow_proto::CanvasScope::Host, plugin, canvas));
                }
                host.ask(icebow_proto::Call::CanvasEvent {
                    session: None,
                    producer: plugin.clone(),
                    id: canvas.clone(),
                    action: "select_item".to_owned(),
                    payload: serde_json::json!({ "id": id }),
                });
            } else if !url.is_empty() {
                drop(open_url(url));
            }
        }
    }
}

fn primary_row(
    glyph: Icon,
    name: impl IntoReactive<SharedString>,
    says: impl Fn() -> SharedString + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    attention: impl Fn() -> bool + Copy + 'static,
    end: impl IntoElement,
) -> nsh_base::ButtonElement {
    let under = label(says, Type::Micro).number_of_lines(1).style_with(move |s| {
        if attention() {
            s.text_color(crate::ui::paint::ATTENTION_TEXT)
        } else if live() {
            s.text_color(crate::ui::paint::LIVE)
        } else {
            s.text_color(crate::ui::paint::MUTED_FG)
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
                .map(|bound| sidecar_entry_from_bound(desk, host, &session.id, stage, bound))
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
        let end = view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(move || glyph, 14.0));
        let kind_for_label = kind.clone();
        let kind_for_a11y = kind.clone();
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
        let primary = primary_row(
            if merged { Icon::Merged } else { kind_glyph },
            move || kind_for_label.name(),
            says,
            live,
            attention,
            end,
        )
        .accessibility_label(move || Some(SharedString::from(format!("{}, {}", kind_for_a11y.name(), says()))))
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
                    ui_button(Variant::Default, Size::Xs, tr("app.screens_tray.logs"))
                        .accessibility_label(tr("app.screens_tray.open_dev_server_logs"))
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
                    ui_button(Variant::Danger, Size::Xs, tr("app.screens_tray.stop"))
                        .accessibility_label(tr("app.screens_tray.stop_dev_server"))
                        .on_press(move || close_press())
                        .nav_focus_scoped(NavZone::Session, row_num, 20, false, move || {
                            close_remote();
                            true
                        })
                        .into_element()
                } else {
                    ui_button(Variant::Ghost, Size::Xs, tr("app.screens_tray.dismiss"))
                        .accessibility_label(tr("app.screens_tray.dismiss_ended_dev_server"))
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
                            .border_color(crate::ui::paint::BORDER)
                            .child(label(tr(NAME), Type::Step).font_weight(STRONG))
                            .child(label(count_text, Type::Micro).text_color(crate::ui::paint::MUTED_FG));
                        view()
                            .w(px(WIDE))
                            .overflow_hidden()
                            .rounded(crate::ui::paint::CORNER_LG)
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::POPOVER)
                            .text_color(crate::ui::paint::POPOVER_FG)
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
                .rounded(crate::ui::paint::CORNER_SM)
                .text_color(crate::ui::paint::MUTED_FG)
                .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                .style_when(
                    move || open.get(),
                    |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND),
                )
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
                        TrayTone::Failed => tr("app.screens_tray.checks_failed"),
                        TrayTone::Attention => tr("app.screens_tray.needs_attention"),
                        TrayTone::Live => tr("app.screens_tray.running_lower"),
                        TrayTone::Quiet if count == 1 => tr("app.screens_tray.one_item"),
                        TrayTone::Quiet => {
                            return Some(SharedString::from(tr_args_string(
                                "app.screens_tray.name_count_items",
                                &[("name", &tr(NAME)), ("count", &count)],
                            )));
                        }
                    };
                    Some(SharedString::from(format!("{}: {note}", tr(NAME))))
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
    BarButton::new("open-results", Icon::Tray, "tray.full", || tr(NAME), open).shown_when(move || count() > 0)
}

/// The list as a sheet (touch screens), which a line pressed closes as its view opens.
pub(super) fn sheet(host: Host, gh: github::Open) -> impl IntoElement {
    when(
        move || !is_desktop() && host.tray().is_some(),
        move || {
            let title = move || {
                let session = host.tray().and_then(|id| host.session(&id));
                SharedString::from(session.map(|session| session.clean_title().to_owned()).unwrap_or_default())
            };
            let body =
                view().px_2().pt_3().pb_1().child(lines(host, gh, move || host.tray(), move || host.close_tray()));
            dialog_frame(tr(NAME), title, move || host.close_tray(), body)
        },
    )
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Changes, Handed, TaskState};

    use super::{
        github::pulls_tests::{ci, session},
        running::{checks_running, is_viewing_pr, running_for, running_says, running_spoken_tasks, running_tooltip},
        *,
    };

    fn task(id: &str, name: &str, state: TaskState, since_ms: u64) -> Task {
        let (kind, says, ended_ms, can_stop) = (String::new(), String::new(), 0, true);
        Task { id: id.into(), name: name.into(), kind, state, says, since_ms, ended_ms, can_stop }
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
                ("Files for you".to_owned(), "2 files \u{b7} 10 bytes".to_owned(), false),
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
    fn the_chip_under_the_line_uses_a_short_background_label_with_elapsed_time_and_tooltip_details() {
        let one =
            [task("b1", "npm run dev", TaskState::Running, 1_000), task("b2", "Build", TaskState::Completed, 500)];
        let said = |tasks: &[Task], now_ms| (running_says(tasks), running_for(tasks, now_ms));
        let both = |what: &str, lasted: Option<&str>| (Some(what.to_owned()), lasted.map(str::to_owned));
        assert_eq!(said(&one, 1_000 + 125_000), both("Background", Some("2m 5s")));
        assert_eq!(
            running_tooltip(&one, 1_000 + 125_000),
            ("npm run dev".to_owned(), "Running \u{b7} 2m 5s".to_owned())
        );
        let two = [task("b1", "a", TaskState::Running, 4_000), task("b2", "b", TaskState::Paused, 1_000)];
        assert_eq!(said(&two, 61_000), both("Background (2)", Some("1m 0s")));
        assert_eq!(running_tooltip(&two, 61_000), ("2 running".to_owned(), "a (57s) \u{b7} b (1m 0s)".to_owned()));
        assert_eq!(running_spoken_tasks(&one, 1_000 + 125_000), "npm run dev");
        assert_eq!(running_spoken_tasks(&two, 61_000), "a (57s) \u{b7} b (1m 0s)");
        assert_eq!(said(&[task("b1", "", TaskState::Running, 0)], 9), both("Background", None));
        assert_eq!(
            running_tooltip(&[task("b1", "", TaskState::Running, 0)], 9),
            ("Running".to_owned(), "Running".to_owned())
        );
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
        assert_eq!(art_rows.len(), 2, "handed files are summarized in one row");
        assert_eq!(art_rows[0].kind.name().as_ref(), "implementation_plan.md");
        assert_eq!(art_rows[0].says, "Artifact \u{b7} 2.0 KB");
        assert!(!art_rows[0].kind.leaves());
        assert_eq!(art_rows[1].kind.name().as_ref(), "walkthrough.md");
        assert_eq!(art_rows[1].says, "Artifact");

        let merged = merge_session_rows(rows(&s), art_rows);
        let labels: Vec<String> = merged.iter().map(|r| r.kind.name().to_string()).collect();
        assert_eq!(labels, vec!["implementation_plan.md", "walkthrough.md", "Files for you", "Attached", "Background"]);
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
                unread: false,
                focused: false,
            };

        let claude = entry("claude", "Claude Code", SessionState::Running, true, Some("ROCKYPC"), false, 100);
        let rows = sidecar_rows(std::slice::from_ref(&claude));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind.name(), "@claude");
        assert_eq!(rows[0].says, "Working \u{b7} Claude Code \u{b7} Read-only \u{b7} ROCKYPC");
        assert!(rows[0].live);
        assert!(!rows[0].attention);

        let mut workspace_claude = claude.clone();
        workspace_claude.access = SidecarAccess::Workspace;
        let ws_rows = sidecar_rows(std::slice::from_ref(&workspace_claude));
        assert_eq!(ws_rows[0].says, "Working \u{b7} Claude Code \u{b7} ROCKYPC");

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

        // Unread reply while collapsed elevates tone to Unread and prefers unread/focused over idle.
        let mut unread_claude = entry("claude", "Claude Code", SessionState::Done, true, None, false, 50);
        unread_claude.unread = true;
        let idle_codex = entry("codex", "Codex", SessionState::Done, true, None, false, 200);
        let unread_chip = sidecar_chip_summary(&[idle_codex.clone(), unread_claude.clone()]).expect("unread chip");
        assert_eq!(unread_chip.says, "@claude +1");
        assert_eq!(unread_chip.tone, SidecarChipTone::Unread);
        assert!(unread_chip.detail.contains("@claude (New reply)"));

        // Remembered focused sidecar wins among idle sidecars so reopening restores it.
        let mut focused_claude = entry("claude", "Claude Code", SessionState::Done, true, None, false, 50);
        focused_claude.focused = true;
        let focused_chip = sidecar_chip_summary(&[idle_codex, focused_claude]).expect("focused chip");
        assert_eq!(focused_chip.says, "@claude +1");
        assert_eq!(focused_chip.tone, SidecarChipTone::Quiet);
    }

    #[test]
    fn primary_row_name_updates_live_when_locale_changes() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn ResultRowBench() -> impl IntoElement {
            let body = || {
                let kind = Kind::Checks;
                view()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .child(primary_row(
                        kind.glyph(),
                        move || kind.name(),
                        || SharedString::from("2 passing"),
                        || false,
                        || false,
                        view(),
                    ))
                    .child(
                        nsh_base::button()
                            .accessibility_label("switch-zh")
                            .on_press(|| set_locale(crate::i18n::AppLanguage::ZhHans.locale()))
                            .child(text("switch-zh")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<ResultRowBench>().translations(crate::i18n::translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(480.0), Points(320.0));
        let mut app = Headless::start(config).expect("start headless result row bench");

        app.wait_for("Checks").expect("English result row name");
        app.press("label:switch-zh >> nth=0").expect("switch to zh-Hans");
        app.wait_for("检查").expect("zh-Hans result row name");
    }

    #[test]
    fn running_strip_folds_multiple_merged_and_open_prs_with_picker_on_desktop_and_phone() {
        use icebow_client::Update;
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::screens::settings::Opener;

        fn pr(number: u64, state: &str, title: &str) -> GitHubLink {
            GitHubLink {
                kind: GitHubKind::PullRequest,
                number,
                title: title.into(),
                url: format!("https://github.com/tacshi/Icebow/pull/{number}"),
                state: state.into(),
                repo: "tacshi/Icebow".into(),
                ..GitHubLink::default()
            }
        }

        #[component]
        fn RunningStripBench() -> impl IntoElement {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("icebow-running-fold-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            let gh = github::Open::new(desk, Opener::new(signal(None)));
            let sid = SessionId("w-fold".into());
            let mut s = session();
            s.id = sid.clone();
            s.tasks = vec![task("t1", "Main's scheduled Mac and Windows checks", TaskState::Running, 1_000)];
            s.links = vec![
                pr(871, "merged", "First merged"),
                pr(872, "merged", "Second merged"),
                pr(873, "merged", "Third merged"),
                pr(875, "merged", "Fourth merged"),
                pr(876, "open", "Current open"),
            ];
            host.hear_for_test(Update::Sessions(vec![s.clone()]));
            provide_context(desk);
            provide_context(desk.stage());
            let s_more = SessionSummary {
                links: vec![
                    pr(871, "merged", "First merged"),
                    pr(872, "merged", "Second merged"),
                    pr(876, "open", "Current open"),
                    pr(877, "open", "Failing follow-up"),
                ],
                ci: Some(ci(CiState::Failed, Some(877))),
                ..s
            };
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let body = move || {
                let s_more = s_more.clone();
                view()
                    .flex_1()
                    .p_4()
                    .justify_end()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("add-open")
                            .on_press(move || host.hear_for_test(Update::Sessions(vec![s_more.clone()])))
                            .child(text("add-open")),
                    )
                    .child(running(host, gh, sid.clone()))
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
            } else {
                body().into_element()
            }
        }

        // Desktop: 1 open stays direct, 4 merged fold into "4 merged", background shows "Background" + tooltip.
        let mut cfg = EngineConfig::new(Root::of::<RunningStripBench>().translations(crate::i18n::translations()));
        cfg.environment.os = Os::MacOs;
        cfg.environment.reduce_motion = true;
        cfg.viewport = ViewportSize::new(Points(760.0), Points(480.0));
        let mut app = Headless::start(cfg).expect("start desktop fold bench");

        app.wait_for("id:in-background >> text:/^Background$/").expect("short background label");
        assert_eq!(
            app.screen().count("id:in-background >> text:/Main's scheduled/").unwrap(),
            0,
            "long task title must not render inside the chip"
        );
        app.hover("id:in-background").expect("hover background chip");
        app.wait_for("id:background-chip-tooltip >> text:/Main's scheduled Mac and Windows checks/")
            .expect("hover tooltip shows full task name");

        app.wait_for("id:open-pull-request >> text:/^PR #876$/").expect("single open PR stays direct");
        app.wait_for("id:merged-pull-requests >> text:/^4 merged$/").expect("4 merged PRs fold into one chip");
        assert_eq!(app.screen().count("id:open-pull-request").unwrap(), 1, "only the lone open PR is unfolded");

        // Opening the merged PR picker shows newest first and opens the picked PR.
        app.press("id:merged-pull-requests").expect("open merged popover");
        app.wait_for("id:pull-requests-picker >> text:/^Merged pull requests$/").expect("merged heading");
        app.wait_for("id:pull-requests-picker >> text:Fourth merged").expect("newest merged PR listed");
        let y_newest =
            app.screen().layout("id:pull-requests-picker >> text:Fourth merged").unwrap().unwrap().bounds.origin.y.0;
        let y_oldest =
            app.screen().layout("id:pull-requests-picker >> text:First merged").unwrap().unwrap().bounds.origin.y.0;
        assert!(y_newest < y_oldest, "merged PRs list newest first ({y_newest} < {y_oldest})");
        app.press("id:pull-requests-picker >> text:Second merged").expect("pick #872");
        app.wait_for_gone("id:pull-requests-picker", Duration::from_secs(2)).expect("popover closes on pick");

        // Adding a 2nd open PR (failing CI) folds Open PRs into one chip surfacing the failure.
        app.press("id:add-open").expect("switch to 2 open PRs");
        app.wait_for("id:open-pull-requests >> text:/^2 open PRs · 1 failed$/").expect("folded open PRs rollup");
        app.wait_for("id:merged-pull-requests >> text:/^2 merged$/").expect("2 merged PRs stay folded");
        app.press("id:open-pull-requests").expect("open folded open PRs popover");
        app.wait_for("id:pull-requests-picker >> text:/^Open pull requests$/").expect("open heading");
        app.wait_for("id:pull-requests-picker >> text:Failing follow-up").expect("failing open PR listed");
        app.press_key("escape").expect("dismiss popover with Escape");
        app.wait_for_gone("id:pull-requests-picker", Duration::from_secs(2)).expect("popover dismissed");

        // Phone: tapping folded merged chip opens a native FormSheet.
        let mut phone_cfg =
            EngineConfig::new(Root::of::<RunningStripBench>().translations(crate::i18n::translations()));
        phone_cfg.environment.os = Os::Ios;
        phone_cfg.environment.idiom = Idiom::Phone;
        phone_cfg.environment.reduce_motion = true;
        phone_cfg.viewport = ViewportSize::new(Points(390.0), Points(700.0));
        let mut phone = Headless::start(phone_cfg).expect("start phone fold bench");
        phone.wait_for("id:merged-pull-requests >> text:/^4 merged$/").expect("phone merged chip");
        phone.press("id:merged-pull-requests").expect("tap merged chip on phone");
        phone.wait_for("id:pull-requests-picker >> text:Fourth merged").expect("phone sheet lists merged PRs");
        assert_eq!(
            phone.screen().sheet_detent("id:pull-requests-picker").unwrap(),
            Some(nsh_core::SheetDetent::Medium)
        );
        phone.press("id:pull-requests-picker >> text:Fourth merged").expect("tap PR row in sheet");
        phone.wait_for_gone("id:pull-requests-picker", Duration::from_secs(2)).expect("sheet closes on pick");
    }

    #[test]
    fn empty_pr_slots_leave_no_trailing_gap_at_the_right_edge_and_multi_repo_viewing_matches_repo() {
        use icebow_client::Update;
        use icebow_proto::{Project, ProjectId};
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::screens::settings::Opener;

        #[component]
        fn AlignmentBench() -> impl IntoElement {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("icebow-running-align-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            let gh = github::Open::new(desk, Opener::new(signal(None)));
            let sid = SessionId("w-align".into());
            let mut s0 = session();
            s0.id = sid.clone();
            s0.tasks = vec![task("t1", "cargo test", TaskState::Running, 1_000)];
            let mut s1 = s0.clone();
            s1.links = vec![GitHubLink {
                kind: GitHubKind::PullRequest,
                number: 10,
                title: "Open PR".into(),
                url: "https://github.com/tacshi/Icebow/pull/10".into(),
                state: "open".into(),
                repo: "tacshi/Icebow".into(),
                ..GitHubLink::default()
            }];
            host.hear_for_test(Update::Sessions(vec![s0]));
            provide_context(desk);
            provide_context(desk.stage());
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let body = move || {
                let s1 = s1.clone();
                view()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("one-open")
                            .on_press(move || host.hear_for_test(Update::Sessions(vec![s1.clone()])))
                            .child(text("one-open")),
                    )
                    .child(view().test_id("strip-host").w_full().flex_row().justify_end().child(running(
                        host,
                        gh,
                        sid.clone(),
                    )))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut cfg = EngineConfig::new(Root::of::<AlignmentBench>().translations(crate::i18n::translations()));
        cfg.environment.os = Os::MacOs;
        cfg.environment.reduce_motion = true;
        cfg.viewport = ViewportSize::new(Points(640.0), Points(320.0));
        let mut app = Headless::start(cfg).expect("start alignment bench");

        // 0 PRs: both PR slots are empty and must not push the background chip left of the right edge.
        app.wait_for("id:in-background").expect("background chip");
        let strip_right = app.screen().layout("id:strip-host").unwrap().unwrap().bounds.right().0;
        let bg_right = app.screen().layout("id:in-background").unwrap().unwrap().bounds.right().0;
        assert!(
            (strip_right - bg_right).abs() < 0.5,
            "empty PR slots must not add trailing gap (strip right {strip_right}, bg right {bg_right})"
        );

        // 1 open PR, 0 merged PRs: the single open PR must sit flush with the right edge.
        app.press("id:one-open").expect("add one open PR");
        app.wait_for("id:open-pull-request").expect("single open PR chip");
        let pr_right = app.screen().layout("id:open-pull-request").unwrap().unwrap().bounds.right().0;
        assert!(
            (strip_right - pr_right).abs() < 0.5,
            "empty merged PR slot must not add trailing gap (strip right {strip_right}, pr right {pr_right})"
        );

        // Multi-repo same PR number: only the repo matching the opened Stage project reports Viewing.
        #[component]
        fn MultiRepoViewingBench() -> impl IntoElement {
            let root = std::env::temp_dir().join(format!("icebow-multirepo-view-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            let gh = github::Open::new(desk, Opener::new(signal(None)));
            let p_lab = Project {
                id: ProjectId("p-lab".into()),
                name: "115Lab".into(),
                path: "/repo/115Lab".into(),
                repository: true,
                branch: Some("main".into()),
                github: true,
                github_repo: Some("tacshi/115Lab".into()),
                forge: None,
                forge_host: None,
                forge_repo: None,
                added_ms: 0,
                logo: None,
                managed: false,
            };
            let p_portkey = Project {
                id: ProjectId("p-portkey".into()),
                name: "Portkey".into(),
                path: "/repo/Portkey".into(),
                repository: true,
                branch: Some("main".into()),
                github: true,
                github_repo: Some("tacshi/Portkey".into()),
                forge: None,
                forge_host: None,
                forge_repo: None,
                added_ms: 0,
                logo: None,
                managed: false,
            };
            let sid = SessionId("w-multi".into());
            let lab_pr = GitHubLink {
                kind: GitHubKind::PullRequest,
                number: 3,
                title: "Lab PR".into(),
                repo: "tacshi/115Lab".into(),
                url: "https://github.com/tacshi/115Lab/pull/3".into(),
                state: "open".into(),
                ..GitHubLink::default()
            };
            let portkey_pr = GitHubLink {
                kind: GitHubKind::PullRequest,
                number: 3,
                title: "Portkey PR".into(),
                repo: "tacshi/Portkey".into(),
                url: "https://github.com/tacshi/Portkey/pull/3".into(),
                state: "open".into(),
                ..GitHubLink::default()
            };
            let mut s = session();
            s.id = sid.clone();
            s.links = vec![lab_pr.clone(), portkey_pr.clone()];
            host.hear_for_test(Update::Projects(vec![p_lab, p_portkey]));
            host.hear_for_test(Update::Sessions(vec![s]));
            let stage = desk.stage();
            stage.open_github_item_in_stage(host, ProjectId("p-portkey".into()), GitHubKind::PullRequest, 3, None);
            assert!(is_viewing_pr(host, Some(stage), &portkey_pr), "matching repo PR #3 is viewing");
            assert!(!is_viewing_pr(host, Some(stage), &lab_pr), "other repo PR #3 must not report viewing");
            provide_context(desk);
            provide_context(stage);
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let body = move || view().flex_1().p_4().justify_end().child(running(host, gh, sid.clone()));
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut multi_cfg =
            EngineConfig::new(Root::of::<MultiRepoViewingBench>().translations(crate::i18n::translations()));
        multi_cfg.environment.os = Os::MacOs;
        multi_cfg.environment.reduce_motion = true;
        multi_cfg.viewport = ViewportSize::new(Points(640.0), Points(420.0));
        let mut multi = Headless::start(multi_cfg).expect("start multi-repo viewing bench");
        multi.wait_for("id:open-pull-requests >> text:/^2 open PRs$/").expect("folded multi-repo chip");
        multi.press("id:open-pull-requests").expect("open multi-repo picker");
        multi.wait_for("id:pull-requests-picker >> text:Portkey PR").expect("Portkey row");
        multi.wait_for("id:pull-requests-picker >> text:Lab PR").expect("115Lab row");
        assert_eq!(
            multi.screen().count("id:pull-requests-picker >> text:/Viewing/").unwrap(),
            1,
            "only the repo matching the opened Stage PR should show Viewing"
        );
    }
}
