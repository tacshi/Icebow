//! Sending from a Canvas (`window.icebow.emit("send", ...)`) into the chat, and showing how it went.
//!
//! A send is confirmed only once the host says it is in the chat: the control clicked pulses, and
//! where the chat is hidden a strip beneath the Canvas says so. What did not arrive is always shown,
//! with why, until it is retried or dismissed.

use crate::i18n::{tr, tr_args_string};
use std::{rc::Rc, time::Duration};

use icebow_proto::{Call, SessionId};
use nsh_base::theme;
use nsh_core::{element::Owner, prelude::*};
use serde_json::Value;

use super::format_canvas_send_quote;
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::Presentation,
    ui::{
        Icon, Ink, LineField, NavFocusable, STRONG, Size, Type, Variant, icon, icon_text_button, ink, label,
        small_icon_button, words_rise,
    },
};

const SENT_NOTICE_DURATION: Duration = Duration::from_millis(5500);
const SEND_TIMEOUT: Duration = Duration::from_secs(20);

/// How far what a Canvas sent has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Delivery {
    Sending,
    Sent,
    /// Not in the chat, and why. Stays shown until it is retried or dismissed.
    Failed(SharedString),
}

/// The last thing a Canvas sent, for the confirmation strip.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SentNotice {
    seq: u64,
    count: u32,
    payload: Value,
    delivery: Delivery,
}

/// Where a Canvas's `"send"` goes: into its session's chat, or for a Canvas of no session, into
/// the message being written in the open one.
#[derive(Clone)]
pub(super) struct CanvasSends {
    pub(super) desk: Desk,
    pub(super) host: Host,
    pub(super) session: Option<SessionId>,
    pub(super) producer: String,
    pub(super) id: String,
    pub(super) field: LineField,
    /// The strip of the Stage's Canvas. One shown in the chat has none, and says a failure as a toast.
    pub(super) notice: Option<(Owner, Signal<Option<SentNotice>>)>,
}

impl CanvasSends {
    /// Sends `payload` and tells `pulse` whether it arrived.
    pub(super) fn send(&self, payload: Value, pulse: impl FnOnce(bool) + 'static) {
        if format_canvas_sent_preview(&payload).is_empty() {
            self.refuse(payload, tr("app.canvas_send_feedback.there_was_nothing_in_it_to_send"));
            return pulse(false);
        }
        let call = Call::CanvasEvent {
            session: self.session.clone(),
            producer: self.producer.clone(),
            id: self.id.clone(),
            action: "send".to_owned(),
            payload: payload.clone(),
        };
        if self.session.is_none() {
            self.host.ask(call);
            return pulse(self.write_in_open_session(payload));
        }
        let seq = self.notice.map(|(_, notice)| begin_canvas_send(notice, payload.clone()));
        let asker = self.host.asker();
        let sends = self.clone();
        self.host.spawn_task(async move {
            let answer = asker.answer(call, SEND_TIMEOUT).await;
            let outcome = match answer {
                Ok(_) => Ok(()),
                Err(why) => Err(why),
            };
            pulse(outcome.is_ok());
            if outcome.is_ok() && !is_desktop() {
                haptic(Haptic::Impact(HapticImpact::Light));
            }
            match (sends.notice, seq) {
                (Some((owner, notice)), Some(seq)) => {
                    settle_canvas_send(owner, notice, seq, payload, outcome, SENT_NOTICE_DURATION);
                }
                _ => {
                    if let Err(why) = outcome {
                        sends
                            .host
                            .say(tr_args_string("app.canvas_send_feedback.couldnt_send_to_chat_why", &[("why", &why)]));
                    }
                }
            }
        });
    }

    fn write_in_open_session(&self, payload: Value) -> bool {
        let quote = format_canvas_send_quote(&self.id, &payload);
        let active = untracked(|| self.host.open_session());
        let (Some(quote), Some(active)) = (quote, active) else {
            self.refuse(payload, tr("app.canvas_send_feedback.open_the_session_it_is_for_then_try_agai"));
            return false;
        };
        if let Some((_, notice)) = self.notice {
            let _ = notice.try_set(None);
        }
        self.desk.ask_about(&self.host, &active.id, quote);
        self.desk.stage().reveal_main_composer();
        if is_desktop() {
            self.field.focus();
        }
        true
    }

    fn refuse(&self, payload: Value, why: SharedString) {
        match self.notice {
            Some((owner, notice)) => {
                let seq = begin_canvas_send(notice, payload.clone());
                settle_canvas_send(owner, notice, seq, payload, Err(why.to_string()), SENT_NOTICE_DURATION);
            }
            None => {
                self.host.say(tr_args_string("app.canvas_send_feedback.couldnt_send_to_chat_why", &[("why", &why)]))
            }
        }
    }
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

/// Notes that `payload` is on its way. Sends that follow each other while the strip is shown are
/// counted, so each click is seen to do something.
pub(super) fn begin_canvas_send(notice: Signal<Option<SentNotice>>, payload: Value) -> u64 {
    let (seq, count) = notice.with_untracked(|now| match now {
        Some(now) if matches!(now.delivery, Delivery::Failed(_)) => (now.seq + 1, 1),
        Some(now) => (now.seq + 1, now.count.saturating_add(1)),
        None => (1, 1),
    });
    let _ = notice.try_set(Some(SentNotice { seq, count, payload, delivery: Delivery::Sending }));
    seq
}

/// Shows how the send numbered `seq` ended. Success clears itself after `duration` and says nothing
/// of a send since followed by another; a failure is always shown, and stays.
pub(super) fn settle_canvas_send(
    owner: Owner,
    notice: Signal<Option<SentNotice>>,
    seq: u64,
    payload: Value,
    outcome: Result<(), String>,
    duration: Duration,
) {
    if let Err(why) = outcome {
        let delivery = Delivery::Failed(why.into());
        // Numbered past what is shown, for a later send still under way not to hide this.
        let seq = untracked(|| notice.try_get()).flatten().map_or(seq, |now| now.seq + 1);
        let _ = notice.try_set(Some(SentNotice { seq, count: 1, payload, delivery }));
        return;
    }
    let is_shown = move || untracked(|| notice.try_get()).flatten().is_some_and(|now| now.seq == seq);
    if !is_shown() {
        return;
    }
    if let Some(Some(mut now)) = untracked(|| notice.try_get()) {
        now.delivery = Delivery::Sent;
        let _ = notice.try_set(Some(now));
    }
    owner.run(move || {
        spawn(async move {
            timer(duration).await;
            if is_shown() {
                let _ = notice.try_set(None);
            }
        });
    });
}

pub(super) struct SentStripProps {
    pub(super) notice: Signal<Option<SentNotice>>,
    pub(super) presentation: Memo<Presentation>,
    pub(super) on_back_to_chat: Rc<dyn Fn()>,
    pub(super) on_retry: Rc<dyn Fn(Value)>,
}

/// The strip beneath the Canvas, in the flow so it never covers the OS `WebView`. Beside the chat
/// the message itself is the confirmation, so the strip shows only a failure there; over a hidden
/// chat (Fullscreen or Sheet) it follows each send and leads back to the conversation.
pub(super) fn build_sent_strip(props: SentStripProps) -> impl IntoElement {
    let SentStripProps { notice, presentation, on_back_to_chat, on_retry } = props;
    let chat_hidden = computed(move || matches!(presentation.get(), Presentation::Full | Presentation::Sheet));

    let is_failed = move || notice.try_get().flatten().is_some_and(|now| matches!(now.delivery, Delivery::Failed(_)));
    let is_sending = move || notice.try_get().flatten().is_some_and(|now| now.delivery == Delivery::Sending);

    when(
        move || notice.try_get().flatten().is_some() && (chat_hidden.get() || is_failed()),
        move || {
            let arrives = motion().entering(words_rise());
            let back_press = Rc::clone(&on_back_to_chat);
            let back_nav = Rc::clone(&on_back_to_chat);
            let on_retry = Rc::clone(&on_retry);
            let title = move || match (is_failed(), is_sending()) {
                (true, _) => tr("app.canvas_send_feedback.not_sent"),
                (_, true) => tr("app.canvas_send_feedback.sending"),
                _ => tr("app.canvas_send_feedback.sent_to_chat"),
            };
            let count_text = move || {
                let count = notice.try_get().flatten().map_or(0, |now| now.count);
                if count > 1 { SharedString::from(format!("\u{00d7}{count}")) } else { SharedString::default() }
            };
            let has_count = move || !count_text().is_empty();
            let detail = move || match notice.try_get().flatten() {
                Some(SentNotice { delivery: Delivery::Failed(why), .. }) => why,
                Some(now) => SharedString::from(format_canvas_sent_preview(&now.payload)),
                None => SharedString::default(),
            };
            let retry = move || {
                let Some(now) = untracked(|| notice.try_get()).flatten() else { return };
                on_retry(now.payload);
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
                .bg(crate::ui::paint::CARD)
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
                                .bg(move || match (is_failed(), is_sending()) {
                                    (true, _) => ink(Ink::DangerWash),
                                    (_, true) => theme().muted,
                                    _ => ink(Ink::Success).opacity(0.14),
                                })
                                .text_color(move || match (is_failed(), is_sending()) {
                                    (true, _) => theme().destructive,
                                    (_, true) => theme().muted_foreground,
                                    _ => ink(Ink::Success),
                                })
                                .child(dynamic(move || {
                                    let shown = match (is_failed(), is_sending()) {
                                        (true, _) => Icon::Close,
                                        (_, true) => Icon::Send,
                                        _ => Icon::Check,
                                    };
                                    icon(shown, 13.0)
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
                                        .child(
                                            label(title, Type::Meta)
                                                .font_weight(STRONG)
                                                .flex_shrink(1.0)
                                                .min_w(px(0.0))
                                                .text_color(move || {
                                                    if is_failed() { theme().destructive } else { theme().foreground }
                                                }),
                                        )
                                        .child(when(has_count, move || {
                                            view()
                                                .flex_shrink_0()
                                                .px_1p5()
                                                .rounded_full()
                                                .bg(crate::ui::paint::MUTED)
                                                .test_id("canvas-sent-count")
                                                .child(
                                                    label(count_text, Type::Micro)
                                                        .tabular_nums()
                                                        .font_weight(STRONG)
                                                        .text_color(crate::ui::paint::MUTED_FG),
                                                )
                                        })),
                                )
                                .child(when(has_detail, move || {
                                    label(detail, Type::Meta)
                                        .number_of_lines(1)
                                        .text_color(crate::ui::paint::MUTED_FG)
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
                        .child(when(is_failed, move || {
                            let press = retry.clone();
                            let nav = retry.clone();
                            icon_text_button(Variant::Default, back_size, Icon::Refresh, tr("common.retry"))
                                .test_id("canvas-sent-retry")
                                .on_press(press)
                                .nav_focus_scoped(NavZone::Stage, 2, 10, false, move || {
                                    nav();
                                    true
                                })
                        }))
                        .child(when(
                            move || chat_hidden.get() && !is_failed(),
                            move || {
                                let press = Rc::clone(&back_press);
                                let nav = Rc::clone(&back_nav);
                                icon_text_button(
                                    Variant::Default,
                                    back_size,
                                    Icon::Chat,
                                    tr("app.canvas_send_feedback.back_to_chat"),
                                )
                                .test_id("canvas-sent-back-to-chat")
                                .on_press(move || {
                                    notice.set(None);
                                    press();
                                })
                                .nav_focus_scoped(
                                    NavZone::Stage,
                                    2,
                                    10,
                                    false,
                                    move || {
                                        notice.set(None);
                                        nav();
                                        true
                                    },
                                )
                            },
                        ))
                        .child(
                            small_icon_button(Icon::Close, || tr("app.canvas_send_feedback.dismiss_sent_notice"))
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
