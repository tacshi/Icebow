//! Icebow's presence outside its window: its app icon, the menu bar or system tray icon on a
//! computer, and the quota widgets on an iPhone or iPad. The tray and the widgets follow the desk
//! by themselves; the icon is the one people choose, in Settings.

mod app_icon;
mod border;
mod dock;
mod tray;
mod widgets;

use std::time::Duration;

use nsh_core::{element::desktop::set_dock_menu, platform::Os, prelude::*, time::unix_ms};

use tray::TrayAction;
#[cfg(test)]
pub(crate) use tray::TrayLabels;

/// Keeps the tray icon, Dock menu, and widgets showing what the desk holds, and answers their menus.
pub(crate) fn watch(desk: crate::desk::Desk, show: impl Fn() + Copy + 'static) {
    watch_icon(desk);
    watch_tray(desk, show);
    watch_dock(desk, show);
    watch_border(desk);
    watch_widgets(desk);
}

/// Whether this system lets Icebow change its app icon, so Settings offers the choice.
pub(crate) fn can_change_icon() -> bool {
    app_icon::can_change()
}

/// The icon as full-bleed SVG markup, for rendering a swatch in Settings.
pub(crate) fn icon_svg(icon: crate::prefs::AppIcon) -> String {
    app_icon::swatch_svg(icon)
}

fn watch_icon(desk: crate::desk::Desk) {
    let shown = std::cell::Cell::new(None);
    effect(move || {
        let icon = desk.prefs().icon();
        if shown.replace(Some(icon)) != Some(icon) {
            app_icon::show(icon);
        }
    });
}

fn watch_border(desk: crate::desk::Desk) {
    if !cfg!(any(target_os = "macos", windows)) || !is_desktop() {
        return;
    }
    let shown = std::cell::Cell::new(None);
    effect(move || {
        let mode = desk.own().and_then(|host| border::BorderMode::from_activity(&host.activity()));
        if shown.replace(mode) != mode {
            border::update(mode);
        }
    });
}

fn watch_widgets(desk: crate::desk::Desk) {
    if !cfg!(target_os = "ios") {
        return;
    }
    /// Relaxed heartbeat so "updated X ago" stays fresh when quotas haven't changed without
    /// waking WidgetKit every minute.
    const WIDGET_HEARTBEAT_MS: u64 = 15 * 60_000;
    let owner = Owner::current();
    let last_synced = stored(None::<widgets::QuotaSnapshot>);
    let pending_write = stored(None::<widgets::QuotaSnapshot>);
    let writing = stored(false);
    effect(move || {
        let current = desk.current();
        let hosts: Vec<_> = desk.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        // Read every host so changes to any of their settings rerun this effect.
        let mut any_settings = false;
        for host in &hosts {
            any_settings |= host.with_settings(|s| s.is_some());
        }
        if !any_settings {
            return;
        }
        let connected_hosts: Vec<_> = hosts.iter().copied().filter(|h| h.connected()).collect();
        let connected = !connected_hosts.is_empty();
        let host_name = match connected_hosts.as_slice() {
            [only] => only.host_name().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| only.computer_name()),
            [] => current.host_name().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| current.computer_name()),
            many => SharedString::from(format!("{} computers", many.len())),
        };
        let agents = desk.fleet_quota_offers();
        let app_icon = desk.prefs().icon();
        let sessions: Vec<_> = desk.sessions().into_iter().map(|listed| listed.session).collect();
        let snapshot = widgets::snapshot_from_agents(
            &host_name,
            &agents,
            widgets::WidgetContext { connected, app_icon: app_icon.key(), sessions: &sessions },
            unix_ms().max(0.0) as u64,
        );
        let unchanged = last_synced.with(|prev| {
            prev.as_ref().is_some_and(|prev| {
                prev.same_content(&snapshot)
                    && snapshot.updated_ms.saturating_sub(prev.updated_ms) < WIDGET_HEARTBEAT_MS
            })
        });
        if unchanged {
            return;
        }
        last_synced.replace(Some(snapshot.clone()));
        pending_write.replace(Some(snapshot));
        if writing.replace(true) {
            return;
        }
        struct ResetWriting(Stored<bool>);
        impl Drop for ResetWriting {
            fn drop(&mut self) {
                let _ = self.0.try_with(|w| *w = false);
            }
        }
        owner.run(|| {
            drop(spawn(async move {
                let _reset = ResetWriting(writing);
                while let Some(next) = pending_write.try_with(Option::take).flatten() {
                    let _ = icebow_ground::off_thread(move || widgets::sync(&next)).await;
                }
            }));
        });
    });
}

fn gather_tray_state_with_limit(
    desk: crate::desk::Desk,
    visible: bool,
    max_sessions: usize,
    agents: &[icebow_proto::AgentOffer],
) -> tray::TrayState {
    let own = desk.own();
    let primary = own.unwrap_or_else(|| desk.current());
    let hosts = desk.hosts();
    let connected = primary.connected() || hosts.iter().any(|h| h.elsewhere() && h.connected());
    let host_name = primary.host_name().unwrap_or_default();
    let (keep_awake, keep_display_awake) =
        primary.with_settings(|s| s.map(|s| (s.keep_awake, s.keep_display_awake)).unwrap_or_default());
    let mut sessions = Vec::new();
    for host in hosts {
        let home = host.with_home(std::path::Path::to_path_buf);
        host.with_sessions_structural(|list| {
            for session in list {
                if tray::is_relevant(session) {
                    sessions.push((home.clone(), session.clone()));
                }
            }
        });
    }
    tray::compute_state_with_agents(
        visible,
        &host_name,
        connected,
        own.is_some(),
        keep_awake,
        keep_display_awake,
        agents,
        &sessions,
        unix_ms(),
        max_sessions,
    )
}

fn watch_dock(desk: crate::desk::Desk, show: impl Fn() + Copy + 'static) {
    if os() != Os::MacOs || !is_desktop() {
        return;
    }
    let quota_offers = computed(move || desk.fleet_quota_offers());
    let snapshot = computed(move || {
        let _ = desk.prefs().language();
        let _ = locale();
        quota_offers.with(|agents| {
            dock::DockSnapshot::from_tray(&gather_tray_state_with_limit(desk, true, dock::MAX_DOCK_SESSIONS, agents))
        })
    });
    effect(move || {
        let _ = desk.prefs().language();
        let _ = locale();
        let current = snapshot.get();
        let items = dock::build_menu(&current, move |action| match action {
            dock::DockAction::OpenSession { host_home, id } => {
                tray::activate_app();
                show();
                desk.open(&host_home, &id);
            }
            dock::DockAction::NewSession => {
                tray::activate_app();
                show();
                desk.go_home();
            }
            dock::DockAction::SetKeepAwake(mode) => {
                if let Some(own) = desk.own() {
                    own.set("keep_awake", mode.as_str());
                }
            }
            dock::DockAction::SetKeepDisplayAwake(on) => {
                if let Some(own) = desk.own() {
                    own.set("keep_display_awake", if on { "true" } else { "false" });
                }
            }
            dock::DockAction::OpenSettings => {
                tray::activate_app();
                show();
                desk.request_settings(None);
            }
        });
        set_dock_menu(items);
    });
}

fn watch_tray(desk: crate::desk::Desk, show: impl Fn() + Copy + 'static) {
    if !cfg!(any(target_os = "macos", windows)) || !is_desktop() {
        return;
    }
    let tick = signal(0_u64);
    spawn(async move {
        loop {
            timer(Duration::from_secs(60)).await;
            if untracked(|| desk.prefs().tray_icon()) {
                tick.update(|n| *n = n.wrapping_add(1));
            }
        }
    });
    let quota_offers = computed(move || desk.fleet_quota_offers());
    effect(move || {
        let visible = desk.prefs().tray_icon();
        if !visible {
            tray::update(untracked(|| gather_tray_state_with_limit(desk, false, 0, &[])));
            return;
        }
        let _ = tick.get();
        let _ = desk.prefs().language();
        let _ = locale();
        quota_offers.with(|agents| {
            tray::update(gather_tray_state_with_limit(desk, visible, tray::MAX_MENU_SESSIONS, agents));
        });
    });
    if let Some(mut actions) = tray::take_actions() {
        spawn(async move {
            while let Some(action) = actions.recv().await {
                match action {
                    TrayAction::OpenApp => {
                        tray::activate_app();
                        show();
                    }
                    TrayAction::OpenSession { host_home, id } => {
                        tray::activate_app();
                        show();
                        desk.open(&host_home, &id);
                    }
                    TrayAction::NewSession => {
                        tray::activate_app();
                        show();
                        desk.go_home();
                    }
                    TrayAction::OpenSettings { section } => {
                        tray::activate_app();
                        show();
                        desk.request_settings(section);
                    }
                    TrayAction::SetKeepAwake(mode) => {
                        if let Some(own) = desk.own() {
                            own.set("keep_awake", mode.as_str());
                        }
                    }
                    TrayAction::SetKeepDisplayAwake(on) => {
                        if let Some(own) = desk.own() {
                            own.set("keep_display_awake", if on { "true" } else { "false" });
                        }
                    }
                    TrayAction::Quit => tray::quit_app(),
                }
            }
        });
    }
}
