use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::collections::HashMap;

use icebow_client::Link;
use icebow_proto::{Cells, ProgramStatus, Shell};
use nsh_base::{TerminalEvent, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    stage::SurfaceBadge,
    terminal::{Shells, Slot, Start},
    ui::{Ink, NavFocusable, Size as ButtonSize, Type, Variant, button as ui_button, ink, label, notice, waiting},
};

pub(in crate::screens) fn folder_name(folder: &str) -> String {
    let trimmed = folder.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(trimmed).to_owned()
}

/// The last part of a path, or all of it for the root, which has none.
pub(in crate::screens) fn short_folder(path: &str) -> String {
    Some(folder_name(path)).filter(|name| !name.is_empty()).unwrap_or_else(|| path.to_owned())
}

const COMMAND_SHOWN: usize = 28;

pub(super) fn clipped(command: &str) -> String {
    let mut lines = command.trim().lines();
    let first = lines.next().unwrap_or_default().trim();
    match first.chars().count() > COMMAND_SHOWN || lines.next().is_some() {
        true => format!("{}\u{2026}", first.chars().take(COMMAND_SHOWN - 1).collect::<String>().trim_end()),
        false => first.to_owned(),
    }
}

/// What a tab goes by before it is told from others of the same name. `written` writes a path as the
/// person reads it, with `~` for their home folder.
fn tab_base_name(shell: Option<&Shell>, waiting: &str, written: impl Fn(&str) -> String) -> String {
    match shell {
        None => waiting.to_owned(),
        Some(shell) if shell.agent => format!("{} \u{b7} {}", shell.title, short_folder(&written(&shell.folder))),
        Some(Shell { dev_server: Some(server), command, .. }) => {
            let name = clipped(server.display_name(command.as_deref()));
            match server.port {
                Some(port) => format!("{name} \u{b7} :{port}"),
                None => name,
            }
        }
        Some(Shell { command: Some(command), .. }) => clipped(command),
        Some(shell) => {
            let name = short_folder(&written(&shell.folder));
            if name.is_empty() { tr_string("app.terminal_status.shell") } else { name }
        }
    }
}

fn format_tab_title(base: &str, panes: usize, ended: bool) -> SharedString {
    match (panes, ended) {
        (1, false) => base.to_owned().into(),
        (1, true) => format!("{base} (ended)").into(),
        (n, _) => format!("{base} +{}", n - 1).into(),
    }
}

/// Computes distinct titles for all tabs: custom labels stay as given, while multiple tabs
/// sharing the same automatic base name are numbered (`Icebow 1`, `Icebow 2`, ...).
pub(super) fn disambiguate_titles(entries: &[(Option<SharedString>, String, usize, bool)]) -> Vec<SharedString> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (custom, base, ..) in entries {
        if custom.is_none() {
            *counts.entry(base.as_str()).or_default() += 1;
        }
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    entries
        .iter()
        .map(|(custom, base, panes, ended)| {
            if let Some(custom) = custom {
                return format_tab_title(custom, *panes, *ended);
            }
            let total = counts.get(base.as_str()).copied().unwrap_or(0);
            if total > 1 {
                let index = seen.entry(base.as_str()).or_default();
                *index += 1;
                format_tab_title(&format!("{base} {index}"), *panes, *ended)
            } else {
                format_tab_title(base, *panes, *ended)
            }
        })
        .collect()
}

pub(super) fn tab_title(shell: Option<&Shell>, panes: usize, written: impl Fn(&str) -> String) -> SharedString {
    let named = tab_base_name(shell, &tr("app.terminal_status.starting"), written);
    let ended = shell.is_some_and(|shell| shell.ended.is_some());
    format_tab_title(&named, panes, ended)
}

fn program_status_rank(status: Option<&ProgramStatus>) -> Option<u8> {
    match status.map(|s| s.state.as_str()) {
        Some("blocked") => Some(0),
        Some("error") => Some(1),
        Some("working") => Some(2),
        Some("done") => Some(3),
        _ => None,
    }
}

pub(super) fn program_status_dot(status: Option<&ProgramStatus>) -> Option<AdaptiveColor> {
    match status.map(|s| s.state.as_str()) {
        Some("blocked") => Some(ink(Ink::Attention)),
        Some("error") => Some(theme().destructive),
        Some("working") => Some(ink(Ink::Live)),
        Some("done") => Some(ink(Ink::Success)),
        _ => None,
    }
}

/// Active dot for pane headers, tabs, and minimized floating chips — matches Rex's convention
/// where only `blocked` / `working` / `error` replace the `>_` / float icon with a live dot.
pub(super) fn active_status_dot(status: Option<&ProgramStatus>) -> Option<AdaptiveColor> {
    match status.map(|s| s.state.as_str()) {
        Some("blocked") => Some(ink(Ink::Attention)),
        Some("error") => Some(theme().destructive),
        Some("working") => Some(ink(Ink::Live)),
        _ => None,
    }
}

pub(super) fn surface_badge_for(shells: &[Shell]) -> Option<SurfaceBadge> {
    let best = shells.iter().filter_map(|s| program_status_rank(s.program_status.as_ref())).min();
    match best {
        Some(0 | 1) => Some(SurfaceBadge::Attention),
        Some(2) => Some(SurfaceBadge::Live),
        _ => (!shells.is_empty()).then_some(SurfaceBadge::Count(shells.len())),
    }
}

pub(super) fn resolved_titles(host: Host, shells: Shells) -> Vec<SharedString> {
    let heads = shells.heads();
    let link = host.link();
    let offline_settled = host.offline_settled();
    let can_fallback_local = shells.can_fallback_local();
    let entries: Vec<(Option<SharedString>, String, usize, bool)> = heads
        .iter()
        .map(|head| {
            let shell = head.shell.as_ref().and_then(|id| shells.shell(id));
            let custom = shells.label(head.first);
            let has_error = shell.is_none() && shells.pending_error(head.first).is_some();
            let waiting_label = waiting_tab_name(&link, offline_settled, can_fallback_local, has_error);
            let base = tab_base_name(shell.as_ref(), &waiting_label, |path| host.written(path).to_string());
            let ended = shell.is_some_and(|s| s.ended.is_some());
            (custom, base, head.panes, ended)
        })
        .collect();
    disambiguate_titles(&entries)
}

/// Returns the safe `http://` or `https://` URL covering byte `offset` in a terminal row,
/// stripping trailing sentence punctuation and unbalanced closing brackets.
pub(crate) fn terminal_url_at(line: &str, offset: usize) -> Option<&str> {
    let range = nsh_base::terminal_url_range(line, offset)?;
    let url = &line[range];
    crate::ui::is_safe_http_url(url).then_some(url)
}

/// Opens the URL under a terminal Command-click (or Ctrl-click on Windows/Linux) in the OS browser.
pub(crate) fn open_command_click(event: &TerminalEvent) {
    if let TerminalEvent::CommandClick(line, offset) = event
        && let Some(url) = terminal_url_at(line, *offset as usize)
    {
        drop(open_url(url.to_owned()));
    }
}

/// Normalizes selected terminal lines into quoted text: trims trailing cell padding per line,
/// drops leading and trailing blank lines, and trims a single-line selection while keeping
/// multi-line indentation intact.
pub(super) fn terminal_quote_text(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    let Some(first) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let last = lines.iter().rposition(|line| !line.is_empty()).unwrap_or(first);
    if first == last { lines[first].trim().to_owned() } else { lines[first..=last].join("\n") }
}

/// A pane's terminal as it is drawn: the same while its shell starts, to be measured, and once it
/// shows the shell, so that the shell starts at the size it is shown at. It answers nothing the
/// shell asks of its terminal, unless it is a shell of this app
/// ([`crate::terminal::emulator::provide_for_local_shell`]): the host does, once, whichever devices
/// show the shell.
pub(super) fn screen() -> nsh_base::TerminalElement {
    let (pad_x, pad_y) = crate::ui::pane_stage::terminal_viewport_padding();
    nsh_base::terminal()
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .cursor_blink(crate::prefs::terminal_cursor_blink)
        .accessibility_label(tr("app.screens_terminal.terminal"))
        .flex_1()
        .px(px(pad_x))
        .py(px(pad_y))
}

/// The size a terminal took, in the cells a shell is told of.
pub(super) fn cells_of(event: &TerminalEvent) -> Option<Cells> {
    let TerminalEvent::Resize(cols, rows) = event else { return None };
    Some(Cells { cols: (*cols).min(u16::MAX as u32) as u16, rows: (*rows).min(u16::MAX as u32) as u16 })
}

pub(super) fn waiting_tab_name(
    link: &Link,
    offline_settled: bool,
    can_fallback_local: bool,
    has_error: bool,
) -> SharedString {
    if has_error {
        return tr("app.terminal_status.unavailable");
    }
    if *link == Link::Connected || can_fallback_local {
        return tr("app.terminal_status.starting");
    }
    match link {
        Link::Connecting => tr("app.terminal_status.connecting"),
        Link::Unreachable if !offline_settled => tr("app.terminal_status.connecting"),
        Link::Unreachable | Link::Lost(_) => tr("common.offline"),
        Link::NoHost => tr("app.terminal_status.not_running"),
        Link::Unpaired => tr("app.terminal_status.unpaired"),
        Link::Connected => tr("app.terminal_status.starting"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PaneWaitingState {
    Starting,
    Connecting { computer: SharedString },
    Offline { title: SharedString, detail: SharedString },
    HostDown { title: SharedString, detail: SharedString },
    Unpaired,
    Error { detail: SharedString },
}

pub(super) fn waiting_state(
    link: &Link,
    offline_settled: bool,
    computer: &SharedString,
    can_fallback_local: bool,
    start_failed: Option<String>,
    pane_error: Option<SharedString>,
) -> PaneWaitingState {
    if let Some(detail) = pane_error {
        return PaneWaitingState::Error { detail };
    }
    if *link == Link::Connected || can_fallback_local {
        return PaneWaitingState::Starting;
    }
    match link {
        Link::Connecting => PaneWaitingState::Connecting { computer: computer.clone() },
        Link::Unreachable if !offline_settled => PaneWaitingState::Connecting { computer: computer.clone() },
        Link::Unreachable => PaneWaitingState::Offline {
            title: tr_args("app.terminal_status.name_is_offline", &[("name", &computer)]),
            detail: tr_args("app.terminal_status.check_that_computer_is_awake_and_running", &[("computer", &computer)]),
        },
        Link::Lost(why) => PaneWaitingState::Offline {
            title: tr_args("app.terminal_status.cannot_reach_computer", &[("computer", &computer)]),
            detail: if why.trim().is_empty() {
                tr_args("app.terminal_status.the_connection_to_computer_was_lost", &[("computer", &computer)])
            } else {
                crate::i18n::said(why)
            },
        },
        Link::NoHost => PaneWaitingState::HostDown {
            title: tr("app.terminal_status.icebows_host_is_not_running"),
            detail: start_failed
                .unwrap_or_else(|| tr_string("app.terminal_status.start_icebows_host_to_open_a_shell"))
                .into(),
        },
        Link::Unpaired => PaneWaitingState::Unpaired,
        Link::Connected => PaneWaitingState::Starting,
    }
}

/// A pane waiting for its shell: an empty terminal, whose size the shell is asked for at
/// ([`Shells::measured`]), under either a starting state or an actionable offline/error notice.
pub(super) fn waiting_view(desk: Desk, host: Host, shells: Shells, slot: ReadSignal<Slot>) -> impl IntoElement {
    let pane = slot.get_untracked().pane;
    let state = computed(move || {
        let link = host.link();
        let settled = host.offline_settled();
        let computer = host.computer_name();
        let start_failed = if host.elsewhere() { None } else { desk.start_failed() };
        let pane_error = shells.pending_error(pane);
        waiting_state(&link, settled, &computer, shells.can_fallback_local(), start_failed, pane_error)
    });
    let overlay = dynamic(move || match state.get() {
        PaneWaitingState::Starting => untracked(|| {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .pointer_events(PointerEvents::None)
                .child(
                    label(Tr("app.terminal_status.starting_a_shell"), Type::Meta)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element()
        }),
        PaneWaitingState::Connecting { computer } => untracked(move || {
            view()
                .absolute()
                .inset(px(0.0))
                .bg(crate::ui::paint::BACKGROUND)
                .pointer_events(PointerEvents::None)
                .test_id("terminal-connecting-state")
                .child(waiting(tr_args_string(
                    "app.terminal_status.connecting_to_computer",
                    &[("computer", &computer)],
                )))
                .into_element()
        }),
        PaneWaitingState::Offline { title, detail } => untracked(move || {
            let reconnect = ui_button(Variant::Default, ButtonSize::Md, tr("common.reconnect"))
                .test_id("terminal-reconnect")
                .on_press(move || host.reconnect())
                .nav_focus_in_scope_when(
                    1,
                    10,
                    true,
                    move || slot.with(|s| s.shown),
                    move || {
                        host.reconnect();
                        true
                    },
                );
            view()
                .absolute()
                .inset(px(0.0))
                .bg(crate::ui::paint::BACKGROUND)
                .test_id("terminal-offline-state")
                .child(notice(title, detail, reconnect))
                .into_element()
        }),
        PaneWaitingState::HostDown { title, detail } => untracked(move || {
            let start_host = ui_button(Variant::Primary, ButtonSize::Md, tr("common.try_again"))
                .test_id("terminal-start-host")
                .on_press(move || {
                    desk.start_host();
                    host.reconnect();
                })
                .nav_focus_ring_in_scope_when(
                    1,
                    10,
                    true,
                    move || slot.with(|s| s.shown),
                    move || {
                        desk.start_host();
                        host.reconnect();
                        true
                    },
                );
            view()
                .absolute()
                .inset(px(0.0))
                .bg(crate::ui::paint::BACKGROUND)
                .test_id("terminal-offline-state")
                .child(notice(title, detail, start_host))
                .into_element()
        }),
        PaneWaitingState::Unpaired => untracked(|| {
            view()
                .absolute()
                .inset(px(0.0))
                .bg(crate::ui::paint::BACKGROUND)
                .test_id("terminal-offline-state")
                .child(notice(
                    tr("app.terminal_status.computer_is_not_paired"),
                    tr("app.terminal_status.pair_a_computer_in_settings_to_open_a_sh"),
                    None::<View>,
                ))
                .into_element()
        }),
        PaneWaitingState::Error { detail } => untracked(move || {
            let retry = ui_button(Variant::Default, ButtonSize::Md, tr("common.try_again"))
                .test_id("terminal-retry")
                .on_press(move || shells.retry_pane(pane))
                .nav_focus_in_scope_when(
                    1,
                    10,
                    true,
                    move || slot.with(|s| s.shown),
                    move || {
                        shells.retry_pane(pane);
                        true
                    },
                );
            view()
                .absolute()
                .inset(px(0.0))
                .bg(crate::ui::paint::BACKGROUND)
                .test_id("terminal-error-state")
                .child(notice(tr("app.terminal_status.shell_could_not_start"), detail, retry))
                .into_element()
        }),
    });
    let measured = screen().on_resize(move |event: &TerminalEvent| {
        if let Some(size) = cells_of(event) {
            shells.measured(pane, size);
        }
    });
    view().flex_1().relative().child(measured).child(overlay)
}

/// Compact inline strip shown at the top of a terminal pane when its host is disconnected:
/// explains local-fallback mode (with a one-click host restart) or paused remote input.
pub(super) fn shell_status_strip(
    desk: Desk,
    host: Host,
    shells: Shells,
    is_local: bool,
    start: impl Fn() -> Start + Copy + 'static,
) -> impl IntoElement {
    when(
        move || !host.connected(),
        move || {
            let status_text = move || -> SharedString {
                let link = host.link();
                if is_local {
                    if link == Link::NoHost && desk.start_failed().is_none() {
                        tr("app.terminal_status.local_shell_starting_icebows_host")
                    } else {
                        tr("app.terminal_status.local_shell_icebows_host_is_offline")
                    }
                } else if !host.elsewhere() && shells.can_fallback_local() {
                    tr("app.terminal_status.icebows_host_disconnected")
                } else {
                    let name = host.computer_name();
                    if link == Link::Connecting || (link == Link::Unreachable && !host.offline_settled()) {
                        tr_args("app.terminal_status.reconnecting_to_name", &[("name", &name)])
                    } else {
                        tr_args("app.terminal_status.name_is_offline", &[("name", &name)])
                    }
                }
            };
            let actions = if is_local {
                when(
                    move || !(host.link() == Link::NoHost && desk.start_failed().is_none()),
                    move || {
                        ui_button(Variant::Ghost, ButtonSize::Xs, tr("app.terminal_status.restart_host"))
                            .test_id("terminal-restart-host")
                            .on_press(move || {
                                desk.start_host();
                                host.reconnect();
                            })
                    },
                )
                .into_element()
            } else if !host.elsewhere() && shells.can_fallback_local() {
                let btn_size = if is_desktop() { ButtonSize::Xs } else { ButtonSize::Sm };
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(if is_desktop() { 4.0 } else { 8.0 }))
                    .child(
                        ui_button(Variant::Soft, btn_size, tr("app.terminal_status.new_local_shell"))
                            .test_id("terminal-new-local-shell")
                            .on_press(move || shells.new_local_tab(start())),
                    )
                    .child(
                        ui_button(Variant::Ghost, btn_size, tr("app.terminal_status.restart_host"))
                            .test_id("terminal-restart-host")
                            .on_press(move || {
                                desk.start_host();
                                host.reconnect();
                            }),
                    )
                    .into_element()
            } else {
                let btn_size = if is_desktop() { ButtonSize::Xs } else { ButtonSize::Sm };
                ui_button(Variant::Ghost, btn_size, tr("common.reconnect"))
                    .test_id("terminal-strip-reconnect")
                    .on_press(move || host.reconnect())
                    .into_element()
            };
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_h(px(30.0))
                .px_2p5()
                .py_1()
                .bg(crate::ui::paint::CARD)
                .border_b(px(1.0))
                .border_color(crate::ui::paint::BORDER)
                .test_id(if is_local { "terminal-local-fallback-bar" } else { "terminal-disconnected-bar" })
                .child(
                    label(status_text, Type::Micro)
                        .text_color(crate::ui::paint::MUTED_FG)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1),
                )
                .child(view().flex_shrink_0().child(actions))
        },
    )
}
