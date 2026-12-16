//! Icebow's presence outside its window: its app icon, the menu bar or system tray icon on a
//! computer, and the quota widgets on an iPhone or iPad. The tray and the widgets follow the desk
//! by themselves; the icon is the one people choose, in Settings.

mod app_icon;
mod border;
mod tray;
mod widgets;

use std::time::Duration;

use nsh_core::{prelude::*, time::unix_ms};

use tray::TrayAction;

/// Keeps the tray icon and the widgets showing what the desk holds, and answers the tray's menu.
pub(crate) fn watch(desk: crate::desk::Desk, show: impl Fn() + Copy + 'static) {
    watch_icon(desk);
    watch_tray(desk, show);
    watch_border(desk);
    watch_widgets(desk);
}

/// Whether this system lets Icebow change its app icon, so Settings offers the choice.
pub(crate) fn can_change_icon() -> bool {
    app_icon::can_change()
}

/// Full-bleed Polar icon SVG markup for rendering a swatch in Settings.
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
    effect(move || {
        let host = desk.current();
        let Some(settings) = host.settings() else { return };
        let host_name = host.host_name().unwrap_or_default();
        let snapshot = widgets::snapshot_from(&host_name, &settings, unix_ms().max(0.0) as u64);
        widgets::sync(&snapshot);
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
            tick.update(|n| *n = n.wrapping_add(1));
        }
    });
    effect(move || {
        let _ = tick.get();
        let visible = desk.prefs().tray_icon();
        let own = desk.own();
        let primary = own.unwrap_or_else(|| desk.current());
        let connected = primary.connected();
        let host_name = primary.host_name().unwrap_or_default();
        let settings = primary.settings();
        let mut sessions = Vec::new();
        for host in desk.hosts() {
            let home = host.place().home().to_path_buf();
            for session in host.sessions() {
                sessions.push((home.clone(), session));
            }
        }
        let state =
            tray::compute_state(visible, &host_name, connected, own.is_some(), settings.as_ref(), &sessions, unix_ms());
        tray::update(state);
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
                    TrayAction::Quit => tray::quit_app(),
                }
            }
        });
    }
}
