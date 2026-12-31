//! Desktop client plugin host: synchronizes first-party desktop plugins (starting with
//! `tv-remote`) against the host daemon's enabled plugin list & config, and mounts plugin UI
//! slots cleanly into core screens.

pub(crate) mod actions;
mod audio;
pub(crate) mod speech;
pub(crate) mod tv_remote;

use std::path::Path;

use icebow_proto::PluginSummary;
use nsh_core::prelude::*;

use crate::{
    host::Host,
    keybindings::{ActionId, Keybindings},
};

use self::{
    audio::Sounds,
    tv_remote::{RemoteButtons, TV_REMOTE_PLUGIN_ID, TvRemoteConfig, TvRemotePlugin},
};

/// Reactive, `Copy` handle managing desktop client plugins attached to a [`Desk`].
#[derive(Clone, Copy)]
pub(crate) struct DesktopPlugins {
    kb: Keybindings,
    tv_remote: TvRemotePlugin,
    sounds: Sounds,
}

impl DesktopPlugins {
    /// `home` is the app's own folder.
    pub(crate) fn new(kb: Keybindings, home: &Path) -> Self {
        Self { kb, tv_remote: TvRemotePlugin::new(kb), sounds: Sounds::new(home.join("sounds")) }
    }

    #[cfg(test)]
    pub(crate) fn tv_remote(self) -> TvRemotePlugin {
        self.tv_remote
    }

    /// Watches host plugin state via `active_host`, syncing `tv-remote` lifecycle and config, and
    /// plays what the plugins of all `hosts` ask for.
    pub(crate) fn watch(
        self,
        active_host: impl Fn() -> Option<Host> + 'static,
        hosts: impl Fn() -> Vec<Host> + 'static,
    ) {
        self.sounds.watch(hosts);
        effect(move || {
            let Some(host) = active_host() else {
                self.tv_remote.set_active(false, TvRemoteConfig::default());
                return;
            };
            let Some(settings) = host.settings() else {
                return;
            };
            self.sync_plugins(&settings.plugins);
        });
    }

    fn sync_plugins(self, plugins: &[PluginSummary]) {
        let installed = plugins.iter().find(|p| p.id == TV_REMOTE_PLUGIN_ID);
        match installed {
            Some(summary) if summary.enabled => {
                let cfg = TvRemoteConfig::from_plugin_values(&summary.config_values);
                self.tv_remote.set_active(true, cfg);
            }
            _ => {
                self.tv_remote.set_active(false, TvRemoteConfig::default());
            }
        }
    }

    /// Registers plugin-owned global actions (such as toggling the TV Remote Guide overlay).
    pub(crate) fn register_actions(self) {
        self.kb.register_action(ActionId::NavGuide, move || {
            if !self.tv_remote.is_enabled() {
                return false;
            }
            self.tv_remote.toggle_hud();
            true
        });
    }

    /// Whether any desktop plugin currently has a modal/cheat-sheet overlay open.
    pub(crate) fn has_open_overlay(self) -> bool {
        self.tv_remote.hud_open()
    }

    /// Dismisses any open desktop plugin overlay, returning `true` if one was closed.
    pub(crate) fn dismiss_overlay(self) -> bool {
        if self.tv_remote.hud_open() {
            self.tv_remote.set_hud_open(false);
            return true;
        }
        false
    }

    /// The buttons of the remote in use, as its hints name them.
    pub(crate) fn remote_buttons(self) -> RemoteButtons {
        self.tv_remote.buttons()
    }

    /// The button of the remote in use that settles a session now, as its hints name it.
    pub(crate) fn remote_settles_with(self) -> Option<SharedString> {
        self.tv_remote.settles_with()
    }

    /// Top-bar widgets contributed by active desktop plugins.
    pub(crate) fn top_bar_widgets(
        self,
        is_new_session: impl Fn() -> bool + Copy + 'static,
        stage_open: impl Fn() -> bool + Copy + 'static,
        on_cycle_mode: impl Fn() + Copy + 'static,
    ) -> impl IntoElement {
        tv_remote::ui::remote_mode_pill(self.tv_remote, is_new_session, stage_open, on_cycle_mode)
    }

    /// Slim docked strips below the top bar contributed by active desktop plugins.
    pub(crate) fn docked_strips(self, is_new_session: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
        tv_remote::ui::remote_mode_hint_strip(self.tv_remote, is_new_session)
    }

    /// Full-window cover overlays contributed by active desktop plugins.
    pub(crate) fn cover_overlays(
        self,
        ways_over: impl Fn() -> bool + Copy + 'static,
        is_new_session: impl Fn() -> bool + Copy + 'static,
    ) -> impl IntoElement {
        let strip = move || tv_remote::ui::remote_hint_strip_room(self.tv_remote, is_new_session);
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone)
            .child(tv_remote::ui::remote_hud_overlay(self.tv_remote))
            .child(when(move || !ways_over(), move || tv_remote::ui::remote_connected_banner(self.tv_remote)))
            .child(self.sounds.playing(strip))
    }

    /// Extra status rows rendered inside Settings -> Shortcuts for active desktop plugins.
    pub(crate) fn shortcuts_status_rows(self, on_clear_recording: impl Fn() + Copy + 'static) -> impl IntoElement {
        tv_remote::ui::shortcuts_status_row(self.tv_remote, on_clear_recording)
    }
}
