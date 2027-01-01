//! Settings → Plugins webhook list: each webhook's address and Copy, Replace for all of them at once
//! (with confirmation), missing-secret warning, and live relay connection status.

use std::time::Duration;

use icebow_proto::{Call, PluginWebhookState, PluginWebhookSummary, PluginWebhookVerifyKind};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_args},
    ui::{Ink, NavFocusable, STRONG, Size, Type, Variant, button, ink, label, mono},
};

use super::fleet::{MergedPlugin, webhook_host_for_plugin, webhook_view_for_plugin};

const COPIED_FOR: Duration = Duration::from_secs(2);

/// Renders the Webhooks section on an installed plugin's Settings details view.
pub(super) fn webhooks_section(desk: Desk, item: ReadSignal<MergedPlugin>, pid: String) -> impl IntoElement {
    let pid_stored = stored(pid);
    let has_webhooks = move || item.with(|m| !webhook_view_for_plugin(m).0.is_empty());
    when(has_webhooks, move || {
        let webhooks_list = move || item.with(|m| webhook_view_for_plugin(m).0);
        let status_opt = move || item.with(|m| webhook_view_for_plugin(m).1);

        let status_dot_color = move || match status_opt().map(|s| s.state) {
            Some(PluginWebhookState::Connected) => ink(Ink::Live),
            Some(PluginWebhookState::Connecting | PluginWebhookState::WaitingForKeys) => ink(Ink::Attention),
            Some(PluginWebhookState::Disconnected | PluginWebhookState::KeysUnreadable) => theme().destructive,
            _ => theme().muted_foreground.opacity(0.45),
        };
        let show_status_chip = move || {
            matches!(
                status_opt().map(|s| s.state),
                Some(
                    PluginWebhookState::Connected
                        | PluginWebhookState::Connecting
                        | PluginWebhookState::Disconnected
                        | PluginWebhookState::Disabled
                        | PluginWebhookState::WaitingForKeys
                        | PluginWebhookState::KeysUnreadable
                )
            )
        };
        let status_chip_text = move || match status_opt().map(|s| s.state) {
            Some(PluginWebhookState::Connected) => tr("settings.plugins.webhooks.connected"),
            Some(PluginWebhookState::Connecting) => tr("settings.plugins.webhooks.connecting"),
            Some(PluginWebhookState::Disconnected) => tr("settings.plugins.webhooks.down"),
            Some(PluginWebhookState::Disabled) => tr("settings.plugins.webhooks.disabled"),
            Some(PluginWebhookState::WaitingForKeys) => tr("settings.plugins.webhooks.waiting_keys"),
            Some(PluginWebhookState::KeysUnreadable) => tr("settings.plugins.webhooks.keys_unreadable"),
            _ => SharedString::default(),
        };
        let status_detail = move || -> Option<(bool, SharedString)> {
            let st = status_opt()?;
            let reason = st.reason.trim();
            match st.state {
                PluginWebhookState::Disconnected if !reason.is_empty() => {
                    Some((true, tr_args("settings.plugins.webhooks.down_reason", &[("reason", &reason)])))
                }
                PluginWebhookState::Disabled => {
                    if reason.is_empty() {
                        Some((false, tr("settings.plugins.webhooks.disabled_off")))
                    } else {
                        Some((false, tr_args("settings.plugins.webhooks.disabled_reason", &[("reason", &reason)])))
                    }
                }
                PluginWebhookState::WaitingForKeys => {
                    Some((false, tr("settings.plugins.webhooks.waiting_keys_detail")))
                }
                PluginWebhookState::KeysUnreadable => {
                    Some((true, tr("settings.plugins.webhooks.keys_unreadable_detail")))
                }
                PluginWebhookState::Connecting if !reason.is_empty() => {
                    Some((false, SharedString::from(reason.to_owned())))
                }
                _ => None,
            }
        };
        let has_detail = move || status_detail().is_some();
        let detail_text = move || status_detail().map_or_else(SharedString::default, |(_, s)| s);
        let detail_is_error = move || status_detail().is_some_and(|(err, _)| err);

        // Replacing makes new keys for the plugin, and so a new address for each of its webhooks.
        let several = move || item.with(|m| webhook_view_for_plugin(m).0.len() > 1);
        let replace = move || {
            let (plugin, count) = (pid_stored.get(), untracked(|| webhooks_list().len()));
            let (title, about) = if count > 1 {
                let title = tr_args("settings.plugins.webhooks.replace_all_title", &[("count", &count)]);
                (title, tr("settings.plugins.webhooks.replace_all_about"))
            } else {
                (tr("settings.plugins.webhooks.replace_title"), tr("settings.plugins.webhooks.replace_about"))
            };
            crate::ui::confirm_destructive(title, about, tr("settings.plugins.webhooks.replace"), move || {
                if let Some(host) = untracked(|| item.try_get()).and_then(|m| webhook_host_for_plugin(desk, &m)) {
                    host.command(Call::ReplacePluginWebhook { plugin });
                }
            });
        };
        let replace_button = move |wording: Tr| {
            button(Variant::Default, Size::Xs, wording)
                .test_id(&format!("settings-plugin-webhook-replace-{}", pid_stored.get()))
                .on_press(replace)
                .nav_focus_in_trap(2, 161, false, move || {
                    replace();
                    true
                })
        };

        let one_webhook = move |wh: ReadSignal<PluginWebhookSummary>, _| {
            let wh_id = wh.with_untracked(|w| w.id.clone());
            let pid_now = pid_stored.get();
            let copied = signal(false);

            let title_text = move || {
                wh.with(|w| SharedString::from(if w.label.is_empty() { w.id.clone() } else { w.label.clone() }))
            };
            let is_plugin_verified = move || wh.with(|w| w.verify == PluginWebhookVerifyKind::Plugin);
            let url_text = move || wh.with(|w| SharedString::from(w.url.clone()));
            let has_url = move || wh.with(|w| !w.url.is_empty());
            let missing_secret_text = move || {
                wh.with(|w| {
                    if w.secret_missing && !w.secret_key.is_empty() {
                        tr_args("settings.plugins.webhooks.secret_missing", &[("secret", &w.secret_key)])
                    } else {
                        SharedString::default()
                    }
                })
            };
            let has_missing_secret = move || !missing_secret_text().is_empty();

            let copy_action = move || {
                let addr = wh.with_untracked(|w| w.url.clone());
                if addr.is_empty() {
                    return;
                }
                drop(set_clipboard_text(addr));
                copied.set(true);
                set_timeout(COPIED_FOR, move || {
                    let _ = copied.try_set(false);
                });
            };
            let copy_action_nav = copy_action;

            let copy_label = move || {
                if copied.get() { tr("settings.plugins.webhooks.copied") } else { tr("settings.plugins.webhooks.copy") }
            };
            let copy_a11y = move || {
                let name = wh.with(|w| if w.label.is_empty() { w.id.clone() } else { w.label.clone() });
                Some(tr_args("settings.plugins.webhooks.copy_a11y", &[("name", &name)]))
            };
            let replace_a11y = move || {
                let name = wh.with(|w| if w.label.is_empty() { w.id.clone() } else { w.label.clone() });
                Some(tr_args("settings.plugins.webhooks.replace_a11y", &[("name", &name)]))
            };

            view()
                .gap_1p5()
                .p_2p5()
                .max_w(relative(1.0))
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.35))
                .test_id(&format!("settings-plugin-webhook-{pid_now}-{wh_id}"))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(label(title_text, Type::Meta).font_weight(STRONG).min_w(px(0.0)))
                        .child(when(is_plugin_verified, || {
                            label(Tr("settings.plugins.webhooks.plugin_verified"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG)
                        })),
                )
                .child(when(has_url, move || {
                    mono(url_text, Type::Micro)
                        .min_w(px(0.0))
                        .max_w(relative(1.0))
                        .text_color(crate::ui::paint::FOREGROUND)
                }))
                .child(when(
                    move || !has_url(),
                    || {
                        label(Tr("settings.plugins.webhooks.address_unavailable"), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            button(Variant::Soft, Size::Xs, copy_label)
                                .accessibility_label(copy_a11y)
                                .test_id(&format!("settings-plugin-webhook-copy-{pid_now}-{wh_id}"))
                                .disabled(move || !has_url())
                                .on_press(copy_action)
                                .nav_focus_in_trap_when(2, 160, false, has_url, move || {
                                    copy_action_nav();
                                    true
                                }),
                        )
                        .child(when(
                            move || !several(),
                            move || {
                                replace_button(Tr("settings.plugins.webhooks.replace"))
                                    .accessibility_label(replace_a11y)
                            },
                        )),
                )
                .child(when(has_missing_secret, move || {
                    label(missing_secret_text, Type::Micro)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::ATTENTION_TEXT)
                }))
        };

        view()
            .gap_1p5()
            .max_w(relative(1.0))
            .test_id(&format!("settings-plugin-webhooks-{}", pid_stored.get()))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(Tr("settings.plugins.webhooks.title"), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(when(show_status_chip, move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(view().size(px(6.0)).rounded_full().bg(status_dot_color).flex_shrink_0())
                            .child(label(status_chip_text, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                    })),
            )
            .child(when(has_detail, move || {
                label(detail_text, Type::Micro)
                    .text_color(move || if detail_is_error() { theme().destructive } else { theme().muted_foreground })
            }))
            .child(each(webhooks_list, |w: &PluginWebhookSummary| w.id.clone(), one_webhook))
            .child(when(several, move || {
                view().flex_row().child(replace_button(Tr("settings.plugins.webhooks.replace_all")))
            }))
    })
}
