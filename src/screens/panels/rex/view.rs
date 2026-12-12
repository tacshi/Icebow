//! Borderless, theme-consistent Rex main view: slim context strip, sticky-bottom terminal
//! viewport, floating Alton-matched quick-reply composer, and centered **New Rex pane** form.

use std::{cell::Cell, rc::Rc};

use alton_proto::{RexHostState, RexPaneSnapshot, clean_rex_pwd};
use nsh_base::{input, theme};
use nsh_core::{prelude::*, time::unix_ms};

use super::{
    ActiveRex, DEFAULT_READ_LINES, Open, RexRowState, RexTarget, continue_in_alton, status_badge, title_case_token,
};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{
        Corner, INSTANT, Icon, Ink, STRONG, Size, Type, Variant, button, commit_icon_button, corner, gh_meta_pill, icon,
        ink, label, mono, note, path_line, pressable, small_icon_button, small_icon_button_of,
    },
};

const FOLLOWS_THRESHOLD: f32 = 48.0;
const MOVED_BY_PERSON_MS: f64 = 400.0;

/// Renders the active Rex pane or **New Rex pane** form inside Alton's main view.
pub(in crate::screens) fn main_view(desk: Desk, open: Open) -> impl IntoElement {
    let active = computed(move || open.active());
    dynamic(move || match active.get() {
        Some(ActiveRex::Pane { host, target }) => untracked(|| detail_pane(desk, host, open, target)).into_element(),
        Some(ActiveRex::Creating { host }) => untracked(|| new_pane_view(desk, host, open)).into_element(),
        None => view().flex_1().into_element(),
    })
}

fn new_pane_view(desk: Desk, host: Host, open: Open) -> View {
    let state = computed(move || {
        host.rex_cache().with(|r| {
            let hosts: Vec<(String, String)> = r
                .list
                .as_ref()
                .map(|l| {
                    l.hosts
                        .iter()
                        .filter(|h| h.state == RexHostState::Connected)
                        .map(|h| (h.id.clone(), h.label.clone()))
                        .collect()
                })
                .unwrap_or_default();
            (hosts, r.starting, r.start_error.clone())
        })
    });

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).bg(|| theme().background).child(dynamic(move || {
        let (hosts, starting, start_error) = state.get();
        if hosts.is_empty() {
            return empty_state_with_action(
                "Connect a Rex server over built-in Tailscale first before starting a new pane.",
                "Open Network settings",
                move || {
                    open.close();
                    desk.request_settings(Some(settings::NETWORK));
                },
            );
        }
        new_pane_form(
            hosts,
            starting,
            start_error,
            move || open.close(),
            move |rex_host, label, cwd, command| {
                host.rex_start_pane(rex_host, label, cwd, command);
            },
        )
        .into_element()
    }))
}

pub(super) fn new_pane_form(
    hosts: Vec<(String, String)>,
    starting: bool,
    start_error: Option<String>,
    on_cancel: impl Fn() + Clone + 'static,
    on_submit: impl Fn(String, Option<String>, Option<String>, Option<String>) + Clone + 'static,
) -> impl IntoElement {
    let default_host = hosts.first().map(|(id, _)| id.clone()).unwrap_or_default();
    let chosen_host = signal(default_host);
    let label_draft = signal(String::new());
    let cwd_draft = signal(String::new());
    let cmd_draft = signal(String::new());

    let btn_size = if is_desktop() { Size::Sm } else { Size::Md };
    let input_height = if is_desktop() { 36.0 } else { 44.0 };

    let submit_action = move || {
        let rex_host = chosen_host.get_untracked();
        if rex_host.is_empty() {
            return;
        }
        let clean = |s: String| {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_owned()) }
        };
        on_submit(
            rex_host,
            clean(label_draft.get_untracked()),
            clean(cwd_draft.get_untracked()),
            clean(cmd_draft.get_untracked()),
        );
    };
    let submit_from_cmd = submit_action.clone();

    let field_box = move |caption: &'static str,
                          test_id_str: &'static str,
                          placeholder: &'static str,
                          value: Signal<String>,
                          on_enter: Option<Box<dyn Fn()>>| {
        let on_enter = on_enter.map(Rc::new);
        let inp = input()
            .w_full()
            .test_id(test_id_str)
            .value(move || value.get())
            .placeholder(placeholder)
            .on_change(move |text: &str| value.set(text.to_owned()))
            .text_size(px(14.0))
            .text_color(|| theme().foreground);
        let inp = if let Some(cb) = on_enter { inp.on_submit(move |_: &str| cb()) } else { inp };
        view().gap_1().child(label(caption, Type::Meta).font_weight(STRONG).text_color(|| theme().foreground)).child(
            view()
                .w_full()
                .min_h(px(input_height))
                .justify_center()
                .px_3()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .child(inp),
        )
    };

    let host_picker = if hosts.len() > 1 {
        let pills = hosts.into_iter().map(move |(id, host_label)| {
            let id_cmp = id.clone();
            let id_set = id.clone();
            let text = SharedString::from(host_label);
            let active = computed(move || chosen_host.with(|cur| cur == &id_cmp));
            pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(move || if active.get() { theme().ring } else { theme().border })
                .bg(move || if active.get() { theme().muted } else { theme().card })
                .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
                .on_press(move || chosen_host.set(id_set.clone()))
                .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live)))
                .child(label(move || text.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
        });
        view()
            .gap_1p5()
            .child(label("Server", Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
            .child(view().flex_row().flex_wrap().gap_2().children(pills))
    } else {
        let host_name = SharedString::from(hosts.first().map(|(_, l)| l.clone()).unwrap_or_default());
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .child(label("Server:", Type::Meta).text_color(|| theme().muted_foreground))
            .child(gh_meta_pill(host_name.to_string()))
    };

    let error_banner = start_error.filter(|e| !e.trim().is_empty()).map(|err| {
        let msg = SharedString::from(err);
        note(move || msg.clone())
    });

    scroll().flex_1().min_h(px(0.0)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(
        view().w_full().items_center().px_6().py_8().child(
            view()
                .w_full()
                .max_w(px(520.0))
                .gap_4()
                .child(
                    view()
                        .gap_1()
                        .child(label("New Rex pane", Type::Title).font_weight(STRONG).text_color(|| theme().foreground))
                        .child(
                            label(
                                "Starts a fresh Rex terminal session over built-in Tailscale and opens it right here.",
                                Type::Step,
                            )
                            .text_pretty()
                            .text_color(|| theme().muted_foreground),
                        ),
                )
                .child(host_picker)
                .child(field_box("Session label", "rex-new-label", "Optional (e.g. build, claude, review)", label_draft, None))
                .child(field_box("Working folder", "rex-new-cwd", "Optional (e.g. ~/code/app)", cwd_draft, None))
                .child(field_box(
                    "Initial command",
                    "rex-new-command",
                    "Optional (e.g. claude, cargo test)",
                    cmd_draft,
                    Some(Box::new(submit_from_cmd)),
                ))
                .child(error_banner)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .pt_2()
                        .child(
                            button(Variant::Default, btn_size, "Cancel")
                                .test_id("rex-new-cancel")
                                .disabled(move || starting)
                                .on_press(on_cancel),
                        )
                        .child(
                            button(Variant::Primary, btn_size, if starting { "Starting\u{2026}" } else { "Start pane" })
                                .test_id("rex-new-submit")
                                .disabled(move || starting || chosen_host.with(|h| h.is_empty()))
                                .on_press(submit_action),
                        ),
                ),
        ),
    )
}

fn detail_pane(desk: Desk, host: Host, open: Open, target: RexTarget) -> impl IntoElement {
    let cache = computed(move || host.rex_cache().get());
    let draft = signal(String::new());
    let copied = signal(false);

    let snap_target = target.clone();
    let snapshot_memo = computed(move || {
        cache.with(|c| {
            c.pane.clone().filter(|p| {
                (p.host_id == snap_target.host_id || p.host.eq_ignore_ascii_case(&snap_target.host_label))
                    && p.session_id == snap_target.session_id
                    && p.block_id == snap_target.block_id
            })
        })
    });

    let strip_target = target.clone();
    let context_strip = dynamic(move || {
        let snapshot = snapshot_memo.get();
        let loading = cache.with(|c| c.pane_loading);
        let live = cache.with(|c| c.pane_live);
        untracked(|| detail_context_strip(desk, host, open, strip_target.clone(), snapshot, loading, live, copied))
    });

    let list_ref = element_ref();
    let pinned = signal(true);
    let seen_y = Rc::new(Cell::new(0.0_f32));
    let touched_at = Rc::new(Cell::new(f64::MIN));
    let (wheeled, dragged) = (touched_at.clone(), touched_at.clone());
    let seen_scroll = seen_y.clone();
    let touched_scroll = touched_at.clone();

    let output_view = dynamic(move || {
        let snapshot = snapshot_memo.get();
        let loading = cache.with(|c| c.pane_loading);
        let pane_error = cache.with(|c| c.pane_error.clone());

        if loading && snapshot.is_none() {
            return quiet("Reading Rex terminal\u{2026}");
        }
        if let Some(err) = pane_error.filter(|e| !e.trim().is_empty()) {
            return empty_message(err);
        }
        let output_text = snapshot.as_ref().map(|s| s.output.trim_end_matches('\n').to_owned()).unwrap_or_default();
        if output_text.is_empty() {
            return quiet("No terminal output yet.");
        }
        let text_shared = SharedString::from(output_text);
        let pad_x = if is_desktop() { 22.0 } else { 14.0 };
        let pad_top = if is_desktop() { 16.0 } else { 12.0 };
        view()
            .w_full()
            .px(px(pad_x))
            .pt(px(pad_top))
            .pb_6()
            .on_layout(move |_: &Bounds<Points>| {
                if pinned.get_untracked() {
                    list_ref.scroll_to_end(false);
                }
            })
            .child(
                mono(move || text_shared.clone(), Type::Step)
                    .selectable(true)
                    .line_height(px(20.0))
                    .text_color(|| theme().foreground),
            )
            .into_element()
    });

    let terminal_scroll = scroll()
        .flex_1()
        .min_h(px(0.0))
        .test_id("rex-terminal-output")
        .element_ref(&list_ref)
        .event_throttle(50.0)
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .on_wheel(move |_: &WheelEvent| wheeled.set(unix_ms()))
        .on_scroll_drag_start(move |_: &Point<Points>| dragged.set(unix_ms()))
        .on_scroll(move |moved: &ScrollEvent| {
            let end = (moved.content_size.height.0 - moved.size.height.0).max(0.0);
            let at = moved.offset.y.0;
            let went_up = at < seen_scroll.get() - 1.0;
            seen_scroll.set(at);
            let by_person = unix_ms() - touched_scroll.get() < MOVED_BY_PERSON_MS;
            if end - at <= FOLLOWS_THRESHOLD {
                if !pinned.get_untracked() {
                    pinned.set(true);
                }
            } else if went_up && by_person && pinned.get_untracked() {
                pinned.set(false);
            }
        })
        .child(output_view);

    let jump_latest = when(
        move || !pinned.get(),
        move || {
            view().absolute().right_4().bottom_3().child(
                nsh_base::button()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(28.0))
                    .px_2p5()
                    .rounded_full()
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .text_color(|| theme().foreground)
                    .hover(|s| s.bg(|| theme().muted))
                    .transition_all()
                    .duration(INSTANT)
                    .ease_out()
                    .test_id("rex-jump-latest")
                    .accessibility_label(|| Some("Jump to latest terminal output".into()))
                    .on_press(move || {
                        pinned.set(true);
                        list_ref.scroll_to_end(!reduce_motion());
                    })
                    .child(icon(Icon::ChevronDown, 13.0))
                    .child(label("Latest", Type::Micro).font_weight(STRONG)),
            )
        },
    );

    let terminal_surface = view()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .child(terminal_scroll)
        .child(jump_latest);

    let reply_mode = computed(move || {
        let state = snapshot_memo.with(|s| s.as_ref().and_then(|snap| snap.program_state.clone()));
        QuickReplyMode::from_state(state.as_deref())
    });
    let prompt_detail = computed(move || {
        snapshot_memo.with(|s| {
            s.as_ref().and_then(|snap| {
                let kind = snap.program_kind.as_deref().map(str::trim).filter(|k| !k.is_empty());
                let detail = snap.program_detail.as_deref().map(str::trim).filter(|d| !d.is_empty());
                match (kind, detail) {
                    (Some(k), Some(d)) => Some(format!("{} \u{00b7} {d}", title_case_token(k))),
                    (None, Some(d)) => Some(d.to_owned()),
                    (Some(k), None) => Some(format!("{} \u{00b7} Waiting for reply", title_case_token(k))),
                    (None, None) => None,
                }
            })
        })
    });
    let sending = computed(move || cache.with(|c| c.sending));
    let on_sent_scroll = move || {
        pinned.set(true);
        list_ref.scroll_to_end(!reduce_motion());
    };
    let reply_bar = quick_reply_bar(host, target, draft, reply_mode, prompt_detail, sending, on_sent_scroll);

    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .child(context_strip)
        .child(terminal_surface)
        .child(reply_bar)
}

fn detail_context_strip(
    desk: Desk,
    host: Host,
    open: Open,
    target: RexTarget,
    snapshot: Option<RexPaneSnapshot>,
    loading: bool,
    live: bool,
    copied: Signal<bool>,
) -> View {
    let pwd_shared = snapshot
        .as_ref()
        .and_then(|s| {
            s.pwd
                .as_deref()
                .map(clean_rex_pwd)
                .filter(|p| !p.is_empty())
                .map(|p| host.written(&p))
                .or_else(|| s.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(|t| t.to_owned().into()))
        })
        .unwrap_or_default();

    let state_raw = snapshot.as_ref().and_then(|s| s.program_state.clone());
    let kind_raw = snapshot.as_ref().and_then(|s| s.program_kind.clone());
    let row_state = RexRowState::from_raw(state_raw.as_deref());
    let (_, _, badge_text) = status_badge(&state_raw, &kind_raw);
    let badge_label = SharedString::from(badge_text);

    let status_pill = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(22.0))
        .px_2()
        .flex_shrink_0()
        .rounded_full()
        .bg(move || row_state.badge_bg())
        .child(view().size(px(6.0)).rounded_full().bg(move || row_state.dot_color()))
        .child(
            label(move || badge_label.clone(), Type::Micro)
                .font_weight(STRONG)
                .text_color(move || row_state.badge_fg()),
        );

    let live_chip = (live && !loading).then(|| {
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live)))
            .child(label("Live", Type::Micro).text_color(|| theme().muted_foreground))
    });

    let pwd_el = (!pwd_shared.is_empty()).then(|| path_line(move || pwd_shared.clone()).flex_1().min_w(px(0.0)));

    let copy_output = snapshot.as_ref().map(|s| s.output.trim_end_matches('\n').to_owned()).unwrap_or_default();
    let has_output = !copy_output.is_empty();
    let copy_btn = small_icon_button_of(
        move || if copied.get() { Icon::Check } else { Icon::Copy },
        move || SharedString::from(if copied.get() { "Copied" } else { "Copy terminal output" }),
    )
    .style_when(move || copied.get(), |s| s.text_color(|| ink(Ink::Success)))
    .test_id("rex-copy-output")
    .disabled(move || !has_output)
    .on_press(move || {
        if !copy_output.is_empty() {
            drop(set_clipboard_text(copy_output.clone()));
            copied.set(true);
            set_timeout(std::time::Duration::from_millis(1500), move || {
                let _ = copied.try_set(false);
            });
        }
    });

    let continue_target = target.clone();
    let continue_snap = snapshot;
    let continue_btn = button(Variant::Soft, Size::Sm, "Continue in Alton")
        .test_id("rex-continue-alton")
        .on_press(move || continue_in_alton(desk, host, open, &continue_target, continue_snap.as_ref()));

    let refresh_target = target;
    let refresh_btn = small_icon_button(Icon::Refresh, || "Refresh terminal output".into())
        .test_id("rex-refresh-pane")
        .disabled(move || loading)
        .on_press(move || {
            host.rex_read_pane(
                refresh_target.host_id.clone(),
                refresh_target.session_id.clone(),
                refresh_target.block_id.clone(),
                Some(DEFAULT_READ_LINES),
            );
        });

    let pad_x = if is_desktop() { 18.0 } else { 12.0 };
    view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(pad_x))
        .pt_1()
        .pb_2p5()
        .border_b_1()
        .border_color(|| theme().border.opacity(0.65))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .child(status_pill)
                .child(live_chip)
                .child(pwd_el),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(continue_btn)
                .child(copy_btn)
                .child(refresh_btn),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuickReplyMode {
    Blocked,
    Working,
    Idle,
}

impl QuickReplyMode {
    fn from_state(state: Option<&str>) -> Self {
        match state.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("blocked") => Self::Blocked,
            Some("working") => Self::Working,
            _ => Self::Idle,
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Blocked => "Reply to this prompt\u{2026}",
            Self::Working => "Send input to running process\u{2026}",
            Self::Idle => "Run a command\u{2026}",
        }
    }
}

fn quick_reply_bar(
    host: Host,
    target: RexTarget,
    draft: Signal<String>,
    mode: Memo<QuickReplyMode>,
    prompt_detail: Memo<Option<String>>,
    sending: Memo<bool>,
    on_sent: impl Fn() + Copy + 'static,
) -> View {
    let send_raw = move |msg: &str, submit: bool| {
        on_sent();
        host.rex_send_reply(
            target.host_id.clone(),
            target.session_id.clone(),
            target.block_id.clone(),
            msg.to_owned(),
            submit,
        );
    };
    quick_reply_controls(
        draft,
        move || mode.get(),
        move || prompt_detail.get(),
        move || sending.get(),
        send_raw,
    )
}

pub(super) fn quick_reply_controls(
    draft: Signal<String>,
    mode: impl Fn() -> QuickReplyMode + Copy + 'static,
    prompt_detail: impl Fn() -> Option<String> + Copy + 'static,
    sending: impl Fn() -> bool + Copy + 'static,
    on_send: impl Fn(&str, bool) + Clone + 'static,
) -> View {
    let btn_size = if is_desktop() { Size::Sm } else { Size::Md };

    let actions_send = on_send.clone();
    let chips_send = on_send.clone();
    let custom_send = on_send;

    let submit_custom = move || {
        let text = draft.get_untracked();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        draft.set(String::new());
        custom_send(trimmed, true);
    };
    let submit_for_input = submit_custom.clone();

    let attention_dock = dynamic(move || {
        if mode() != QuickReplyMode::Blocked {
            return None;
        }
        let yes_send = actions_send.clone();
        let no_send = actions_send.clone();
        let enter_send = actions_send.clone();
        let ctrl_c_send = actions_send.clone();

        let caption = SharedString::from(prompt_detail().unwrap_or_else(|| "Waiting for input".to_owned()));
        Some(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(|| corner(Corner::Large))
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.45))
                .bg(|| ink(Ink::AttentionWash))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w(px(140.0))
                        .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(|| ink(Ink::Attention)))
                        .child(
                            label(move || caption.clone(), Type::Meta)
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(2_u32)
                                .text_color(|| ink(Ink::AttentionText)),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            button(Variant::Primary, btn_size, "Yes")
                                .test_id("rex-quick-yes")
                                .disabled(sending)
                                .on_press(move || yes_send("y", true)),
                        )
                        .child(
                            button(Variant::Default, btn_size, "No")
                                .test_id("rex-quick-no")
                                .disabled(sending)
                                .on_press(move || no_send("n", true)),
                        )
                        .child(
                            button(Variant::Default, btn_size, "Enter")
                                .test_id("rex-quick-enter")
                                .disabled(sending)
                                .on_press(move || enter_send("\r", false)),
                        )
                        .child(
                            button(Variant::Danger, btn_size, "Ctrl+C")
                                .test_id("rex-quick-ctrl-c")
                                .disabled(sending)
                                .on_press(move || ctrl_c_send("\u{0003}", false)),
                        ),
                ),
        )
    });

    let inline_chips = dynamic(move || {
        let chip_h = if is_desktop() { 24.0 } else { 32.0 };
        match mode() {
            QuickReplyMode::Blocked => None,
            QuickReplyMode::Working => {
                let esc_send = chips_send.clone();
                let ctrl_c_send = chips_send.clone();
                let esc_btn = nsh_base::button()
                    .h(px(chip_h))
                    .px_2()
                    .items_center()
                    .justify_center()
                    .rounded(|| corner(Corner::Small))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().muted)
                    .text_color(|| theme().muted_foreground)
                    .hover(|s| s.text_color(|| theme().foreground))
                    .transition_all()
                    .duration(INSTANT)
                    .ease_out()
                    .test_id("rex-quick-esc")
                    .accessibility_label(|| Some("Send Escape".into()))
                    .disabled(sending)
                    .on_press(move || esc_send("\u{001b}", false))
                    .child(mono("Esc", Type::Micro));
                let ctrl_c_btn = nsh_base::button()
                    .h(px(chip_h))
                    .px_2()
                    .items_center()
                    .justify_center()
                    .rounded(|| corner(Corner::Small))
                    .bg(|| ink(Ink::DangerWash))
                    .text_color(|| theme().destructive)
                    .hover(|s| s.bg(|| theme().destructive.opacity(0.2)))
                    .transition_all()
                    .duration(INSTANT)
                    .ease_out()
                    .test_id("rex-quick-ctrl-c")
                    .accessibility_label(|| Some("Send Ctrl+C".into()))
                    .disabled(sending)
                    .on_press(move || ctrl_c_send("\u{0003}", false))
                    .child(mono("^C", Type::Micro));
                Some(view().flex_row().items_center().gap_1().flex_shrink_0().child(esc_btn).child(ctrl_c_btn))
            }
            QuickReplyMode::Idle => {
                let ret_send = chips_send.clone();
                let ret_btn = nsh_base::button()
                    .h(px(chip_h))
                    .px_2()
                    .items_center()
                    .justify_center()
                    .rounded(|| corner(Corner::Small))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().muted)
                    .text_color(|| theme().muted_foreground)
                    .hover(|s| s.text_color(|| theme().foreground))
                    .transition_all()
                    .duration(INSTANT)
                    .ease_out()
                    .test_id("rex-quick-return")
                    .accessibility_label(|| Some("Send Return".into()))
                    .disabled(sending)
                    .on_press(move || ret_send("\r", false))
                    .child(mono("\u{21b5}", Type::Micro));
                Some(view().flex_row().items_center().flex_shrink_0().child(ret_btn))
            }
        }
    });

    let send_btn = commit_icon_button(
        move || if sending() { Icon::Arc } else { Icon::Send },
        move || if sending() { "Sending" } else { "Send" },
    )
    .test_id("rex-quick-send")
    .disabled(move || sending() || draft.with(|d| d.trim().is_empty()))
    .on_press(submit_custom);

    let input_min_h = if is_desktop() { 44.0 } else { 48.0 };
    let input_card = view()
        .w_full()
        .min_h(px(input_min_h))
        .flex_row()
        .items_center()
        .gap_2()
        .pl_3p5()
        .pr_2()
        .py_1p5()
        .rounded(|| corner(Corner::Largest))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .child(mono("\u{203a}", Type::Step).font_weight(STRONG).text_color(|| theme().muted_foreground))
        .child(
            input()
                .flex_1()
                .min_w(px(0.0))
                .test_id("rex-quick-input")
                .value(move || draft.get())
                .placeholder(move || mode().placeholder().to_owned())
                .on_change(move |text: &str| draft.set(text.to_owned()))
                .on_submit(move |_: &str| submit_for_input())
                .text_size(px(13.5))
                .text_color(|| theme().foreground),
        )
        .child(inline_chips)
        .child(send_btn);

    let pad_x = if is_desktop() { 18.0 } else { 12.0 };
    let pad_b = if is_desktop() { 16.0 } else { 12.0 };
    view()
        .flex_shrink_0()
        .px(px(pad_x))
        .pt_1()
        .pb(px(pad_b))
        .gap_2()
        .bg(|| theme().background)
        .child(attention_dock)
        .child(input_card)
}

fn quiet(says: &'static str) -> AnyElement {
    view()
        .flex_1()
        .py_8()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground))
        .into_element()
}

fn empty_message(says: impl Into<SharedString>) -> AnyElement {
    let says: SharedString = says.into();
    view()
        .flex_1()
        .py_8()
        .px_6()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
        .into_element()
}

fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: &'static str,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
        .child(button(Variant::Default, Size::Sm, action_title).on_press(on_press))
        .into_element()
}
