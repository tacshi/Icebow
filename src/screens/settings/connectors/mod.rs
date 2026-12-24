//! Settings → Connectors: unified, synced account catalog across all paired computers.
//!
//! Non-secret connection metadata and deletion tombstones sync via `SharedConfig` LWW rules.
//! Sign-in keys and OAuth tokens stay strictly inside each host's OS Keychain (`SecretVault`) and
//! relay in memory over encrypted `icebow/2` when paired hosts are online together.

use std::{collections::BTreeSet, rc::Rc, time::Duration};

use icebow_proto::{Call, ConnectorAccountSummary, ConnectorStatus, ForgeCliStatus, ForgeKind, StartedConnectorAuth};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    sync,
    workspace::{Open, offline_sync_note},
};
use crate::{
    desk::Desk,
    host::off_thread,
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    ui::{
        Icon, Ink, NavFocusable, ProviderLogo, Size, Type, Variant, button, glyph_tile, group_of, icon,
        icon_text_button, ink, label, note, provider_tile, rule_inset, settings_input, spaced, tile_row,
    },
};

mod catalog;
mod connect;
mod fleet;
mod manage;

use super::sync::{primary_connected_host, primary_host};
pub(super) use catalog::provider_display_name;
use catalog::{
    api_key_url, default_host_for_forge, default_scopes_for_provider, forge_for_provider, forge_label, forge_logo,
    logo_tile, oauth_supported, parse_oauth_callback_input, plain_scope_summary, provider_logo,
};
use connect::{add_modal, connect_forge_modal, connect_oauth_modal, custom_modal, github_modal};
pub(super) use fleet::{MergedAccount, merged_accounts, refresh_primary_forge_clis};
use fleet::{
    failed_sign_in, github_enabled, merged_apps, merged_forges, plugin_forge_for_provider, provider_ready,
    set_github_enabled_all, waiting_text,
};
use manage::{manage_forge_modal, manage_oauth_modal};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Modal {
    Add,
    GitHub,
    ConnectForge { kind: ForgeKind, self_hosted: bool },
    ConnectOAuth { provider: String },
    Custom,
    ManageForge { kind: ForgeKind, host: String },
    ManageOAuth { id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BadgeTone {
    Live,
    Attention,
    Muted,
}

type ColorFn = fn() -> AdaptiveColor;

fn status_badge(tone: BadgeTone, text: SharedString) -> View {
    let (bg, fg): (ColorFn, ColorFn) = match tone {
        BadgeTone::Live => (|| ink(Ink::LiveWash), || ink(Ink::Live)),
        BadgeTone::Attention => (|| ink(Ink::AttentionWash), || ink(Ink::AttentionText)),
        BadgeTone::Muted => (|| theme().muted, || theme().muted_foreground),
    };
    view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .child(when(move || tone == BadgeTone::Live, move || icon(Icon::Check, 12.0)))
        .child(label(text, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

struct NavRowSpec {
    lead: View,
    title: SharedString,
    subtitle: SharedString,
    badge: Option<(BadgeTone, SharedString)>,
    spoken: String,
    test_id: String,
    focus: u16,
    in_dialog: bool,
}

/// A whole-row button: tile, name, one line of detail, an optional exception badge, and a chevron.
/// `in_dialog` puts it in the dialog's focus trap; otherwise it joins the page's focus scope.
fn nav_row(spec: NavRowSpec, on_press: impl Fn() + 'static) -> View {
    let NavRowSpec { lead, title, subtitle, badge, spoken, test_id, focus, in_dialog } = spec;
    let spoken = SharedString::from(spoken);
    let on_press = Rc::new(on_press);
    let on_nav = Rc::clone(&on_press);
    let mut end = view().flex_shrink_0().flex_row().items_center().gap_2();
    if let Some((tone, text)) = badge {
        end = end.child(status_badge(tone, text));
    }
    end = end.child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 14.0)));
    let row = tile_row(lead, title, note(subtitle).number_of_lines(1), end)
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(&test_id)
        .on_press(move || on_press());
    let row = if in_dialog {
        row.nav_focus_in_trap(0, focus, false, move || {
            on_nav();
            true
        })
    } else {
        row.nav_focus_in_scope(2, focus, false, move || {
            on_nav();
            true
        })
    };
    view().mx(px(-6.0)).child(row)
}

fn error_line(err: Signal<Option<String>>) -> impl IntoElement {
    when(
        move || err.with(|e| e.is_some()),
        move || {
            label(move || SharedString::from(err.get().unwrap_or_default()), Type::Micro)
                .text_pretty()
                .text_color(crate::ui::paint::DESTRUCTIVE)
                .test_id("connectors-error")
        },
    )
}

fn labeled<M>(title: impl IntoReactive<SharedString>, field: impl nsh_core::element::IntoChild<M>) -> View {
    view().gap_1().child(label(title, Type::Micro).font_weight(FontWeight::MEDIUM)).child(field)
}

#[derive(Clone, Copy)]
struct ConnectorsState {
    desk: Desk,
    /// The page's owner. Work that must outlive the view that started it (the GitHub sign-in
    /// watch, whose button is replaced by the code view) runs under this instead.
    owner: Owner,
    modal: Signal<Option<Modal>>,
    modal_seq: Signal<u64>,
    busy: Signal<bool>,
    discover_busy: Signal<bool>,
    error: Signal<Option<String>>,
    key_draft: Signal<String>,
    host_draft: Signal<String>,
    app_id_draft: Signal<String>,
    app_secret_draft: Signal<String>,
    auth_url_draft: Signal<String>,
    token_url_draft: Signal<String>,
    query: Signal<String>,
    custom_name_draft: Signal<String>,
    issuer_draft: Signal<String>,
    show_custom_app_fields: Signal<bool>,
    use_api_key: Signal<bool>,
    show_advanced_urls: Signal<bool>,
    show_update_key: Signal<bool>,
    confirming_disconnect: Signal<bool>,
    copied_cmd: Signal<bool>,
    /// GitHub device sign-in in progress: (one-time code, approval page).
    gh_code: Signal<Option<(String, String)>>,
    gh_busy: Signal<bool>,
    gh_seq: Signal<u64>,
    selected_scopes: Signal<BTreeSet<String>>,
    pending_auth: Signal<Option<StartedConnectorAuth>>,
    accounts_before: Signal<BTreeSet<String>>,
    callback_draft: Signal<String>,
    callback_busy: Signal<bool>,
    callback_error: Signal<Option<String>>,
}

impl ConnectorsState {
    fn new(desk: Desk) -> Self {
        Self {
            desk,
            owner: Owner::current(),
            modal: signal(None),
            modal_seq: signal(0),
            busy: signal(false),
            discover_busy: signal(false),
            error: signal(None),
            key_draft: signal(String::new()),
            host_draft: signal(String::new()),
            app_id_draft: signal(String::new()),
            app_secret_draft: signal(String::new()),
            auth_url_draft: signal(String::new()),
            token_url_draft: signal(String::new()),
            query: signal(String::new()),
            custom_name_draft: signal(String::new()),
            issuer_draft: signal(String::new()),
            show_custom_app_fields: signal(false),
            use_api_key: signal(false),
            show_advanced_urls: signal(false),
            show_update_key: signal(false),
            confirming_disconnect: signal(false),
            copied_cmd: signal(false),
            gh_code: signal(None),
            gh_busy: signal(false),
            gh_seq: signal(0),
            selected_scopes: signal(BTreeSet::new()),
            pending_auth: signal(None),
            accounts_before: signal(BTreeSet::new()),
            callback_draft: signal(String::new()),
            callback_busy: signal(false),
            callback_error: signal(None),
        }
    }

    fn clear_form(self) {
        self.modal_seq.update(|n| *n = n.wrapping_add(1));
        self.gh_seq.update(|n| *n = n.wrapping_add(1));
        self.busy.set(false);
        self.discover_busy.set(false);
        self.error.set(None);
        self.key_draft.set(String::new());
        self.host_draft.set(String::new());
        self.app_id_draft.set(String::new());
        self.app_secret_draft.set(String::new());
        self.auth_url_draft.set(String::new());
        self.token_url_draft.set(String::new());
        self.custom_name_draft.set(String::new());
        self.issuer_draft.set(String::new());
        self.show_custom_app_fields.set(false);
        self.use_api_key.set(false);
        self.show_advanced_urls.set(false);
        self.show_update_key.set(false);
        self.confirming_disconnect.set(false);
        self.copied_cmd.set(false);
        self.gh_code.set(None);
        self.gh_busy.set(false);
    }

    fn open_modal(self, next: Modal) {
        self.clear_form();
        match &next {
            Modal::ConnectForge { kind, self_hosted } => {
                if !self_hosted {
                    self.host_draft.set(default_host_for_forge(*kind).to_owned());
                }
            }
            Modal::ConnectOAuth { provider } => {
                let defaults: BTreeSet<String> = default_scopes_for_provider(provider).into_iter().collect();
                self.selected_scopes.set(defaults);
                let is_plugin_forge = untracked(|| plugin_forge_for_provider(self.desk, provider)).is_some();
                let default_key = (api_key_url(provider).is_some() || is_plugin_forge)
                    && (!oauth_supported(provider) || !untracked(|| provider_ready(self.desk, provider)));
                self.use_api_key.set(default_key);
                if let Some(app) = untracked(|| merged_apps(self.desk)).get(provider) {
                    self.app_id_draft.set(app.client_id.clone());
                    self.auth_url_draft.set(app.authorize_url.clone());
                    self.token_url_draft.set(app.token_url.clone());
                }
            }
            Modal::Add => self.query.set(String::new()),
            Modal::GitHub | Modal::Custom | Modal::ManageForge { .. } | Modal::ManageOAuth { .. } => {}
        }
        self.modal.set(Some(next));
    }

    fn open_provider(self, provider: String) {
        let trimmed = provider.trim().to_ascii_lowercase();
        let next = if trimmed == "github" {
            Modal::GitHub
        } else if let Some(kind) = forge_for_provider(&trimmed) {
            Modal::ConnectForge { kind, self_hosted: false }
        } else {
            Modal::ConnectOAuth { provider: trimmed }
        };
        self.open_modal(next);
    }

    fn close_modal(self) {
        self.modal.set(None);
        self.clear_form();
    }

    fn cli_statuses(self) -> Option<Vec<ForgeCliStatus>> {
        primary_connected_host(self.desk).and_then(|h| h.forge_clis())
    }

    fn cli_for(self, kind: ForgeKind, host: &str) -> Option<ForgeCliStatus> {
        self.cli_statuses()
            .and_then(|list| list.into_iter().find(|c| c.kind == kind && c.host.eq_ignore_ascii_case(host)))
    }

    /// GitHub CLI's status while an account is signed in, or was when a check last finished: one
    /// that could not finish (a slow or missing network) does not take GitHub off the page.
    fn github_cli(self) -> Option<ForgeCliStatus> {
        self.cli_for(ForgeKind::GitHub, "github.com").filter(|c| c.signed_in() != Some(false))
    }

    fn probe_clis_now(self) {
        refresh_primary_forge_clis(self.desk);
    }

    /// The latest problem with what the user just tried, if there is one.
    fn error_line(self) -> impl IntoElement {
        error_line(self.error)
    }

    fn fail(self, why: &str) {
        self.error.set(Some(why.to_owned()));
    }

    fn clear_error(self) {
        self.error.set(None);
    }

    /// The field where the user pastes a code host's sign-in key; Enter runs `submit`.
    fn key_input(
        self,
        placeholder: impl IntoReactive<String>,
        field_label: impl Into<SharedString>,
        submit: impl Fn() + 'static,
    ) -> Input {
        settings_input(placeholder, field_label, true)
            .value(move || self.key_draft.get())
            .on_change(move |v: &str| self.key_draft.set(v.to_owned()))
            .on_submit(move |_: &str| submit())
    }

    /// Shows an empty key field in place of the kept key.
    fn start_replacing_key(self) {
        self.key_draft.set(String::new());
        self.error.set(None);
        self.show_update_key.set(true);
    }

    fn key_draft_is_empty(self) -> bool {
        self.key_draft.with(|k| k.trim().is_empty())
    }

    fn is_replacing_key(self) -> bool {
        self.show_update_key.get()
    }

    fn cancel_replacing_key(self) {
        self.show_update_key.set(false);
        self.error.set(None);
    }

    fn using_api_key(self) -> bool {
        self.use_api_key.get()
    }

    fn set_use_api_key(self, on: bool) {
        self.use_api_key.set(on);
        self.error.set(None);
    }

    fn has_modal(self) -> bool {
        self.modal.with(|m| m.is_some())
    }

    fn modal(self) -> Option<Modal> {
        self.modal.get()
    }

    fn pending_auth(self) -> Option<StartedConnectorAuth> {
        self.pending_auth.get()
    }

    fn has_pending_auth(self) -> bool {
        self.pending_auth.with(|p| p.is_some())
    }

    fn pending_link_state(self) -> Option<String> {
        self.pending_auth.with(|p| p.as_ref().filter(|p| !p.loopback).map(|p| p.state.clone()))
    }

    fn clear_pending_if_connected(self, provider: &str, accounts: &[MergedAccount]) {
        let before = self.accounts_before.get_untracked();
        if accounts.iter().any(|a| a.provider == provider && !before.contains(&a.id)) {
            self.pending_auth.set(None);
            self.callback_draft.set(String::new());
            self.callback_error.set(None);
        }
    }

    /// Puts why the pending loopback sign-in did not finish in its banner, once the computer it
    /// came back to says so.
    fn show_failed_sign_in(self) {
        let Some(pending) = self.pending_auth().filter(|p| p.loopback) else { return };
        if let Some(why) = failed_sign_in(self.desk, &pending.state) {
            untracked(|| self.callback_error.set(Some(why)));
        }
    }

    /// Whether the pending sign-in came back to this computer and failed. The computer has stopped
    /// listening for it then, so it can only be started again.
    fn loopback_sign_in_failed(self) -> bool {
        self.pending_auth.with(|p| p.as_ref().is_some_and(|p| p.loopback)) && self.callback_error.with(|e| e.is_some())
    }

    fn cancel_pending_auth(self) {
        self.pending_auth.set(None);
        self.callback_error.set(None);
    }

    fn callback_draft(self) -> Signal<String> {
        self.callback_draft
    }

    fn callback_error_line(self) -> impl IntoElement {
        error_line(self.callback_error)
    }

    fn gh_code(self) -> Option<(String, String)> {
        self.gh_code.get()
    }

    fn clear_gh_code(self) {
        self.gh_seq.update(|n| *n = n.wrapping_add(1));
        self.gh_code.set(None);
    }

    fn copied_cmd(self) -> bool {
        self.copied_cmd.get()
    }

    fn mark_cmd_copied(self) {
        self.copied_cmd.set(true);
    }

    fn is_confirming_disconnect(self) -> bool {
        self.confirming_disconnect.get()
    }

    fn set_confirming_disconnect(self, confirming: bool) {
        self.confirming_disconnect.set(confirming);
    }

    fn has_scope(self, scope: &str) -> bool {
        self.selected_scopes.with(|s| s.contains(scope))
    }

    fn set_scope(self, scope: &str, on: bool) {
        let mut next = self.selected_scopes.get_untracked();
        if on {
            next.insert(scope.to_owned());
        } else {
            next.remove(scope);
        }
        self.selected_scopes.set(next);
    }

    fn selected_scopes(self) -> Vec<String> {
        self.selected_scopes.get_untracked().into_iter().collect()
    }

    fn show_custom_app_fields(self) -> Signal<bool> {
        self.show_custom_app_fields
    }

    fn toggle_custom_app_fields(self) {
        self.show_custom_app_fields.set(!self.show_custom_app_fields.get_untracked());
    }

    fn showing_advanced_urls(self) -> bool {
        self.show_advanced_urls.get()
    }

    fn reveal_advanced_urls(self) {
        self.show_advanced_urls.set(true);
    }

    fn toggle_advanced_urls(self) {
        self.show_advanced_urls.set(!self.show_advanced_urls.get_untracked());
    }

    fn query(self) -> Signal<String> {
        self.query
    }

    fn host_draft(self) -> Signal<String> {
        self.host_draft
    }

    fn app_id_draft(self) -> Signal<String> {
        self.app_id_draft
    }

    fn app_secret_draft(self) -> Signal<String> {
        self.app_secret_draft
    }

    fn custom_name_draft(self) -> Signal<String> {
        self.custom_name_draft
    }

    fn issuer_draft(self) -> Signal<String> {
        self.issuer_draft
    }

    fn auth_url_draft(self) -> Signal<String> {
        self.auth_url_draft
    }

    fn token_url_draft(self) -> Signal<String> {
        self.token_url_draft
    }

    /// Saves a pasted personal API key for an app connector (such as Linear).
    fn save_connector_key(self, provider: String, close_on_success: bool) {
        if self.busy.get_untracked() {
            return;
        }
        let key = self.key_draft.get_untracked().trim().to_owned();
        if key.is_empty() {
            self.error.set(Some(tr_string("settings.connectors.error.paste_api_key")));
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker.ask(Call::AddConnectorKey { provider, key, label: None }, Duration::from_secs(20))?;
                Ok::<(), String>(())
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    if close_on_success {
                        self.close_modal();
                    } else {
                        self.key_draft.set(String::new());
                        self.show_update_key.set(false);
                    }
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.save_key_failed"))),
            }
        });
    }

    /// Saves the pasted key for the code host at `raw_host`.
    fn save_forge(self, kind: ForgeKind, raw_host: String, close_on_success: bool) {
        if self.busy.get_untracked() {
            return;
        }
        let host_text = raw_host.trim().to_owned();
        let key_text = self.key_draft.get_untracked().trim().to_owned();
        if host_text.is_empty() {
            self.error.set(Some(tr_string("settings.connectors.error.enter_server")));
            return;
        }
        if key_text.is_empty() {
            self.error.set(Some(tr_string("settings.connectors.error.paste_sign_in_key")));
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let verified = asker.ask(
                    Call::VerifyForgeConnection { kind, host: host_text.clone(), token: Some(key_text.clone()) },
                    Duration::from_secs(15),
                )?;
                let account = verified
                    .get("account")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                asker.ask(
                    Call::SetForgeConnection { kind, host: host_text, token: Some(key_text), account },
                    Duration::from_secs(15),
                )?;
                Ok::<(), String>(())
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    if close_on_success {
                        self.close_modal();
                    } else {
                        self.key_draft.set(String::new());
                        self.show_update_key.set(false);
                    }
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.save_connection_failed"))),
            }
        });
    }

    fn import_cli(self, kind: ForgeKind, raw_host: String) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker.ask(Call::ImportForgeCli { kind, host: raw_host }, Duration::from_secs(15))?;
                Ok::<(), String>(())
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.import_cli_failed"))),
            }
        });
    }

    fn remove_forge(self, kind: ForgeKind, raw_host: String) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker.ask(Call::RemoveForgeConnection { kind, host: raw_host }, Duration::from_secs(15))?;
                Ok::<(), String>(())
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.disconnect_service_failed"))),
            }
        });
    }

    fn start_oauth(self, provider: String, scopes: Vec<String>, configure_app: bool) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let client_id = self.app_id_draft.get_untracked().trim().to_owned();
        let client_secret = {
            let s = self.app_secret_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        let authorize_url = {
            let s = self.auth_url_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        let token_url = {
            let s = self.token_url_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        if configure_app && client_id.is_empty() {
            self.error.set(Some(tr_string("settings.connectors.error.enter_client_id")));
            return;
        }
        let mobile_callback = !is_desktop() || host.elsewhere();
        let asker = host.asker();
        let before: BTreeSet<String> = untracked(|| merged_accounts(self.desk))
            .into_iter()
            .filter(|a| a.provider == provider)
            .map(|a| a.id)
            .collect();
        self.accounts_before.set(before);
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        self.callback_draft.set(String::new());
        self.callback_error.set(None);
        let prov_clone = provider.clone();
        spawn(async move {
            let outcome = off_thread(move || {
                if configure_app {
                    asker.ask(
                        Call::ConfigureOAuthApp {
                            provider: prov_clone.clone(),
                            client_id,
                            client_secret,
                            authorize_url,
                            token_url,
                        },
                        Duration::from_secs(15),
                    )?;
                }
                let raw = asker.ask(
                    Call::StartConnectorAuth { provider: prov_clone, scopes, mobile_callback },
                    Duration::from_secs(20),
                )?;
                let auth_val = raw.get("auth").cloned().unwrap_or(raw);
                serde_json::from_value::<StartedConnectorAuth>(auth_val).map_err(|why| {
                    tr_args_string("app.settings_sessions.unexpected_sign_in_response_why", &[("why", &why)])
                })
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(started)) => {
                    let url = started.authorize_url.clone();
                    if !started.loopback {
                        self.desk.sign_ins().wait_for(&started.state);
                    }
                    self.pending_auth.set(Some(started));
                    self.close_modal();
                    host.look_settings();
                    drop(open_url(url));
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.start_sign_in_failed"))),
            }
        });
    }

    /// Finishes the pending sign-in with the confirmation link or code pasted into its banner.
    fn finish_pending_auth(self) {
        let Some(started) = self.pending_auth.get_untracked() else { return };
        let Some((code, pasted_state)) = parse_oauth_callback_input(&self.callback_draft.get_untracked()) else {
            self.callback_error.set(Some(tr_string("settings.connectors.error.paste_callback")));
            return;
        };
        self.finish_auth(code, pasted_state.unwrap_or(started.state));
    }

    /// What the pending sign-in's `icebow1://oauth/callback` link brought back: its code finishes
    /// it as a pasted one does, and a refusal shows in its banner.
    fn finish_from_link(self, state: String, answer: Result<String, String>) {
        match answer {
            Ok(code) => self.finish_auth(code, state),
            Err(why) => self.callback_error.set(Some(crate::desk::sign_in::refused(&why))),
        }
    }

    fn finish_auth(self, code: String, state_val: String) {
        if self.callback_busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.callback_error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        self.callback_busy.set(true);
        self.callback_error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker
                    .ask(Call::FinishConnectorAuth { state: state_val, code, label: None }, Duration::from_secs(20))?;
                Ok::<(), String>(())
            })
            .await;
            self.callback_busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    self.pending_auth.set(None);
                    self.callback_draft.set(String::new());
                    host.look_settings();
                }
                Some(Err(why)) => self.callback_error.set(Some(why)),
                None => self.callback_error.set(Some(tr_string("settings.connectors.error.finish_sign_in_failed"))),
            }
        });
    }

    fn remove_account(self, id: String) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let raw = asker.ask(Call::RemoveConnector { id }, Duration::from_secs(15))?;
                let _ = raw
                    .get("connectors")
                    .and_then(|v| serde_json::from_value::<Vec<ConnectorAccountSummary>>(v.clone()).ok());
                Ok::<(), String>(())
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some(tr_string("settings.connectors.error.disconnect_account_failed"))),
            }
        });
    }

    fn discover_custom_oauth(self) {
        if self.discover_busy.get_untracked() {
            return;
        }
        let issuer = self.issuer_draft.get_untracked().trim().to_owned();
        if issuer.is_empty() {
            self.error.set(Some(tr_string("settings.connectors.error.enter_domain")));
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.discover_busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let raw = asker.ask(Call::DiscoverOAuth { issuer }, Duration::from_secs(15))?;
                let auth = raw.get("authorize_url").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                let token = raw.get("token_url").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                if auth.is_empty() || token.is_empty() {
                    return Err(tr_string("settings.connectors.error.discover_manual"));
                }
                Ok::<(String, String), String>((auth, token))
            })
            .await;
            if self.modal_seq.try_get() != Some(seq) {
                return;
            }
            self.discover_busy.set(false);
            match outcome {
                Some(Ok((auth, token))) => {
                    self.auth_url_draft.set(auth);
                    self.token_url_draft.set(token);
                    self.show_advanced_urls.set(true);
                }
                Some(Err(why)) => {
                    self.show_advanced_urls.set(true);
                    self.error.set(Some(why));
                }
                None => self.error.set(Some(tr_string("settings.connectors.error.discover_failed"))),
            }
        });
    }

    /// Signs GitHub CLI out on the online computer and refreshes what it reports.
    fn sign_out_github(self) {
        if self.busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        let seq = self.modal_seq.get_untracked();
        self.busy.set(true);
        self.error.set(None);
        self.gh_code.set(None);
        // Under the page's owner: the confirmation view goes away as soon as the status changes.
        self.owner.run(|| {
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw = asker.ask(Call::ForgeCliLogout { kind: ForgeKind::GitHub }, Duration::from_secs(30))?;
                    let val = raw.get("clis").cloned().unwrap_or(raw);
                    serde_json::from_value::<Vec<ForgeCliStatus>>(val).map_err(|e| e.to_string())
                })
                .await;
                if let Some(Ok(list)) = &outcome {
                    host.set_forge_clis(list.clone());
                }
                if self.modal_seq.try_get() != Some(seq) {
                    return;
                }
                let _ = self.busy.try_set(false);
                match outcome {
                    Some(Ok(_)) => {
                        let _ = self.confirming_disconnect.try_set(false);
                    }
                    Some(Err(why)) => {
                        let _ = self.error.try_set(Some(why));
                    }
                    None => {
                        let _ = self.error.try_set(Some(tr_string("settings.connectors.error.github_sign_out_failed")));
                    }
                }
            })
        });
    }

    /// Starts GitHub CLI's browser sign-in on the online computer, shows its one-time code, and
    /// watches until GitHub CLI reports signed in (or the dialog closes, or 15 minutes pass).
    fn start_github_login(self) {
        if self.gh_busy.get_untracked() {
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some(tr_string("settings.connectors.error.no_host_online")));
            return;
        };
        let asker = host.asker();
        self.gh_seq.update(|n| *n = n.wrapping_add(1));
        let login_seq = self.gh_seq.get_untracked();
        self.gh_busy.set(true);
        self.error.set(None);
        // Under the page's owner: the button's view is disposed once the code view replaces it,
        // and a task owned by it would be cancelled before it ever saw the sign-in finish.
        self.owner.run(|| {
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw =
                        asker.ask(Call::StartForgeCliLogin { kind: ForgeKind::GitHub }, Duration::from_secs(25))?;
                    let code = raw.get("code").and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
                    let url = raw
                        .get("url")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("https://github.com/login/device")
                        .to_owned();
                    if code.is_empty() {
                        return Err(tr_string("settings.connectors.error.github_no_code"));
                    }
                    Ok::<(String, String), String>((code, url))
                })
                .await;
                if self.gh_seq.try_get() != Some(login_seq) {
                    return;
                }
                let _ = self.gh_busy.try_set(false);
                match outcome {
                    Some(Ok((code, url))) => {
                        drop(set_clipboard_text(code.clone()));
                        drop(open_url(url.clone()));
                        if !self.gh_code.try_set(Some((code, url))) {
                            return;
                        }
                        for _ in 0..360 {
                            let _ = off_thread(|| std::thread::sleep(Duration::from_millis(2500))).await;
                            if self.gh_seq.try_get() != Some(login_seq) || self.gh_code.try_get().flatten().is_none() {
                                return;
                            }
                            let signed_in = host.forge_clis_untracked().is_some_and(|list| {
                                list.iter().any(|c| c.kind == ForgeKind::GitHub && c.authenticated)
                            });
                            if signed_in {
                                let _ = self.gh_code.try_set(None);
                                set_github_enabled_all(self.desk, true);
                                return;
                            }
                            host.refresh_forge_clis();
                        }
                        if self.gh_seq.try_get() == Some(login_seq) {
                            let _ = self.gh_code.try_set(None);
                            let _ =
                                self.error.try_set(Some(tr_string("settings.connectors.error.github_code_expired")));
                        }
                    }
                    Some(Err(why)) => {
                        let _ = self.error.try_set(Some(why));
                    }
                    None => {
                        let _ = self.error.try_set(Some(tr_string("settings.connectors.error.github_start_failed")));
                    }
                }
            })
        });
    }
}

pub(super) fn page(desk: Desk, _open: Open, pending_connect: Signal<Option<String>>) -> impl IntoElement {
    sync::look_all_settings(desk);
    let st = ConnectorsState::new(desk);

    // Open a specific provider's connect dialog when jumped here from Settings → Plugins.
    effect(move || {
        if let Some(provider) = pending_connect.get() {
            untracked(|| {
                pending_connect.set(None);
                if !provider.trim().is_empty() {
                    st.open_provider(provider);
                }
            });
        }
    });

    // Refresh `gh` / `glab` CLI sign-in status when the page opens or its host connects. The
    // host's cached answer keeps the list populated while the probe runs.
    effect(move || refresh_primary_forge_clis(desk));

    // The pending sign-in's link, back from the browser (phones, or another computer signing in).
    effect(move || {
        let Some(state) = st.pending_link_state() else {
            return;
        };
        if let Some(answer) = desk.sign_ins().take(&state) {
            untracked(|| st.finish_from_link(state, answer));
        }
    });
    // Stop waiting for a sign-in's link once it is finished, cancelled, or this page closes.
    let waited = stored(None::<String>);
    effect(move || {
        let now = st.pending_link_state();
        if let Some(before) = waited.replace(now.clone())
            && Some(&before) != now.as_ref()
        {
            desk.sign_ins().forget(&before);
        }
    });
    cleanup(move || {
        if let Some(state) = waited.try_with(|w| w.take()).flatten() {
            desk.sign_ins().forget(&state);
        }
    });

    // Clear loopback pending banner as soon as the newly connected account arrives.
    effect(move || {
        let Some(pending) = st.pending_auth() else { return };
        let accounts = merged_accounts(desk);
        untracked(|| st.clear_pending_if_connected(&pending.provider, &accounts));
    });

    effect(move || st.show_failed_sign_in());

    let has_host = move || desk.hosts().iter().any(|h| h.has_host());

    let main_content = move || {
        let intro =
            view().mb_4().gap_1().px_1().child(note(Tr("settings.connectors.intro"))).child(offline_sync_note(desk));

        view()
            .child(intro)
            .child(pending_banner(st))
            .child(dynamic(move || connected_group(st)))
            .child(dynamic(move || suggested_group(st)))
    };

    let overlay = when(
        move || st.has_modal(),
        move || {
            dynamic(move || match st.modal() {
                None => view().into_element(),
                Some(Modal::Add) => add_modal(st),
                Some(Modal::GitHub) => github_modal(st),
                Some(Modal::ConnectForge { kind, self_hosted }) => connect_forge_modal(st, kind, self_hosted),
                Some(Modal::ConnectOAuth { provider }) => connect_oauth_modal(st, provider),
                Some(Modal::Custom) => custom_modal(st),
                Some(Modal::ManageForge { kind, host }) => manage_forge_modal(st, kind, host),
                Some(Modal::ManageOAuth { id }) => manage_oauth_modal(st, id),
            })
        },
    );

    view()
        .test_id("connectors-page")
        .child(when(move || !has_host(), || note(Tr("settings.connectors.pair_first"))))
        .child(when(has_host, main_content))
        .child(overlay)
}

fn pending_banner(st: ConnectorsState) -> impl IntoElement {
    when(
        move || st.has_pending_auth(),
        move || {
            dynamic(move || {
                let Some(started) = st.pending_auth() else {
                    return view().into_element();
                };
                let name = provider_display_name(&started.provider);
                let url_again = started.authorize_url.clone();
                let url_nav = url_again.clone();
                let loopback = started.loopback;
                let failed = st.loopback_sign_in_failed();
                let mut body = view().gap_2p5().test_id("connectors-pending-auth").child(note(if failed {
                    Tr("settings.connectors.pending.failed")
                } else if loopback {
                    Tr("settings.connectors.pending.loopback")
                } else {
                    Tr("settings.connectors.pending.paste")
                }));
                if loopback {
                    body = body.child(st.callback_error_line());
                }
                if !loopback {
                    body = body
                        .child(
                            settings_input(
                                Tr("settings.connectors.pending.input_placeholder"),
                                tr("settings.connectors.pending.input_label"),
                                false,
                            )
                            .test_id("connectors-callback-input")
                            .value(move || st.callback_draft().get())
                            .on_change(move |v: &str| st.callback_draft().set(v.to_owned()))
                            .on_submit(move |_: &str| st.finish_pending_auth()),
                        )
                        .child(st.callback_error_line());
                }
                let mut actions = view().flex_row().flex_wrap().items_center().gap_2();
                if !loopback {
                    actions = actions.child(
                        button(Variant::Primary, Size::Sm, move || {
                            if st.callback_busy.get() {
                                tr("settings.connectors.pending.finishing")
                            } else {
                                tr("settings.connectors.pending.finish")
                            }
                        })
                        .disabled(move || st.callback_busy.get())
                        .on_press(move || st.finish_pending_auth())
                        .nav_focus_in_scope(2, 60, false, move || {
                            st.finish_pending_auth();
                            true
                        }),
                    );
                }
                let cancel = move || st.cancel_pending_auth();
                if !failed {
                    actions = actions.child(
                        icon_text_button(
                            Variant::Default,
                            Size::Sm,
                            Icon::External,
                            Tr("settings.connectors.pending.open_browser"),
                        )
                        .on_press(move || {
                            drop(open_url(url_again.clone()));
                        })
                        .nav_focus_in_scope(2, 61, false, move || {
                            drop(open_url(url_nav.clone()));
                            true
                        }),
                    );
                }
                actions = actions.child(
                    button(Variant::Ghost, Size::Sm, if failed { Tr("common.close") } else { Tr("common.cancel") })
                        .on_press(cancel)
                        .nav_focus_in_scope(2, 62, false, move || {
                            cancel();
                            true
                        }),
                );
                group_of(
                    move || tr_args("settings.connectors.pending.title", &[("name", &name)]),
                    spaced(body.child(actions)),
                )
                .into_element()
            })
        },
    )
}

/// Public code hosts already connected (through a key, a browser sign-in, or GitHub CLI), so the
/// picker does not offer them twice.
fn connected_public_forges(st: ConnectorsState) -> Vec<ForgeKind> {
    let mut out = Vec::new();
    let mut add = |kind: ForgeKind| {
        if !out.contains(&kind) {
            out.push(kind);
        }
    };
    for f in merged_forges(st.desk) {
        if f.host == default_host_for_forge(f.kind) {
            add(f.kind);
        }
    }
    for acc in merged_accounts(st.desk) {
        if let Some(kind) = forge_for_provider(&acc.provider) {
            add(kind);
        }
    }
    if st.github_cli().is_some() {
        add(ForgeKind::GitHub);
    }
    out
}

fn add_row(st: ConnectorsState, focus: u16) -> View {
    let row = tile_row(glyph_tile(Icon::Plus), Tr("settings.connectors.add_row"), None::<View>, view())
        .test_id("connectors-add")
        .on_press(move || st.open_modal(Modal::Add))
        .nav_focus_in_scope(2, focus, false, move || {
            st.open_modal(Modal::Add);
            true
        });
    view().mx(px(-6.0)).child(row)
}

fn push_row(rows: View, count: &mut u16, row: View) -> View {
    let rows = if *count > 0 { rows.child(rule_inset()) } else { rows };
    *count += 1;
    rows.child(row)
}

/// Whose connection to a code host it is; the host itself only when it is not the usual one.
fn forge_who(kind: ForgeKind, host: &str, account: &str) -> String {
    match (account.is_empty(), default_host_for_forge(kind) == host) {
        (true, _) => host.to_owned(),
        (false, true) => format!("@{account}"),
        (false, false) => format!("@{account} \u{00b7} {host}"),
    }
}

fn needs_sign_in(acc: &MergedAccount) -> bool {
    !acc.syncing
        && matches!(acc.status, ConnectorStatus::NeedsReauth | ConnectorStatus::Error | ConnectorStatus::Unknown)
}

fn connected_group(st: ConnectorsState) -> AnyElement {
    let desk = st.desk;
    let forges = merged_forges(desk);
    let accounts = merged_accounts(desk);
    let primary = primary_connected_host(desk);
    let cli_loading = primary.is_some() && st.cli_statuses().is_none();
    let mut rows = view().test_id("connectors-connected-list");
    let mut count = 0u16;

    if let Some(cli) = st.github_cli() {
        let paused = !github_enabled(desk);
        let unchecked = || tr_string("settings.connectors.github.unchecked");
        let who = match (cli.authenticated, cli.account.as_str()) {
            (true, "") => tr_string("settings.agents.signed_in"),
            (true, account) => format!("@{account}"),
            (false, "") => unchecked(),
            (false, account) => format!("@{account} \u{00b7} {}", unchecked()),
        };
        let row = nav_row(
            NavRowSpec {
                lead: provider_tile(ProviderLogo::GitHub),
                title: "GitHub".into(),
                subtitle: who.into(),
                badge: paused.then(|| (BadgeTone::Muted, tr("common.off"))),
                spoken: tr_string("settings.connectors.manage_github_a11y"),
                test_id: "connectors-manage-github".to_owned(),
                focus: 100,
                in_dialog: false,
            },
            move || st.open_modal(Modal::GitHub),
        );
        rows = push_row(rows, &mut count, row);
    }
    for f in forges {
        let title = forge_label(f.kind);
        let who = forge_who(f.kind, &f.host, &f.account);
        let spoken = tr_args_string("settings.connectors.manage_a11y", &[("title", &title), ("who", &who)]);
        let sub = if f.syncing { format!("{who} \u{00b7} {}", waiting_text(desk)) } else { who };
        let badge = (!f.syncing && !f.configured_on_primary)
            .then(|| (BadgeTone::Attention, tr("settings.connectors.badge.needs_key")));
        let kind = f.kind;
        let host = f.host.clone();
        let row = nav_row(
            NavRowSpec {
                lead: logo_tile(forge_logo(kind), Icon::Code),
                title: title.into(),
                subtitle: sub.into(),
                badge,
                spoken,
                test_id: format!("connectors-manage-forge-{}", f.host),
                focus: 100 + count,
                in_dialog: false,
            },
            move || st.open_modal(Modal::ManageForge { kind, host: host.clone() }),
        );
        rows = push_row(rows, &mut count, row);
    }
    for acc in accounts {
        let plugin_forge = plugin_forge_for_provider(desk, &acc.provider);
        let title =
            plugin_forge.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| provider_display_name(&acc.provider));
        let sub = if acc.syncing {
            format!("{} \u{00b7} {}", acc.label, waiting_text(desk))
        } else if acc.credential.is_api_key() {
            if acc.label.eq_ignore_ascii_case("API key") {
                tr_string("settings.connectors.api_key_short")
            } else {
                format!("{} \u{00b7} {}", acc.label, tr_string("settings.connectors.api_key_short"))
            }
        } else {
            let access = plain_scope_summary(&acc.provider, &acc.scopes);
            if access.is_empty() { acc.label.clone() } else { format!("{} \u{00b7} {access}", acc.label) }
        };
        let badge = needs_sign_in(&acc).then(|| (BadgeTone::Attention, tr("common.reconnect")));
        let id = acc.id.clone();
        let fallback_icon = if plugin_forge.is_some() { Icon::Code } else { Icon::Globe };
        let row = nav_row(
            NavRowSpec {
                lead: logo_tile(provider_logo(&acc.provider), fallback_icon),
                title: title.clone().into(),
                subtitle: sub.into(),
                badge,
                spoken: tr_args_string("settings.connectors.manage_a11y", &[("title", &title), ("who", &acc.label)]),
                test_id: format!("connectors-manage-account-{}", acc.id),
                focus: 100 + count,
                in_dialog: false,
            },
            move || st.open_modal(Modal::ManageOAuth { id: id.clone() }),
        );
        rows = push_row(rows, &mut count, row);
    }

    let empty = count == 0;
    if empty {
        let message = if cli_loading {
            crate::i18n::Tr("settings.connectors.checking")
        } else {
            crate::i18n::Tr("settings.connectors.empty")
        };
        rows = rows.child(view().py_2().child(note(message))).child(crate::ui::rule());
    } else {
        rows = rows.child(rule_inset());
    }
    rows = rows.child(add_row(st, 300));
    group_of(crate::i18n::Tr("settings.connectors.connected"), rows).into_element()
}

/// Shortcuts for sign-ins Icebow already found on this computer.
fn suggested_group(st: ConnectorsState) -> AnyElement {
    let taken = connected_public_forges(st);
    let Some(cli) = st.cli_for(ForgeKind::GitLab, "gitlab.com").filter(|c| c.authenticated) else {
        return view().into_element();
    };
    if taken.contains(&ForgeKind::GitLab) {
        return view().into_element();
    }
    let sub = if cli.account.is_empty() {
        tr_string("settings.connectors.gitlab_cli_here")
    } else {
        tr_args_string("settings.connectors.gitlab_cli_as", &[("account", &cli.account)])
    };
    let row = nav_row(
        NavRowSpec {
            lead: provider_tile(ProviderLogo::GitLab),
            title: "GitLab".into(),
            subtitle: sub.into(),
            badge: None,
            spoken: tr_string("settings.connectors.connect_gitlab_cli_a11y"),
            test_id: "connectors-suggest-gitlab".to_owned(),
            focus: 320,
            in_dialog: false,
        },
        move || st.open_modal(Modal::ConnectForge { kind: ForgeKind::GitLab, self_hosted: false }),
    );
    group_of(crate::i18n::Tr("settings.connectors.suggested"), row).into_element()
}
