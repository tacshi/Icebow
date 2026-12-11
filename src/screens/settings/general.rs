//! Settings → General (local host, machine info, sleep, remote editor, outbound proxy, tray,
//! writing, downloads) and Settings → Appearance (theme, app icon, notifications, quota strip).

use alton_proto::{KeepAwake, ProxyMode, ProxySettings, SessionState};
use nsh_base::{input, theme};
use nsh_core::{
    file_dialog::{FileFilter, OpenDialog},
    platform::Os,
    prelude::*,
};

use crate::{
    desk::Desk,
    host::Host,
    prefs::{AppIcon, RemoteEditor, custom_ssh_uri, detected_remote_editors, inspect_editor_app, quota_strip_hideable},
    presence, timeline,
    ui::{
        Brand, Corner, Icon, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner, group_of,
        kept_field, label, mono, note, pick, row_button, rule, segmented, setting, spaced, status_note, swatches,
        toggle,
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

pub(super) fn proxy_about(mode: ProxyMode, has_local_host: bool) -> &'static str {
    match mode {
        ProxyMode::System => "Follows your operating system and environment proxy settings.",
        ProxyMode::None => "Connects directly, ignoring system and environment proxy settings.",
        ProxyMode::Custom if has_local_host => "Routes relays, updates, GitHub, and agents through the proxy below.",
        ProxyMode::Custom => "Routes remote relay connections through the proxy below.",
    }
}

pub(super) fn proxy_status(
    mode: ProxyMode,
    saved: &ProxySettings,
    system_proxy: &alton_link::SystemProxy,
) -> (bool, String) {
    match mode {
        ProxyMode::System => match system_proxy.primary_display() {
            Some(display) => (true, format!("Using system proxy \u{b7} {display}")),
            None => (false, "System proxy \u{b7} Direct (none configured).".to_owned()),
        },
        ProxyMode::None => (false, "Direct connection \u{b7} System proxy ignored.".to_owned()),
        ProxyMode::Custom => {
            if saved.mode == ProxyMode::Custom && !saved.url.trim().is_empty() {
                (true, format!("Routing through {}", ProxySettings::redact_url(&saved.url)))
            } else {
                (false, "Enter a proxy URL below and save to apply.".to_owned())
            }
        }
    }
}

fn proxy_settings(desk: Desk) -> ProxySettings {
    desk.own().and_then(|own| own.settings()).map(|settings| settings.proxy).unwrap_or_else(|| desk.prefs().proxy())
}

fn save_proxy_settings(desk: Desk, settings: ProxySettings) -> Result<(), String> {
    let clean = settings.normalized()?;
    let changed = desk.prefs().set_proxy(clean.clone());
    if let Some(own) = desk.own()
        && let Ok(encoded) = serde_json::to_string(&clean)
    {
        own.set("proxy", &encoded);
    }
    if changed {
        for host in untracked(|| desk.hosts()) {
            if host.elsewhere() {
                host.reconnect();
            }
        }
    }
    Ok(())
}

pub(super) fn proxy_group(desk: Desk) -> impl IntoElement {
    let initial = proxy_settings(desk);
    let editing_custom = signal(false);
    let draft_url = signal(initial.url.clone());
    let draft_no_proxy = signal(initial.no_proxy.clone());
    let save_error = signal(Option::<String>::None);
    let system_proxy = signal(alton_link::detect_system_proxy());

    let last_saved = stored(initial);
    effect(move || {
        let current = proxy_settings(desk);
        untracked(|| {
            if last_saved.with(|prev| *prev != current) {
                if !editing_custom.get_untracked() || current.mode == ProxyMode::Custom {
                    draft_url.set(current.url.clone());
                    draft_no_proxy.set(current.no_proxy.clone());
                }
                if current.mode == ProxyMode::Custom {
                    editing_custom.set(false);
                }
                last_saved.replace(current);
            }
        });
    });

    let shown_mode = move || {
        if editing_custom.get() { ProxyMode::Custom } else { proxy_settings(desk).mode }
    };

    let choose_mode = move |key: &'static str| {
        save_error.set(None);
        let Some(mode) = ProxyMode::parse(key) else { return };
        let current = proxy_settings(desk);
        match mode {
            ProxyMode::System | ProxyMode::None => {
                editing_custom.set(false);
                if mode == ProxyMode::System {
                    alton_link::invalidate_system_proxy_cache();
                    system_proxy.set(alton_link::detect_system_proxy());
                }
                let next = ProxySettings { mode, ..current };
                if let Err(err) = save_proxy_settings(desk, next) {
                    save_error.set(Some(err));
                }
            }
            ProxyMode::Custom => {
                if !current.url.trim().is_empty() {
                    editing_custom.set(false);
                    draft_url.set(current.url.clone());
                    draft_no_proxy.set(current.no_proxy.clone());
                    let next = ProxySettings { mode: ProxyMode::Custom, ..current };
                    if let Err(err) = save_proxy_settings(desk, next) {
                        save_error.set(Some(err));
                    }
                } else {
                    editing_custom.set(true);
                }
            }
        }
    };

    let save_custom = move || {
        let next = ProxySettings {
            mode: ProxyMode::Custom,
            url: draft_url.get_untracked(),
            no_proxy: draft_no_proxy.get_untracked(),
        };
        match save_proxy_settings(desk, next) {
            Ok(()) => {
                save_error.set(None);
                editing_custom.set(false);
            }
            Err(err) => save_error.set(Some(err)),
        }
    };

    let modes = vec![("system", None, "System"), ("none", None, "No proxy"), ("custom", None, "Custom")];
    let mode_control = segmented("Proxy", SegmentedStyle::Standard, modes, move || shown_mode().as_str(), choose_mode);

    let about = move || SharedString::from(proxy_about(shown_mode(), desk.own().is_some()));
    let status = move || proxy_status(shown_mode(), &proxy_settings(desk), &system_proxy.get());

    let custom_editor = when(
        move || shown_mode() == ProxyMode::Custom,
        move || {
            let validation = move || {
                let raw = draft_url.get();
                if raw.trim().is_empty() { Ok(None) } else { ProxySettings::validate_url(&raw).map(Some) }
            };
            let can_save = move || {
                let Ok(Some(valid_url)) = validation() else { return false };
                let current = proxy_settings(desk);
                let next_no_proxy = ProxySettings::normalize_no_proxy(&draft_no_proxy.get());
                current.mode != ProxyMode::Custom || current.url != valid_url || current.no_proxy != next_no_proxy
            };
            let is_socks = move || validation().ok().flatten().is_some_and(|url| ProxySettings::is_socks_url(&url));
            let url_input = input()
                .value(move || draft_url.get())
                .on_change(move |text: &str| {
                    save_error.set(None);
                    draft_url.set(text.to_owned());
                })
                .on_submit(move |_: &str| {
                    if can_save() {
                        save_custom();
                    }
                })
                .placeholder("http://127.0.0.1:7890 or socks5://127.0.0.1:1080")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .label("Proxy URL")
                .w_full()
                .h(px(34.0))
                .px_3()
                .text_size(px(13.0))
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);

            let bypass_input = input()
                .value(move || draft_no_proxy.get())
                .on_change(move |text: &str| {
                    save_error.set(None);
                    draft_no_proxy.set(text.to_owned());
                })
                .on_submit(move |_: &str| {
                    if can_save() {
                        save_custom();
                    }
                })
                .placeholder("localhost, 127.0.0.1, .local")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .label("Bypass proxy for")
                .w_full()
                .h(px(34.0))
                .px_3()
                .text_size(px(13.0))
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);

            let error_line = dynamic(move || {
                let err = save_error.get().or_else(|| validation().err());
                err.map(|msg| label(SharedString::from(msg), Type::Micro).text_color(|| theme().destructive))
            });

            let socks_note = when(is_socks, || {
                note(
                    "SOCKS proxies apply to HTTP requests, downloads, GitHub, and agents. Relays require an http:// or https:// proxy.",
                )
            });

            let cancel_btn = when(
                move || editing_custom.get() && proxy_settings(desk).mode != ProxyMode::Custom,
                move || {
                    row_button("Cancel", false).on_press(move || {
                        let current = proxy_settings(desk);
                        draft_url.set(current.url);
                        draft_no_proxy.set(current.no_proxy);
                        save_error.set(None);
                        editing_custom.set(false);
                    })
                },
            );

            view()
                .child(rule())
                .child(
                    view()
                        .py_3()
                        .gap_2p5()
                        .child(
                            view()
                                .gap_1()
                                .child(label("Proxy URL", Type::Micro).font_weight(STRONG))
                                .child(url_input),
                        )
                        .child(
                            view()
                                .gap_1()
                                .child(label("Bypass proxy for (optional)", Type::Micro).font_weight(STRONG))
                                .child(bypass_input)
                                .child(
                                    label(
                                        "Comma-separated hosts, domains, or CIDRs that connect directly. Loopback addresses are always bypassed.",
                                        Type::Micro,
                                    )
                                    .text_color(|| theme().muted_foreground),
                                ),
                        )
                        .child(socks_note)
                        .child(error_line)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(cancel_btn)
                                .child(
                                    button(Variant::Primary, Size::Sm, "Save")
                                        .disabled(move || !can_save())
                                        .on_press(save_custom),
                                ),
                        ),
                )
        },
    );

    group_of(
        "Proxy",
        view()
            .child(setting("Outbound proxy", about, mode_control, crate::ui::compact()))
            .child(rule())
            .child(status_note(move || status().0, move || SharedString::from(status().1)))
            .child(custom_editor),
    )
}

pub(super) fn general(desk: Desk, own: Option<Host>) -> impl IntoElement {
    let local_host = is_desktop().then(|| {
        let about = move || -> SharedString {
            if desk.own().is_some() {
                if let Some(why) = desk.start_failed() {
                    format!("Not running: {why}").into()
                } else {
                    "Runs Alton\u{2019}s host here so you can work on local folders too.".into()
                }
            } else {
                "Client only. Sessions run on your paired computers; no local host runs here.".into()
            }
        };
        let retry = when(
            move || desk.own().is_some() && desk.start_failed().is_some(),
            move || {
                view().pt_1p5().child(
                    row_button("Try again", false)
                        .accessibility_label(|| Some("Try starting local host again".into()))
                        .on_press(move || desk.start_host()),
                )
            },
        );
        group_of(
            "This computer",
            view()
                .child(setting(
                    "Run local host",
                    about,
                    toggle("Run local host", move || desk.own().is_some(), move |on| desk.set_local_host(on)),
                    false,
                ))
                .child(retry),
        )
    });

    let host_groups = own.map(|own| {
        let name = move || own.settings().map(|settings| SharedString::from(settings.name)).unwrap_or_default();
        let named =
            kept_field("Computer name", name, "This computer\u{2019}s name", false, move |name| own.set("name", &name));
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
        let note_field = kept_field(
            "Note for agents",
            machine_note,
            "Optional note (e.g. CUDA build box, travel laptop)",
            false,
            move |text| own.set("machine_note", &text),
        );
        let machine_group = group_of(
            "Machine info",
            spaced(
                view()
                    .gap_2()
                    .child(note(machine_spec))
                    .child(note_field)
                    .child(note(
                        "Shared with agents so they know this computer\u{2019}s hardware and can choose where to run work.",
                    )),
            ),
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
        let sleep = view()
            .child(setting("Keep awake", "Display may still sleep.", sleep_control, crate::ui::compact()))
            .child(rule())
            .child(status_note(awake_now, move || wake_status(keep_awake(), awake_now(), active_sessions())));
        let allow_tunnels = move || own.settings().is_some_and(|settings| settings.allow_tunnels);
        let tunnels = group_of(
            "Paired computers",
            setting(
                "Allow localhost previews",
                "Lets your paired computers open local dev servers running here (like localhost:3000) in their browser over Alton\u{2019}s encrypted link. Ports 1024+ only.",
                toggle(
                    "Allow localhost previews",
                    allow_tunnels,
                    move |on| own.set("allow_tunnels", if on { "true" } else { "false" }),
                ),
                false,
            ),
        );
        view()
            .child(group_of("Name", spaced(named)))
            .child(machine_group)
            .child(group_of("Sleep", sleep))
            .child(tunnels)
    });

    let prefs = desk.prefs();
    let remote_tools = is_desktop().then(|| {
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
                    name: editor.name().into(),
                    about: editor.about().into(),
                })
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
                let name = if custom_name.trim().is_empty() {
                    RemoteEditor::Custom.name().to_owned()
                } else {
                    custom_name
                };
                let about = if custom_uri.trim().is_empty() {
                    RemoteEditor::Custom.about().to_owned()
                } else {
                    custom_uri
                };
                items.push(Pick {
                    key: RemoteEditor::Custom.key().into(),
                    name: name.into(),
                    about: about.into(),
                });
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
                let save_valid = move || {
                    custom_ssh_uri(&draft_uri.get(), "host", "/repo/main.rs", None).is_some()
                };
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
                                .child(
                                    mono(SharedString::from(rendered), Type::Micro)
                                        .text_color(|| theme().foreground),
                                ),
                        ),
                        None => Some(view().child(
                            label(
                                "Enter a URI scheme (like vscodium) or a full template containing ://.",
                                Type::Micro,
                            )
                            .text_color(|| theme().destructive),
                        )),
                    }
                });

                let error_note = dynamic(move || {
                    browse_error.get().map(|err| {
                        label(SharedString::from(err), Type::Micro).text_color(|| theme().destructive)
                    })
                });

                view()
                    .mt_2()
                    .p_3()
                    .gap_2p5()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().background)
                    .child(
                        view()
                            .gap_0p5()
                            .child(label("Custom local editor", Type::Step).font_weight(STRONG))
                            .child(
                                label(
                                    "Pick an app to detect its URI scheme, or enter a custom SSH URI template.",
                                    Type::Micro,
                                )
                                .text_color(|| theme().muted_foreground),
                            ),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(label("Application", Type::Micro).font_weight(STRONG))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(name_input)
                                    .child(row_button("Browse\u{2026}", false).on_press(browse_app)),
                            ),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(label("SSH URI template", Type::Micro).font_weight(STRONG))
                            .child(uri_input)
                            .child(
                                label(
                                    "Tokens: {host}, {path}, {line} \u{2014} or enter a URI scheme like vscodium.",
                                    Type::Micro,
                                )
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
                            .child(row_button("Cancel", false).on_press(move || manual_open.set(false)))
                            .child(
                                button(Variant::Primary, Size::Sm, "Save")
                                    .disabled(move || !save_valid())
                                    .on_press(save_custom),
                            ),
                    )
            },
        );

        let custom_summary = when(
            move || !manual_open.get() && prefs.remote_editor() == RemoteEditor::Custom,
            move || {
                let uri = move || {
                    let u = prefs.custom_editor_uri();
                    if u.trim().is_empty() {
                        SharedString::from("No SSH URI configured.")
                    } else {
                        SharedString::from(u)
                    }
                };
                view()
                    .mt_1p5()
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
                    .child(row_button("Edit\u{2026}", false).on_press(open_manual))
            },
        );

        group_of(
            "Opening remote work",
            view()
                .child(setting(
                    "Local editor",
                    "Opens files from paired computers over SSH (configure SSH host under Computers), or as a local copy.",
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
                .child(rule())
                .child(setting(
                    "Preview remote servers locally",
                    "Tunnel localhost URLs from paired computers over Alton\u{2019}s link into this browser.",
                    toggle(
                        "Preview remote servers locally",
                        move || prefs.preview_tunnels(),
                        move |on| prefs.set_preview_tunnels(on),
                    ),
                    false,
                )),
        )
    });

    let tray = matches!(os(), Os::MacOs | Os::Windows).then(|| {
        let (group_name, row_name) =
            if os() == Os::MacOs { ("Menu bar", "Show in menu bar") } else { ("System tray", "Show in system tray") };
        group_of(
            group_name,
            setting(
                row_name,
                "Session status, quota, and Keep awake.",
                toggle(row_name, move || prefs.tray_icon(), move |shown| prefs.set_tray_icon(shown)),
                false,
            ),
        )
    });

    let writing = (os() == Os::MacOs).then(|| {
        group_of(
            "Writing",
            setting(
                "Check spelling and grammar",
                "Underline spelling and grammar issues while typing in the composer.",
                toggle("Check spelling and grammar", move || prefs.spell_check(), move |on| prefs.set_spell_check(on)),
                false,
            ),
        )
    });

    let downloads = row_button("Show the folder", false).on_press(|| drop(open_path(crate::host::downloads())));
    view()
        .child(local_host)
        .child(host_groups)
        .child(remote_tools)
        .child(proxy_group(desk))
        .child(tray)
        .child(writing)
        .child(group_of("Files", setting("Saved to Downloads", "", downloads, false)))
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
    view()
        .child(group_of(
            "Theme",
            setting(
                "Light or dark",
                "",
                segmented("Theme", SegmentedStyle::Standard, looks, chosen, choose),
                crate::ui::compact(),
            ),
        ))
        .child(presence::can_change_icon().then(|| app_icons(desk)))
        .child(notifications(desk))
        .child(quota_strip_hideable().then(|| quota_strip(desk)))
}

fn notifications(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    group_of(
        "Notifications",
        setting(
            "Show notifications",
            "When a session finishes or needs you while Alton is in the background.",
            toggle("Show notifications", move || prefs.notifications(), move |on| prefs.set_notifications(on)),
            false,
        ),
    )
}

fn quota_strip(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    group_of(
        "Sessions list",
        setting(
            "Show quota strip",
            "Agents\u{2019} remaining quota under the sessions list.",
            toggle("Show quota strip", move || prefs.quota_strip(), move |shown| prefs.set_quota_strip(shown)),
            false,
        ),
    )
}

fn colours(icon: AppIcon) -> (Brand, Brand, Brand) {
    match icon {
        AppIcon::Ink => (Brand::Ink, Brand::Paper, Brand::Live),
        AppIcon::Sea => (Brand::Sea, Brand::Paper, Brand::Sun),
        AppIcon::Sun => (Brand::Sun, Brand::Ink, Brand::Sea),
        AppIcon::Night => (Brand::Ink, Brand::Paper, Brand::Sun),
    }
}

fn app_icons(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let icons = AppIcon::ALL.map(|icon| (icon.key(), icon.name(), colours(icon))).to_vec();
    let choose = move |key: &str| prefs.set_icon(AppIcon::from_key(key).unwrap_or_default());
    group_of("Icon", spaced(swatches("App icon", icons, move || prefs.icon().key(), choose)))
}
