//! Visual confirmation strip for Canvas `window.icebow.emit("send", ...)` actions.
//!
//! When a user clicks a choice or CTA button inside a Stage Canvas (especially in Fullscreen or
//! a mobile Sheet where the chat conversation is hidden), Icebow confirms the send directly in
//! the Canvas chrome with a message preview, repeat-send counter, and a one-click path back to
//! the conversation.

use std::{rc::Rc, time::Duration};

use nsh_base::theme;
use nsh_core::{element::Owner, prelude::*};
use serde_json::Value;

use crate::{
    keybindings::NavZone,
    stage::Presentation,
    ui::{
        Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, icon, icon_text_button, ink, label, small_icon_button,
        words_rise,
    },
};

pub(super) const SENT_NOTICE_DURATION: Duration = Duration::from_millis(5500);

/// State of the transient Canvas send-to-chat confirmation strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SentNotice {
    pub(super) seq: u64,
    pub(super) count: u32,
    pub(super) preview: String,
    pub(super) failed: bool,
}

/// Formats a session-scoped Canvas `"send"` payload into a concise single-line preview for the
/// confirmation strip.
pub(super) fn format_canvas_sent_preview(payload: &Value) -> String {
    let raw = match payload {
        Value::Null => return String::new(),
        Value::String(s) => s.trim().to_owned(),
        other => other.to_string(),
    };
    if raw.is_empty() {
        return String::new();
    }
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Records a Canvas send attempt into `notice` and schedules its auto-dismiss timer under `owner`.
/// Consecutive successful sends while the strip is still visible increment `count` and reset the
/// timer so every click produces a distinct visual update.
pub(super) fn record_canvas_send(
    owner: Owner,
    notice: Signal<Option<SentNotice>>,
    preview: String,
    failed: bool,
    duration: Duration,
) {
    let next_seq = notice.with_untracked(|cur| {
        let prev = cur.as_ref();
        let seq = prev.map_or(1, |n| n.seq.saturating_add(1));
        let count = match prev {
            Some(p) if !p.failed && !failed => p.count.saturating_add(1),
            _ => 1,
        };
        (seq, count)
    });
    let (seq, count) = next_seq;
    let _ = notice.try_set(Some(SentNotice { seq, count, preview, failed }));
    owner.run(move || {
        spawn(async move {
            timer(duration).await;
            let matches = untracked(|| notice.try_get()).flatten().is_some_and(|n| n.seq == seq);
            if matches {
                let _ = notice.try_set(None);
            }
        });
    });
}

pub(super) struct SentStripProps {
    pub(super) notice: Signal<Option<SentNotice>>,
    pub(super) presentation: Memo<Presentation>,
    pub(super) on_back_to_chat: Rc<dyn Fn()>,
}

/// Native confirmation strip rendered in flex flow beneath the Canvas `WebView` inside
/// [`super::CanvasSurface`]. Never overlaps the OS `WebView`, shows what was sent to chat,
/// increments a repeat counter on multiple clicks, and offers a one-click `Back to chat` action
/// whenever the conversation is hidden (Fullscreen or Sheet).
pub(super) fn build_sent_strip(props: SentStripProps) -> impl IntoElement {
    let SentStripProps { notice, presentation, on_back_to_chat } = props;
    let chat_hidden = computed(move || matches!(presentation.get(), Presentation::Full | Presentation::Sheet));

    when(
        move || notice.get().is_some(),
        move || {
            let arrives = motion().entering(words_rise());
            let back_press = Rc::clone(&on_back_to_chat);
            let back_nav = Rc::clone(&on_back_to_chat);
            let is_failed = move || notice.get().is_some_and(|n| n.failed);
            let title =
                move || SharedString::from(if is_failed() { "Couldn\u{2019}t send to chat" } else { "Sent to chat" });
            let count_text = move || {
                notice
                    .get()
                    .filter(|n| !n.failed && n.count > 1)
                    .map(|n| SharedString::from(format!("\u{00d7}{}", n.count)))
                    .unwrap_or_default()
            };
            let has_count = move || !count_text().is_empty();
            let detail = move || match notice.get() {
                Some(n) if n.failed => SharedString::from("Not connected to the host."),
                Some(n) => SharedString::from(n.preview),
                None => SharedString::default(),
            };
            let has_detail = move || !detail().is_empty();
            let back_size = if is_desktop() { Size::Xs } else { Size::Sm };

            view()
                .flex_shrink_0()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .pt_2()
                .pb(move || px(if is_desktop() { 8.0 } else { 8.0 + safe_area().bottom.0 }))
                .bg(|| theme().card)
                .border_t_1()
                .border_color(move || if is_failed() { theme().destructive.opacity(0.45) } else { theme().border })
                .role(AccessibilityRole::Status)
                .test_id("canvas-sent-strip")
                .bind_motion(&arrives)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_shrink_0()
                                .size(px(22.0))
                                .rounded_full()
                                .items_center()
                                .justify_center()
                                .bg(
                                    move || {
                                        if is_failed() { ink(Ink::DangerWash) } else { ink(Ink::Success).opacity(0.14) }
                                    },
                                )
                                .text_color(move || if is_failed() { theme().destructive } else { ink(Ink::Success) })
                                .child(dynamic(move || {
                                    icon(if is_failed() { Icon::WifiOff } else { Icon::Check }, 13.0)
                                })),
                        )
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap_0p5()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .child(label(title, Type::Meta).font_weight(STRONG).text_color(move || {
                                            if is_failed() { theme().destructive } else { theme().foreground }
                                        }))
                                        .child(when(has_count, move || {
                                            view()
                                                .flex_shrink_0()
                                                .px_1p5()
                                                .rounded_full()
                                                .bg(|| theme().muted)
                                                .test_id("canvas-sent-count")
                                                .child(
                                                    label(count_text, Type::Micro)
                                                        .tabular_nums()
                                                        .font_weight(STRONG)
                                                        .text_color(|| theme().muted_foreground),
                                                )
                                        })),
                                )
                                .child(when(has_detail, move || {
                                    label(detail, Type::Meta)
                                        .number_of_lines(1)
                                        .text_color(|| theme().muted_foreground)
                                        .test_id("canvas-sent-preview")
                                })),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child(when(
                            move || chat_hidden.get() && !is_failed(),
                            move || {
                                let press = Rc::clone(&back_press);
                                let nav = Rc::clone(&back_nav);
                                icon_text_button(Variant::Default, back_size, Icon::Chat, "Back to chat")
                                    .test_id("canvas-sent-back-to-chat")
                                    .on_press(move || {
                                        notice.set(None);
                                        press();
                                    })
                                    .nav_focus_scoped(NavZone::Stage, 2, 10, false, move || {
                                        notice.set(None);
                                        nav();
                                        true
                                    })
                            },
                        ))
                        .child(
                            small_icon_button(Icon::Close, || SharedString::from("Dismiss sent notice"))
                                .test_id("canvas-sent-dismiss")
                                .on_press(move || notice.set(None))
                                .nav_focus_scoped(NavZone::Stage, 2, 20, false, move || {
                                    notice.set(None);
                                    true
                                }),
                        ),
                )
        },
    )
}
