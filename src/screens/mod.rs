use crate::i18n::tr_string;
mod activity;
mod canvas;
mod github;
mod looking;
mod notices;
mod palette;
mod panels;
mod preview;
mod sessions;
mod settings;
mod simulator;
mod stage;
mod terminal;
mod tray;

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
pub(crate) use notices::hear as hear_notices;
pub(crate) use sessions::sessions;

pub(crate) fn start_with(show: impl Fn() + Copy + 'static, options: crate::StartOptions) -> crate::desk::Desk {
    crate::terminal::emulator::provide_for_host_shells();
    let desk = crate::desk::Desk::start_with(options);
    crate::ui::tell_projects_apart(move || desk.hosts().iter().flat_map(crate::host::Host::project_names).collect());
    crate::ui::show_project_logos(move || desk.hosts().iter().flat_map(crate::host::Host::project_logos).collect());
    notices::watch(desk, show);
    crate::presence::watch(desk, show);
    crate::updates::start(desk.prefs());
    desk
}

/// Resolved schedule provenance for a session started by a schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct ScheduleOrigin {
    pub id: nsh_core::prelude::SharedString,
    pub title: nsh_core::prelude::SharedString,
    pub cadence: Option<nsh_core::prelude::SharedString>,
    pub plugin: Option<crate::ui::PluginOrigin>,
}

fn resolve_plugin_origin(host: crate::host::Host, plugin_id: &str) -> crate::ui::PluginOrigin {
    let (emblem, name) = host
        .with_plugin(plugin_id, |p| (crate::ui::Emblem::of_plugin(p), crate::ui::Emblem::plugin_display_name(p)))
        .unwrap_or_else(|| {
            (
                crate::ui::Emblem::Glyph(crate::ui::Icon::Plugin),
                nsh_core::prelude::SharedString::from(icebow_proto::plugin_short_name(plugin_id)),
            )
        });
    crate::ui::PluginOrigin { name, emblem }
}

fn with_host_schedule<R>(host: crate::host::Host, id: &str, f: impl FnOnce(&icebow_proto::Schedule) -> R) -> Option<R> {
    if id.is_empty() {
        return None;
    }
    host.with_settings(|settings| {
        let live = settings?.schedules.as_ref()?.iter().find(|one| one.id == id)?;
        Some(f(live))
    })
}

/// Resolves structured schedule provenance for a scheduled session, falling back to the host's
/// live schedule list only for older un-enriched sessions whose `when` snapshot is absent.
pub(in crate::screens) fn schedule_origin(
    host: crate::host::Host,
    session: &icebow_proto::SessionSummary,
) -> Option<ScheduleOrigin> {
    if !session.is_scheduled() {
        return None;
    }
    let meta = session.schedule.as_ref();
    let id = meta.map(|m| m.id.as_str()).unwrap_or_default();
    // Complete sessions (new or v10-migrated) carry `when`; only older un-enriched sessions lack
    // it and need a borrow-only lookup in `host.with_settings(...)`.
    let needs_live = meta.is_some_and(|m| m.when.is_none() && !m.id.is_empty());
    let (live_title, live_cadence, live_plugin) = if needs_live {
        with_host_schedule(host, id, |live| {
            let title = (!live.title.trim().is_empty()).then(|| live.title.trim().to_owned());
            let cadence = (!matches!(live.when, icebow_proto::When::Unknown))
                .then(|| nsh_core::prelude::SharedString::from(settings::schedule_cadence(&live.when)));
            let plugin = live
                .plugin
                .as_ref()
                .map(|k| k.plugin.as_str())
                .filter(|pid| icebow_proto::valid_plugin_id(pid))
                .map(str::to_owned);
            (title, cadence, plugin)
        })
        .unwrap_or((None, None, None))
    } else {
        (None, None, None)
    };
    let title = meta
        .map(|m| m.title.trim())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or(live_title)
        .unwrap_or_else(|| session.clean_title().to_owned());
    let cadence = meta
        .and_then(|m| m.when.as_ref())
        .filter(|w| !matches!(w, icebow_proto::When::Unknown))
        .map(|w| nsh_core::prelude::SharedString::from(settings::schedule_cadence(w)))
        .or(live_cadence);
    let plugin_id = meta
        .and_then(|m| m.plugin.as_deref())
        .filter(|pid| icebow_proto::valid_plugin_id(pid))
        .or(live_plugin.as_deref());
    let plugin = plugin_id.map(|pid| resolve_plugin_origin(host, pid));
    Some(ScheduleOrigin {
        id: nsh_core::prelude::SharedString::from(id.to_owned()),
        title: nsh_core::prelude::SharedString::from(title),
        cadence,
        plugin,
    })
}

/// Resolves the originating plugin's display name and emblem for a plugin-started session (or a
/// plugin-managed scheduled session), working both before and after the session's title is
/// auto-renamed.
pub(in crate::screens) fn plugin_origin(
    host: crate::host::Host,
    session: &icebow_proto::SessionSummary,
) -> Option<crate::ui::PluginOrigin> {
    if let Some(plugin_id) = icebow_proto::session_plugin_origin(session) {
        return Some(resolve_plugin_origin(host, plugin_id));
    }
    // Only older un-enriched scheduled sessions (missing `when`) need to consult the host's live
    // schedule list to discover whether a plugin owns the schedule.
    let sched = session.schedule.as_ref().filter(|s| s.when.is_none() && !s.id.is_empty())?;
    let plugin_id = with_host_schedule(host, &sched.id, |live| {
        let keeper = live.plugin.as_ref()?;
        icebow_proto::valid_plugin_id(&keeper.plugin).then(|| keeper.plugin.clone())
    })
    .flatten()?;
    Some(resolve_plugin_origin(host, &plugin_id))
}

/// Maps a Rex host's icon name to an Icebow vector icon. The name is either one of Icebow's own
/// (`"computer"`, `"cloud"`, `"rex"`) or the SF Symbol Rex keeps for the host in `hosts.list`
/// (`"globe"`, `"server.rack"`, `"cloud"`, `"macbook"`, `"macmini"`, `"macstudio"`,
/// `"desktopcomputer"`).
pub(in crate::screens) fn rex_host_icon(name: Option<&str>) -> crate::ui::Icon {
    use crate::ui::Icon;
    let name = name.unwrap_or_default().trim().to_ascii_lowercase();
    let base = name.strip_suffix(".fill").unwrap_or(&name);
    if base == "cloud" || base.starts_with("cloud.") {
        Icon::Cloud
    } else if base == "globe" || base.starts_with("globe.") {
        Icon::Globe
    } else if base == "server" || base.starts_with("server.") || base == "xserve" {
        Icon::Server
    } else if base == "laptop"
        || base == "laptopcomputer"
        || base.starts_with("laptopcomputer.")
        || base == "macbook"
        || base.starts_with("macbook.")
    {
        Icon::Laptop
    } else if base == "macmini" || base.starts_with("macmini.") || base == "mac.mini" || base == "mac-mini" {
        Icon::MacMini
    } else if base == "macstudio" || base.starts_with("macstudio.") || base == "mac.studio" || base == "mac-studio" {
        Icon::MacStudio
    } else if matches!(base, "computer" | "desktop" | "desktopcomputer" | "display" | "mac" | "pc")
        || base.starts_with("desktopcomputer.")
    {
        Icon::Computer
    } else {
        Icon::Rex
    }
}

/// Pure presentation resolver for one Rex server on an Icebow computer.
///
/// When the Rex server runs on the same physical machine as the Icebow host (via `is_local`, a
/// machine-local transport, or a Tailscale hostname matching that machine) and still carries an
/// automatic/Tailscale/machine label:
/// - Desktop local host (`!elsewhere`): displays `"This Mac"` / `"This PC"` / `"This computer"`.
/// - Mobile or remote paired computer (`elsewhere`): displays the real computer name (e.g. `"RockyMac"`).
///
/// Also promotes an unset icon (`None`) to `Some("computer")` for local machine Rex servers so
/// they render with the computer glyph rather than the generic Rex logo.
#[allow(clippy::too_many_arguments)]
pub(in crate::screens) fn resolve_rex_host_presentation(
    elsewhere: bool,
    computer_display: &str,
    machine_names: &[&str],
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    let is_local = reported_local
        || icebow_proto::rex_endpoint_is_local(raw_endpoint)
        || (discovered_from.is_none() && icebow_proto::rex_endpoint_matches_machine(raw_endpoint, machine_names));
    if !is_local {
        return (raw_label.to_owned(), raw_icon.map(ToOwned::to_owned), false);
    }
    let clean_computer = computer_display.trim();
    let usable_computer = !clean_computer.is_empty()
        && (!elsewhere || !clean_computer.eq_ignore_ascii_case(&tr_string("settings.workspace.your_host")));
    let display_label = if usable_computer
        && icebow_proto::rex_label_is_default_for_local_machine(raw_label, raw_endpoint, machine_names)
    {
        clean_computer.to_owned()
    } else {
        raw_label.to_owned()
    };
    let effective_icon = raw_icon
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("rex"))
        .map(ToOwned::to_owned)
        .or_else(|| Some("computer".to_owned()));
    (display_label, effective_icon, true)
}

/// What `host` is called here, and every name the address of a Rex server on it may carry.
fn host_machine_names(host: crate::host::Host) -> (String, Vec<String>) {
    let mut names = Vec::with_capacity(5);
    let mut push = |s: String| {
        let t = s.trim();
        if !t.is_empty() && !names.iter().any(|n: &String| n.eq_ignore_ascii_case(t)) {
            names.push(t.to_owned());
        }
    };
    let settings = host.settings();
    push(host.called().to_string());
    if let Some(ref s) = settings {
        push(s.name.clone());
        if let Some(ref dns) = s.tailscale.dns_name {
            push(dns.clone());
        }
        if let Some(ref emb) = s.tailscale.embedded {
            if let Some(ref h) = emb.hostname {
                push(h.clone());
            }
            if let Some(ref dns) = emb.dns_name {
                push(dns.clone());
            }
        }
    }
    let computer_display = if host.elsewhere() {
        host.host_name()
            .map(|n| n.to_string())
            .filter(|n| !n.trim().is_empty())
            .or_else(|| settings.as_ref().map(|s| s.name.clone()).filter(|n| !n.trim().is_empty()))
            .unwrap_or_default()
    } else {
        host.computer_name().to_string()
    };
    (computer_display, names)
}

/// What a computer reports of a Rex server it is connected to.
#[derive(Clone, Copy)]
pub(in crate::screens) struct ReportedRex<'a> {
    endpoint: &'a str,
    label: &'a str,
    icon: Option<&'a str>,
    discovered_from: Option<&'a str>,
    server_id: Option<&'a str>,
    is_local: bool,
}

impl<'a> From<&'a icebow_proto::RexHostDetail> for ReportedRex<'a> {
    fn from(detail: &'a icebow_proto::RexHostDetail) -> Self {
        Self {
            endpoint: &detail.host,
            label: &detail.label,
            icon: detail.icon.as_deref(),
            discovered_from: detail.discovered_from.as_deref(),
            server_id: detail.server_host_id.as_deref(),
            is_local: detail.is_local,
        }
    }
}

impl<'a> From<&'a icebow_proto::RexHostStatus> for ReportedRex<'a> {
    fn from(status: &'a icebow_proto::RexHostStatus) -> Self {
        Self {
            endpoint: &status.host,
            label: &status.label,
            icon: status.icon.as_deref(),
            discovered_from: status.discovered_from.as_deref(),
            server_id: status.server_host_id.as_deref(),
            is_local: status.is_local,
        }
    }
}

/// The name and icon to show for a Rex server `host` is connected to, and which computer of `desk`
/// it runs on, if any.
///
/// One that runs on another computer of `desk` goes by that computer's name, as it does there:
/// `rockymac-rex` reached from a PC is `RockyMac`. Which computer that is, the one that reports the
/// same server as its own knows best; else the server's address names it.
pub(in crate::screens) fn rex_host_presentation<'a>(
    desk: crate::desk::Desk,
    host: crate::host::Host,
    server: impl Into<ReportedRex<'a>>,
) -> (String, Option<String>, Option<crate::host::Host>) {
    let server = server.into();
    let as_run_by = |computer: crate::host::Host, discovered_from: Option<&str>, reported_local: bool| {
        let (computer_display, names) = host_machine_names(computer);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        resolve_rex_host_presentation(
            computer.elsewhere(),
            &computer_display,
            &refs,
            server.endpoint,
            server.label,
            server.icon,
            discovered_from,
            reported_local,
        )
    };
    let (label, icon, runs_here) = as_run_by(host, server.discovered_from, server.is_local);
    if runs_here {
        return (label, icon, Some(host));
    }
    let reports_it_as_own = |computer: &crate::host::Host| {
        server.server_id.is_some_and(|id| {
            computer.rex_statuses().iter().any(|own| own.is_local && own.server_host_id.as_deref() == Some(id))
        })
    };
    let others: Vec<_> = desk.hosts().into_iter().filter(|other| *other != host).collect();
    // How `host` came to know the server decides whether it counts as its own, not whose name it has.
    let there = match others.iter().copied().find(reports_it_as_own) {
        Some(other) => Some((other, as_run_by(other, None, true))),
        None => others
            .into_iter()
            .map(|other| (other, as_run_by(other, None, false)))
            .find(|(_, (_, _, runs_there))| *runs_there),
    };
    match there {
        Some((other, (label, icon, _))) => (label, icon, Some(other)),
        None => (label, icon, None),
    }
}

pub(in crate::screens) fn rex_host_presentation_untracked<'a>(
    desk: crate::desk::Desk,
    host: crate::host::Host,
    server: impl Into<ReportedRex<'a>>,
) -> (String, Option<String>, Option<crate::host::Host>) {
    nsh_core::prelude::untracked(|| rex_host_presentation(desk, host, server))
}
