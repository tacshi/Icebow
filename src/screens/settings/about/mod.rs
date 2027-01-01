//! Settings → About: which Icebow this is, its updates, the host it talks to, and what to show
//! when something is wrong.

mod report;
mod updates;

use std::time::Duration;

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr, tr_args},
    ui::{
        Icon, NavFocusable, RowIconTone, Type, group_of, mono, row_copy_button, row_ghost_icon_button, rule, setting,
        spaced,
    },
};

const REPOSITORY: &str = "https://github.com/tacshi/Icebow";
const LOG_TAIL_LINES: usize = 120;
const LOG_TAIL_BYTES: u64 = 64 * 1024;
const LOG_POLL: Duration = Duration::from_secs(2);
const COPIED_FOR: Duration = Duration::from_secs(2);

pub(in crate::screens::settings) fn read_log_tail(path: &std::path::Path, max_lines: usize) -> Option<String> {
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

/// Every library in this version, with its licence, as published beside its source.
fn open_licences() {
    drop(open_url(format!("{REPOSITORY}/blob/v{}/THIRD-PARTY-NOTICES.txt", crate::updates::version())));
}

pub(in crate::screens::settings) fn about(desk: Desk) -> impl IntoElement {
    let host = desk.own().unwrap_or_else(|| desk.current());
    let app = crate::updates::version();
    let app_for_copy = app.clone();
    let copied_info = signal(false);
    let app_for_copy_nav = app.clone();
    let app_for_report = app.clone();
    let licences = row_ghost_icon_button(
        || Icon::External,
        RowIconTone::Neutral,
        || false,
        || tr("common.open"),
        || SharedString::from(format!("{}: {}", tr("common.open"), tr("settings.about.licences"))),
    )
    .on_press(open_licences)
    .nav_focus_in_trap(2, 11, false, || {
        open_licences();
        true
    });
    let copy_info =
        row_copy_button(copied_info, || tr("settings.about.copy_debug_info"), || tr("settings.about.copy_debug_info"))
            .on_press(move || {
                let info = untracked(|| format_debug_info(&app_for_copy, host, &desk.hosts()));
                drop(set_clipboard_text(info));
                copied_info.set(true);
                set_timeout(COPIED_FOR, move || {
                    let _ = copied_info.try_set(false);
                });
            })
            .nav_focus_in_trap(2, 10, false, move || {
                let info = untracked(|| format_debug_info(&app_for_copy_nav, host, &desk.hosts()));
                drop(set_clipboard_text(info));
                copied_info.set(true);
                set_timeout(COPIED_FOR, move || {
                    let _ = copied_info.try_set(false);
                });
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
            let show = row_ghost_icon_button(
                || Icon::Folder,
                RowIconTone::Neutral,
                || false,
                || tr("common.show_folder"),
                || tr("common.show_folder"),
            )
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
            let log_text = signal(None::<String>);
            let in_flight = stored(false);
            let refresh = move || {
                if !paused.get_untracked()
                    && untracked(lifecycle) != nsh_core::platform::Lifecycle::Background
                    && !in_flight.get()
                {
                    in_flight.replace(true);
                    let path = untracked(log_path);
                    drop(spawn(async move {
                        let next = icebow_ground::off_thread(move || read_log_tail(&path, LOG_TAIL_LINES)).await;
                        let _ = in_flight.try_with(|v| *v = false);
                        if let Some(next) = next
                            && untracked(|| log_text.try_get()).is_some_and(|prev| prev != next)
                        {
                            let _ = log_text.try_set(next);
                        }
                    }));
                }
            };
            refresh();
            set_interval(LOG_POLL, refresh);
            let controls = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    row_ghost_icon_button(
                        move || if paused.get() { Icon::Run } else { Icon::Pause },
                        RowIconTone::Neutral,
                        || false,
                        move || if paused.get() { tr("common.resume") } else { tr("common.pause") },
                        move || if paused.get() { tr("common.resume") } else { tr("common.pause") },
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
                    row_copy_button(copied_log, || tr("settings.about.copy_logs"), || tr("settings.about.copy_logs"))
                        .on_press(move || {
                            if let Some(text) = log_text.get_untracked() {
                                drop(set_clipboard_text(text));
                                copied_log.set(true);
                                set_timeout(COPIED_FOR, move || {
                                    let _ = copied_log.try_set(false);
                                });
                            }
                        })
                        .nav_focus_in_trap(2, 31, false, move || {
                            if let Some(text) = log_text.get_untracked() {
                                drop(set_clipboard_text(text));
                                copied_log.set(true);
                                set_timeout(COPIED_FOR, move || {
                                    let _ = copied_log.try_set(false);
                                });
                            }
                            true
                        }),
                )
                .child(
                    row_ghost_icon_button(
                        || Icon::External,
                        RowIconTone::Neutral,
                        || false,
                        || tr("settings.about.open_file"),
                        || tr("settings.about.open_file"),
                    )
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
                .child(
                    view().p_2p5().child(
                        mono(
                            move || {
                                log_text.get().map(SharedString::from).unwrap_or_else(|| tr("settings.about.no_log"))
                            },
                            Type::Meta,
                        )
                        .selectable(true)
                        .text_color(crate::ui::paint::FOREGROUND),
                    ),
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
            view()
                .child(setting(
                    "Icebow",
                    move || tr_args("settings.about.version", &[("version", &version)]),
                    copy_info,
                    false,
                ))
                .child(rule())
                .child(setting(Tr("settings.about.licences"), Tr("settings.about.licences_about"), licences, false))
                .child(rule())
                .child(setting(
                    Tr("settings.about.report.title"),
                    Tr("settings.about.report.about"),
                    report::report_button(move || format_debug_info(&app_for_report, host, &desk.hosts()), desk),
                    false,
                )),
        ))
        .child(updates::about_updates())
        .child(group_of(
            Tr("settings.about.host"),
            view()
                .child(setting(Tr("settings.about.status"), host_says, None::<View>, false))
                .child(updates::host_left_behind(desk))
                .child(kept),
        ))
        .child(diagnostics)
}
