//! Settings → General (this computer & app preferences) and Settings → Appearance (theme,
//! app icon, notifications, quota strip).

use icebow_ground::{IN_BROWSER, off_thread};
use icebow_proto::{KeepAwake, SessionState};
use nsh_base::{input, theme};
use nsh_core::{file_dialog::FileFilter, platform::Os, prelude::*};

use crate::{
    desk::Desk,
    host::Host,
    i18n::{AppLanguage, Tr, l, tr, tr_args, tr_args_string, tr_string},
    prefs::{
        AppIcon, BACKDROP_TYPES, Backdrop, NoBackdrop, Palette, RemoteEditor, TextSize, custom_ssh_uri,
        detected_remote_editors, inspect_editor_app, quota_strip_hideable,
    },
    presence, timeline,
    ui::{
        Icon, NavFocusable, Pick, PickStyle, RowIconTone, STRONG, SegmentedStyle, Size, Type, Variant, button,
        confirm_destructive, group_of, label, mono, on_a_computer, pick, quiet_kept_field, row_button,
        row_ghost_icon_button, rule, segmented, setting, setting_with_status, share_slider, swatches, toggle,
        toggle_when,
    },
};

fn wake_status(mode: KeepAwake, awake_now: bool, display_awake_now: bool, active: usize) -> SharedString {
    match (mode, awake_now, display_awake_now) {
        (KeepAwake::Off, _, _) => SharedString::default(),
        (KeepAwake::Always, true, true) => tr("settings.general.keep_awake.status_always_on_display"),
        (KeepAwake::Always, true, false) => tr("settings.general.keep_awake.status_always_on"),
        (KeepAwake::Always, false, _) => tr("settings.general.keep_awake.status_always_waiting"),
        (KeepAwake::WhileBusy, true, true) if active == 1 => tr("settings.general.keep_awake.status_busy_one_display"),
        (KeepAwake::WhileBusy, true, true) if active > 1 => {
            tr_args("settings.general.keep_awake.status_busy_many_display", &[("count", &active)])
        }
        (KeepAwake::WhileBusy, true, true) => tr("settings.general.keep_awake.status_busy_display"),
        (KeepAwake::WhileBusy, true, false) if active == 1 => tr("settings.general.keep_awake.status_busy_one"),
        (KeepAwake::WhileBusy, true, false) if active > 1 => {
            tr_args("settings.general.keep_awake.status_busy_many", &[("count", &active)])
        }
        (KeepAwake::WhileBusy, true, false) => tr("settings.general.keep_awake.status_busy"),
        (KeepAwake::WhileBusy, false, _) => tr("settings.general.keep_awake.status_idle"),
    }
}

/// How many of the computer's sessions work, or wait on the person, now.
fn active_sessions(own: Host) -> usize {
    own.with_sessions(|sessions| {
        sessions
            .iter()
            .filter(|s| {
                matches!(s.state, SessionState::Running | SessionState::Waiting) || s.tasks.iter().any(timeline::live)
            })
            .count()
    })
}

/// What to ask before sessions stop running on the computer `name`, as a title and what it means:
/// nothing when no session is `active` there and no device is `paired` with it.
pub(in crate::screens::settings) fn stop_hosting_warning(
    active: usize,
    paired: bool,
    name: &str,
) -> Option<(SharedString, SharedString)> {
    if active == 0 && !paired {
        return None;
    }
    let title = match active {
        0 => tr("confirm.stop_hosting_title"),
        1 => tr("confirm.stop_hosting_title_one"),
        _ => tr_args("confirm.stop_hosting_title_many", &[("count", &active)]),
    };
    let about = if paired { "confirm.stop_hosting_about_reach" } else { "confirm.stop_hosting_about_work" };
    Some((title, tr_args(about, &[("name", &name)])))
}

/// Turns running sessions on this computer on or off, asking first where turning it off would end
/// work or cut off a paired device.
fn choose_local_host(desk: Desk, on: bool) {
    let warning = untracked(|| {
        let own = desk.own().filter(|_| !on)?;
        stop_hosting_warning(active_sessions(own), !own.devices().is_empty(), &own.called())
    });
    match warning {
        Some((title, about)) => {
            confirm_destructive(title, about, tr("confirm.stop_hosting_action"), move || desk.set_local_host(false));
        }
        None => desk.set_local_host(on),
    }
}

fn this_computer_group(desk: Desk, own: Option<Host>) -> Option<impl IntoElement> {
    if !on_a_computer() && own.is_none() {
        return None;
    }

    let local_host_row = on_a_computer().then(|| {
        let about = move || -> SharedString {
            if desk.local_host_on() {
                if let Some(why) = desk.start_failed() {
                    tr_args("settings.general.local_host.not_running", &[("reason", &why)])
                } else {
                    tr("settings.general.local_host.on_about")
                }
            } else {
                tr("settings.general.local_host.off_about")
            }
        };
        let retry = when(
            move || desk.own().is_some() && desk.start_failed().is_some(),
            move || {
                view().pb_2().child(
                    row_button(Tr("common.try_again"), false)
                        .accessibility_label(|| Some(tr("app.settings_general.try_starting_local_host_again")))
                        .on_press(move || desk.start_host())
                        .nav_focus_in_trap(2, 10, false, move || {
                            desk.start_host();
                            true
                        }),
                )
            },
        );
        view()
            .child(setting(
                Tr("settings.general.local_host.title"),
                about,
                toggle(
                    Tr("settings.general.local_host.title"),
                    move || desk.local_host_on(),
                    move |on| choose_local_host(desk, on),
                ),
                false,
            ))
            .child(retry)
    });

    let host_rows = own.map(|own| {
        let name = move || own.settings().map(|settings| SharedString::from(settings.name)).unwrap_or_default();
        let name_field = quiet_kept_field(
            tr("app.settings_general.computer_name"),
            name,
            Tr("settings.general.computer_name.placeholder"),
            false,
            move |name| {
                own.set("name", &name);
            },
        );
        let name_control = if crate::ui::compact() { name_field.w_full() } else { name_field.w(px(260.0)) };
        let name_row = setting(
            Tr("settings.general.computer_name.title"),
            Tr("settings.general.computer_name.about"),
            name_control,
            crate::ui::compact(),
        );

        let machine_spec = move || -> SharedString {
            let Some(settings) = own.settings() else { return SharedString::default() };
            let spec = settings.machine.summary(&settings.system);
            if settings.machine.capabilities.is_empty() {
                SharedString::from(spec)
            } else {
                SharedString::from(format!("{spec} \u{b7} {}", settings.machine.capabilities.join(", ")))
            }
        };
        let machine_note =
            move || own.settings().map(|settings| SharedString::from(settings.machine.note)).unwrap_or_default();
        let note_field = quiet_kept_field(
            tr("app.settings_general.note_for_agents"),
            machine_note,
            Tr("settings.general.hardware.placeholder"),
            false,
            move |text| own.set("machine_note", &text),
        );
        let hardware_row = view()
            .py_3()
            .gap_2()
            .child(
                view()
                    .gap_0p5()
                    .child(label(Tr("settings.general.hardware.title"), Type::Body).font_weight(FontWeight::MEDIUM))
                    .child(mono(machine_spec, Type::Micro).text_pretty().text_color(crate::ui::paint::MUTED_FG)),
            )
            .child(note_field)
            .child(
                label(Tr("settings.general.hardware.about"), Type::Micro)
                    .text_pretty()
                    .text_color(crate::ui::paint::MUTED_FG),
            );

        let keep_awake = move || own.settings().map(|settings| settings.keep_awake).unwrap_or_default();
        let keep_display_awake = move || own.settings().is_some_and(|settings| settings.keep_display_awake);
        let awake_now = move || own.settings().is_some_and(|settings| settings.awake_now);
        let display_awake_now = move || own.settings().is_some_and(|settings| settings.display_awake_now);
        let modes = vec![
            ("off", None, Tr("settings.general.keep_awake.off")),
            ("while_busy", None, Tr("settings.general.keep_awake.while_busy")),
            ("always", None, Tr("settings.general.keep_awake.always")),
        ];
        let sleep_control = segmented(
            "app.settings_general.keep_awake",
            SegmentedStyle::Standard,
            modes,
            move || keep_awake().as_str(),
            move |mode| own.set("keep_awake", mode),
        );
        let sleep_row = setting_with_status(
            Tr("settings.general.keep_awake.title"),
            Tr("settings.general.keep_awake.about"),
            awake_now,
            move || wake_status(keep_awake(), awake_now(), display_awake_now(), active_sessions(own)),
            sleep_control,
            crate::ui::compact(),
        );
        let display_sleep_about = move || {
            if keep_awake() == KeepAwake::Off {
                tr("settings.general.keep_display_awake.off_about")
            } else {
                tr("settings.general.keep_display_awake.about")
            }
        };
        let display_sleep_row = setting(
            Tr("settings.general.keep_display_awake.title"),
            display_sleep_about,
            toggle_when(
                Tr("settings.general.keep_display_awake.title"),
                move || keep_awake() != KeepAwake::Off,
                keep_display_awake,
                move |on| own.set("keep_display_awake", if on { "true" } else { "false" }),
            ),
            false,
        );

        view()
            .child(name_row)
            .child(rule())
            .child(hardware_row)
            .child(rule())
            .child(sleep_row)
            .child(rule())
            .child(display_sleep_row)
            .child(is_desktop().then(rule))
    });

    Some(group_of(Tr("settings.general.this_computer"), view().child(host_rows).child(local_host_row)))
}

fn local_editor_row(desk: Desk, own: Option<Host>) -> impl IntoElement {
    let prefs = desk.prefs();
    const CHOOSE_MANUALLY: &str = "choose_manually";
    let manual_open = signal(false);
    let draft_name = signal(prefs.custom_editor_name());
    let draft_uri = signal(prefs.custom_editor_uri());
    let browse_error = signal(Option::<String>::None);

    let open_manual = move || {
        draft_name.set(prefs.custom_editor_name());
        draft_uri.set(prefs.custom_editor_uri());
        browse_error.set(None);
        manual_open.set(true);
    };

    let choices = move || {
        let detected = detected_remote_editors();
        let mut items: Vec<Pick> = detected
            .iter()
            .map(|editor| Pick {
                key: editor.key().into(),
                name: editor.localized_name(),
                about: SharedString::default(),
            })
            .collect();
        if let Some(saved) = prefs.saved_remote_editor()
            && saved.is_builtin()
            && !detected.contains(&saved)
        {
            items.push(Pick {
                key: saved.key().into(),
                name: tr_args("settings.general.editor.not_found_name", &[("name", &saved.name())]),
                about: SharedString::default(),
            });
        }
        let custom_uri = prefs.custom_editor_uri();
        if prefs.remote_editor() == Some(RemoteEditor::Custom) || !custom_uri.trim().is_empty() {
            let custom_name = prefs.custom_editor_name();
            let name = if custom_name.trim().is_empty() {
                RemoteEditor::Custom.localized_name()
            } else {
                SharedString::from(custom_name)
            };
            items.push(Pick { key: RemoteEditor::Custom.key().into(), name, about: SharedString::default() });
        }
        items.push(Pick {
            key: CHOOSE_MANUALLY.into(),
            name: tr("settings.general.editor.choose_manually"),
            about: SharedString::default(),
        });
        items
    };

    let choose = move |key: &SharedString| {
        if key.as_str() == CHOOSE_MANUALLY {
            open_manual();
            return;
        }
        if let Some(editor) = RemoteEditor::from_key(key) {
            prefs.set_remote_editor(Some(editor));
            manual_open.set(false);
        }
    };

    let browse_app = move || {
        browse_error.set(None);
        let mut asks = file_dialog()
            .title(tr_string("settings.general.editor.choose_dialog_title"))
            .button_label(tr_string("common.choose"));
        match os() {
            Os::MacOs => {
                asks = asks.filter(FileFilter::new(tr_string("settings.general.editor.applications"), ["app"]));
            }
            Os::Windows => {
                asks = asks
                    .filter(FileFilter::new(tr_string("settings.general.editor.applications"), ["exe", "cmd", "bat"]));
            }
            _ => {}
        }
        drop(spawn(async move {
            match asks.open_file().await {
                Ok(Some(path)) => {
                    let (name, uri) = inspect_editor_app(&path);
                    draft_name.try_set(name);
                    draft_uri.try_set(uri);
                }
                Ok(None) => {}
                Err(why) => {
                    browse_error.try_set(Some(tr_args_string(
                        "settings.general.editor.file_chooser_error",
                        &[("reason", &why)],
                    )));
                }
            }
        }));
    };

    let manual_panel = when(
        move || manual_open.get(),
        move || {
            let save_valid = move || custom_ssh_uri(&draft_uri.get(), "host", "/repo/main.rs", None).is_some();
            let save_custom = move || {
                if !save_valid() {
                    return;
                }
                let name = draft_name.get_untracked();
                let uri = draft_uri.get_untracked();
                prefs.set_custom_editor(&name, &uri);
                manual_open.set(false);
            };

            let name_input = input()
                .value(move || draft_name.get())
                .on_change(move |text: &str| draft_name.set(text.to_owned()))
                .placeholder(Tr("settings.general.editor.name_placeholder"))
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(tr("app.settings_general.editor_name"))
                .auto_correct(false)
                .flex_1()
                .min_w(px(0.0))
                .h(px(34.0))
                .px_3()
                .text_size(px(13.5))
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD);

            let uri_input = input()
                .value(move || draft_uri.get())
                .on_change(move |text: &str| draft_uri.set(text.to_owned()))
                .on_submit(move |_: &str| save_custom())
                .placeholder("vscodium://vscode-remote/ssh-remote+{host}{path}{line}")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .label(Tr("settings.general.editor.ssh_uri_template"))
                .w_full()
                .h(px(34.0))
                .px_3()
                .text_size(px(13.0))
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD);

            let preview = dynamic(move || {
                let raw = draft_uri.get();
                if raw.trim().is_empty() {
                    return None::<View>;
                }
                match custom_ssh_uri(&raw, "mac-studio", "/repo/src/main.rs", Some(42)) {
                    Some(rendered) => Some(
                        view()
                            .px_2p5()
                            .py_1p5()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .bg(crate::ui::paint::MUTED)
                            .gap_0p5()
                            .child(
                                label(Tr("common.preview"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(
                                mono(SharedString::from(rendered), Type::Micro)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            ),
                    ),
                    None => Some(
                        view().child(
                            label(Tr("settings.general.editor.uri_error"), Type::Micro)
                                .text_color(crate::ui::paint::DESTRUCTIVE),
                        ),
                    ),
                }
            });

            let error_note = dynamic(move || {
                browse_error
                    .get()
                    .map(|err| label(SharedString::from(err), Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
            });

            view()
                .mb_3()
                .p_3()
                .gap_2p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::MUTED)
                .child(
                    view()
                        .gap_0p5()
                        .child(label(Tr("settings.general.editor.custom_title"), Type::Step).font_weight(STRONG))
                        .child(
                            label(Tr("settings.general.editor.custom_about"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(
                    view()
                        .gap_1()
                        .child(label(Tr("settings.general.editor.application"), Type::Micro).font_weight(STRONG))
                        .child(view().flex_row().items_center().gap_2().child(name_input).child(
                            row_button(Tr("common.browse_ellipsis"), false).on_press(browse_app).nav_focus_in_trap(
                                2,
                                20,
                                false,
                                move || {
                                    browse_app();
                                    true
                                },
                            ),
                        )),
                )
                .child(
                    view()
                        .gap_1()
                        .child(label(Tr("settings.general.editor.ssh_uri_template"), Type::Micro).font_weight(STRONG))
                        .child(uri_input)
                        .child(
                            label(Tr("settings.general.editor.ssh_uri_hint"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(preview)
                .child(error_note)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(
                            row_button(Tr("common.cancel"), false)
                                .on_press(move || manual_open.set(false))
                                .nav_focus_in_trap(2, 25, false, move || {
                                    manual_open.set(false);
                                    true
                                }),
                        )
                        .child(
                            button(Variant::Primary, Size::Sm, Tr("common.save"))
                                .disabled(move || !save_valid())
                                .on_press(save_custom)
                                .nav_focus_in_trap_when(2, 26, false, save_valid, move || {
                                    save_custom();
                                    true
                                }),
                        ),
                )
        },
    );

    let custom_summary = when(
        move || !manual_open.get() && prefs.remote_editor() == Some(RemoteEditor::Custom),
        move || {
            let uri = move || {
                let u = prefs.custom_editor_uri();
                if u.trim().is_empty() { tr("settings.general.editor.no_uri") } else { SharedString::from(u) }
            };
            view()
                .pb_2p5()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    mono(uri, Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(
                    row_ghost_icon_button(
                        || Icon::Edit,
                        RowIconTone::Neutral,
                        || false,
                        || tr("common.edit"),
                        || {
                            SharedString::from(format!(
                                "{}: {}",
                                tr("common.edit"),
                                tr("settings.general.editor.custom_title")
                            ))
                        },
                    )
                    .on_press(open_manual)
                    .nav_focus_in_trap(2, 20, false, move || {
                        open_manual();
                        true
                    }),
                )
        },
    );

    let has_own = own.is_some();
    let about = move || {
        let where_ssh = if has_own { tr("settings.nav.devices") } else { tr("settings.nav.computers") };
        tr_args("settings.general.editor.about", &[("section", &where_ssh)])
    };

    view()
        .child(setting(
            Tr("settings.general.editor.title"),
            about,
            pick(
                PickStyle::Standard,
                l("settings.general.editor.title"),
                choices,
                move || match prefs.remote_editor() {
                    Some(editor) => SharedString::from(editor.key()),
                    None => tr("settings.general.editor.not_set"),
                },
                || false,
                choose,
            ),
            false,
        ))
        .child(custom_summary)
        .child(manual_panel)
}

fn language_row(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let choices = move || {
        AppLanguage::ALL
            .into_iter()
            .map(|lang| Pick { key: lang.key().into(), name: lang.picker_name(), about: lang.picker_about() })
            .collect::<Vec<_>>()
    };
    let choose = move |key: &SharedString| {
        if let Some(lang) = AppLanguage::from_key(key) {
            prefs.set_language(lang);
        }
    };
    setting(
        Tr("settings.general.language.title"),
        "",
        pick(
            PickStyle::Standard,
            l("settings.general.language.title"),
            choices,
            move || SharedString::from(prefs.language().key()),
            || false,
            choose,
        ),
        false,
    )
}

fn pinned_quick_actions_group(desk: Desk) -> impl IntoElement {
    let pinned = move || desk.pinned_spells();
    when(
        move || !pinned().is_empty(),
        move || {
            let one = move |name: ReadSignal<String>, idx: ReadSignal<usize>| {
                let key = name.get_untracked();
                let key_status = key.clone();
                let key_press = key.clone();
                let key_nav = key.clone();
                let key_spoken = key.clone();
                let title = SharedString::from(format!("/{key}"));
                let about = move || -> SharedString {
                    let current_cmds = desk.usable_commands();
                    if let Some(cmd) = current_cmds.iter().find(|c| c.name.eq_ignore_ascii_case(&key_status)) {
                        if !cmd.about.trim().is_empty() {
                            return SharedString::from(cmd.about.clone());
                        }
                        return tr("settings.general.pinned_spells.available");
                    }
                    let known_elsewhere = desk.hosts().into_iter().any(|host| {
                        host.settings().is_some_and(|settings| {
                            settings
                                .agents
                                .iter()
                                .flat_map(|a| a.commands.iter())
                                .any(|c| c.name.eq_ignore_ascii_case(&key_status))
                                || settings
                                    .plugins
                                    .iter()
                                    .filter(|p| p.enabled)
                                    .flat_map(|p| p.commands.iter())
                                    .any(|c| c.name.eq_ignore_ascii_case(&key_status))
                        })
                    });
                    if known_elsewhere {
                        tr("settings.general.pinned_spells.other_agent")
                    } else {
                        tr("settings.general.pinned_spells.unavailable")
                    }
                };
                let order = 50_u16.saturating_add((idx.get_untracked().min(10) as u16) * 2);
                let remove = row_ghost_icon_button(
                    || Icon::Close,
                    RowIconTone::Neutral,
                    || false,
                    || tr("settings.general.pinned_spells.unpin"),
                    move || tr_args("app.line_along.unpin_title", &[("title", &format!("/{key_spoken}"))]),
                )
                .test_id(&format!("settings-unpin-spell-{key}"))
                .on_press(move || {
                    desk.toggle_pinned_spell(&key_press);
                })
                .nav_focus_in_trap(2, order, false, move || {
                    desk.toggle_pinned_spell(&key_nav);
                    true
                });
                view().child(when(move || idx.get() > 0, rule)).child(setting(title, about, remove, false))
            };
            group_of(
                Tr("settings.general.pinned_spells.title"),
                view().child(each(pinned, |name: &String| name.clone(), one)),
            )
        },
    )
}

pub(in crate::screens::settings) fn general(desk: Desk, own: Option<Host>) -> impl IntoElement {
    let prefs = desk.prefs();
    let has_tray = matches!(os(), Os::MacOs | Os::Windows);
    let has_writing = os() == Os::MacOs;
    let has_editor = on_a_computer();

    let mut app_rows: Vec<AnyElement> = Vec::new();
    let mut push_row = |el: AnyElement| {
        if !app_rows.is_empty() {
            app_rows.push(rule().into_element());
        }
        app_rows.push(el);
    };

    push_row(language_row(desk).into_element());

    push_row(
        setting(
            Tr("settings.general.notifications.title"),
            Tr("settings.general.notifications.about"),
            toggle(
                Tr("settings.general.notifications.title"),
                move || prefs.notifications(),
                move |on| prefs.set_notifications(on),
            ),
            false,
        )
        .into_element(),
    );

    if has_tray {
        let row_key = if os() == Os::MacOs { "settings.general.tray.macos" } else { "settings.general.tray.windows" };
        push_row(
            setting(
                Tr(row_key),
                Tr("settings.general.tray.about"),
                toggle(Tr(row_key), move || prefs.tray_icon(), move |shown| prefs.set_tray_icon(shown)),
                false,
            )
            .into_element(),
        );
    }

    if has_writing {
        push_row(
            setting(
                Tr("settings.general.spelling.title"),
                "",
                toggle(
                    Tr("settings.general.spelling.title"),
                    move || prefs.spell_check(),
                    move |on| prefs.set_spell_check(on),
                ),
                false,
            )
            .into_element(),
        );
    }

    if has_editor {
        push_row(local_editor_row(desk, own).into_element());
    }

    if on_a_computer() {
        let downloads = row_ghost_icon_button(
            || Icon::Folder,
            RowIconTone::Neutral,
            || false,
            || tr("common.show_folder"),
            || tr("common.show_folder"),
        )
        .on_press(|| drop(open_path(crate::host::downloads())))
        .nav_focus_in_trap(2, 40, false, || {
            drop(open_path(crate::host::downloads()));
            true
        });
        push_row(
            setting(
                Tr("settings.general.downloads.title"),
                SharedString::from(crate::host::downloads().to_string_lossy().into_owned()),
                downloads,
                false,
            )
            .into_element(),
        );
    }

    view()
        .child(this_computer_group(desk, own))
        .child(group_of(Tr("settings.general.app"), view().children(app_rows).child(super::speech::rows(desk))))
        .child(pinned_quick_actions_group(desk))
}

/// The picture behind the app: choosing one, how much of it shows, and taking it away.
fn backdrop_rows(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let there = computed(move || prefs.backdrop().is_some());
    let trouble = signal(SharedString::default());
    let choose = move || {
        drop(spawn(async move {
            let picked = if is_desktop() {
                let pictures = FileFilter::new(tr_string("settings.appearance.backdrop.pictures"), BACKDROP_TYPES);
                file_dialog().title(tr_string("settings.appearance.backdrop.title")).filter(pictures).open_file().await
            } else {
                desk.pick_gallery_paths().await.map(|files| files.and_then(|files| files.into_iter().next()))
            };
            let from = match picked {
                Ok(Some(from)) => from,
                Ok(None) => return,
                Err(why) => {
                    let _ = trouble.try_set(why.into());
                    return;
                }
            };
            let folder = prefs.backdrop_folder();
            let says = match off_thread(move || Backdrop::kept(&folder, &from)).await {
                Some(Ok(kept)) => {
                    prefs.set_backdrop(Some(kept));
                    SharedString::default()
                }
                Some(Err(NoBackdrop::NotAPicture)) => tr("settings.appearance.backdrop.not_a_picture"),
                Some(Err(NoBackdrop::TooLarge)) => tr("settings.appearance.backdrop.too_large"),
                Some(Err(NoBackdrop::NotKept(why))) => {
                    tr_args("settings.appearance.backdrop.not_kept", &[("why", &why)])
                }
                None => return,
            };
            let _ = trouble.try_set(says);
        }));
    };
    let remove = move || {
        trouble.set(SharedString::default());
        prefs.set_backdrop(None);
    };
    let choose_says = computed(move || {
        tr(if there.get() { "settings.appearance.backdrop.change" } else { "settings.appearance.backdrop.choose" })
    });
    let buttons = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(when(
            move || there.get(),
            move || {
                row_ghost_icon_button(
                    || Icon::Trash,
                    RowIconTone::Danger,
                    || false,
                    || tr("common.remove"),
                    || {
                        SharedString::from(format!(
                            "{}: {}",
                            tr("common.remove"),
                            tr("settings.appearance.backdrop.title")
                        ))
                    },
                )
                .on_press(remove)
                .nav_focus_in_trap(2, 41, false, move || {
                    remove();
                    true
                })
            },
        ))
        .child(
            row_ghost_icon_button(
                || Icon::Photo,
                RowIconTone::Neutral,
                || false,
                move || choose_says.get(),
                move || {
                    SharedString::from(format!(
                        "{}: {}",
                        choose_says.get().trim_end_matches('\u{2026}'),
                        tr("settings.appearance.backdrop.title")
                    ))
                },
            )
            .on_press(choose)
            .nav_focus_in_trap(2, 42, false, move || {
                choose();
                true
            }),
        );
    let about = move || {
        let trouble = trouble.get();
        if trouble.is_empty() { tr("settings.appearance.backdrop.about") } else { trouble }
    };
    let shows = when(
        move || there.get(),
        move || {
            let shown = move || prefs.backdrop().map_or(100, |behind| behind.shows);
            setting(
                Tr("settings.appearance.backdrop.shows"),
                "",
                view().w(px(180.0)).child(share_slider(
                    Tr("settings.appearance.backdrop.shows"),
                    shown,
                    move |shows| {
                        if let Some(behind) = prefs.backdrop() {
                            prefs.set_backdrop(Some(Backdrop { shows, ..behind }));
                        }
                    },
                )),
                false,
            )
        },
    );
    view()
        .child(rule())
        .child(setting(Tr("settings.appearance.backdrop.title"), about, buttons, crate::ui::compact()))
        .child(shows)
}

pub(in crate::screens::settings) fn appearance(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let chosen = move || match prefs.look() {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    let choose = move |look: &'static str| {
        prefs.set_look(match look {
            "light" => Appearance::Light,
            "dark" => Appearance::Dark,
            _ => Appearance::System,
        });
    };
    let looks = vec![
        ("system", Some(Icon::Contrast), Tr("settings.appearance.theme.system")),
        ("light", Some(Icon::Sun), Tr("settings.appearance.theme.light")),
        ("dark", Some(Icon::Moon), Tr("settings.appearance.theme.dark")),
    ];
    let theme_row = setting(
        Tr("settings.appearance.light_or_dark"),
        "",
        segmented("app.settings_general.theme", SegmentedStyle::Standard, looks, chosen, choose),
        crate::ui::compact(),
    );
    let palettes = Palette::ALL.map(|one| (one.key(), move || one.name(), crate::ui::palette_picture(one))).to_vec();
    let choose_palette = move |key: &str| prefs.set_palette(Palette::from_key(key).unwrap_or_default());
    let palette_row = view().child(rule()).child(
        view()
            .py_3()
            .gap_2p5()
            .child(label(Tr("settings.appearance.colors"), Type::Body).font_weight(FontWeight::MEDIUM))
            .child(swatches("settings.appearance.colors", palettes, move || prefs.palette().key(), choose_palette)),
    );
    let accent_row = when(
        move || accent_color().is_some(),
        move || {
            view().child(rule()).child(setting(
                Tr("settings.appearance.system_accent.title"),
                Tr("settings.appearance.system_accent.about"),
                toggle(
                    Tr("settings.appearance.system_accent.title"),
                    move || prefs.system_accent(),
                    move |on| prefs.set_system_accent(on),
                ),
                false,
            ))
        },
    );
    let sizes: Vec<(&'static str, Option<Icon>, Tr)> =
        TextSize::ALL.into_iter().map(|size| (size.key(), None, Tr(size.label_key()))).collect();
    let text_size_row = view().child(rule()).child(setting(
        Tr("settings.appearance.text_size.title"),
        "",
        segmented(
            "app.settings_general.text_size",
            SegmentedStyle::Standard,
            sizes,
            move || prefs.text_size().key(),
            move |key| prefs.set_text_size(TextSize::from_key(key).unwrap_or_default()),
        ),
        crate::ui::compact() || crate::ui::grouped(),
    ));
    let icon_row = presence::can_change_icon().then(|| {
        let icons = AppIcon::ALL.map(|icon| (icon.key(), Tr(icon.label_key()), presence::icon_svg(icon))).to_vec();
        let choose = move |key: &str| prefs.set_icon(AppIcon::from_key(key).unwrap_or_default());
        view().child(rule()).child(
            view()
                .py_3()
                .gap_2p5()
                .child(label(Tr("settings.appearance.app_icon"), Type::Body).font_weight(FontWeight::MEDIUM))
                .child(swatches("app.settings_general.app_icon", icons, move || prefs.icon().key(), choose)),
        )
    });

    let quota_row = quota_strip_hideable().then(|| {
        view()
            .child(setting(
                Tr("settings.appearance.quota_strip.title"),
                Tr("settings.appearance.quota_strip.about"),
                toggle(
                    Tr("settings.appearance.quota_strip.title"),
                    move || prefs.quota_strip(),
                    move |shown| prefs.set_quota_strip(shown),
                ),
                false,
            ))
            .child(rule())
    });
    let cursor_blink_row = view().child(setting(
        Tr("settings.appearance.cursor_blink.title"),
        Tr("settings.appearance.cursor_blink.about"),
        toggle(
            Tr("settings.appearance.cursor_blink.title"),
            move || prefs.terminal_cursor_blink(),
            move |on| prefs.set_terminal_cursor_blink(on),
        ),
        false,
    ));
    let cmd_key_row = (!is_desktop()).then(|| {
        view().child(rule()).child(setting(
            Tr("settings.appearance.cmd_key.title"),
            Tr("settings.appearance.cmd_key.about"),
            toggle(
                Tr("settings.appearance.cmd_key.title"),
                move || prefs.terminal_cmd_key(),
                move |on| prefs.set_terminal_cmd_key(on),
            ),
            false,
        ))
    });

    view()
        .child(group_of(
            Tr("settings.appearance.theme.group"),
            view()
                .child(theme_row)
                .child(palette_row)
                // It is kept as a picture in a folder, which a page has none of.
                .child((!IN_BROWSER).then(|| backdrop_rows(desk)))
                .child(accent_row)
                .child(text_size_row)
                .child(super::fonts::font_rows(desk))
                .child(icon_row),
        ))
        .child(group_of(
            Tr("settings.appearance.interface"),
            view().child(quota_row).child(cursor_blink_row).child(cmd_key_row),
        ))
}

#[cfg(test)]
mod pinned_spells_ui_tests {
    use super::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn PinnedSpellsSettingsBench() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-settings-pinned-spells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        assert!(desk.toggle_pinned_spell("removed-plugin-cmd"));
        assert!(desk.toggle_pinned_spell("claude-only"));
        let count = move || SharedString::from(format!("pins:{}", desk.pinned_spells().len()));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().size_full().p_4().gap_2().child(label(count, Type::Micro)).child(pinned_quick_actions_group(desk))
        })
    }

    #[test]
    fn settings_lists_unavailable_pinned_spells_and_allows_unpinning() {
        let mut config = EngineConfig::new(Root::of::<PinnedSpellsSettingsBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size { width: px(560.0), height: px(420.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:pins:2").unwrap();
        app.wait_for("text:/removed-plugin-cmd").unwrap();
        app.wait_for("text:Not currently available").unwrap();
        app.press("id:settings-unpin-spell-removed-plugin-cmd").unwrap();
        app.wait_for("text:pins:1").unwrap();
        app.wait_for_gone("text:/removed-plugin-cmd", std::time::Duration::from_secs(2)).unwrap();
    }
}
