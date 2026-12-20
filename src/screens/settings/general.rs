//! Settings → General (this computer & app preferences) and Settings → Appearance (theme,
//! app icon, notifications, quota strip).

use icebow_proto::{KeepAwake, SessionState};
use nsh_base::{input, theme};
use nsh_core::{
    file_dialog::{FileFilter, OpenDialog},
    platform::Os,
    prelude::*,
};

use crate::{
    desk::Desk,
    host::Host,
    prefs::{
        AppIcon, RemoteEditor, TextSize, custom_ssh_uri, detected_remote_editors, inspect_editor_app,
        quota_strip_hideable,
    },
    presence, timeline,
    ui::{
        Corner, Icon, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner,
        group_of, label, mono, pick, quiet_kept_field, row_button, rule, segmented, setting, setting_with_status,
        swatches, toggle,
    },
};

fn wake_status(mode: KeepAwake, awake_now: bool, active: usize) -> SharedString {
    match (mode, awake_now) {
        (KeepAwake::Off, _) => "Off \u{b7} System sleeps normally.".into(),
        (KeepAwake::Always, true) => "Holding system awake \u{b7} Always on.".into(),
        (KeepAwake::Always, false) => "Always on \u{b7} Waiting for host wake assertion.".into(),
        (KeepAwake::WhileBusy, true) if active == 1 => "Holding system awake \u{b7} 1 session active.".into(),
        (KeepAwake::WhileBusy, true) if active > 1 => {
            format!("Holding system awake \u{b7} {active} sessions active.").into()
        }
        (KeepAwake::WhileBusy, true) => "Holding system awake while work runs.".into(),
        (KeepAwake::WhileBusy, false) => "Idle \u{b7} Keeps awake while sessions are running.".into(),
    }
}

fn this_computer_group(desk: Desk, own: Option<Host>) -> Option<impl IntoElement> {
    if !is_desktop() && own.is_none() {
        return None;
    }

    let local_host_row = is_desktop().then(|| {
        let about = move || -> SharedString {
            if desk.local_host_on() {
                if let Some(why) = desk.start_failed() {
                    format!("Not running: {why}").into()
                } else {
                    "Runs Icebow\u{2019}s host here so you can work on local folders too.".into()
                }
            } else {
                "Client only. Sessions run on your paired computers; no local host runs here.".into()
            }
        };
        let retry = when(
            move || desk.own().is_some() && desk.start_failed().is_some(),
            move || {
                view().pb_2().child(
                    row_button("Try again", false)
                        .accessibility_label(|| Some("Try starting local host again".into()))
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
                "Run local host",
                about,
                toggle("Run local host", move || desk.local_host_on(), move |on| desk.set_local_host(on)),
                false,
            ))
            .child(retry)
    });

    let host_rows = own.map(|own| {
        let name = move || own.settings().map(|settings| SharedString::from(settings.name)).unwrap_or_default();
        let name_field = quiet_kept_field("Computer name", name, "This computer\u{2019}s name", false, move |name| {
            own.set("name", &name);
        });
        let name_control = if crate::ui::compact() { name_field.w_full() } else { name_field.w(px(260.0)) };
        let name_row = setting("Name", "Shown to paired devices and agents.", name_control, crate::ui::compact());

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
            "Note for agents",
            machine_note,
            "Optional note (e.g. CUDA build box, travel laptop)",
            false,
            move |text| own.set("machine_note", &text),
        );
        let hardware_row = view()
            .py_3()
            .gap_2()
            .child(
                view()
                    .gap_0p5()
                    .child(label("Hardware & agent note", Type::Body).font_weight(FontWeight::MEDIUM))
                    .child(mono(machine_spec, Type::Micro).text_pretty().text_color(|| theme().muted_foreground)),
            )
            .child(note_field)
            .child(
                label(
                    "Shared with agents so they know this computer\u{2019}s hardware and can choose where to run work.",
                    Type::Micro,
                )
                .text_pretty()
                .text_color(|| theme().muted_foreground),
            );

        let keep_awake = move || own.settings().map(|settings| settings.keep_awake).unwrap_or_default();
        let awake_now = move || own.settings().is_some_and(|settings| settings.awake_now);
        let active_sessions = move || {
            own.sessions()
                .into_iter()
                .filter(|s| {
                    matches!(s.state, SessionState::Running | SessionState::Waiting)
                        || s.tasks.iter().any(timeline::live)
                })
                .count()
        };
        let modes = vec![("off", None, "Off"), ("while_busy", None, "While busy"), ("always", None, "Always")];
        let sleep_control = segmented(
            "Keep awake",
            SegmentedStyle::Standard,
            modes,
            move || keep_awake().as_str(),
            move |mode| own.set("keep_awake", mode),
        );
        let sleep_row = setting_with_status(
            "Keep awake",
            "Display may still sleep.",
            awake_now,
            move || wake_status(keep_awake(), awake_now(), active_sessions()),
            sleep_control,
            crate::ui::compact(),
        );

        view()
            .child(is_desktop().then(rule))
            .child(name_row)
            .child(rule())
            .child(hardware_row)
            .child(rule())
            .child(sleep_row)
    });

    Some(group_of("This computer", view().child(local_host_row).child(host_rows)))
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
            .map(|editor| Pick { key: editor.key().into(), name: editor.name().into(), about: editor.about().into() })
            .collect();
        if let Some(saved) = prefs.saved_remote_editor()
            && saved.is_builtin()
            && !detected.contains(&saved)
        {
            items.push(Pick {
                key: saved.key().into(),
                name: format!("{} (not found)", saved.name()).into(),
                about: "Saved editor was not detected on this computer.".into(),
            });
        }
        let custom_uri = prefs.custom_editor_uri();
        if prefs.remote_editor() == RemoteEditor::Custom || !custom_uri.trim().is_empty() {
            let custom_name = prefs.custom_editor_name();
            let name = if custom_name.trim().is_empty() { RemoteEditor::Custom.name().to_owned() } else { custom_name };
            let about = if custom_uri.trim().is_empty() { RemoteEditor::Custom.about().to_owned() } else { custom_uri };
            items.push(Pick { key: RemoteEditor::Custom.key().into(), name: name.into(), about: about.into() });
        }
        items.push(Pick {
            key: RemoteEditor::LocalCopy.key().into(),
            name: RemoteEditor::LocalCopy.name().into(),
            about: RemoteEditor::LocalCopy.about().into(),
        });
        items.push(Pick {
            key: CHOOSE_MANUALLY.into(),
            name: "Choose manually\u{2026}".into(),
            about: "Pick an app or enter a custom SSH URI.".into(),
        });
        items
    };

    let choose = move |key: &SharedString| {
        if key.as_str() == CHOOSE_MANUALLY {
            open_manual();
            return;
        }
        if let Some(editor) = RemoteEditor::from_key(key) {
            prefs.set_remote_editor(editor);
            manual_open.set(false);
        }
    };

    let browse_app = move || {
        browse_error.set(None);
        let mut asks = OpenDialog::files().title("Choose local editor").button_label("Choose");
        match os() {
            Os::MacOs => {
                asks = asks.filter(FileFilter::new("Applications", ["app"]));
            }
            Os::Windows => {
                asks = asks.filter(FileFilter::new("Applications", ["exe", "cmd", "bat"]));
            }
            _ => {}
        }
        drop(spawn(async move {
            match pick_paths(asks).await {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.into_iter().next() {
                        let (name, uri) = inspect_editor_app(&path);
                        draft_name.try_set(name);
                        draft_uri.try_set(uri);
                    }
                }
                Ok(None) => {}
                Err(why) => {
                    browse_error.try_set(Some(format!("Could not open file chooser: {why}")));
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
                .placeholder("e.g. VSCodium, Trae, Windsurf")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label("Editor name")
                .flex_1()
                .min_w(px(0.0))
                .h(px(34.0))
                .px_3()
                .text_size(px(13.5))
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);

            let uri_input = input()
                .value(move || draft_uri.get())
                .on_change(move |text: &str| draft_uri.set(text.to_owned()))
                .on_submit(move |_: &str| save_custom())
                .placeholder("vscodium://vscode-remote/ssh-remote+{host}{path}{line}")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .label("SSH URI template")
                .w_full()
                .h(px(34.0))
                .px_3()
                .text_size(px(13.0))
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);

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
                            .rounded(|| corner(Corner::Small))
                            .bg(|| theme().muted)
                            .gap_0p5()
                            .child(
                                label("Preview", Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(mono(SharedString::from(rendered), Type::Micro).text_color(|| theme().foreground)),
                    ),
                    None => Some(
                        view().child(
                            label("Enter a URI scheme (like vscodium) or a full template containing ://.", Type::Micro)
                                .text_color(|| theme().destructive),
                        ),
                    ),
                }
            });

            let error_note = dynamic(move || {
                browse_error
                    .get()
                    .map(|err| label(SharedString::from(err), Type::Micro).text_color(|| theme().destructive))
            });

            view()
                .mb_3()
                .p_3()
                .gap_2p5()
                .rounded(|| corner(Corner::Medium))
                .bg(|| theme().muted)
                .child(
                    view().gap_0p5().child(label("Custom local editor", Type::Step).font_weight(STRONG)).child(
                        label("Pick an app to detect its URI scheme, or enter a custom SSH URI template.", Type::Micro)
                            .text_color(|| theme().muted_foreground),
                    ),
                )
                .child(view().gap_1().child(label("Application", Type::Micro).font_weight(STRONG)).child(
                    view().flex_row().items_center().gap_2().child(name_input).child(
                        row_button("Browse\u{2026}", false).on_press(browse_app).nav_focus_in_trap(
                            2,
                            20,
                            false,
                            move || {
                                browse_app();
                                true
                            },
                        ),
                    ),
                ))
                .child(
                    view()
                        .gap_1()
                        .child(label("SSH URI template", Type::Micro).font_weight(STRONG))
                        .child(uri_input)
                        .child(
                            label("Tokens: {host}, {path}, {line}. Or enter a URI scheme like vscodium.", Type::Micro)
                                .text_color(|| theme().muted_foreground),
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
                        .child(row_button("Cancel", false).on_press(move || manual_open.set(false)).nav_focus_in_trap(
                            2,
                            25,
                            false,
                            move || {
                                manual_open.set(false);
                                true
                            },
                        ))
                        .child(
                            button(Variant::Primary, Size::Sm, "Save")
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
        move || !manual_open.get() && prefs.remote_editor() == RemoteEditor::Custom,
        move || {
            let uri = move || {
                let u = prefs.custom_editor_uri();
                if u.trim().is_empty() { SharedString::from("No SSH URI configured.") } else { SharedString::from(u) }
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
                        .text_color(|| theme().muted_foreground),
                )
                .child(row_button("Edit\u{2026}", false).on_press(open_manual).nav_focus_in_trap(
                    2,
                    20,
                    false,
                    move || {
                        open_manual();
                        true
                    },
                ))
        },
    );

    let where_ssh = if own.is_some() { "Devices" } else { "Computers" };
    let about = SharedString::from(format!(
        "Files on paired computers open over SSH if an SSH host is set in {where_ssh}, or as a local copy."
    ));

    view()
        .child(setting(
            "Local editor",
            about,
            pick(
                PickStyle::Standard,
                || "Local editor".into(),
                choices,
                move || SharedString::from(prefs.remote_editor().key()),
                || false,
                choose,
            ),
            false,
        ))
        .child(custom_summary)
        .child(manual_panel)
}

pub(super) fn general(desk: Desk, own: Option<Host>) -> impl IntoElement {
    let prefs = desk.prefs();
    let has_tray = matches!(os(), Os::MacOs | Os::Windows);
    let has_writing = os() == Os::MacOs;
    let has_editor = is_desktop();

    let mut app_rows: Vec<AnyElement> = Vec::new();
    let mut push_row = |el: AnyElement| {
        if !app_rows.is_empty() {
            app_rows.push(rule().into_element());
        }
        app_rows.push(el);
    };

    if has_tray {
        let row_name = if os() == Os::MacOs { "Show in menu bar" } else { "Show in system tray" };
        push_row(
            setting(
                row_name,
                "Session status, quota, and Keep awake.",
                toggle(row_name, move || prefs.tray_icon(), move |shown| prefs.set_tray_icon(shown)),
                false,
            )
            .into_element(),
        );
    }

    if has_writing {
        push_row(
            setting(
                "Check spelling and grammar",
                "While you type a message.",
                toggle("Check spelling and grammar", move || prefs.spell_check(), move |on| prefs.set_spell_check(on)),
                false,
            )
            .into_element(),
        );
    }

    if has_editor {
        push_row(local_editor_row(desk, own).into_element());
    }

    let downloads = row_button("Show folder", false)
        .on_press(|| drop(open_path(crate::host::downloads())))
        .nav_focus_in_trap(2, 40, false, || {
            drop(open_path(crate::host::downloads()));
            true
        });
    push_row(
        setting(
            "Downloads",
            SharedString::from(crate::host::downloads().to_string_lossy().into_owned()),
            downloads,
            false,
        )
        .into_element(),
    );

    view().child(this_computer_group(desk, own)).child(group_of("App", view().children(app_rows)))
}

pub(super) fn appearance(desk: Desk) -> impl IntoElement {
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
        ("system", Some(Icon::Contrast), "System"),
        ("light", Some(Icon::Sun), "Light"),
        ("dark", Some(Icon::Moon), "Dark"),
    ];
    let theme_row = setting(
        "Light or dark",
        "",
        segmented("Theme", SegmentedStyle::Standard, looks, chosen, choose),
        crate::ui::compact(),
    );
    let accent_row = when(
        move || accent_color().is_some(),
        move || {
            view().child(rule()).child(setting(
                "Use system accent color",
                "For focus rings, highlights, and links.",
                toggle("Use system accent color", move || prefs.system_accent(), move |on| prefs.set_system_accent(on)),
                false,
            ))
        },
    );
    let sizes: Vec<(&'static str, Option<Icon>, &'static str)> =
        TextSize::ALL.into_iter().map(|size| (size.key(), None, size.name())).collect();
    let text_size_row = view().child(rule()).child(setting(
        "Text size",
        "",
        segmented(
            "Text size",
            SegmentedStyle::Standard,
            sizes,
            move || prefs.text_size().key(),
            move |key| prefs.set_text_size(TextSize::from_key(key).unwrap_or_default()),
        ),
        crate::ui::compact() || crate::ui::grouped(),
    ));
    let icon_row = presence::can_change_icon().then(|| {
        let icons = AppIcon::ALL.map(|icon| (icon.key(), icon.name(), presence::icon_svg(icon))).to_vec();
        let choose = move |key: &str| prefs.set_icon(AppIcon::from_key(key).unwrap_or_default());
        view().child(rule()).child(
            view()
                .py_3()
                .gap_2p5()
                .child(label("App icon", Type::Body).font_weight(FontWeight::MEDIUM))
                .child(swatches("App icon", icons, move || prefs.icon().key(), choose)),
        )
    });

    let notif_row = setting(
        "Show notifications",
        "When a session finishes or needs you while Icebow is in the background.",
        toggle("Show notifications", move || prefs.notifications(), move |on| prefs.set_notifications(on)),
        false,
    );
    let quota_row = quota_strip_hideable().then(|| {
        view().child(rule()).child(setting(
            "Show quota strip",
            "Agents\u{2019} remaining quota under the sessions list.",
            toggle("Show quota strip", move || prefs.quota_strip(), move |shown| prefs.set_quota_strip(shown)),
            false,
        ))
    });
    let cursor_blink_row = view().child(rule()).child(setting(
        "Blink terminal cursor",
        "In Terminal and Rex panes.",
        toggle(
            "Blink terminal cursor",
            move || prefs.terminal_cursor_blink(),
            move |on| prefs.set_terminal_cursor_blink(on),
        ),
        false,
    ));
    let cmd_key_row = (!is_desktop()).then(|| {
        view().child(rule()).child(setting(
            "Command key in terminal bar",
            "Show a \u{2318} modifier key in the mobile terminal toolbar.",
            toggle(
                "Command key in terminal bar",
                move || prefs.terminal_cmd_key(),
                move |on| prefs.set_terminal_cmd_key(on),
            ),
            false,
        ))
    });

    view()
        .child(group_of("Theme", view().child(theme_row).child(accent_row).child(text_size_row).child(icon_row)))
        .child(group_of(
            "Interface",
            view().child(notif_row).child(quota_row).child(cursor_blink_row).child(cmd_key_row),
        ))
}
