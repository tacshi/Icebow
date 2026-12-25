use std::time::Duration;

use icebow_proto::Call;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::workspace::Open;
use crate::{
    desk::{Desk, Listed},
    host::Host,
    i18n::{Tr, tr, tr_args},
    timeline,
    ui::{
        Icon, NavFocusable, Type, glyph_tile, group_of, label, mono, note, row_button, rule, setting, spaced, tile_row,
    },
};

const LOG_TAIL_LINES: usize = 120;
const LOG_TAIL_BYTES: u64 = 64 * 1024;
const LOG_POLL: Duration = Duration::from_secs(2);
const COPIED_FOR: Duration = Duration::from_secs(2);

pub(super) fn read_log_tail(path: &std::path::Path, max_lines: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let truncated = len > LOG_TAIL_BYTES;
    if truncated {
        let _ = file.seek(SeekFrom::Start(len - LOG_TAIL_BYTES));
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let slice =
        if truncated && let Some(nl) = buf.iter().position(|&b| b == b'\n') { &buf[nl + 1..] } else { &buf[..] };
    let text = String::from_utf8_lossy(slice);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let tail = lines[start..].join("\n");
    (!tail.trim().is_empty()).then_some(tail)
}

fn format_debug_info(app: &str, host: Host, hosts: &[Host]) -> String {
    let mut lines = vec![format!("Icebow: {app} ({:?})", os())];
    match host.settings() {
        Some(settings) => {
            lines.push(format!("Host: {} ({} on {})", settings.name, settings.build, settings.system));
            lines.push(format!("Home: {}", settings.home));
            let proxy_desc = match settings.proxy.mode {
                icebow_proto::ProxyMode::System => "system".to_owned(),
                icebow_proto::ProxyMode::None => "none".to_owned(),
                icebow_proto::ProxyMode::Custom => {
                    format!("custom ({})", icebow_proto::ProxySettings::redact_url(&settings.proxy.url))
                }
            };
            lines.push(format!("Proxy: {proxy_desc}"));
            let found: Vec<&str> = settings.agents.iter().filter(|a| a.found).map(|a| a.name.as_str()).collect();
            if !found.is_empty() {
                lines.push(format!("Agents: {}", found.join(", ")));
            }
        }
        None => lines.push(format!("Host: {}", if host.has_host() { "disconnected" } else { "none" })),
    }
    lines.push(format!("Hosts tracked: {}", hosts.len()));
    for peer in hosts {
        let label = peer.host_name().unwrap_or_else(|| peer.computer_name());
        let state = if peer.settings().is_some() { "online" } else { "offline" };
        lines.push(format!("  - {label} ({state})"));
    }
    lines.join("\n")
}

pub(super) fn about(desk: Desk) -> impl IntoElement {
    let host = desk.own().unwrap_or_else(|| desk.current());
    let app = crate::updates::version();
    let app_for_copy = app.clone();
    let copied_info = signal(false);
    let app_for_copy_nav = app.clone();
    let copy_info = row_button(
        move || -> SharedString {
            if copied_info.get() { tr("common.copied") } else { tr("settings.about.copy_debug_info") }
        },
        false,
    )
    .on_press(move || {
        let info = untracked(|| format_debug_info(&app_for_copy, host, &desk.hosts()));
        drop(set_clipboard_text(info));
        copied_info.set(true);
        set_timeout(COPIED_FOR, move || copied_info.set(false));
    })
    .nav_focus_in_trap(2, 10, false, move || {
        let info = untracked(|| format_debug_info(&app_for_copy_nav, host, &desk.hosts()));
        drop(set_clipboard_text(info));
        copied_info.set(true);
        set_timeout(COPIED_FOR, move || copied_info.set(false));
        true
    });
    let host_says = move || match host.settings() {
        Some(settings) => tr_args(
            "settings.about.host_running",
            &[("name", &settings.name), ("build", &settings.build), ("system", &settings.system)],
        ),
        None if !host.elsewhere() && host.link() == icebow_client::Link::NoHost => match desk.start_failed() {
            Some(why) => tr_args("settings.general.local_host.not_running", &[("reason", &why)]),
            None => tr("settings.about.host_starting"),
        },
        None if host.has_host() => tr("settings.about.host_unheard"),
        None => tr("settings.about.host_none"),
    };
    let folder = move || {
        host.settings().map(|settings| settings.home).unwrap_or_else(|| {
            if host.elsewhere() { String::new() } else { host.place().home().to_string_lossy().into_owned() }
        })
    };
    let kept = when(
        move || !host.elsewhere() && !folder().is_empty(),
        move || {
            let show = row_button(Tr("common.show_folder"), false)
                .on_press(move || drop(open_path(folder())))
                .nav_focus_in_trap(2, 20, false, move || {
                    drop(open_path(folder()));
                    true
                });
            view().child(rule()).child(setting(
                Tr("settings.about.files"),
                move || SharedString::from(folder()),
                show,
                false,
            ))
        },
    );
    let diagnostics = when(
        move || !host.elsewhere() && !folder().is_empty(),
        move || {
            let log_path = move || std::path::PathBuf::from(folder()).join("host.log");
            let paused = signal(false);
            let copied_log = signal(false);
            let log_text = signal(read_log_tail(&untracked(log_path), LOG_TAIL_LINES));
            let refresh = move || {
                if !paused.get_untracked() && untracked(lifecycle) != nsh_core::platform::Lifecycle::Background {
                    let path = untracked(log_path);
                    log_text.set(read_log_tail(&path, LOG_TAIL_LINES));
                }
            };
            set_interval(LOG_POLL, refresh);
            let controls = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    row_button(
                        move || -> SharedString { if paused.get() { tr("common.resume") } else { tr("common.pause") } },
                        false,
                    )
                    .on_press(move || {
                        let next = !paused.get_untracked();
                        paused.set(next);
                        if !next {
                            refresh();
                        }
                    })
                    .nav_focus_in_trap(2, 30, false, move || {
                        let next = !paused.get_untracked();
                        paused.set(next);
                        if !next {
                            refresh();
                        }
                        true
                    }),
                )
                .child(
                    row_button(
                        move || -> SharedString {
                            if copied_log.get() { tr("common.copied") } else { tr("settings.about.copy_logs") }
                        },
                        false,
                    )
                    .on_press(move || {
                        if let Some(text) = log_text.get_untracked() {
                            drop(set_clipboard_text(text));
                            copied_log.set(true);
                            set_timeout(COPIED_FOR, move || copied_log.set(false));
                        }
                    })
                    .nav_focus_in_trap(2, 31, false, move || {
                        if let Some(text) = log_text.get_untracked() {
                            drop(set_clipboard_text(text));
                            copied_log.set(true);
                            set_timeout(COPIED_FOR, move || copied_log.set(false));
                        }
                        true
                    }),
                )
                .child(
                    row_button(Tr("settings.about.open_file"), false)
                        .on_press(move || {
                            let path = untracked(log_path);
                            drop(open_path(path.to_string_lossy().into_owned()));
                        })
                        .nav_focus_in_trap(2, 32, false, move || {
                            let path = untracked(log_path);
                            drop(open_path(path.to_string_lossy().into_owned()));
                            true
                        }),
                );
            let log_view = scroll()
                .w_full()
                .min_w(px(0.0))
                .max_h(px(260.0))
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(|| if crate::ui::grouped() { theme().background } else { theme().muted })
                .p_2p5()
                .child(
                    mono(
                        move || log_text.get().map(SharedString::from).unwrap_or_else(|| tr("settings.about.no_log")),
                        Type::Micro,
                    )
                    .selectable(true)
                    .text_color(crate::ui::paint::FOREGROUND),
                );
            group_of(
                Tr("settings.about.diagnostics"),
                view()
                    .child(setting(
                        Tr("settings.about.live_host_log"),
                        move || {
                            if paused.get() {
                                tr("settings.about.log_paused")
                            } else {
                                tr("settings.about.log_refreshing")
                            }
                        },
                        controls,
                        crate::ui::compact(),
                    ))
                    .child(spaced(log_view)),
            )
        },
    );
    let version = app.clone();
    view()
        .child(group_of(
            Tr("settings.about.this_device"),
            setting("Icebow", move || tr_args("settings.about.version", &[("version", &version)]), copy_info, false),
        ))
        .child(crate::screens::updates::about_updates())
        .child(group_of(
            Tr("settings.about.host"),
            view()
                .child(setting(Tr("settings.about.status"), host_says, None::<View>, false))
                .child(crate::screens::updates::host_left_behind(desk))
                .child(kept),
        ))
        .child(diagnostics)
}

fn archived_subtitle(listed: &Listed, several: bool) -> SharedString {
    let mut parts = Vec::new();
    if !listed.session.projects.is_empty() {
        parts.push(listed.session.projects.join(", "));
    }
    parts.push(listed.session.id.0.clone());
    if several {
        let computer = listed.host.computer_name();
        if !computer.is_empty() {
            parts.push(computer.to_string());
        }
    }
    if listed.session.updated_ms > 0 {
        let ago = timeline::brief(listed.host.now_ms(), listed.session.updated_ms);
        if !ago.is_empty() {
            parts.push(ago);
        }
    }
    parts.join(" \u{00b7} ").into()
}

pub(super) fn archived(desk: Desk, open: Open) -> impl IntoElement {
    let sessions =
        computed(move || desk.sessions().into_iter().filter(|listed| listed.session.archived).collect::<Vec<_>>());
    let empty = move || sessions.with(Vec::is_empty);
    let row = move |item: ReadSignal<Listed>, index: ReadSignal<usize>| {
        let (host, id) = item.with_untracked(|listed| (listed.host, listed.session.id.clone()));
        let id = stored(id);
        let title = move || {
            item.with(|listed| {
                if listed.session.title.is_empty() {
                    SharedString::from(listed.session.id.0.clone())
                } else {
                    SharedString::from(listed.session.title.clone())
                }
            })
        };
        let subtitle = move || item.with(|listed| archived_subtitle(listed, desk.several()));
        let under = label(subtitle, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
        let open_row = tile_row(glyph_tile(Icon::Archive), title, under, view())
            .accessibility_label(move || Some(tr_args("app.settings_sessions.open_title", &[("title", &title())])))
            .on_press(move || {
                open.set(None);
                desk.open_on(&host, &id.get());
            })
            .nav_focus_in_trap(2, 10, false, move || {
                open.set(None);
                desk.open_on(&host, &id.get());
                true
            });
        let restore = row_button(Tr("settings.sessions.bring_back"), false)
            .accessibility_label(move || {
                Some(tr_args("app.settings_sessions.bring_back_title", &[("title", &title())]))
            })
            .on_press(move || host.command(Call::Archive { session: id.get(), archived: false }))
            .nav_focus_in_trap(2, 11, false, move || {
                host.command(Call::Archive { session: id.get(), archived: false });
                true
            });
        view()
            .child(when(move || index.get() > 0, rule))
            .child(view().flex_row().items_center().gap_2().py_1().child(open_row).child(restore))
    };
    let content = view().child(when(empty, || note(Tr("settings.sessions.archived_empty")))).child(each(
        sessions,
        Listed::key,
        row,
    ));
    view().child(group_of(Tr("settings.sessions.archived_title"), spaced(content)))
}
