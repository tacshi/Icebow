//! In-app Rex attention panel and quick-reply inspector.
//!
//! Lists connected Rex servers, sessions, and terminal panes with OSC 7501 status badges
//! (`blocked`, `error`, `working`, `done`, `idle`), pins panes needing attention to the top,
//! displays recent terminal output, and offers one-tap quick replies (`Yes`, `No`, `Enter`,
//! `Ctrl+C`, or custom text) on both desktop and phone.

use alton_proto::{RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{
        BarButton, Corner, GitHubTone, Icon, PageBar, STRONG, SegmentedStyle, Size, Type, Variant, button, corner,
        for_form, gh_badge, gh_meta_pill, icon, label, mono, note, panes, path_line, pressable, result_frame_with,
        result_sheet_stack, segmented, sheet_page_body, small_icon_button, stacked,
    },
};

/// Width of the pane list beside the terminal inspector on wide screens.
const LIST: f32 = 340.0;
const DEFAULT_READ_LINES: usize = 120;

/// Selected Rex terminal pane target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RexTarget {
    pub host_id: String,
    pub host_label: String,
    pub session_id: String,
    pub session_label: String,
    pub block_id: String,
    pub block_label: String,
}

impl RexTarget {
    fn key(&self) -> (String, String, String) {
        (self.host_id.clone(), self.session_id.clone(), self.block_id.clone())
    }

    fn display_name(&self) -> String {
        let sess = if self.session_label.is_empty() { &self.session_id } else { &self.session_label };
        let blk = if self.block_label.is_empty() { &self.block_id } else { &self.block_label };
        if blk == sess || blk.is_empty() { sess.to_owned() } else { format!("{sess} / {blk}") }
    }
}

/// One flattened terminal pane row rendered in the Rex list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RexPaneRow {
    pub target: RexTarget,
    pub title: Option<String>,
    pub pwd: Option<String>,
    pub program_state: Option<String>,
    pub program_kind: Option<String>,
    pub program_detail: Option<String>,
}

impl RexPaneRow {
    fn is_blocked(&self) -> bool {
        is_blocked_state(self.program_state.as_deref())
    }

    fn needs_attention(&self) -> bool {
        matches!(self.program_state.as_deref(), Some("blocked" | "error"))
    }
}

/// Reactive open/selection state for the Rex overlay.
#[derive(Clone, Copy)]
pub(in crate::screens) struct Open {
    open: Signal<bool>,
    selected: Signal<Option<RexTarget>>,
    attention_only: Signal<bool>,
    prefer_blocked: Signal<bool>,
}

impl Open {
    pub(in crate::screens) fn new() -> Self {
        Self {
            open: signal(false),
            selected: signal(None),
            attention_only: signal(false),
            prefer_blocked: signal(false),
        }
    }

    pub(in crate::screens) fn is_open(self) -> bool {
        self.open.get()
    }

    pub(super) fn has_picked(self) -> bool {
        self.selected.with(Option::is_some)
    }

    pub(super) fn picked(self) -> Option<RexTarget> {
        self.selected.get()
    }

    pub(super) fn is_picked(self, target: &RexTarget) -> bool {
        self.selected.with(|cur| cur.as_ref().is_some_and(|t| t.key() == target.key()))
    }

    pub(super) fn pick(self, host: Host, target: RexTarget) {
        let host_id = target.host_id.clone();
        let session_id = target.session_id.clone();
        let block_id = target.block_id.clone();
        batch(|| {
            self.prefer_blocked.set(false);
            self.selected.set(Some(target));
        });
        host.rex_read_pane(host_id, session_id, block_id, Some(DEFAULT_READ_LINES));
    }

    pub(super) fn clear_picked(self) {
        batch(|| {
            self.prefer_blocked.set(false);
            self.selected.set(None);
        });
    }

    pub(super) fn refresh(self, host: Host) {
        host.rex_refresh_list(None);
        if let Some(target) = self.selected.get_untracked() {
            host.rex_read_pane(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
        }
    }

    pub(super) fn back(self) {
        if !panes() && self.selected.with_untracked(Option::is_some) {
            self.clear_picked();
        } else {
            self.close();
        }
    }

    pub(super) fn close(self) {
        batch(|| {
            self.open.set(false);
            self.prefer_blocked.set(false);
        });
    }
}

/// Opens the Rex attention panel, refreshes the live server/pane list, and optionally jumps
/// straight into the first blocked pane (used when tapping a blocked-Rex push notification or
/// clicking the attention indicator).
pub(in crate::screens) fn open_default(host: Host, open: Open, jump_to_blocked: bool) {
    let cached_target = untracked(|| {
        host.rex_cache().with_untracked(|cache| {
            let list = cache.list.as_ref()?;
            let rows = flatten_panes(list);
            choose_initial_target(&rows, jump_to_blocked, panes())
        })
    });
    batch(|| {
        open.open.set(true);
        open.attention_only.set(false);
        open.prefer_blocked.set(jump_to_blocked);
        if let Some(target) = cached_target.clone() {
            open.selected.set(Some(target));
        }
    });
    host.rex_refresh_list(None);
    if let Some(target) = cached_target {
        host.rex_read_pane(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
    }
}

pub(in crate::screens) fn close(open: Open) {
    open.close();
}

/// The top-level Rex overlay, rendered above sessions (matching `screens::github::screen`).
pub(in crate::screens) fn screen(desk: Desk, host: Host, open: Open) -> impl IntoElement {
    when(
        move || open.is_open(),
        move || {
            // Auto-select the first blocked pane (or first pane on wide desktop) when the list loads.
            effect(move || {
                let list = host.rex_cache().with(|r| r.list.clone());
                let Some(list) = list else { return };
                untracked(|| {
                    let rows = flatten_panes(&list);
                    let cur = open.selected.get_untracked();
                    let still_exists = cur.as_ref().is_some_and(|sel| rows.iter().any(|r| r.target.key() == sel.key()));
                    if still_exists {
                        return;
                    }
                    let jump = open.prefer_blocked.get_untracked();
                    if let Some(next) = choose_initial_target(&rows, jump, panes()) {
                        open.pick(host, next);
                    } else if cur.is_some() {
                        open.selected.set(None);
                    }
                });
            });

            if !is_desktop() {
                return touch_sheet(desk, host, open).into_element();
            }

            let tools = dynamic(move || {
                Some(
                    small_icon_button(Icon::Refresh, || "Refresh Rex".into())
                        .test_id("refresh-rex")
                        .on_press(move || open.refresh(host)),
                )
            });
            let body = for_form(move || {
                if panes() { side_by_side(desk, host, open).into_element() } else { one_at_a_time(desk, host, open) }
            });
            result_frame_with(
                Icon::Terminal,
                "Rex",
                SharedString::default(),
                None::<View>,
                move || open.back(),
                tools,
                Vec::new(),
                body,
            )
            .into_element()
        },
    )
}

fn touch_sheet(desk: Desk, host: Host, open: Open) -> impl IntoElement {
    let close_all = move || open.close();
    let make_trail = move || {
        vec![
            BarButton::new(
                "refresh-rex",
                Icon::Refresh,
                "arrow.clockwise",
                || "Refresh Rex".into(),
                move || open.refresh(host),
            ),
            BarButton::new("close-rex", Icon::Close, "xmark", || "Back to sessions".into(), close_all),
        ]
    };

    for_form(move || {
        if panes() {
            let bar = PageBar::new(|| "Rex".into()).trail(make_trail());
            let root = stacked("rex-split", Some(bar), close_all, sheet_page_body(side_by_side(desk, host, open)));
            return result_sheet_stack(root, None::<View>, close_all).into_element();
        }
        let picked = computed(move || open.picked());
        let root = stacked(
            "rex-list",
            Some(PageBar::new(|| "Rex".into()).trail(make_trail())),
            close_all,
            sheet_page_body(list_pane(desk, host, open, true)),
        );
        let detail = dynamic(move || {
            let target = picked.get()?;
            let key = format!("rex-{}-{}", target.session_id, target.block_id);
            let title = SharedString::from(target.display_name());
            let bar = PageBar::new(move || title.clone()).trail(make_trail());
            Some(untracked(|| {
                stacked(key, Some(bar), move || open.clear_picked(), sheet_page_body(detail_pane(host, open)))
            }))
        });
        result_sheet_stack(root, detail, close_all).into_element()
    })
}

fn side_by_side(desk: Desk, host: Host, open: Open) -> View {
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(|| theme().border)
        .child(list_pane(desk, host, open, false));
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_row()
        .child(list)
        .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).overflow_hidden().child(detail_pane(host, open)))
}

fn one_at_a_time(desk: Desk, host: Host, open: Open) -> AnyElement {
    let shows_one = computed(move || open.has_picked());
    dynamic(move || {
        if shows_one.get() {
            untracked(|| detail_pane(host, open)).into_element()
        } else {
            untracked(|| list_pane(desk, host, open, true)).into_element()
        }
    })
    .into_element()
}

fn list_pane(desk: Desk, host: Host, open: Open, chevron: bool) -> View {
    let state = computed(move || host.rex_cache().with(|r| (r.list.clone(), r.list_loading, r.list_error.clone())));

    let filter_bar = dynamic(move || {
        let (list, _, _) = state.get();
        let rows = list.as_ref().map(flatten_panes).unwrap_or_default();
        let attention_count = rows.iter().filter(|r| r.needs_attention()).count();
        if attention_count == 0 || attention_count == rows.len() {
            return None;
        }
        let chosen = move || if open.attention_only.get() { "attention" } else { "all" };
        let on_choose = move |picked: &'static str| open.attention_only.set(picked == "attention");
        let bar = segmented(
            "Rex pane filter",
            SegmentedStyle::Fill,
            vec![("all", None, "All panes"), ("attention", None, "Needs attention")],
            chosen,
            on_choose,
        );
        Some(view().flex_shrink_0().px_3().py_2().border_b_1().border_color(|| theme().border).child(bar))
    });

    let body = dynamic(move || {
        let (list, loading, list_error) = state.get();
        let attention_only = open.attention_only.get();

        if loading && list.is_none() {
            return quiet("Loading Rex panes\u{2026}");
        }
        let Some(list) = list else {
            if let Some(err) = list_error.filter(|e| !e.trim().is_empty()) {
                return empty_message(err);
            }
            return quiet("Could not load Rex servers.");
        };

        if list.hosts.is_empty() {
            return empty_state_with_action(
                "No Rex servers configured on this computer yet. Add one in Settings \u{2192} Network.",
                "Open Network settings",
                move || {
                    open.close();
                    desk.request_settings(Some(settings::NETWORK));
                },
            );
        }

        let multi_host = list.hosts.len() > 1;
        let all_rows = flatten_panes(&list);
        let visible_rows: Vec<RexPaneRow> =
            all_rows.into_iter().filter(|r| !attention_only || r.needs_attention()).collect();
        let offline_hosts: Vec<RexHostDetail> =
            list.hosts.into_iter().filter(|h| h.state != RexHostState::Connected || h.error.is_some()).collect();

        let mut children: Vec<AnyElement> = Vec::new();

        if visible_rows.is_empty() && offline_hosts.is_empty() {
            let msg = if attention_only {
                "No Rex panes need attention right now."
            } else {
                "Connected to Rex, but no open terminal panes were found."
            };
            children.push(quiet(msg));
        } else {
            for row in visible_rows {
                children.push(pane_row_view(host, open, row, multi_host, chevron).into_element());
            }
        }

        if !offline_hosts.is_empty() {
            children.push(
                view()
                    .pt_3()
                    .px_2()
                    .gap_1p5()
                    .child(label("Servers", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground))
                    .children(offline_hosts.into_iter().map(host_status_row))
                    .into_element(),
            );
        }

        view().w_full().min_w(px(0.0)).gap_1().children(children).into_element()
    });

    let rows = scroll()
        .flex_1()
        .min_h(px(0.0))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .child(view().w_full().px_2().py_2().child(body));
    view().flex_1().min_h(px(0.0)).child(filter_bar).child(rows)
}

fn pane_row_view(host: Host, open: Open, row: RexPaneRow, multi_host: bool, chevron: bool) -> View {
    let target = row.target.clone();
    let pick_target = target.clone();
    let is_selected = computed(move || open.is_picked(&target));
    let title = SharedString::from(pane_title(&row));
    let subtitle = SharedString::from(pane_subtitle(&row, multi_host));
    let (badge_icon, badge_tone, badge_text) = status_badge(&row.program_state, &row.program_kind);
    let blocked = row.is_blocked();
    let spoken = SharedString::from(format!("{title}, {badge_text}"));

    let badge: AnyElement = if let Some(tone) = badge_tone {
        gh_badge(badge_icon, badge_text, tone).into_element()
    } else {
        gh_meta_pill(badge_text).into_element()
    };

    let row_btn = pressable()
        .w_full()
        .px_2p5()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(move || if is_selected.get() { theme().border } else { theme().background.opacity(0.0) })
        .bg(move || if is_selected.get() { theme().muted } else { theme().background.opacity(0.0) })
        .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || open.pick(host, pick_target.clone()))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_0p5()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    label(move || title.clone(), Type::Step)
                                        .font_weight(if blocked { STRONG } else { FontWeight::MEDIUM })
                                        .number_of_lines(1)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_color(|| theme().foreground),
                                )
                                .child(badge),
                        )
                        .child((!subtitle.is_empty()).then(|| {
                            label(move || subtitle.clone(), Type::Meta)
                                .number_of_lines(2)
                                .text_color(|| theme().muted_foreground)
                        })),
                )
                .child(chevron.then(|| {
                    view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 14.0))
                })),
        );
    view().w_full().child(row_btn)
}

fn host_status_row(h: RexHostDetail) -> View {
    let host_label = SharedString::from(h.label);
    let detail = SharedString::from(match (&h.state, &h.error) {
        (_, Some(err)) if !err.trim().is_empty() => err.clone(),
        (RexHostState::Connecting, _) => "Connecting over built-in Tailscale\u{2026}".to_owned(),
        (RexHostState::Disconnected, _) if !h.enabled => "Paused".to_owned(),
        (RexHostState::Disconnected, _) => "Disconnected".to_owned(),
        (RexHostState::Error, _) => "Connection error".to_owned(),
        (RexHostState::Connected, _) => "Connected".to_owned(),
    });
    view()
        .w_full()
        .px_2p5()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .bg(|| theme().muted.opacity(0.45))
        .gap_0p5()
        .child(label(move || host_label.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
        .child(label(move || detail.clone(), Type::Micro).text_pretty().text_color(|| theme().muted_foreground))
}

fn detail_pane(host: Host, open: Open) -> impl IntoElement {
    let picked = computed(move || open.picked());
    let cache = computed(move || host.rex_cache().get());

    dynamic(move || {
        let Some(target) = picked.get() else {
            return quiet("Pick a Rex pane to inspect its output and reply.");
        };

        let snapshot = cache.with(|c| {
            c.pane.clone().filter(|p| {
                (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                    && p.session_id == target.session_id
                    && p.block_id == target.block_id
            })
        });
        let loading = cache.with(|c| c.pane_loading);
        let pane_error = cache.with(|c| c.pane_error.clone());
        let sending = cache.with(|c| c.sending);

        let header = detail_header(host, target.clone(), snapshot.clone(), loading);
        let attention = snapshot.as_ref().and_then(|snap| {
            if !is_blocked_state(snap.program_state.as_deref()) {
                return None;
            }
            let prompt_detail = snap.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
            let msg = SharedString::from(prompt_detail.to_owned());
            Some(view().px_4().pt_2().child(note(move || msg.clone())))
        });

        let output_body: AnyElement = if loading && snapshot.is_none() {
            quiet("Reading Rex terminal\u{2026}")
        } else if let Some(err) = pane_error.filter(|e| !e.trim().is_empty()) {
            empty_message(err)
        } else {
            let output_text = snapshot.as_ref().map(|s| s.output.trim_end_matches('\n').to_owned()).unwrap_or_default();
            if output_text.is_empty() {
                quiet("No terminal output yet.")
            } else {
                let text_shared = SharedString::from(output_text);
                scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                    .child(
                        view().w_full().p_3().child(
                            view()
                                .w_full()
                                .p_3()
                                .rounded(|| corner(Corner::Medium))
                                .border_1()
                                .border_color(|| theme().border)
                                .bg(|| theme().muted)
                                .child(
                                    mono(move || text_shared.clone(), Type::Micro)
                                        .selectable(true)
                                        .text_color(|| theme().foreground),
                                ),
                        ),
                    )
                    .into_element()
            }
        };

        let reply_bar = quick_reply_bar(host, target, sending);

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(header)
            .child(attention)
            .child(view().flex_1().min_h(px(0.0)).child(output_body))
            .child(reply_bar)
            .into_element()
    })
}

fn detail_header(host: Host, target: RexTarget, snapshot: Option<RexPaneSnapshot>, loading: bool) -> View {
    let heading = SharedString::from(target.display_name());
    let host_meta = SharedString::from(target.host_label.clone());
    let pwd = snapshot.as_ref().and_then(|s| s.pwd.clone().or_else(|| s.title.clone())).unwrap_or_default();
    let pwd_shared = SharedString::from(pwd);
    let (badge_icon, badge_tone, badge_text) = status_badge(
        &snapshot.as_ref().and_then(|s| s.program_state.clone()),
        &snapshot.as_ref().and_then(|s| s.program_kind.clone()),
    );
    let badge: AnyElement = if let Some(tone) = badge_tone {
        gh_badge(badge_icon, badge_text, tone).into_element()
    } else {
        gh_meta_pill(badge_text).into_element()
    };

    let refresh_target = target;
    let refresh_btn = small_icon_button(Icon::Refresh, || "Refresh terminal output".into())
        .disabled(move || loading)
        .on_press(move || {
            host.rex_read_pane(
                refresh_target.host_id.clone(),
                refresh_target.session_id.clone(),
                refresh_target.block_id.clone(),
                Some(DEFAULT_READ_LINES),
            );
        });

    view()
        .flex_shrink_0()
        .px_4()
        .py_2p5()
        .gap_1()
        .border_b_1()
        .border_color(|| theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            label(move || heading.clone(), Type::Body)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(|| theme().foreground),
                        )
                        .child(badge),
                )
                .child(refresh_btn),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(label(move || host_meta.clone(), Type::Meta).text_color(|| theme().muted_foreground))
                .child((!pwd_shared.is_empty()).then(|| {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground))
                        .child(path_line(move || pwd_shared.clone()).flex_1().min_w(px(0.0)))
                })),
        )
}

fn quick_reply_bar(host: Host, target: RexTarget, sending: bool) -> View {
    let send_raw = move |msg: &str, submit: bool| {
        host.rex_send_reply(
            target.host_id.clone(),
            target.session_id.clone(),
            target.block_id.clone(),
            msg.to_owned(),
            submit,
        );
    };
    quick_reply_controls(sending, send_raw)
}

fn quick_reply_controls(sending: bool, on_send: impl Fn(&str, bool) + Clone + 'static) -> View {
    let draft = signal(String::new());
    let btn_size = if is_desktop() { Size::Sm } else { Size::Md };

    let yes_send = on_send.clone();
    let no_send = on_send.clone();
    let enter_send = on_send.clone();
    let ctrl_c_send = on_send.clone();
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

    let quick_actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            button(Variant::Primary, btn_size, "Yes")
                .test_id("rex-quick-yes")
                .disabled(move || sending)
                .on_press(move || yes_send("y", true)),
        )
        .child(
            button(Variant::Default, btn_size, "No")
                .test_id("rex-quick-no")
                .disabled(move || sending)
                .on_press(move || no_send("n", true)),
        )
        .child(
            button(Variant::Soft, btn_size, "Enter")
                .test_id("rex-quick-enter")
                .disabled(move || sending)
                .on_press(move || enter_send("\r", false)),
        )
        .child(
            button(Variant::Danger, btn_size, "Ctrl+C")
                .test_id("rex-quick-ctrl-c")
                .disabled(move || sending)
                .on_press(move || ctrl_c_send("\u{0003}", false)),
        );

    let input_height = if is_desktop() { 34.0 } else { 42.0 };
    let reply_field = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(input_height))
        .justify_center()
        .px_2p5()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(
            input()
                .w_full()
                .value(move || draft.get())
                .placeholder("Send text to this Rex pane\u{2026}")
                .on_change(move |text: &str| draft.set(text.to_owned()))
                .on_submit(move |_: &str| submit_for_input())
                .text_size(px(14.0))
                .text_color(|| theme().foreground),
        );

    let send_btn = button(Variant::Primary, btn_size, if sending { "Sending\u{2026}" } else { "Send" })
        .test_id("rex-quick-send")
        .disabled(move || sending || draft.with(|d| d.trim().is_empty()))
        .on_press(submit_custom);

    view()
        .flex_shrink_0()
        .px_4()
        .py_3()
        .gap_2()
        .border_t_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(quick_actions)
        .child(view().flex_row().items_center().gap_2().child(reply_field).child(send_btn))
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

pub(super) fn is_blocked_state(state: Option<&str>) -> bool {
    state.is_some_and(|s| s.eq_ignore_ascii_case("blocked"))
}

fn state_sort_rank(state: Option<&str>) -> u8 {
    match state.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("blocked") => 0,
        Some("error") => 1,
        Some("working") => 2,
        Some("done") => 3,
        _ => 4,
    }
}

pub(super) fn status_badge(state: &Option<String>, kind: &Option<String>) -> (Icon, Option<GitHubTone>, String) {
    let normalized = state.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let clean_kind = kind.as_deref().map(str::trim).filter(|k| !k.is_empty()).map(title_case_token);
    match normalized.as_deref() {
        Some("blocked") => {
            let text = match clean_kind {
                Some(k) => format!("Blocked \u{00b7} {k}"),
                None => "Blocked".to_owned(),
            };
            (Icon::Eye, Some(GitHubTone::Warning), text)
        }
        Some("error") => (Icon::Conflict, Some(GitHubTone::Danger), "Error".to_owned()),
        Some("working") => (Icon::Arc, Some(GitHubTone::Accent), "Working".to_owned()),
        Some("done") => (Icon::Check, Some(GitHubTone::Success), "Done".to_owned()),
        Some("idle") | None => (Icon::Terminal, None, "Idle".to_owned()),
        Some(other) => (Icon::Terminal, None, title_case_token(other)),
    }
}

fn title_case_token(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub(super) fn flatten_panes(list: &RexListSnapshot) -> Vec<RexPaneRow> {
    let mut rows = Vec::new();
    for host in &list.hosts {
        if host.state != RexHostState::Connected {
            continue;
        }
        for sess in &host.sessions {
            for blk in &sess.blocks {
                if !is_terminal_block(blk) {
                    continue;
                }
                rows.push(RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: host.label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.clone(),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                });
            }
        }
    }
    rows.sort_by(|a, b| {
        state_sort_rank(a.program_state.as_deref())
            .cmp(&state_sort_rank(b.program_state.as_deref()))
            .then_with(|| a.target.host_label.to_lowercase().cmp(&b.target.host_label.to_lowercase()))
            .then_with(|| a.target.display_name().to_lowercase().cmp(&b.target.display_name().to_lowercase()))
    });
    rows
}

fn is_terminal_block(blk: &RexBlockInfo) -> bool {
    blk.creator_name.is_empty() || blk.creator_name == "com.superlogical.terminal"
}

pub(super) fn choose_initial_target(
    rows: &[RexPaneRow],
    jump_to_blocked: bool,
    side_by_side: bool,
) -> Option<RexTarget> {
    if let Some(blocked) = rows.iter().find(|r| r.is_blocked()) {
        if jump_to_blocked || side_by_side {
            return Some(blocked.target.clone());
        }
    }
    if side_by_side { rows.first().map(|r| r.target.clone()) } else { None }
}

pub(super) fn pane_title(row: &RexPaneRow) -> String {
    let base = row.target.display_name();
    if !base.is_empty() {
        return base;
    }
    row.title.clone().unwrap_or_else(|| row.target.block_id.clone())
}

pub(super) fn pane_subtitle(row: &RexPaneRow, multi_host: bool) -> String {
    let mut parts = Vec::new();
    if multi_host && !row.target.host_label.is_empty() {
        parts.push(row.target.host_label.clone());
    }
    if let Some(detail) = row.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(detail.to_owned());
    } else if let Some(pwd) = row.pwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(pwd.to_owned());
    } else if let Some(title) = row.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(title.to_owned());
    }
    parts.join(" \u{00b7} ")
}

#[cfg(test)]
mod tests {
    use alton_proto::{RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexSessionInfo};

    use super::*;

    fn sample_snapshot() -> RexListSnapshot {
        RexListSnapshot {
            hosts: vec![
                RexHostDetail {
                    id: "studio".into(),
                    label: "Studio".into(),
                    host: "studio.ts.net".into(),
                    port: 443,
                    enabled: true,
                    notify_blocked: true,
                    state: RexHostState::Connected,
                    client_label: Some("alton".into()),
                    error: None,
                    sessions: vec![RexSessionInfo {
                        session_id: "sess:1".into(),
                        label: "main".into(),
                        blocks: vec![
                            RexBlockInfo {
                                block_id: "block:idle".into(),
                                label: "shell".into(),
                                creator_name: "com.superlogical.terminal".into(),
                                title: Some("zsh".into()),
                                pwd: Some("~/code".into()),
                                program_state: Some("idle".into()),
                                program_kind: None,
                                program_detail: None,
                            },
                            RexBlockInfo {
                                block_id: "block:blocked".into(),
                                label: "claude".into(),
                                creator_name: "com.superlogical.terminal".into(),
                                title: Some("claude".into()),
                                pwd: Some("~/code/alton".into()),
                                program_state: Some("blocked".into()),
                                program_kind: Some("permission".into()),
                                program_detail: Some("Run `cargo test`?".into()),
                            },
                            RexBlockInfo {
                                block_id: "block:working".into(),
                                label: "build".into(),
                                creator_name: "com.superlogical.terminal".into(),
                                title: None,
                                pwd: None,
                                program_state: Some("working".into()),
                                program_kind: None,
                                program_detail: None,
                            },
                            RexBlockInfo {
                                block_id: "block:nonterm".into(),
                                label: "webview".into(),
                                creator_name: "com.superlogical.browser".into(),
                                ..RexBlockInfo::default()
                            },
                        ],
                    }],
                },
                RexHostDetail {
                    id: "offline".into(),
                    label: "Offline".into(),
                    host: "offline.ts.net".into(),
                    port: 443,
                    enabled: true,
                    notify_blocked: true,
                    state: RexHostState::Disconnected,
                    client_label: None,
                    error: Some("reconnecting".into()),
                    sessions: Vec::new(),
                },
            ],
            rex_reply_hint: String::new(),
        }
    }

    #[test]
    fn flatten_panes_filters_non_terminals_and_pins_blocked_first() {
        let rows = flatten_panes(&sample_snapshot());
        let ids: Vec<&str> = rows.iter().map(|r| r.target.block_id.as_str()).collect();
        assert_eq!(ids, vec!["block:blocked", "block:working", "block:idle"]);
        assert_eq!(pane_subtitle(&rows[0], true), "Studio \u{00b7} Run `cargo test`?");
        assert_eq!(pane_subtitle(&rows[2], false), "~/code");
    }

    #[test]
    fn choose_initial_target_jumps_to_blocked_on_phone_when_requested() {
        let rows = flatten_panes(&sample_snapshot());
        assert_eq!(choose_initial_target(&rows, true, false).map(|t| t.block_id), Some("block:blocked".into()));
        assert_eq!(choose_initial_target(&rows, false, false), None);
        assert_eq!(choose_initial_target(&rows, false, true).map(|t| t.block_id), Some("block:blocked".into()));
    }

    #[test]
    fn status_badge_formats_blocked_kind_and_tones() {
        let (_, tone, text) = status_badge(&Some("blocked".into()), &Some("permission".into()));
        assert_eq!(tone, Some(GitHubTone::Warning));
        assert_eq!(text, "Blocked \u{00b7} Permission");

        let (_, tone, text) = status_badge(&Some("working".into()), &None);
        assert_eq!(tone, Some(GitHubTone::Accent));
        assert_eq!(text, "Working");

        let (_, tone, text) = status_badge(&None, &None);
        assert_eq!(tone, None);
        assert_eq!(text, "Idle");
    }

    #[test]
    fn quick_reply_bar_renders_cleanly_on_phone_width_and_dispatches_actions() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::sync::{Arc, Mutex, OnceLock};

        use nsh_core::geometry::Points;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static SENT: OnceLock<Arc<Mutex<Vec<(String, bool)>>>> = OnceLock::new();
        let sent = SENT.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        sent.lock().unwrap().clear();

        #[component]
        fn QuickReplyBench() -> impl IntoElement {
            let log = SENT.get().unwrap().clone();
            view().w(px(390.0)).child(quick_reply_controls(false, move |msg, submit| {
                log.lock().unwrap().push((msg.to_owned(), submit));
            }))
        }

        let mut config = EngineConfig::new(Root::of::<QuickReplyBench>());
        config.viewport = nsh_core::Size::new(Points(390.0), Points(220.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:rex-quick-yes")?;

        let yes = app.screen().layout("id:rex-quick-yes")?.ok_or("missing yes")?.bounds;
        let no = app.screen().layout("id:rex-quick-no")?.ok_or("missing no")?.bounds;
        let enter = app.screen().layout("id:rex-quick-enter")?.ok_or("missing enter")?.bounds;
        let ctrl_c = app.screen().layout("id:rex-quick-ctrl-c")?.ok_or("missing ctrl-c")?.bounds;
        let send = app.screen().layout("id:rex-quick-send")?.ok_or("missing send")?.bounds;

        assert!(yes.origin.x.0 + yes.size.width.0 <= no.origin.x.0 + 0.5, "Yes and No overlap: {yes:?}, {no:?}");
        assert!(no.origin.x.0 + no.size.width.0 <= enter.origin.x.0 + 0.5, "No and Enter overlap");
        assert!(
            enter.origin.x.0 + enter.size.width.0 <= ctrl_c.origin.x.0 + 0.5
                || enter.origin.y.0 + enter.size.height.0 <= ctrl_c.origin.y.0 + 0.5,
            "Enter and Ctrl+C overlap: {enter:?}, {ctrl_c:?}"
        );
        assert!(
            ctrl_c.origin.y.0 + ctrl_c.size.height.0 <= send.origin.y.0 + 0.5,
            "Quick buttons must sit above Send row: {ctrl_c:?}, {send:?}"
        );

        app.press("id:rex-quick-yes")?;
        app.press("id:rex-quick-ctrl-c")?;

        let recorded = sent.lock().unwrap().clone();
        assert_eq!(recorded, vec![("y".to_owned(), true), ("\u{0003}".to_owned(), false)]);
        Ok(())
    }
}
