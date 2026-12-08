mod archived;
mod plugins;
mod roles;
mod welcome;

use std::{rc::Rc, time::Duration};

use alton_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentOption, AgentSource, Call, Device, DeviceId, Fetched, HostId,
    HostSettings, KeepAwake, Permissions, Project, ProjectId, ProxyMode, ProxySettings, SessionState, THIS_COMPUTER,
    TailscaleStatus,
};
use nsh_base::{dialog, input, theme};
use nsh_core::{
    ModalPresentation,
    element::IntoChild,
    file_dialog::{FileFilter, OpenDialog},
    platform::Os,
    prelude::*,
};

use crate::{
    desk::{Desk, Listed},
    host::{Host, off_thread},
    prefs::{AppIcon, RemoteEditor, custom_ssh_uri, detected_remote_editors, inspect_editor_app, quota_strip_hideable},
    presence,
    scanner::scans,
    timeline,
    ui::{
        AgentRow, Allowance, BarButton, Brand, Corner, Devices, FolderBrowser, HostStatus, Icon, Kept, Listing,
        PageBar, Paired, Part, Pick, Projects, STRONG, Size, Type, UseTicketAction, Variant, Way, agent_split,
        allowances, button, compact, corner, danger_row_button, file_size, glyph_tile, group_of, grouped_here,
        grouped_page, habits, kept_field, kept_words, label, listed, mono, note, overlay_presence, pairing, panes,
        pick, quota_details_with, result_closes, result_opens, row_button, rule, scope_pick, segmented,
        segmented_words, setting, setting_actions, settings_frame, settings_list, small_icon_button, spaced, stack,
        stacked, status_note, swatches, tile_row, toggle, unlock_password_field, ways, workings,
    },
    unlock,
};

#[cfg(test)]
use archived::read_log_tail;
use archived::{about, archived};
pub(crate) use welcome::{role, step as welcome_step, welcome};

pub(crate) type Open = Signal<Option<&'static str>>;

const GENERAL: &str = "general";
const APPEARANCE: &str = "appearance";
const AGENT: &str = "agent";
const ROLES: &str = "roles";
const INSTRUCTIONS: &str = "instructions";
const PERMISSIONS: &str = "permissions";
const IMPORT: &str = "import";
const ARCHIVED: &str = "archived";
const PROJECTS: &str = "projects";
const PLUGINS: &str = "plugins";
pub(crate) const PAIRED: &str = "paired";
pub(crate) const ABOUT: &str = "about";

/// The sheet's first page, the parts of Settings listed.
const LIST: &str = "list";

/// Settings is the system's sheet on a phone or a tablet, and Alton's own
/// page over the screen on a computer.
fn on_sheet() -> bool {
    !is_desktop()
}

pub(crate) fn first(desk: Desk) -> &'static str {
    if on_sheet() { LIST } else { opening(desk) }
}

/// The part Settings shows first where there is room for one beside the list.
fn opening(desk: Desk) -> &'static str {
    if is_desktop() || desk.own().is_some() { GENERAL } else { APPEARANCE }
}

/// How wide the list of parts is beside the part shown (a wide tablet).
const SIDE: f32 = 300.0;

fn parts(desk: Desk) -> Vec<Part> {
    let own = desk.own().is_some();
    let part = |key, name, glyph, under, holds| Part { key, name, glyph, under, holds };
    let mut parts = Vec::new();
    if is_desktop() || own {
        parts.push(part(
            GENERAL,
            "General",
            Icon::Sliders,
            None,
            "local host client remote mode computer name machine hardware gpu specs note sleep keep awake power proxy network http https socks socks5 bypass no proxy system custom menu bar tray icon downloads files saved folder",
        ));
    }
    parts.push(part(
        APPEARANCE,
        "Appearance",
        Icon::Contrast,
        None,
        "theme light dark system app icon look colours notifications alerts push quota strip usage",
    ));
    let agents = Some("Sessions");
    parts.push(part(AGENT, "Agents", Icon::Agent, agents, "model sign in account install update default command"));
    parts.push(part(
        ROLES,
        "Roles",
        Icon::At,
        agents,
        "roles team reviewer brainstormer @role sidecar provider read only",
    ));
    parts.push(part(
        INSTRUCTIONS,
        "Instructions",
        Icon::Scroll,
        agents,
        "words told agents system prompt habits tests tidy github your own",
    ));
    parts.push(part(
        PERMISSIONS,
        "Permissions",
        Icon::Shield,
        agents,
        "allow screen recording accessibility full disk access mouse keyboard",
    ));
    parts.push(part(
        IMPORT,
        "Import",
        Icon::Download,
        agents,
        "import bring in sessions history claude code codex earlier past apps",
    ));
    parts.push(part(
        ARCHIVED,
        "Archived",
        Icon::Archive,
        agents,
        "archived sessions restore bring back hidden put away",
    ));
    let workspace = Some("Workspace");
    parts.push(part(
        PROJECTS,
        "Projects",
        Icon::Folder,
        workspace,
        "folders add remove repositories github pull requests issues",
    ));
    if desk.current().settings().is_some_and(|s| s.supports_plugins) {
        parts.push(part(
            PLUGINS,
            "Plugins",
            Icon::Plugin,
            workspace,
            "plugins extensions stage canvas spells @linear @sentry keychain secrets",
        ));
    }
    let (paired, glyph) = if own { ("Devices", Icon::Phone) } else { ("Computers", Icon::Computer) };
    parts.push(part(
        PAIRED,
        paired,
        glyph,
        workspace,
        "phones computers pair pairing code relay tailscale tailnet away remove face id unlock password proxy network",
    ));
    parts.push(part(
        ABOUT,
        "About",
        Icon::About,
        Some("Alton"),
        "version host build folder diagnostics logs debug copy",
    ));
    parts
}

fn called(host: Host) -> SharedString {
    if host.elsewhere() { host.host_name().unwrap_or_else(|| "your host".into()) } else { "this computer".into() }
}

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

fn proxy_about(mode: ProxyMode, has_local_host: bool) -> &'static str {
    match mode {
        ProxyMode::System => "Follows your operating system and environment proxy settings.",
        ProxyMode::None => "Connects directly, ignoring system and environment proxy settings.",
        ProxyMode::Custom if has_local_host => "Routes relays, updates, GitHub, and agents through the proxy below.",
        ProxyMode::Custom => "Routes remote relay connections through the proxy below.",
    }
}

fn proxy_status(mode: ProxyMode, saved: &ProxySettings, system_proxy: &alton_link::SystemProxy) -> (bool, String) {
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

fn proxy_group(desk: Desk) -> impl IntoElement {
    let initial = desk.proxy();
    let editing_custom = signal(false);
    let draft_url = signal(initial.url.clone());
    let draft_no_proxy = signal(initial.no_proxy.clone());
    let save_error = signal(Option::<String>::None);
    let system_proxy = signal(alton_link::detect_system_proxy());

    let last_saved = stored(initial);
    effect(move || {
        let current = desk.proxy();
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
        if editing_custom.get() { ProxyMode::Custom } else { desk.proxy().mode }
    };

    let choose_mode = move |key: &'static str| {
        save_error.set(None);
        let Some(mode) = ProxyMode::parse(key) else { return };
        let current = desk.proxy();
        match mode {
            ProxyMode::System | ProxyMode::None => {
                editing_custom.set(false);
                if mode == ProxyMode::System {
                    alton_link::invalidate_system_proxy_cache();
                    system_proxy.set(alton_link::detect_system_proxy());
                }
                let next = ProxySettings { mode, ..current };
                if let Err(err) = desk.set_proxy(next) {
                    save_error.set(Some(err));
                }
            }
            ProxyMode::Custom => {
                if !current.url.trim().is_empty() {
                    editing_custom.set(false);
                    draft_url.set(current.url.clone());
                    draft_no_proxy.set(current.no_proxy.clone());
                    let next = ProxySettings { mode: ProxyMode::Custom, ..current };
                    if let Err(err) = desk.set_proxy(next) {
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
        match desk.set_proxy(next) {
            Ok(()) => {
                save_error.set(None);
                editing_custom.set(false);
            }
            Err(err) => save_error.set(Some(err)),
        }
    };

    let modes = vec![("system", "System"), ("none", "No proxy"), ("custom", "Custom")];
    let mode_control = segmented_words("Proxy", modes, move || shown_mode().as_str(), choose_mode);

    let about = move || SharedString::from(proxy_about(shown_mode(), desk.own().is_some()));
    let status = move || proxy_status(shown_mode(), &desk.proxy(), &system_proxy.get());

    let custom_editor = when(
        move || shown_mode() == ProxyMode::Custom,
        move || {
            let validation = move || {
                let raw = draft_url.get();
                if raw.trim().is_empty() { Ok(None) } else { ProxySettings::validate_url(&raw).map(Some) }
            };
            let can_save = move || {
                let Ok(Some(valid_url)) = validation() else { return false };
                let current = desk.proxy();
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
                move || editing_custom.get() && desk.proxy().mode != ProxyMode::Custom,
                move || {
                    row_button("Cancel").on_press(move || {
                        let current = desk.proxy();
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
            .child(setting("Outbound proxy", about, mode_control))
            .child(rule())
            .child(status_note(move || status().0, move || SharedString::from(status().1)))
            .child(custom_editor),
    )
}

fn general(desk: Desk, own: Option<Host>) -> impl IntoElement {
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
                    row_button("Try again")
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
        let modes = vec![("off", "Off"), ("while_busy", "While busy"), ("always", "Always")];
        let sleep_control = segmented_words(
            "Keep awake",
            modes,
            move || keep_awake().as_str(),
            move |mode| own.set("keep_awake", mode),
        );
        let sleep = view()
            .child(setting("Keep awake", "Display may still sleep.", sleep_control))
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
                                    .child(row_button("Browse\u{2026}").on_press(browse_app)),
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
                            .child(row_button("Cancel").on_press(move || manual_open.set(false)))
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
                    .child(row_button("Edit\u{2026}").on_press(open_manual))
            },
        );

        group_of(
            "Opening remote work",
            view()
                .child(setting(
                    "Local editor",
                    "Opens files from paired computers over SSH (configure SSH host under Computers), or as a local copy.",
                    pick(
                        || "Local editor".into(),
                        choices,
                        move || SharedString::from(prefs.remote_editor().key()),
                        choose,
                    ),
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
            ),
        )
    });

    let downloads = row_button("Show the folder").on_press(|| drop(open_path(crate::host::downloads())));
    view()
        .child(local_host)
        .child(host_groups)
        .child(remote_tools)
        .child(proxy_group(desk))
        .child(tray)
        .child(writing)
        .child(group_of("Files", setting("Saved to Downloads", "", downloads)))
}

fn appearance(desk: Desk) -> impl IntoElement {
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
    let looks = vec![("system", Icon::Contrast, "System"), ("light", Icon::Sun, "Light"), ("dark", Icon::Moon, "Dark")];
    view()
        .child(group_of("Theme", setting("Light or dark", "", segmented("Theme", looks, chosen, choose))))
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

/// The agent new sessions start with: the one the person picked or, while they have picked none
/// and the host takes the first it finds, the one it takes.
/// One the host was given as it started, by a command, stands as another agent.
fn usual_agent(settings: &HostSettings) -> String {
    if settings.agent != AGENT_AUTO {
        return settings.agent.clone();
    }
    let Some(taking) = settings.taking.as_ref() else { return String::new() };
    let agent = settings.agents.iter().find(|agent| agent.found && agent.name == *taking);
    agent.map_or_else(|| AGENT_CUSTOM.to_owned(), |agent| agent.id.clone())
}

/// Whether an agent waits to be signed in, with a way to do it here.
fn signs_in(agent: &AgentOffer) -> bool {
    agent.found && agent.signed_in == Some(false) && !agent.sign_ins.is_empty()
}

const SIGN_IN: &str = "Sign in";

/// The model an agent runs, as it names it (`Gemini 4 Neon`), from its Model option.
fn model_named(options: &[AgentOption]) -> SharedString {
    let Some(model) = options.iter().find(|option| option.category.eq_ignore_ascii_case("model")) else {
        return SharedString::default();
    };
    let value = if model.chosen.is_empty() { &model.current } else { &model.chosen };
    let named = model.choices.iter().find(|choice| &choice.value == value).map(|choice| &choice.name);
    named.unwrap_or(value).clone().into()
}

fn custom_agent_row(settings: &HostSettings) -> AgentRow {
    let usual = usual_agent(settings);
    AgentRow {
        key: AGENT_CUSTOM.into(),
        glyph: Icon::Terminal,
        name: "Another agent".into(),
        version: SharedString::default(),
        says: match (settings.command.trim(), settings.taking.as_deref()) {
            ("", Some(taking)) if usual == AGENT_CUSTOM => taking.to_owned().into(),
            ("", _) => "Any agent that speaks the Agent Client Protocol, started by a command you give.".into(),
            (command, _) => command.to_owned().into(),
        },
        usual: usual == AGENT_CUSTOM,
        disabled: false,
        toggleable: false,
        act: SharedString::default(),
        quota: None,
        model: SharedString::default(),
    }
}

fn effective_source(agent: &AgentOffer) -> AgentSource {
    match agent.active_source {
        AgentSource::Auto if !agent.found => AgentSource::Auto,
        AgentSource::Auto if !agent.version.is_empty() => AgentSource::Managed,
        AgentSource::Auto => AgentSource::Global,
        other => other,
    }
}

fn agent_rows(settings: &HostSettings, changes: bool) -> Vec<AgentRow> {
    let usual = usual_agent(settings);
    let known = settings.agents.iter().map(|agent| {
        let is_usual = agent.found && !agent.disabled && agent.id == usual;
        let options = if is_usual && !settings.options.is_empty() { &settings.options } else { &agent.options };
        let active = effective_source(agent);
        AgentRow {
            key: agent.id.clone().into(),
            glyph: Icon::of_agent(&agent.name),
            name: agent.name.clone().into(),
            version: if active == AgentSource::Managed {
                agent.version.clone().into()
            } else {
                SharedString::default()
            },
            says: agent_says(agent).into(),
            usual: is_usual,
            disabled: agent.found && agent.disabled,
            toggleable: agent.found,
            act: match () {
                _ if agent.installing => SharedString::default(),
                _ if agent.disabled => SharedString::default(),
                _ if signs_in(agent) => SIGN_IN.into(),
                _ if !changes || !agent.installable => SharedString::default(),
                _ if !agent.found && matches!(agent.source, AgentSource::Auto | AgentSource::Managed) => {
                    "Install".into()
                }
                _ if active == AgentSource::Managed && !agent.latest.is_empty() => "Update".into(),
                _ => SharedString::default(),
            },
            quota: if agent.disabled { None } else { agent.quota.clone() },
            model: model_named(options),
        }
    });
    let has_custom = !settings.command.trim().is_empty() || usual == AGENT_CUSTOM;
    known.chain(has_custom.then(|| custom_agent_row(settings))).collect()
}

/// What a row says of an agent: what is happening to it, or who it is signed in as, and where it
/// comes from.
/// How much of a download has come, as "23.1 MB of 48.2 MB" once its size is known; nothing
/// before any of it has.
pub(super) fn arrived(fetched: &Fetched) -> String {
    match (fetched.done, fetched.of) {
        (0, _) => String::new(),
        (done, 0) => file_size(done),
        (done, of) => format!("{} of {}", file_size(done), file_size(of)),
    }
}

fn agent_says(agent: &AgentOffer) -> String {
    let doing = match (agent.installing, agent.version.is_empty()) {
        (true, false) => Some("Updating\u{2026}"),
        (true, true) => Some("Installing\u{2026}"),
        _ => None,
    };
    if let Some(doing) = doing {
        let come = agent.fetched.as_ref().map(arrived).unwrap_or_default();
        return if come.is_empty() { doing.to_owned() } else { format!("{doing} {come}") };
    }
    if !agent.trouble.is_empty() {
        return agent.trouble.clone();
    }
    if !agent.found {
        return match agent.source {
            AgentSource::Global => "Not found on PATH".to_owned(),
            AgentSource::Managed => "Alton\u{2019}s copy not installed".to_owned(),
            AgentSource::Custom if agent.custom_path.trim().is_empty() => "No custom path set".to_owned(),
            AgentSource::Custom => "Custom path not found".to_owned(),
            AgentSource::Auto => "Not installed".to_owned(),
        };
    }
    if agent.disabled {
        return "Turned off".to_owned();
    }
    let signed = match agent.signed_in {
        Some(false) => Some("Not signed in".to_owned()),
        Some(true) if !agent.account.is_empty() => Some(agent.account.clone()),
        Some(true) => Some("Signed in".to_owned()),
        None => None,
    };
    let from = match effective_source(agent) {
        AgentSource::Global => "Your own install".to_owned(),
        AgentSource::Custom => "Custom path".to_owned(),
        AgentSource::Managed | AgentSource::Auto => match (agent.version.is_empty(), agent.latest.is_empty()) {
            (false, false) => format!("Alton\u{2019}s own copy, {} is out", agent.latest),
            (false, true) => "Alton\u{2019}s own copy".to_owned(),
            (true, _) => "Your own install".to_owned(),
        },
    };
    signed.into_iter().chain([from]).collect::<Vec<_>>().join(" \u{b7} ")
}

/// A part about each computer's host: a pick among the computers with one, when there are
/// several, over what `part` shows of the one picked.
fn per_computer(desk: Desk, open: Open, part: fn(Host, Open) -> AnyElement) -> impl IntoElement {
    let shown = signal(untracked(|| desk.current()));
    let computers = move || {
        let at = shown.get();
        desk.hosts().into_iter().filter(|host| host.has_host() || *host == at).collect::<Vec<_>>()
    };
    let all = move || {
        let computer =
            |host: Host| Pick { key: host.key(), name: host.computer_name(), about: SharedString::default() };
        computers().into_iter().map(computer).collect()
    };
    let choose = move |key: &SharedString| {
        if let Some(host) = computers().into_iter().find(|host| host.key() == *key) {
            shown.set(host);
        }
    };
    let which = when(
        move || computers().len() > 1,
        move || scope_pick("Computer", Icon::Computer, all, move || shown.get().key(), choose),
    );
    view().child(which).child(dynamic(move || {
        let host = shown.get();
        untracked(|| part(host, open))
    }))
}

fn agent(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, |host, open| agent_on(host, open).into_element())
}

fn import_sessions(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, |host, _| welcome::import_on(host).into_element())
}

pub(super) fn offline_sync_note(desk: Desk) -> impl IntoElement {
    when(
        move || !desk.offline_computers().is_empty(),
        move || {
            let text = move || {
                let names = desk.offline_computers();
                let joined = match names.as_slice() {
                    [] => return SharedString::default(),
                    [one] => format!("Changes will sync to {one} when it reconnects."),
                    [a, b] => format!("Changes will sync to {a} and {b} when they reconnect."),
                    many => {
                        let list = many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                        format!("Changes will sync to {list} when they reconnect.")
                    }
                };
                SharedString::from(joined)
            };
            label(text, Type::Micro).text_color(|| theme().muted_foreground)
        },
    )
}

/// Settings → Instructions: unified across paired computers, with the pieces the person may turn
/// off or reword from any device; their own words, synced everywhere and followed by each
/// computer's AGENTS.md; and how Alton works, which stays in Alton's words.
fn instructions(desk: Desk, _open: Open) -> impl IntoElement {
    desk.look_all_settings();
    let pieces = move || desk.synced_instructions();
    let kind =
        move |changeable: bool| move || pieces().into_iter().filter(|piece| piece.changeable == changeable).collect();
    let own = move || SharedString::from(desk.synced_own_words());
    let keep = move |id: &str, words: String| desk.set_synced_instruction_words(id, words);
    let switch = move |id: &str, off: bool| desk.set_synced_instruction_off(id, off);
    let delete = move |id: &str| desk.set_synced_instruction_deleted(id, true);
    let restore = move |id: &str| desk.set_synced_instruction_deleted(id, false);
    let says = move || {
        let words: usize = pieces()
            .iter()
            .filter(|piece| !piece.off && !piece.deleted)
            .map(|piece| piece.yours.as_ref().unwrap_or(&piece.altons).split_whitespace().count())
            .sum();
        SharedString::from(format!(
            "Alton tells each agent it starts these words, after the agent\u{2019}s own instructions: {words} \
             words at most, fewer where a piece is not for that session. Instructions sync across your paired \
             computers; new sessions start with them."
        ))
    };
    let unheard = move || {
        let host = desk.current();
        SharedString::from(match host.settings() {
            None => format!("Asking {} what it tells its agents\u{2026}", called(host)),
            Some(_) => {
                format!("Alton on {} is too old to say what it tells its agents. Update it there.", called(host))
            }
        })
    };
    let heard = move || !pieces().is_empty();
    let file = move || {
        if desk.several() {
            return SharedString::from(
                "Told after all of Alton\u{2019}s words, followed by AGENTS.md in Alton\u{2019}s home on each \
                 computer if you keep one.",
            );
        }
        let home = desk.current().settings().map(|settings| settings.home).unwrap_or_default();
        let sep = if home.contains('\\') { '\\' } else { '/' };
        let file = if home.is_empty() {
            "AGENTS.md in Alton\u{2019}s home".to_owned()
        } else {
            format!("{home}{sep}AGENTS.md")
        };
        SharedString::from(format!("Told after all of Alton\u{2019}s words, followed by {file} if you keep one."))
    };
    let all = move || {
        let own_words = kept_words(
            "Your own words".into(),
            own,
            SharedString::default,
            "Anything every agent here should know, such as \u{201c}Answer in French.\u{201d}",
            move |words| desk.set_synced_own_words(words),
        );
        view()
            .child(group_of("What agents are told", habits(kind(true), keep, switch, delete, restore)))
            .child(group_of("Your own words", spaced(view().gap_2().child(note(file)).child(own_words))))
            .child(group_of("How Alton works", workings(kind(false))))
    };
    view()
        .child(view().mb_6().gap_2().child(note(says)).child(offline_sync_note(desk)))
        .child(when(move || !heard(), move || note(unheard)))
        .child(when(heard, all))
}

/// Runs a way an agent signs in, in Alton's terminal, out from Settings, which stands over it.
fn sign_in(host: Host, open: Open, agent: &str, way: &str) {
    host.sign_in(agent, way);
    open.set(None);
}

fn agent_on(host: Host, open: Open) -> impl IntoElement {
    host.look_settings();
    let changes = !host.elsewhere();
    let settings = move || host.settings().unwrap_or_default();
    let none = when(
        move || settings().taking.is_none(),
        move || {
            note(move || {
                SharedString::from(format!(
                    "No agent would start on {} now. Until one is installed, Alton only says back what it heard.",
                    called(host)
                ))
            })
        },
    );
    let checked = move || {
        let at = settings().checked_ms;
        let ago = if at == 0 { "not yet".to_owned() } else { timeline::ago(host.now_ms(), at).to_lowercase() };
        SharedString::from(format!("Checked {ago}"))
    };
    let head = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().flex_1().min_w(px(0.0)).child(note(checked).number_of_lines(1)))
        .child(row_button("Check again").on_press(move || host.check_agents()));
    let act = move |key: &SharedString| {
        let agent = settings().agents.into_iter().find(|agent| *agent.id == **key);
        match agent.filter(signs_in).and_then(|agent| agent.sign_ins.first().cloned()) {
            Some(way) => sign_in(host, open, key, &way.id),
            None => host.install(key),
        }
    };
    let guardian_choices = move || {
        vec![
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Ask on your devices for commands the agent has not allowed.".into(),
            },
            Pick {
                key: "true".into(),
                name: "Auto-review".into(),
                about: "Auto-approve safe local builds, tests, reads and workspace edits; always ask on destructive or outward actions.".into(),
            },
        ]
    };
    let guardian = setting(
        "Guardian",
        "Auto-approve low-risk local dev commands on new sessions so mobile runs stay unblocked, while keeping hard gates on merges, force-pushes, and deletions.",
        pick(
            || "Guardian".into(),
            guardian_choices,
            move || SharedString::from(if settings().guardian { "true" } else { "false" }),
            move |value: &SharedString| host.set("guardian", value),
        ),
    );
    let failover_choices = move || {
        vec![
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Pause and offer a one-tap continue button on the session.".into(),
            },
            Pick {
                key: "true".into(),
                name: "Automatic".into(),
                about: "Hand over automatically to the next healthy agent in order.".into(),
            },
        ]
    };
    let failover = setting(
        "Quota failover",
        "Automatically continue on another installed agent when the current one hits a usage limit or stops working. Short resets under 5 minutes wait instead.",
        pick(
            || "Quota failover".into(),
            failover_choices,
            move || SharedString::from(if settings().auto_failover { "true" } else { "false" }),
            move |value: &SharedString| host.set("auto_failover", value),
        ),
    );
    let show_order = computed(move || {
        let s = settings();
        s.auto_failover && s.agents.iter().filter(|agent| agent.found && !agent.disabled).count() >= 2
    });
    let failover_order = when(
        move || show_order.get(),
        move || {
            let resolved = computed(move || resolved_failover_order(&settings()));
            dynamic(move || {
                let (included, excluded) = resolved.get();
                let current_ids: Vec<String> = included.iter().map(|agent| agent.id.clone()).collect();
                let count = included.len();
                let rows: Vec<AnyElement> = included
                    .into_iter()
                    .enumerate()
                    .map(|(index, agent)| {
                        let up_ids = current_ids.clone();
                        let down_ids = current_ids.clone();
                        let remove_ids = current_ids.clone();
                        let remove_id = agent.id.clone();
                        let controls = view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child((index > 0).then(|| {
                                small_icon_button(Icon::ChevronUp, || "Move up".into()).on_press(move || {
                                    host.set("failover_order", &move_in_order(&up_ids, index, -1));
                                })
                            }))
                            .child((index + 1 < count).then(|| {
                                small_icon_button(Icon::ChevronDown, || "Move down".into()).on_press(move || {
                                    host.set("failover_order", &move_in_order(&down_ids, index, 1));
                                })
                            }))
                            .child((count > 1).then(|| {
                                small_icon_button(Icon::Close, || "Exclude from failover".into()).on_press(move || {
                                    host.set("failover_order", &remove_from_order(&remove_ids, &remove_id));
                                })
                            }));
                        let under = if index == 0 { "First choice" } else { "Fallback" };
                        listed(Icon::Agent, format!("{}. {}", index + 1, agent.name), under, || false, controls)
                            .into_element()
                    })
                    .collect();
                let add_back = (!excluded.is_empty()).then(|| {
                    let add_buttons: Vec<AnyElement> = excluded
                        .into_iter()
                        .map(|agent| {
                            let ids = current_ids.clone();
                            let id = agent.id.clone();
                            row_button(format!("Include {}", agent.name))
                                .on_press(move || host.set("failover_order", &add_to_order(&ids, &id)))
                                .into_element()
                        })
                        .collect();
                    view().flex_row().flex_wrap().gap_2().pt_1().children(add_buttons)
                });
                group_of("Fallback order", view().gap_1().children(rows).child(add_back)).into_element()
            })
        },
    );
    let install_priority = when(
        move || changes,
        move || {
            let priority_choices = move || {
                vec![
                    Pick {
                        key: "true".into(),
                        name: "Your own install".into(),
                        about: "Use your globally installed agent on PATH first, falling back to Alton\u{2019}s copy."
                            .into(),
                    },
                    Pick {
                        key: "false".into(),
                        name: "Alton\u{2019}s copy".into(),
                        about: "Use Alton\u{2019}s managed copy first, falling back to your global install.".into(),
                    },
                ]
            };
            setting(
                "Install priority",
                "When an agent is installed both globally on PATH and by Alton, choose which copy Automatic uses first.",
                pick(
                    || "Install priority".into(),
                    priority_choices,
                    move || SharedString::from(if settings().prefers_global_agents() { "true" } else { "false" }),
                    move |value: &SharedString| host.set("prefer_global_agents", value),
                ),
            )
        },
    );
    let rows = move || agent_rows(&settings(), changes);
    let add = move || custom_agent_row(&settings());
    let on_toggle = move |key: &SharedString, enabled: bool| {
        host.set(&format!("agent-disabled:{key}"), if enabled { "false" } else { "true" });
    };
    view()
        .gap_3()
        .child(none)
        .child(head)
        .child(install_priority)
        .child(guardian)
        .child(failover)
        .child(failover_order)
        .child(agent_split(rows, add, act, on_toggle, move |key| agent_body(host, open, key, changes)))
}

fn resolved_failover_order(settings: &HostSettings) -> (Vec<AgentOffer>, Vec<AgentOffer>) {
    let available: Vec<AgentOffer> =
        settings.agents.iter().filter(|agent| agent.found && !agent.disabled).cloned().collect();
    if settings.failover_order.is_empty() {
        return (available, Vec::new());
    }
    let mut included = Vec::new();
    for id in &settings.failover_order {
        if let Some(agent) = available.iter().find(|agent| agent.id == *id)
            && !included.iter().any(|kept: &AgentOffer| kept.id == agent.id)
        {
            included.push(agent.clone());
        }
    }
    let excluded = available.into_iter().filter(|agent| !included.iter().any(|kept| kept.id == agent.id)).collect();
    if included.is_empty() { (excluded, Vec::new()) } else { (included, excluded) }
}

fn move_in_order(ids: &[String], index: usize, delta: isize) -> String {
    let mut next = ids.to_vec();
    let target = index as isize + delta;
    if target >= 0 && (target as usize) < next.len() {
        next.swap(index, target as usize);
    }
    next.join(",")
}

fn remove_from_order(ids: &[String], id: &str) -> String {
    ids.iter().filter(|kept| kept.as_str() != id).cloned().collect::<Vec<_>>().join(",")
}

fn add_to_order(ids: &[String], id: &str) -> String {
    let mut next = ids.to_vec();
    if !next.iter().any(|kept| kept == id) {
        next.push(id.to_owned());
    }
    next.join(",")
}

fn unheard(agent: &str, asking: bool, why: &str) -> String {
    if asking {
        return format!("Asking {agent} what it lets you choose\u{2026}");
    }
    if !why.is_empty() {
        let why = why.trim_end_matches('.');
        return format!("{agent} did not say what it lets you choose: {why}. Alton asks again when this page opens.");
    }
    format!(
        "What {agent} lets you choose, such as its model and how much it asks before it acts, shows here once Alton \
         has heard from it. Alton asks it when this page opens."
    )
}

/// Wrapping row of sign-in / sign-out buttons placed below an agent's Account heading and note.
fn account_actions<B, S>(buttons: impl IntoChild<B>, sign_out: impl IntoChild<S>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(buttons).child(sign_out)
}

/// What an agent's row opens on: whether new sessions start with it, the ways it signs in, and
/// what it lets the person choose.
fn agent_body(host: Host, open: Open, key: SharedString, changes: bool) -> impl IntoElement {
    let key = stored(key);
    let settings = move || host.settings().unwrap_or_default();
    let custom = key.with(|key| key == AGENT_CUSTOM);
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let usual = move || usual_agent(&settings()) == *key.get();
    let named = move || {
        if custom {
            settings().taking.filter(|_| usual()).unwrap_or_else(|| "It".to_owned())
        } else {
            offer().map(|agent| agent.name).unwrap_or_default()
        }
    };
    let disabled = move || !custom && offer().is_some_and(|agent| agent.disabled);
    let startable = move || {
        if custom {
            !settings().command.trim().is_empty()
        } else {
            offer().is_some_and(|agent| agent.found && !agent.disabled)
        }
    };
    let command = when(
        move || custom && changes,
        move || {
            let command = move || SharedString::from(settings().command);
            kept_field("Agent command", command, "node /path/to/agent.js", true, move |command| {
                host.set("command", &command);
            })
        },
    );
    let disabled_note =
        when(disabled, || note("Hidden from new sessions and the quota bar. Existing sessions keep their history."));
    let start = dynamic(move || {
        let (usual, startable, disabled) = (usual(), startable(), disabled());
        untracked(|| match () {
            _ if disabled => view().into_element(),
            _ if usual => note(SharedString::from(format!(
                "New sessions on {} start with it. For one session, pick another in the line.",
                called(host)
            )))
            .into_element(),
            _ if !changes => {
                note(SharedString::from(format!("This is chosen on the screen of {}.", called(host)))).into_element()
            }
            _ if startable => setting(
                "New sessions",
                "For one session, pick another in the line.",
                row_button("Make default").on_press(move || host.set("agent", &key.get())),
            )
            .into_element(),
            _ if custom => note("Give the command that starts it, and new sessions can start with it.").into_element(),
            _ => note("Once it is installed, new sessions can start with it.").into_element(),
        })
    });
    let ways =
        move || offer().filter(|agent| agent.found && !agent.disabled).map(|agent| agent.sign_ins).unwrap_or_default();
    let can_sign_out = move || {
        !custom
            && offer().is_some_and(|agent| {
                agent.found && !agent.disabled && agent.can_sign_out && agent.signed_in != Some(false)
            })
    };
    let signing = when(
        move || !ways().is_empty() || can_sign_out(),
        move || {
            let about = move || {
                SharedString::from(match offer().unwrap_or_default().signed_in {
                    Some(true) => "Signing in again can switch its account. It runs in Alton\u{2019}s terminal.",
                    _ => "Its own sign-in runs in Alton\u{2019}s terminal, so you can finish it from a phone.",
                })
            };
            let buttons = each(
                ways,
                |way: &alton_proto::SignIn| way.id.clone(),
                move |way, _| {
                    let (id, name) = way.with_untracked(|way| (way.id.clone(), way.name.clone()));
                    row_button(name).on_press(move || sign_in(host, open, &key.get(), &id))
                },
            );
            let sign_out = when(can_sign_out, move || {
                danger_row_button("Sign out")
                    .accessibility_label(move || Some(SharedString::from(format!("Sign out of {}", named()))))
                    .on_press(move || host.command(Call::SignOutAgent { agent: key.get().to_string() }))
            });
            let heading = move || -> SharedString {
                if offer().is_some_and(|agent| agent.signed_in == Some(true)) {
                    "Account".into()
                } else {
                    SIGN_IN.into()
                }
            };
            view().gap_3().child(rule()).child(setting_actions(heading, about, account_actions(buttons, sign_out)))
        },
    );
    let has_install_source = move || {
        !custom
            && offer().is_some_and(|agent| {
                agent.installable
                    || agent.global_found
                    || !agent.version.is_empty()
                    || agent.source != AgentSource::Auto
            })
    };
    let install_source = when(has_install_source, move || {
        let source_choices = move || {
            let s = settings();
            let agent = offer().unwrap_or_default();
            let auto_about = if s.prefers_global_agents() {
                "Follows install priority (your own install first)."
            } else {
                "Follows install priority (Alton\u{2019}s copy first)."
            };
            let global_about = if agent.global_found && !agent.global_path.is_empty() {
                format!("Uses {}", agent.global_path)
            } else if agent.global_found {
                "Uses your globally installed binary on PATH.".to_owned()
            } else {
                "Not currently found on PATH.".to_owned()
            };
            let managed_about = if !agent.version.is_empty() {
                format!("Version {}, managed by Alton.", agent.version)
            } else {
                "Not installed yet. Install Alton\u{2019}s copy below.".to_owned()
            };
            vec![
                Pick { key: AgentSource::Auto.as_str().into(), name: "Automatic".into(), about: auto_about.into() },
                Pick {
                    key: AgentSource::Global.as_str().into(),
                    name: "Your own install".into(),
                    about: global_about.into(),
                },
                Pick {
                    key: AgentSource::Managed.as_str().into(),
                    name: "Alton\u{2019}s copy".into(),
                    about: managed_about.into(),
                },
                Pick {
                    key: AgentSource::Custom.as_str().into(),
                    name: "Custom path".into(),
                    about: "Run a specific binary path or wrapper command on this computer.".into(),
                },
            ]
        };
        let source_about = move || {
            let agent = offer().unwrap_or_default();
            if !agent.active_path.is_empty() {
                let kind = match effective_source(&agent) {
                    AgentSource::Global => "Using your own install",
                    AgentSource::Managed => "Using Alton\u{2019}s copy",
                    AgentSource::Custom => "Using custom path",
                    AgentSource::Auto => "Active binary",
                };
                SharedString::from(format!("{kind}: {}", agent.active_path))
            } else if agent.source == AgentSource::Custom && !agent.custom_path.trim().is_empty() {
                SharedString::from(format!(
                    "No executable found at {}. Check the path or switch source.",
                    agent.custom_path.trim()
                ))
            } else if agent.source == AgentSource::Global {
                SharedString::from("Not found on PATH. Install it globally or switch to Automatic.")
            } else if agent.source == AgentSource::Managed {
                SharedString::from("Alton\u{2019}s copy is not installed yet.")
            } else {
                SharedString::from("Choose whether Alton runs your global install, its own copy, or a custom path.")
            }
        };
        let picker = when(
            move || changes,
            move || {
                setting(
                    "Install source",
                    source_about,
                    pick(
                        || "Install source".into(),
                        source_choices,
                        move || SharedString::from(offer().map_or(AgentSource::Auto, |a| a.source).as_str()),
                        move |value: &SharedString| host.set(&format!("agent-source:{}", key.get()), value),
                    ),
                )
            },
        );
        let remote_note = when(move || !changes, move || note(source_about));
        let custom_path_field = when(
            move || changes && offer().is_some_and(|agent| agent.source == AgentSource::Custom),
            move || {
                let current_path = move || SharedString::from(offer().map(|a| a.custom_path).unwrap_or_default());
                kept_field("Binary path", current_path, "/path/to/agent", true, move |path| {
                    host.set(&format!("agent-path:{}", key.get()), &path);
                })
            },
        );
        view().gap_3().child(rule()).child(picker).child(remote_note).child(custom_path_field)
    });
    let confirming_uninstall = signal(false);
    let show_managed_copy = move || {
        !custom
            && changes
            && offer().is_some_and(|agent| {
                agent.installable
                    && !agent.installing
                    && (!agent.version.is_empty() || agent.found || agent.source == AgentSource::Managed)
            })
    };
    let managed_copy = when(show_managed_copy, move || {
        let about = move || {
            let agent = offer().unwrap_or_default();
            if agent.version.is_empty() {
                return SharedString::from(
                    "Not installed. Install Alton\u{2019}s managed copy to use or keep as a fallback.",
                );
            }
            let ver = &agent.version;
            if effective_source(&agent) != AgentSource::Managed {
                SharedString::from(format!("Version {ver}. Kept on disk while another source is active."))
            } else if !agent.latest.is_empty() {
                SharedString::from(format!("Version {ver} ({} is available).", agent.latest))
            } else {
                SharedString::from(format!("Version {ver}. Removes Alton\u{2019}s copy from this computer."))
            }
        };
        let is_missing = move || offer().is_some_and(|agent| agent.version.is_empty());
        let has_installed = move || offer().is_some_and(|agent| !agent.version.is_empty());
        let has_update = move || offer().is_some_and(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
        let controls = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(when(is_missing, move || row_button("Install").on_press(move || host.install(&key.get()))))
            .child(when(
                move || has_update() && !confirming_uninstall.get(),
                move || row_button("Update").on_press(move || host.install(&key.get())),
            ))
            .child(when(
                move || has_installed() && !confirming_uninstall.get(),
                move || {
                    danger_row_button("Uninstall")
                        .accessibility_label(move || Some(SharedString::from(format!("Uninstall {}", named()))))
                        .on_press(move || confirming_uninstall.set(true))
                },
            ))
            .child(when(
                move || has_installed() && confirming_uninstall.get(),
                move || row_button("Cancel").on_press(move || confirming_uninstall.set(false)),
            ))
            .child(when(
                move || has_installed() && confirming_uninstall.get(),
                move || {
                    danger_row_button("Confirm uninstall").on_press(move || {
                        confirming_uninstall.set(false);
                        host.command(Call::UninstallAgent { agent: key.get().to_string() });
                    })
                },
            ));
        view().gap_3().child(rule()).child(setting_actions("Alton\u{2019}s copy", about, controls))
    });
    let options = move || {
        let settings = settings();
        if usual() { settings.options } else { offer().map(|agent| agent.options).unwrap_or_default() }
    };
    let row = move |option: ReadSignal<AgentOption>, _| {
        let id = stored(option.with_untracked(|option| option.id.clone()));
        let name = move || SharedString::from(option.with(|option| option.name.clone()));
        let about = move || SharedString::from(option.with(|option| option.about.clone()));
        let all = move || {
            let offered = option.with(|option| option.choices.clone()).into_iter();
            offered
                .map(|choice| Pick { key: choice.value.into(), name: choice.name.into(), about: choice.about.into() })
                .collect()
        };
        let chosen = move || {
            let at = option
                .with(|option| if option.chosen.is_empty() { option.current.clone() } else { option.chosen.clone() });
            SharedString::from(at)
        };
        let choose = move |value: &SharedString| {
            let of = if usual() { id.get() } else { format!("{}:{}", key.get(), id.get()) };
            host.set(&format!("option:{of}"), value);
        };
        setting(name, about, pick(name, all, chosen, choose))
    };
    let unheard_yet = when(
        move || options().is_empty() && (startable() || usual()),
        move || {
            note(move || {
                let settings = settings();
                let agent = offer().unwrap_or_default();
                SharedString::from(match () {
                    _ if agent.signed_in == Some(false) => {
                        "What it lets you choose, such as its model, shows here once it is signed in.".to_owned()
                    }
                    _ if usual() => unheard(&named(), settings.asking, &settings.unheard),
                    _ => "What it lets you choose, such as its model, shows here once Alton has heard from it."
                        .to_owned(),
                })
            })
        },
    );
    let confirming_ticket: Signal<Option<String>> = signal(None);
    let quota = when(
        move || !custom && startable(),
        move || {
            let block = dynamic(move || {
                let agent = offer().unwrap_or_default();
                let now = host.now_ms();
                let use_ticket = UseTicketAction {
                    confirming: confirming_ticket,
                    on_use: Rc::new(move |ticket_id| {
                        host.command(Call::UseResetTicket { agent: key.get().to_string(), ticket_id })
                    }),
                };
                untracked(move || match &agent.quota {
                    Some(quota) => view()
                        .p_3()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().muted.opacity(0.3))
                        .child(quota_details_with(quota, now, Some(use_ticket)))
                        .into_element(),
                    None if agent.signed_in == Some(false) => {
                        note("Quota shows here once it is signed in.").into_element()
                    }
                    None => note(SharedString::from(format!(
                        "{} does not share live quota here yet.",
                        if agent.name.is_empty() { "This agent" } else { &agent.name }
                    )))
                    .into_element(),
                })
            });
            view().gap_3().child(rule()).child(
                view()
                    .gap_1p5()
                    .child(label("Quota", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
                    .child(block),
            )
        },
    );
    let own = view().gap_3().child(rule()).child(
        view()
            .gap_1()
            .child(label("Its own settings", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
            .child(unheard_yet)
            .child(view().child(each(options, |option: &AgentOption| option.id.clone(), row))),
    );
    view()
        .gap_3()
        .child(command)
        .child(disabled_note)
        .child(start)
        .child(signing)
        .child(quota)
        .child(when(move || startable() || (usual() && !disabled()), move || own.clone()))
        .child(install_source)
        .child(managed_copy)
}

const LOOK_AGAIN: Duration = Duration::from_secs(2);

fn allowances_of(stand: &Permissions, changes: bool) -> Vec<Allowance> {
    let row = |permission: &alton_proto::Permission| Allowance {
        key: permission.id.clone().into(),
        name: permission.name.clone().into(),
        about: permission.about.clone().into(),
        allowed: permission.allowed,
        how: permission.how.clone().into(),
        act: if changes && permission.askable && permission.allowed != Some(true) {
            "Allow\u{2026}".into()
        } else {
            SharedString::default()
        },
    };
    stand.needed.iter().map(row).collect()
}

fn standing(stand: Option<&Permissions>, called: &str) -> String {
    match stand {
        None => format!("Asking {called} what its system allows\u{2026}"),
        Some(stand) if stand.needed.is_empty() => format!("Alton knows of nothing {called} has to allow first."),
        Some(stand) if stand.program.is_empty() => format!("Every agent Alton starts on {called} can do these."),
        Some(Permissions { program, .. }) => format!(
            "The system asks about every agent Alton starts on {called} as \u{201c}{program}\u{201d}: what it allows \
             {program}, they all have, in every session. Nobody needs to be at the computer to say yes while one works."
        ),
    }
}

fn permissions(host: Host) -> impl IntoElement {
    let changes = !host.elsewhere();
    host.ask(Call::Permissions {});
    set_interval(LOOK_AGAIN, move || {
        host.ask(Call::Permissions {});
    });
    let says = move || SharedString::from(standing(host.permissions().as_ref(), &called(host)));
    let all = move || host.permissions().map(|stand| allowances_of(&stand, changes)).unwrap_or_default();
    let elsewhere =
        move || !changes && host.permissions().is_some_and(|stand| stand.needed.iter().any(|one| one.askable));
    let whose = SharedString::from(format!("These are allowed on the screen of {}.", called(host)));
    view().child(group_of(
        "What agents may do",
        spaced(
            view()
                .gap_2()
                .child(note(says))
                .child(allowances("Permissions", all, move |key: &SharedString| {
                    host.command(Call::Allow { permission: key.to_string() })
                }))
                .child(when(elsewhere, move || note(whose.clone()))),
        ),
    ))
}

fn projects(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, |host, _| projects_on(host).into_element())
}

fn projects_on(host: Host) -> impl IntoElement {
    host.look_settings();
    let content = move || {
        let kept = move |(project, _): (Project, bool)| Kept {
            key: project.id.0.into(),
            name: project.name.into(),
            path: host.written(&project.path),
        };
        let listed = Projects {
            projects: move || host.projects().into_iter().map(kept).collect(),
            here: move || host.connected(),
            browsed: host.elsewhere(),
            on_remove: move |project: &SharedString| {
                host.command(Call::RemoveProject { project: ProjectId(project.to_string()) })
            },
            on_add: move || host.add_project(),
            browser: FolderBrowser {
                listing: move || host.listing().map(Listing::from),
                on_open: move |path: Option<SharedString>| host.browse(path.map(|path| path.to_string())),
                on_take: move |path: SharedString| host.add_folder(path.to_string()),
            },
        };
        let github_on = move || host.github_enabled();
        let github_toggle = setting(
            "GitHub integration",
            "Show GitHub pull requests, issues, and CI status for repositories with a GitHub remote.",
            toggle("GitHub integration", github_on, move |on| host.set("github", if on { "true" } else { "false" })),
        );
        view().child(group_of("GitHub", github_toggle)).child(group_of("Folders", spaced(listed.rows())))
    };
    view()
        .child(when(move || !host.has_host(), || note("Pair a computer first to manage its projects.")))
        .child(when(move || host.has_host(), content))
}

fn effective_tailscale(settings: &HostSettings) -> TailscaleStatus {
    if !settings.tailscale.is_empty() {
        return settings.tailscale.clone();
    }
    if !settings.tailnet.is_empty() {
        return TailscaleStatus {
            installed: true,
            running: true,
            ips: settings.tailnet.clone(),
            ..TailscaleStatus::default()
        };
    }
    TailscaleStatus::default()
}

fn reach_ways(owning: bool, tailscale: &TailscaleStatus) -> Vec<Way> {
    let way = |key: &str, name: &str, about: &str, says: String| Way {
        key: key.to_owned().into(),
        glyph: None,
        name: name.to_owned().into(),
        about: about.to_owned().into(),
        says: says.into(),
        open: true,
        act: SharedString::default(),
    };
    let own =
        if owning { "Its address, as alton-relay prints it:" } else { "A relay you run yourself, with alton-relay." };
    let (ts_about, ts_says) = if tailscale.running {
        let mut parts = vec!["Connected".to_owned()];
        if let Some(ip) = tailscale.ips.first() {
            parts.push(ip.clone());
        }
        if let Some(dns) = &tailscale.dns_name {
            parts.push(dns.clone());
        }
        (
            "No public relays. Devices on your tailnet reach this computer directly through Tailscale, or on the same \
             network.",
            parts.join(" \u{00b7} "),
        )
    } else if tailscale.installed {
        (
            "No public relays. Start Tailscale on this computer so devices on your tailnet can reach it away from home.",
            "Stopped".to_owned(),
        )
    } else {
        (
            "No public relays. Install and sign in to Tailscale on this computer and your other devices to connect away \
             from home.",
            String::new(),
        )
    };
    vec![
        way(
            "public",
            "Through public relays",
            "Your devices find this computer from any network, and use your local network directly when available. \
             Public relays are run by the makers of iroh and carry only encrypted traffic.",
            String::new(),
        ),
        way("tailscale", "Through Tailscale", ts_about, ts_says),
        way(
            "off",
            "Only on the same network",
            "Nothing leaves your local network. Devices see this computer at home, and not from anywhere else.",
            String::new(),
        ),
        way("own", "Through a relay of your own", own, String::new()),
    ]
}

fn tailscale_says(chosen: &str, tailscale: &TailscaleStatus) -> Option<String> {
    if chosen == "tailscale" {
        if tailscale.running {
            let at = tailscale.ips.first()?;
            let named = tailscale.dns_name.as_deref().map(|dns| format!(" ({dns})")).unwrap_or_default();
            return Some(format!(
                "Tailscale is active at {at}{named}. Paired devices on the same tailnet connect directly without a relay."
            ));
        }
        if tailscale.installed {
            return Some(
                "Tailscale is installed on this computer, but stopped. Start Tailscale so devices away from home can \
                 reach it."
                    .to_owned(),
            );
        }
        return Some(
            "Tailscale was not found on this computer. Install and sign in to Tailscale to reach this computer away \
             from home."
                .to_owned(),
        );
    }
    None
}

fn computer_state(
    link: &alton_client::Link,
    elsewhere: bool,
    both: bool,
    transport: Option<alton_client::Transport>,
    start_failed: bool,
) -> String {
    match (link, elsewhere) {
        (alton_client::Link::Connected, true) => {
            let mut parts = vec!["Here now"];
            if let Some(transport) = transport {
                parts.push(transport.label());
            }
            if both {
                parts.push("sees this computer too");
            }
            parts.join(" \u{00b7} ")
        }
        (alton_client::Link::Connected, false) => "Alton\u{2019}s host is running".to_owned(),
        (alton_client::Link::NoHost, false) if !start_failed => "Starting\u{2026}".to_owned(),
        (alton_client::Link::NoHost, false) => "Not running".to_owned(),
        (alton_client::Link::Connecting | alton_client::Link::Lost(_), false) => "Reconnecting\u{2026}".to_owned(),
        (alton_client::Link::Unpaired, true) => "Not paired".to_owned(),
        (_, false) => "Not running".to_owned(),
        (_, true) => "Away".to_owned(),
    }
}

fn host_sidebar_detail(
    settings: Option<&HostSettings>,
    elsewhere: bool,
    link: &alton_client::Link,
    start_failed: bool,
) -> (bool, String) {
    if let Some(settings) = settings {
        return (true, format!("Running \u{00b7} {}", settings.build));
    }
    match (elsewhere, link) {
        (false, alton_client::Link::NoHost) if !start_failed => (false, "Starting\u{2026}".to_owned()),
        (false, alton_client::Link::NoHost) => (false, "Not running".to_owned()),
        (_, alton_client::Link::Unpaired) => (false, "Not running".to_owned()),
        _ => (false, "Reconnecting\u{2026}".to_owned()),
    }
}

fn computers(desk: Desk, open: Open) -> impl IntoElement {
    desk.refresh_computers();
    let seen = move || desk.hosts();
    let row = move |host: ReadSignal<Host>, _| {
        let host = host.get_untracked();
        let name = move || {
            if host.elsewhere() {
                host.host_name().unwrap_or_else(|| "A computer".into())
            } else {
                crate::host::this_computer().into()
            }
        };
        let state = move || {
            let _ = desk.devices();
            let both = host.screen().is_some();
            SharedString::from(computer_state(
                &host.link(),
                host.elsewhere(),
                both,
                host.transport(),
                desk.start_failed().is_some(),
            ))
        };
        let end = if host.elsewhere() {
            Some(
                danger_row_button("Remove")
                    .accessibility_label(move || Some(SharedString::from(format!("Remove {}", name()))))
                    .on_press(move || desk.forget(&host))
                    .into_element(),
            )
        } else {
            Some(
                when(
                    move || !host.connected() && desk.start_failed().is_some(),
                    move || {
                        row_button("Try again")
                            .accessibility_label(move || Some(SharedString::from(format!("Start {}", name()))))
                            .on_press(move || desk.start_host())
                    },
                )
                .into_element(),
            )
        };
        let local_trouble = (!host.elsewhere()).then(|| {
            when(
                move || !host.connected() && desk.start_failed().is_some(),
                move || {
                    view()
                        .pl(px(40.0))
                        .pb_1p5()
                        .child(note(move || SharedString::from(desk.start_failed().unwrap_or_default())))
                },
            )
        });
        let own = desk.own().is_some_and(|own| own == host);
        let id = stored(if own { Some(HostId(THIS_COMPUTER.to_owned())) } else { host.host_id() });
        let unasked = move || match own {
            true => host.settings().is_some_and(|settings| settings.unasked),
            false => desk.own().zip(id.get()).is_some_and(|(host, id)| host.unasked(&id)),
        };
        let asks = when(unasked, move || {
            let first = row_button("Ask me first")
                .accessibility_label(move || Some(SharedString::from(format!("Ask me first before asking {}", name()))))
                .on_press(move || {
                    if let Some((host, id)) = desk.own().zip(id.get()) {
                        host.command(Call::Unasked { host: id, unasked: false });
                        host.look_settings();
                    }
                });
            let says = note(if own {
                "Agents on this computer start and message sessions here without asking you first."
            } else {
                "Agents on this computer ask it to do work without asking you first."
            });
            let guardrail = own.then(|| {
                let defaults_only = move || host.settings().is_some_and(|s| s.errand_defaults_only);
                let control = segmented_words(
                    "Agent model choice",
                    vec![("any", "Any enabled"), ("defaults", "My defaults only")],
                    move || if defaults_only() { "defaults" } else { "any" },
                    move |mode| host.set("errand-defaults-only", if mode == "defaults" { "true" } else { "false" }),
                );
                view().pl(px(40.0)).pb_2().child(setting(
                    "Agent model choice",
                    "Pause for approval when an agent requests a non-default model or effort.",
                    control,
                ))
            });
            view()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .pl(px(40.0))
                        .pb_1p5()
                        .child(says.flex_1().min_w(px(0.0)))
                        .child(first),
                )
                .child(guardrail)
        });
        let ssh_field = (host.elsewhere() && is_desktop()).then(|| {
            let prefs = desk.prefs();
            when(
                move || host.has_host(),
                move || {
                    let value = move || {
                        host.host_id().and_then(|id| prefs.ssh_host(&id.0)).map(SharedString::from).unwrap_or_default()
                    };
                    let field = kept_field("SSH host", value, "mac-studio or user@studio.local", true, move |ssh| {
                        if let Some(id) = host.host_id() {
                            prefs.set_ssh_host(&id.0, &ssh);
                        }
                    });
                    view().pl(px(40.0)).pb_2().child(field)
                },
            )
        });
        let unlock_field = (host.elsewhere() && unlock::keeps()).then(|| {
            when(
                move || host.has_host(),
                move || {
                    let kept = signal(false);
                    let saving = signal(false);
                    if let Some(computer) = host.computer() {
                        spawn(async move {
                            if off_thread(move || unlock::kept(&computer)).await == Some(true) {
                                let _ = kept.try_set(true);
                            }
                        });
                    }
                    let on_save = move |password: String| {
                        let Some(computer) = host.computer() else { return };
                        saving.set(true);
                        spawn(async move {
                            match off_thread(move || unlock::keep(&computer, &password)).await {
                                Some(Ok(())) => {
                                    let _ = kept.try_set(true);
                                }
                                Some(Err(why)) => host.say(why),
                                None => {}
                            }
                            let _ = saving.try_set(false);
                        });
                    };
                    let on_forget = move || {
                        kept.set(false);
                        if let Some(computer) = host.computer() {
                            spawn(async move {
                                let _ = off_thread(move || unlock::forget(&computer)).await;
                            });
                        }
                    };
                    view().pl(px(40.0)).pb_2().child(unlock_password_field(kept, saving, on_save, on_forget))
                },
            )
        });
        view()
            .child(listed(Icon::Computer, name, state, move || host.connected(), end))
            .child(local_trouble)
            .child(asks)
            .child(ssh_field)
            .child(unlock_field)
    };
    let add = add_computer(desk, move || open.set(None));
    view().gap_2().child(view().child(each(seen, |host: &Host| host.place().home().clone(), row))).child(add)
}

fn add_computer(desk: Desk, then: impl Fn() + Copy + 'static) -> impl IntoElement {
    let own = desk.own().is_some();
    let adding = signal(false);
    let code = signal(String::new());
    dynamic(move || {
        if !adding.get() {
            let add = tile_row(glyph_tile(Icon::Plus), "Add a computer\u{2026}", None::<View>, view());
            let start = move || {
                desk.clear_pairing_error();
                alton_link::ask_leave_to_look();
                adding.set(true);
            };
            return view().mx(px(-6.0)).child(add.on_press(start)).into_element();
        }
        let add = move |given: &str| {
            desk.add(given, move || {
                code.try_set(String::new());
                adding.try_set(false);
                then();
            });
        };
        let pair = move || {
            let typed = code.get_untracked();
            if !typed.trim().is_empty() && !desk.pairing() {
                add(&typed);
            }
        };
        let given = move |text: &str| {
            if desk.pairing() {
                return true;
            }
            let pairs = alton_link::Given::parse(text).is_ok();
            if pairs {
                add(text);
            }
            pairs
        };
        let failed = when(
            move || desk.pairing_error().is_some(),
            move || {
                label(move || SharedString::from(desk.pairing_error().unwrap_or_default()), Type::Step)
                    .text_center()
                    .text_pretty()
                    .text_color(|| theme().destructive)
            },
        );
        let says = SharedString::from(if own {
            "On the other computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the \
             code it shows here, or paste its long code if it is on another network. Each computer then sees the \
             other\u{2019}s sessions."
                .to_owned()
        } else if scans() {
            format!(
                "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                crate::host::this_device()
            )
        } else {
            "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the code it \
             shows, or paste its long code if it is on another network."
                .to_owned()
        });
        view()
            .gap_2()
            .max_w(px(360.0))
            .child(note(says))
            .child(pairing(code, move || desk.pairing(), pair, given))
            .child(failed)
            .into_element()
    })
}

fn paired_here(desk: Desk, own: Host, open: Open) -> impl IntoElement {
    let devices = Devices {
        devices: move || {
            let paired =
                |device: Device| Paired { key: device.id.0.into(), name: device.name.into(), here: device.here };
            desk.devices().into_iter().map(paired).collect::<Vec<_>>()
        },
        code: move || own.invited(),
        on_invite: move || own.command(Call::Invite {}),
        on_remove: move |device: &SharedString| {
            own.command(Call::RemoveDevice { device: DeviceId(device.to_string()) })
        },
        on_name: move |device: &SharedString, name: String| {
            own.command(Call::NameDevice { device: DeviceId(device.to_string()), name })
        },
        on_copy: move |long: &alton_link::Ticket| own.copy_long(long),
    };
    let relays = move || own.settings().map(|settings| settings.relays).unwrap_or_default();
    let tailscale = move || own.settings().map(|settings| effective_tailscale(&settings)).unwrap_or_default();
    let owning = signal(false);
    let chosen = move || {
        SharedString::from(match relays().as_str() {
            _ if owning.get() => "own",
            "public" | "" => "public",
            "tailscale" => "tailscale",
            "off" => "off",
            _ => "own",
        })
    };
    let choose = move |key: &SharedString| {
        owning.set(key == "own");
        if key != "own" {
            own.set("relays", key);
        }
    };
    let address = when(
        move || chosen() == "own",
        move || {
            let kept = move || {
                SharedString::from(Some(relays()).filter(|relays| relays.starts_with("http")).unwrap_or_default())
            };
            kept_field("Relay address", kept, "https://relay.example.com", true, move |address| {
                owning.set(false);
                own.set("relays", &address);
            })
        },
    );
    let ts_note = move || tailscale_says(chosen().as_str(), &tailscale());
    view()
        .child(group_of("Phones and other devices", spaced(view().mx(px(-6.0)).child(devices.rows()))))
        .child(group_of("Computers", spaced(computers(desk, open))))
        .child(group_of(
            "Away from home",
            spaced(
                view()
                    .gap_2()
                    .child(ways(
                        "How this computer is reached",
                        move || reach_ways(owning.get(), &tailscale()),
                        chosen,
                        choose,
                        |_| {},
                    ))
                    .child(address)
                    .child(when(
                        move || ts_note().is_some(),
                        move || note(move || SharedString::from(ts_note().unwrap_or_default())),
                    )),
            ),
        ))
}

fn paired_elsewhere(desk: Desk, open: Open) -> impl IntoElement {
    let mobile_proxy = (!is_desktop()).then(|| proxy_group(desk));
    view().child(group_of("Paired with this device", spaced(computers(desk, open)))).child(mobile_proxy)
}

fn body(desk: Desk, open: Open, part: &'static str) -> AnyElement {
    match (part, desk.own()) {
        (GENERAL, own) => general(desk, own).into_element(),
        (AGENT, _) => agent(desk, open).into_element(),
        (ROLES, _) => roles::page(desk, open).into_element(),
        (INSTRUCTIONS, _) => instructions(desk, open).into_element(),
        (PERMISSIONS, own) => permissions(own.unwrap_or_else(|| desk.current())).into_element(),
        (IMPORT, _) => import_sessions(desk, open).into_element(),
        (ARCHIVED, _) => archived(desk, open).into_element(),
        (PROJECTS, _) => projects(desk, open).into_element(),
        (PLUGINS, _) => plugins::page(desk, open).into_element(),
        (PAIRED, Some(own)) => paired_here(desk, own, open).into_element(),
        (PAIRED, None) => paired_elsewhere(desk, open).into_element(),
        (ABOUT, _) => about(desk).into_element(),
        _ => appearance(desk).into_element(),
    }
}

pub(crate) fn settings(desk: Desk, open: Open) -> AnyElement {
    if on_sheet() {
        return sheet(desk, open).into_element();
    }
    let is_open = move || open.with(Option::is_some);
    let last_part = signal(GENERAL);
    effect(move || {
        if let Some(part) = open.get().filter(|part| *part != LIST) {
            last_part.set(part);
        }
    });
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, result_opens, result_closes);
    when(on_screen, move || {
        let shown = move || {
            open.get()
                .filter(|part| *part != LIST)
                .unwrap_or_else(|| if is_open() { first(desk) } else { last_part.get() })
        };
        let body = dynamic(move || {
            let part = shown();
            let _own = desk.own();
            untracked(|| body(desk, open, part))
        });
        let host_status = move || {
            let host = desk.own().unwrap_or_else(|| desk.current());
            let settings = host.settings();
            let (online, detail) =
                host_sidebar_detail(settings.as_ref(), host.elsewhere(), &host.link(), desk.start_failed().is_some());
            let name = match settings {
                Some(settings) => SharedString::from(settings.name),
                None if host.has_host() => host.computer_name(),
                None => "Host".into(),
            };
            HostStatus { name, detail: SharedString::from(detail), online }
        };
        settings_frame(
            parts(desk),
            shown,
            move |part| open.set(Some(part)),
            move || open.set(None),
            host_status,
            move || open.set(Some(ABOUT)),
            &card_motion,
            &backdrop_motion,
            is_open,
            body,
        )
    })
    .into_element()
}

/// The system's sheet, its parts listed on a first page and each pushed
/// over it as a page of its own.
fn sheet(desk: Desk, open: Open) -> impl IntoElement {
    let close = move || open.set(None);
    let done = move || BarButton::new("close-settings", Icon::Check, "checkmark", || "Done".into(), close);
    let named = move |part: &'static str| {
        parts(desk).into_iter().find(|one| one.key == part).map_or("Settings", |one| one.name)
    };
    let beside = move || {
        grouped_here();
        let shown = move || open.get().filter(|part| *part != LIST).unwrap_or_else(|| opening(desk));
        let show = move |part| open.set(Some(part));
        let listed = grouped_page(settings_list(parts(desk), true, move || Some(shown()), show));
        let list = stack(stacked(LIST, Some(PageBar::new(|| "Settings".into())), || {}, listed), None::<View>);
        let part = dynamic(move || {
            let part = shown();
            untracked(|| {
                let bar = PageBar::new(move || named(part).into()).trail([done()]);
                stack(stacked(part, Some(bar), || {}, grouped_page(body(desk, open, part))), None::<View>)
            })
        });
        let side = view().w(px(SIDE)).flex_shrink_0().border_r(px(0.5)).border_color(|| theme().border).child(list);
        let columns = view().flex_1().flex_row().child(side).child(view().flex_1().min_w(px(0.0)).child(part));
        dialog().presentation(ModalPresentation::PageSheet).on_cancel(close).child(columns)
    };
    let pages = move || {
        if panes() {
            return beside().into_element();
        }
        grouped_here();
        let done = done();
        let listed = grouped_page(settings_list(parts(desk), false, || None, move |part| open.set(Some(part))));
        let first = stacked(LIST, Some(PageBar::new(|| "Settings".into()).trail([done])), || {}, listed);
        let part = dynamic(move || {
            let shown = open.get().filter(|part| *part != LIST);
            untracked(|| {
                shown.map(|part| {
                    let back = move || open.set(Some(LIST));
                    let bar = PageBar::new(move || named(part).into());
                    stacked(part, Some(bar), back, grouped_page(body(desk, open, part)))
                })
            })
        });
        // A phone's sheet is the whole screen's; a narrow window's on a tablet stands in its middle.
        let presentation = if compact() { ModalPresentation::PageSheet } else { ModalPresentation::FormSheet };
        dialog().presentation(presentation).on_cancel(close).child(stack(first, part)).into_element()
    };
    when(move || open.with(Option::is_some), pages)
}

/// Back from Settings: on the sheet, from a part to the list of them, and
/// from the list, or from Alton's own page, out of Settings.
pub(crate) fn back(open: Open) {
    let part = open.get_untracked().filter(|part| on_sheet() && !panes() && *part != LIST);
    open.set(part.map(|_| LIST));
}

#[cfg(test)]
mod tests;
