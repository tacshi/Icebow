//! Settings → Network → Own relay panel: address editor with live connectivity test and
//! collapsible one-line VPS / Docker setup command generator.

use std::time::Duration;

use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    ui::{
        NavFocusable, STRONG, SegmentedStyle, Size, Type, Variant, button, fingers, grouped, label, mono, note,
        row_button, row_copy_button, rule, segmented, touch_target,
    },
};

const INSTALL_SCRIPT_URL: &str = "https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-relay.sh";
const DOCKER_IMAGE: &str = "ghcr.io/tacshi/icebow-relay";
const DEFAULT_DOMAIN: &str = "relay.example.com";

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProbeState {
    Idle,
    Testing,
    Ok { latency_ms: u64 },
    Err(String),
}

/// Normalizes a user-entered relay hostname for command snippets, falling back to `relay.example.com`.
pub(in crate::screens::settings) fn normalize_relay_domain(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_scheme =
        trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://")).unwrap_or(trimmed);
    let without_auth = without_scheme.rsplit_once('@').map_or(without_scheme, |(_, host)| host);
    let host = without_auth.split('/').next().unwrap_or("").split(':').next().unwrap_or("").trim();
    if host.is_empty()
        || !host.contains('.')
        || !host.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    {
        return DEFAULT_DOMAIN.to_owned();
    }
    host.to_owned()
}

/// Builds the copyable one-line setup command for either `"vps"` or `"docker"`.
pub(in crate::screens::settings) fn relay_setup_command(method: &str, domain: &str) -> String {
    let host = normalize_relay_domain(domain);
    match method {
        "docker" => format!(
            "docker run -d --name icebow-relay --restart unless-stopped --network host -v icebow-relay:/data \
             {DOCKER_IMAGE} {host}"
        ),
        _ => format!("curl -fsSL {INSTALL_SCRIPT_URL} | sudo sh -s -- {host}"),
    }
}

fn styled_text_input(
    placeholder: &'static str,
    field_label: &'static str,
    val: Signal<String>,
    on_edit: impl Fn(&str) + Copy + 'static,
    on_enter: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    input()
        .value(move || val.get())
        .on_change(on_edit)
        .on_submit(move |_: &str| on_enter())
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .label(move || crate::i18n::tr_or_literal(field_label))
        .flex_1()
        .min_w_0()
        .h(|| px(if fingers() { touch_target() } else { 36.0 }))
        .px_3()
        .text_size(|| px(if fingers() { 16.0 } else { 14.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(|| if grouped() { theme().card } else { theme().background })
}

pub(in crate::screens::settings) fn own_relay_panel(
    kept: impl Fn() -> SharedString + Copy + 'static,
    on_keep: impl Fn(String) + Copy + 'static,
) -> impl IntoElement {
    let initial = kept().to_string();
    let draft = signal(initial.clone());
    let dirty = signal(false);
    let last_kept = stored(initial);
    let probe = signal(ProbeState::Idle);
    let probe_seq = signal(0_u64);
    let show_setup = signal(false);
    let setup_method = signal("vps");
    let setup_domain = signal(String::new());
    let copied = signal(false);

    effect(move || {
        let current = kept().to_string();
        untracked(|| {
            if last_kept.with(|prev| *prev != current) {
                last_kept.replace(current.clone());
                let cur_draft = draft.get_untracked();
                if !dirty.get_untracked() || cur_draft.trim().is_empty() || cur_draft.trim() == current.trim() {
                    let changed_draft = cur_draft.trim() != current.trim();
                    draft.set(current);
                    dirty.set(false);
                    if changed_draft {
                        probe.set(ProbeState::Idle);
                    }
                }
            }
        });
    });

    let differs = move || {
        let current = draft.get();
        let trimmed = current.trim();
        !trimmed.is_empty() && trimmed != kept().as_str()
    };

    let save = move || {
        let value = draft.get_untracked().trim().to_owned();
        if !value.is_empty() && value != kept().as_str() {
            dirty.set(false);
            on_keep(value);
        }
    };

    let run_probe = move || {
        let target = draft.get_untracked().trim().to_owned();
        if target.is_empty() {
            probe.set(ProbeState::Err(tr_string("settings.network.own_relay.enter_first")));
            return;
        }
        let seq = probe_seq.get_untracked().wrapping_add(1);
        probe_seq.set(seq);
        probe.set(ProbeState::Testing);
        drop(spawn(async move {
            let result = icebow_ground::off_thread(move || icebow_link::probe_relay(&target)).await;
            if untracked(|| probe_seq.try_get()) != Some(seq) {
                return;
            }
            match result {
                Some(Ok(ok)) => {
                    let _ = probe.try_set(ProbeState::Ok { latency_ms: ok.latency_ms });
                }
                Some(Err(err)) => {
                    let _ = probe.try_set(ProbeState::Err(err));
                }
                None => {
                    let _ = probe.try_set(ProbeState::Err(tr_string("settings.network.own_relay.interrupted")));
                }
            }
        }));
    };

    let field = styled_text_input(
        "https://<token>@relay.example.com",
        "settings.network.own_relay.address_label",
        draft,
        move |text| {
            dirty.set(true);
            draft.set(text.to_owned());
            if !matches!(probe.get_untracked(), ProbeState::Idle) {
                probe.set(ProbeState::Idle);
            }
        },
        save,
    );

    let test_btn = row_button(
        move || {
            if matches!(probe.get(), ProbeState::Testing) {
                tr("settings.network.own_relay.testing")
            } else {
                tr("settings.network.own_relay.test")
            }
        },
        false,
    )
    .disabled(move || matches!(probe.get(), ProbeState::Testing) || draft.get().trim().is_empty())
    .accessibility_label(|| Some(tr("settings.network.own_relay.test_a11y")))
    .on_press(run_probe)
    .nav_focus_in_trap_when(
        2,
        10,
        false,
        move || !matches!(probe.get(), ProbeState::Testing) && !draft.get().trim().is_empty(),
        move || {
            run_probe();
            true
        },
    );

    let save_btn = button(Variant::Default, Size::Md, Tr("common.save"))
        .disabled(move || !differs())
        .accessibility_label(|| Some(tr("settings.network.own_relay.save_a11y")))
        .on_press(save)
        .nav_focus_in_trap_when(2, 11, false, differs, move || {
            save();
            true
        });

    let probe_status = when(
        move || !matches!(probe.get(), ProbeState::Idle | ProbeState::Testing),
        move || {
            dynamic(move || match probe.get() {
                ProbeState::Ok { latency_ms } => view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(view().size(px(7.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::SUCCESS))
                    .child(
                        label(
                            move || tr_args("settings.network.own_relay.connected_ms", &[("ms", &latency_ms)]),
                            Type::Meta,
                        )
                        .text_color(crate::ui::paint::FOREGROUND),
                    ),
                ProbeState::Err(err) => view().child(
                    label(SharedString::from(err), Type::Meta).text_pretty().text_color(crate::ui::paint::DESTRUCTIVE),
                ),
                ProbeState::Idle | ProbeState::Testing => view(),
            })
        },
    );

    let setup_toggle = view().flex_row().items_center().justify_between().gap_2().child(
        row_button(
            move || {
                if show_setup.get() {
                    tr("settings.network.own_relay.hide_setup")
                } else {
                    tr("settings.network.own_relay.show_setup")
                }
            },
            false,
        )
        .accessibility_label(|| Some(tr("settings.network.own_relay.toggle_setup_a11y")))
        .on_press(move || show_setup.update(|open| *open = !*open))
        .nav_focus_in_trap(2, 20, false, move || {
            show_setup.update(|open| *open = !*open);
            true
        }),
    );

    let setup_drawer = when(
        move || show_setup.get(),
        move || {
            let method_picker = segmented(
                "settings.network.own_relay.method_a11y",
                SegmentedStyle::Compact,
                vec![
                    ("vps", None, Tr("settings.network.own_relay.method_vps").into_reactive()),
                    ("docker", None, SharedString::new_static("Docker").into_reactive()),
                ],
                move || setup_method.get(),
                move |m| {
                    setup_method.set(m);
                    copied.set(false);
                },
            );

            let domain_input = styled_text_input(
                DEFAULT_DOMAIN,
                "settings.network.own_relay.domain_a11y",
                setup_domain,
                move |text| {
                    setup_domain.set(text.to_owned());
                    copied.set(false);
                },
                || {},
            );

            let command_text = move || SharedString::from(relay_setup_command(setup_method.get(), &setup_domain.get()));

            let copy_btn = row_copy_button(
                copied,
                || tr("settings.network.own_relay.copy_command"),
                || tr("settings.network.own_relay.copy_command_a11y"),
            )
            .on_press(move || {
                let cmd = relay_setup_command(setup_method.get_untracked(), &setup_domain.get_untracked());
                drop(set_clipboard_text(cmd));
                copied.set(true);
                set_timeout(Duration::from_secs(2), move || {
                    let _ = copied.try_set(false);
                });
            })
            .nav_focus_in_trap(2, 30, false, move || {
                let cmd = relay_setup_command(setup_method.get_untracked(), &setup_domain.get_untracked());
                drop(set_clipboard_text(cmd));
                copied.set(true);
                set_timeout(Duration::from_secs(2), move || {
                    let _ = copied.try_set(false);
                });
                true
            });

            view().gap_2p5().child(rule()).child(
                view()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                label(Tr("settings.network.own_relay.your_domain"), Type::Micro)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .font_weight(STRONG),
                            )
                            .child(method_picker),
                    )
                    .child(view().flex_row().items_center().child(domain_input))
                    .child(
                        view()
                            .p_3()
                            .gap_2()
                            .rounded(crate::ui::paint::CORNER_MD)
                            .bg(|| if grouped() { theme().background } else { theme().muted })
                            .child(
                                mono(command_text, Type::Micro).text_color(crate::ui::paint::FOREGROUND).text_pretty(),
                            )
                            .child(view().flex_row().justify_end().child(copy_btn)),
                    )
                    .child(note(Tr("settings.network.own_relay.dns_note"))),
            )
        },
    );

    view()
        .gap_2()
        .child(view().flex_row().items_center().gap_2().child(field).child(test_btn).child(save_btn))
        .child(probe_status)
        .child(setup_toggle)
        .child(setup_drawer)
}
