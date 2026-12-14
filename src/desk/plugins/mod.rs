//! Desktop client plugin host: synchronizes first-party desktop plugins (starting with
//! `tv-remote`) against the host daemon's enabled plugin list & config, handles one-time legacy
//! config migration, and mounts plugin UI slots cleanly into core screens.

pub(crate) mod tv_remote;

use alton_proto::{Call, PluginSummary};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::{
    host::Host,
    keybindings::{ActionId, Keybindings},
};

use self::tv_remote::{TV_REMOTE_PLUGIN_ID, TvRemoteConfig, TvRemotePlugin};

/// Reactive, `Copy` handle managing desktop client plugins attached to a [`Desk`].
#[derive(Clone, Copy)]
pub(crate) struct DesktopPlugins {
    kb: Keybindings,
    tv_remote: TvRemotePlugin,
    migration_in_flight: Stored<bool>,
}

impl DesktopPlugins {
    pub(crate) fn new(kb: Keybindings) -> Self {
        Self { kb, tv_remote: TvRemotePlugin::new(kb), migration_in_flight: stored(false) }
    }

    #[cfg(test)]
    pub(crate) fn tv_remote(self) -> TvRemotePlugin {
        self.tv_remote
    }

    /// Watches host plugin state via `active_host`, syncing `tv-remote` lifecycle/config and
    /// performing one-time auto-migration for existing pre-plugin TV Remote users.
    pub(crate) fn watch(self, active_host: impl Fn() -> Option<Host> + 'static) {
        effect(move || {
            let Some(host) = active_host() else {
                self.tv_remote.set_active(false, TvRemoteConfig::default());
                return;
            };
            let Some(settings) = host.settings() else {
                return;
            };
            self.sync_plugins(host, &settings.plugins);
        });
    }

    fn sync_plugins(self, host: Host, plugins: &[PluginSummary]) {
        let installed = plugins.iter().find(|p| p.id == TV_REMOTE_PLUGIN_ID);

        if let Some(legacy) = self.kb.pending_tv_remote_migration() {
            match installed {
                None => {
                    let already_sent = self.migration_in_flight.with(|flag| {
                        let prev = *flag;
                        *flag = true;
                        prev
                    });
                    if !already_sent {
                        host.command(Call::InstallBuiltInPlugin { plugin: TV_REMOTE_PLUGIN_ID.to_owned() });
                    }
                    // Keep waiting until the host reports the installed plugin so we can apply
                    // legacy config overrides before marking migration complete.
                    return;
                }
                Some(summary) => {
                    if !summary.enabled {
                        host.command(Call::SetPluginEnabled { plugin: TV_REMOTE_PLUGIN_ID.to_owned(), enabled: true });
                    }
                    if let Some(exclusive) = legacy.exclusive_capture {
                        host.command(Call::SetPluginConfig {
                            plugin: TV_REMOTE_PLUGIN_ID.to_owned(),
                            key: "exclusive_capture".to_owned(),
                            value: Value::Bool(exclusive),
                        });
                    }
                    if let Some(voice) = legacy.voice_release {
                        host.command(Call::SetPluginConfig {
                            plugin: TV_REMOTE_PLUGIN_ID.to_owned(),
                            key: "voice_release".to_owned(),
                            value: Value::String(voice),
                        });
                    }
                    if let Some(bg) = legacy.background_mode {
                        host.command(Call::SetPluginConfig {
                            plugin: TV_REMOTE_PLUGIN_ID.to_owned(),
                            key: "background_mode".to_owned(),
                            value: Value::String(bg),
                        });
                    }
                    self.kb.mark_tv_remote_migrated();
                    self.migration_in_flight.replace(false);
                }
            }
        }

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
    pub(crate) fn cover_overlays(self, ways_over: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::BoxNone)
            .child(tv_remote::ui::remote_hud_overlay(self.tv_remote))
            .child(when(move || !ways_over(), move || tv_remote::ui::remote_connected_banner(self.tv_remote)))
    }

    /// Extra status rows rendered inside Settings -> Shortcuts for active desktop plugins.
    pub(crate) fn shortcuts_status_rows(self, on_clear_recording: impl Fn() + Copy + 'static) -> impl IntoElement {
        tv_remote::ui::shortcuts_status_row(self.tv_remote, on_clear_recording)
    }
}
