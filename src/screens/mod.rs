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
#[cfg(test)]
pub(crate) use terminal::emulators as terminal_emulators;

pub(crate) fn start_with(show: impl Fn() + Copy + 'static, options: crate::StartOptions) -> crate::desk::Desk {
    terminal::emulators();
    let desk = crate::desk::Desk::start_with(options);
    crate::ui::tell_projects_apart(move || desk.hosts().iter().flat_map(crate::host::Host::project_names).collect());
    crate::ui::show_project_logos(move || desk.hosts().iter().flat_map(crate::host::Host::project_logos).collect());
    notices::watch(desk, show);
    crate::presence::watch(desk, show);
    crate::updates::start(desk.prefs());
    desk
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

/// The name and icon to show for a Rex server `host` is connected to, and whether it runs on `host`.
///
/// One that runs on another computer of `desk` goes by that computer's name, as it does there:
/// `rockymac-rex` reached from a PC is `RockyMac`.
pub(in crate::screens) fn rex_host_presentation(
    desk: crate::desk::Desk,
    host: crate::host::Host,
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    let as_run_by = |computer: crate::host::Host, discovered_from: Option<&str>, reported_local: bool| {
        let (computer_display, names) = host_machine_names(computer);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        resolve_rex_host_presentation(
            computer.elsewhere(),
            &computer_display,
            &refs,
            raw_endpoint,
            raw_label,
            raw_icon,
            discovered_from,
            reported_local,
        )
    };
    let here = as_run_by(host, discovered_from, reported_local);
    if here.2 {
        return here;
    }
    desk.hosts()
        .into_iter()
        .filter(|other| *other != host)
        .map(|other| as_run_by(other, None, false))
        .find(|(_, _, runs_there)| *runs_there)
        .map_or(here, |(label, icon, _)| (label, icon, false))
}

pub(in crate::screens) fn rex_host_presentation_untracked(
    desk: crate::desk::Desk,
    host: crate::host::Host,
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    nsh_core::prelude::untracked(|| {
        rex_host_presentation(desk, host, raw_endpoint, raw_label, raw_icon, discovered_from, reported_local)
    })
}
