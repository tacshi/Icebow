use alton_client::Link;
use alton_proto::Cells;
use nsh_base::{TerminalEvent, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    terminal::{Shells, Slot, Start},
    ui::{NavFocusable, Size as ButtonSize, Type, Variant, button as ui_button, label, notice, waiting},
};

/// A pane's terminal as it is drawn: the same while its shell starts, to be measured, and once it
/// shows the shell, so that the shell starts at the size it is shown at. It answers nothing the
/// shell asks of its terminal by default: the host does, once, whichever devices show the shell
/// (local fallback shells override this with `.answers(true)`).
pub(super) fn screen() -> nsh_base::TerminalElement {
    nsh_base::terminal()
        .answers(false)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .accessibility_label("Terminal")
        .flex_1()
        .px_2()
        .py_1()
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
) -> &'static str {
    if has_error {
        return "Unavailable";
    }
    if *link == Link::Connected || can_fallback_local {
        return "Starting\u{2026}";
    }
    match link {
        Link::Connecting => "Connecting\u{2026}",
        Link::Unreachable if !offline_settled => "Connecting\u{2026}",
        Link::Unreachable | Link::Lost(_) => "Offline",
        Link::NoHost => "Not running",
        Link::Unpaired => "Unpaired",
        Link::Connected => "Starting\u{2026}",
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
            title: format!("{computer} is offline").into(),
            detail: format!("Check that {computer} is awake and running Alton.").into(),
        },
        Link::Lost(why) => PaneWaitingState::Offline {
            title: format!("Cannot reach {computer}").into(),
            detail: if why.trim().is_empty() {
                format!("The connection to {computer} was lost.").into()
            } else {
                why.clone().into()
            },
        },
        Link::NoHost => PaneWaitingState::HostDown {
            title: "Alton\u{2019}s host is not running".into(),
            detail: start_failed.unwrap_or_else(|| "Start Alton\u{2019}s host to open a shell.".to_owned()).into(),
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
                .child(label("Starting a shell\u{2026}", Type::Meta).text_color(|| theme().muted_foreground))
                .into_element()
        }),
        PaneWaitingState::Connecting { computer } => untracked(move || {
            view()
                .absolute()
                .inset(px(0.0))
                .bg(|| theme().background)
                .pointer_events(PointerEvents::None)
                .test_id("terminal-connecting-state")
                .child(waiting(format!("Connecting to {computer}\u{2026}")))
                .into_element()
        }),
        PaneWaitingState::Offline { title, detail } => untracked(move || {
            let reconnect = ui_button(Variant::Default, ButtonSize::Md, "Reconnect")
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
                .bg(|| theme().background)
                .test_id("terminal-offline-state")
                .child(notice(title, detail, reconnect))
                .into_element()
        }),
        PaneWaitingState::HostDown { title, detail } => untracked(move || {
            let start_host = ui_button(Variant::Primary, ButtonSize::Md, "Try again")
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
                .bg(|| theme().background)
                .test_id("terminal-offline-state")
                .child(notice(title, detail, start_host))
                .into_element()
        }),
        PaneWaitingState::Unpaired => untracked(|| {
            view()
                .absolute()
                .inset(px(0.0))
                .bg(|| theme().background)
                .test_id("terminal-offline-state")
                .child(notice("Computer is not paired", "Pair a computer in Settings to open a shell.", None::<View>))
                .into_element()
        }),
        PaneWaitingState::Error { detail } => untracked(move || {
            let retry = ui_button(Variant::Default, ButtonSize::Md, "Try again")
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
                .bg(|| theme().background)
                .test_id("terminal-error-state")
                .child(notice("Shell could not start", detail, retry))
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
                        "Local shell \u{b7} Starting Alton\u{2019}s host\u{2026}".into()
                    } else {
                        "Local shell \u{b7} Alton\u{2019}s host is offline".into()
                    }
                } else if !host.elsewhere() && shells.can_fallback_local() {
                    "Alton\u{2019}s host disconnected".into()
                } else {
                    let name = host.computer_name();
                    if link == Link::Connecting || (link == Link::Unreachable && !host.offline_settled()) {
                        format!("Reconnecting to {name}\u{2026}").into()
                    } else {
                        format!("{name} is offline").into()
                    }
                }
            };
            let actions = if is_local {
                when(
                    move || !(host.link() == Link::NoHost && desk.start_failed().is_none()),
                    move || {
                        ui_button(Variant::Ghost, ButtonSize::Xs, "Restart host")
                            .test_id("terminal-restart-host")
                            .on_press(move || {
                                desk.start_host();
                                host.reconnect();
                            })
                    },
                )
                .into_element()
            } else if !host.elsewhere() && shells.can_fallback_local() {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        ui_button(Variant::Soft, ButtonSize::Xs, "New local shell")
                            .test_id("terminal-new-local-shell")
                            .on_press(move || shells.new_local_tab(start())),
                    )
                    .child(
                        ui_button(Variant::Ghost, ButtonSize::Xs, "Restart host")
                            .test_id("terminal-restart-host")
                            .on_press(move || {
                                desk.start_host();
                                host.reconnect();
                            }),
                    )
                    .into_element()
            } else {
                ui_button(Variant::Ghost, ButtonSize::Xs, "Reconnect")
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
                .bg(|| theme().card)
                .border_b(px(1.0))
                .border_color(|| theme().border)
                .test_id(if is_local { "terminal-local-fallback-bar" } else { "terminal-disconnected-bar" })
                .child(
                    label(status_text, Type::Micro)
                        .text_color(|| theme().muted_foreground)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1),
                )
                .child(view().flex_shrink_0().child(actions))
        },
    )
}
