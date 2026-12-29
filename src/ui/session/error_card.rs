//! Structured native error cards for agent executor failures (e.g. VPN down / `Service Unavailable`)
//! and failed/retrying stopped-session banners.

use crate::ui::room;
use std::time::Duration;

use icebow_proto::session_error::{AgentError, AgentErrorKind, parse_stopped_error};
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use crate::{
    i18n::{Tr, tr, tr_string},
    ui::{
        button::{NavFocusable, focus_ring, mobile_hit_slop},
        icons::{Icon, icon_of},
        motion,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
    },
};

const COPIED_DURATION: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorTone {
    Destructive,
    Attention,
}

impl ErrorTone {
    fn accent(self) -> AdaptiveColor {
        match self {
            Self::Destructive => theme().destructive,
            Self::Attention => tokens::ink(Ink::Attention),
        }
    }

    fn icon_fg(self) -> AdaptiveColor {
        match self {
            Self::Destructive => theme().destructive,
            Self::Attention => tokens::ink(Ink::AttentionText),
        }
    }

    fn badge_bg(self) -> AdaptiveColor {
        match self {
            Self::Destructive => tokens::ink(Ink::DangerWash),
            Self::Attention => tokens::ink(Ink::AttentionWash),
        }
    }

    fn badge_fg(self) -> AdaptiveColor {
        match self {
            Self::Destructive => theme().destructive,
            Self::Attention => tokens::ink(Ink::AttentionText),
        }
    }
}

fn error_icon(kind: AgentErrorKind) -> Icon {
    match kind {
        AgentErrorKind::Network => Icon::WifiOff,
        AgentErrorKind::Region => Icon::Globe,
        AgentErrorKind::Auth => Icon::Lock,
        AgentErrorKind::RateLimit => Icon::Gauge,
        AgentErrorKind::ContextLimit => Icon::Shrink,
        AgentErrorKind::Model | AgentErrorKind::Other => Icon::Conflict,
    }
}

fn status_badge(
    badge: impl Fn() -> Option<SharedString> + Copy + 'static,
    tone: impl Fn() -> ErrorTone + Copy + 'static,
) -> impl IntoElement {
    when(
        move || badge().is_some(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_full()
                .bg(move || tone().badge_bg())
                .child(view().size(px(5.0)).rounded_full().bg(move || tone().accent()))
                .child(
                    label(move || badge().unwrap_or_default(), Type::Micro)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .text_color(move || tone().badge_fg()),
                )
        },
    )
}

fn details_section(
    detail: impl Fn() -> Option<SharedString> + Copy + 'static,
    host: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let copied = signal(false);
    let has_detail = move || detail().is_some_and(|d| !d.trim().is_empty());

    when(has_detail, move || {
        let toggle = nsh_base::button()
            .test_id("error-details-toggle")
            .flex_row()
            .items_center()
            .gap_1()
            .pl_1p5()
            .pr_2()
            .py_1()
            .ml(px(-6.0))
            .min_h(px(if room::fingers() { room::small() } else { 0.0 }))
            .self_start()
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(|| theme().border.opacity(0.6)))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                Some(if open.get() {
                    tr("sessions.error.hide_technical_a11y")
                } else {
                    tr("sessions.error.show_technical_a11y")
                })
            })
            .on_press(move || open.update(|v| *v = !*v))
            .nav_focus_in_scope(10, 30, false, move || {
                open.update(|v| *v = !*v);
                true
            })
            .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0))
            .child(label(
                move || {
                    if open.get() {
                        crate::i18n::tr("sessions.error.hide_details")
                    } else {
                        crate::i18n::tr("sessions.error.details")
                    }
                },
                Type::Micro,
            ));

        let drawer = when(
            move || open.get(),
            move || {
                let copy_h = if room::fingers() { 28.0 } else { 22.0 };
                let copy_btn = nsh_base::button()
                    .test_id("error-copy")
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(copy_h))
                    .when(!is_desktop(), |b| b.hit_slop(mobile_hit_slop(copy_h, room::touch_target())))
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().accent).text_color(crate::ui::paint::FOREGROUND))
                    .active(|s| s.bg(|| theme().border.opacity(0.6)))
                    .focus_visible(focus_ring)
                    .accessibility_label(move || {
                        Some(if copied.get() {
                            tr("sessions.error.copied_details_a11y")
                        } else {
                            tr("sessions.error.copy_details_a11y")
                        })
                    })
                    .on_press(move || {
                        if let Some(raw) = untracked(detail) {
                            drop(set_clipboard_text(raw.to_string()));
                            copied.set(true);
                            spawn(async move {
                                timer(COPIED_DURATION).await;
                                let _ = copied.try_set(false);
                            });
                        }
                    })
                    .nav_focus_in_scope(10, 32, false, move || {
                        if let Some(raw) = untracked(detail) {
                            drop(set_clipboard_text(raw.to_string()));
                            copied.set(true);
                            spawn(async move {
                                timer(COPIED_DURATION).await;
                                let _ = copied.try_set(false);
                            });
                        }
                        true
                    })
                    .child(icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 12.0))
                    .child(label(
                        move || if copied.get() { tr("common.copied") } else { tr("common.copy") },
                        Type::Micro,
                    ));

                let meta_row = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        when(
                            move || host().is_some(),
                            move || {
                                mono(move || host().unwrap_or_default(), Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::MUTED_FG)
                            },
                        )
                        .otherwise(|| {
                            label(Tr("sessions.error.raw_error"), Type::Micro).text_color(crate::ui::paint::MUTED_FG)
                        }),
                    )
                    .child(copy_btn);

                view()
                    .test_id("error-details-drawer")
                    .mt_0p5()
                    .pt_2()
                    .border_t(px(1.0))
                    .border_color(|| theme().border.opacity(0.75))
                    .child(
                        view()
                            .w_full()
                            .min_w_0()
                            .rounded(crate::ui::paint::CORNER_MD)
                            .bg(|| theme().muted.opacity(0.55))
                            .px_3()
                            .py_2()
                            .gap_1p5()
                            .child(meta_row)
                            .child(
                                mono(move || detail().unwrap_or_default(), Type::Micro)
                                    .w_full()
                                    .selectable(true)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            ),
                    )
            },
        );

        view().gap_0p5().child(toggle).child(drawer)
    })
}

/// Inline error card rendered in the conversation timeline for prose-emitted executor failures
/// (such as historical or live `⚠ agent executor error: ...` replies).
pub(super) fn executor_error_card(
    error: impl Fn() -> AgentError + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> View {
    let icon_kind = move || error_icon(error().kind);
    let title = move || SharedString::from(error().title);
    let badge = move || error().badge.map(SharedString::from);
    let guidance = move || SharedString::from(error().guidance);
    let detail = move || error().detail.map(SharedString::from);
    let host = move || error().host.map(SharedString::from);
    let tone = || ErrorTone::Destructive;

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(view().flex_shrink_0().text_color(move || tone().icon_fg()).child(icon_of(icon_kind, 14.0)))
        .child(
            label(title, Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(status_badge(badge, tone));

    let card = view()
        .test_id("agent-error-card")
        .w_full()
        .flex_row()
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(view().w(px(3.5)).flex_shrink_0().bg(move || tone().accent()))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .px_3p5()
                .py_2p5()
                .gap_1p5()
                .child(header)
                .child(label(guidance, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG))
                .child(details_section(detail, host)),
        );

    view()
        .group()
        .w_full()
        .items_start()
        .gap_1()
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
        .child(card)
        .child(acts)
}

/// Inline recovery strip shown below the feed when a session is stopped:
/// - Deliberate user stops (`"Stopped by you."`) stay a quiet neutral inline row.
/// - Errors and automatic retries render as a structured left-accented card with a drawn icon,
///   semantic status badge, concise guidance, optional collapsible details, and recovery actions.
pub fn stopped_strip<A>(
    why: impl IntoReactive<SharedString>,
    retrying: impl IntoReactive<bool>,
    action: impl IntoChild<A>,
) -> View {
    let why = why.into_reactive();
    let why = computed(move || why.get());
    let retrying = retrying.into_reactive();
    let retrying = computed(move || retrying.get());
    let parsed = computed(move || parse_stopped_error(&why.get()));
    let is_card = move || parsed.with(Option::is_some);
    let tone = move || if retrying.get() { ErrorTone::Attention } else { ErrorTone::Destructive };

    let icon_kind = move || parsed.with(|err| err.as_ref().map_or(Icon::Conflict, |e| error_icon(e.kind)));
    let title = move || parsed.with(|err| SharedString::from(err.as_ref().map_or("", |e| e.title.as_str()).to_owned()));
    let badge = move || {
        parsed.with(|err| {
            let err = err.as_ref()?;
            if retrying.get() {
                err.badge
                    .as_deref()
                    .map(str::to_owned)
                    .or_else(|| Some(tr_string("sessions.error.retrying")))
                    .map(SharedString::from)
            } else {
                err.badge.clone().map(SharedString::from)
            }
        })
    };
    let body_text = move || {
        parsed.with(|err| match err {
            Some(e) => SharedString::from(e.guidance.clone()),
            None => why.get(),
        })
    };
    let detail = move || parsed.with(|err| err.as_ref().and_then(|e| e.detail.clone()).map(SharedString::from));
    let host = move || parsed.with(|err| err.as_ref().and_then(|e| e.host.clone()).map(SharedString::from));

    let header = when(is_card, move || {
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(view().flex_shrink_0().text_color(move || tone().icon_fg()).child(icon_of(icon_kind, 14.0)))
            .child(
                label(title, Type::Step)
                    .font_weight(STRONG)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::FOREGROUND),
            )
            .child(status_badge(badge, tone))
    });

    let copy_col = view()
        .gap_1()
        .style_with(|s| if room::compact() { s.w_full() } else { s.flex_1().min_w(px(0.0)) })
        .child(header)
        .child(label(body_text, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG));

    let main_row = view()
        .style_with(|s| {
            if room::compact() {
                s.flex_col().items_start().gap_2p5()
            } else {
                s.flex_row().items_center().justify_between().gap_3()
            }
        })
        .child(copy_col)
        .child(action);

    let stripe = when(is_card, move || view().w(px(3.5)).flex_shrink_0().bg(move || tone().accent()));

    view()
        .test_id("stopped")
        .w_full()
        .style_when(is_card, |s| {
            s.flex_row()
                .rounded(crate::ui::paint::CORNER_LG)
                .overflow_hidden()
                .bg(crate::ui::paint::CARD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
        })
        .child(stripe)
        .child(
            view()
                .flex_1()
                .min_w_0()
                .style_when(is_card, |s| s.px_3p5().py_2p5().gap_1p5())
                .child(main_row)
                .child(details_section(detail, host)),
        )
}

/// Inline attention card shown under the live feed when a running turn has gone unusually quiet,
/// asking the person whether to keep waiting, check in with the agent, restart, or stop.
pub fn stall_warning_strip<A>(
    title: impl IntoReactive<SharedString>,
    badge: impl IntoReactive<SharedString>,
    body: impl IntoReactive<SharedString>,
    action: impl IntoChild<A>,
) -> View {
    let title = title.into_reactive();
    let badge = badge.into_reactive();
    let badge = computed(move || badge.get());
    let body = body.into_reactive();
    let tone = || ErrorTone::Attention;

    let badge_opt = move || {
        let b = badge.get();
        (!b.is_empty()).then_some(b)
    };

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(view().flex_shrink_0().text_color(move || tone().icon_fg()).child(icon_of(|| Icon::Conflict, 14.0)))
        .child(
            label(move || title.get(), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(status_badge(badge_opt, tone));

    let copy_col = view()
        .w_full()
        .gap_1()
        .child(header)
        .child(label(move || body.get(), Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG));

    let main_row = view().w_full().flex_col().items_start().gap_2p5().child(copy_col).child(action);

    view()
        .test_id("stall-warning")
        .w_full()
        .flex_row()
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(view().w(px(3.5)).flex_shrink_0().bg(move || tone().accent()))
        .child(view().flex_1().min_w_0().px_3p5().py_2p5().child(main_row))
}

#[cfg(test)]
mod tests {
    use icebow_proto::session_error::parse_executor_error;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::ui::button::{Size as ButtonSize, Variant, button};

    const VPN_DOWN_RAW: &str = "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable";

    #[component]
    fn ErrorCardHarness() -> impl IntoElement {
        let body = || {
            let err = stored(parse_executor_error(VPN_DOWN_RAW).expect("raw VPN error parses"));
            view().w_full().max_w(px(460.0)).p_4().child(executor_error_card(move || err.get(), view(), signal(false)))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[component]
    fn StoppedStripHarness() -> impl IntoElement {
        let body = || {
            let mode = signal(0u8);
            let why = move || match mode.get() {
                0 => SharedString::from("Stopped by you."),
                1 => SharedString::from(
                    "Couldn\u{2019}t reach Antigravity (Service Unavailable). Check your VPN or network connection, then try again. Icebow retries in a moment (1 of 2).",
                ),
                _ => SharedString::from(VPN_DOWN_RAW),
            };
            let retrying = move || mode.get() == 1;
            view()
                .w(px(520.0))
                .p_4()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(
                            button(Variant::Ghost, ButtonSize::Sm, "Mode quiet")
                                .test_id("mode-quiet")
                                .on_press(move || mode.set(0)),
                        )
                        .child(
                            button(Variant::Ghost, ButtonSize::Sm, "Mode retrying")
                                .test_id("mode-retrying")
                                .on_press(move || mode.set(1)),
                        )
                        .child(
                            button(Variant::Ghost, ButtonSize::Sm, "Mode raw")
                                .test_id("mode-raw")
                                .on_press(move || mode.set(2)),
                        ),
                )
                .child(stopped_strip(why, retrying, button(Variant::Primary, ButtonSize::Sm, "Resume")))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn executor_error_card_hides_raw_url_until_details_expanded_across_desktop_and_mobile() {
        for (os, width) in [(Os::MacOs, 900.0), (Os::Ios, 390.0), (Os::Android, 400.0)] {
            let mut config = EngineConfig::new(Root::of::<ErrorCardHarness>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
            let mut app = Headless::start(config).unwrap();

            app.wait_for("id:agent-error-card").unwrap();
            assert!(app.screen().matches("Couldn\u{2019}t reach the agent service").unwrap());
            assert!(app.screen().matches("Service Unavailable").unwrap());
            assert!(app.screen().matches("text:/Check your VPN or network connection/").unwrap());
            // Neither the typed warning symbol nor the raw API URL is shown by default.
            assert_eq!(app.screen().count("text:/\u{26a0}/").unwrap(), 0);
            assert_eq!(app.screen().count("text:/streamGenerateContent/").unwrap(), 0);
            assert_eq!(app.screen().count("id:error-details-drawer").unwrap(), 0);

            // Expanding Details shows endpoint host, raw error text, and Copy button.
            app.press("id:error-details-toggle").unwrap();
            app.wait_for("id:error-details-drawer").unwrap();
            assert!(app.screen().matches("daily-cloudcode-pa.googleapis.com").unwrap());
            assert!(app.screen().matches("text:/streamGenerateContent/").unwrap());
            app.wait_for("id:error-copy").unwrap();
            let card_bounds = app.screen().layout("id:agent-error-card").unwrap().unwrap().bounds;
            assert!(
                card_bounds.size.width.0 <= width,
                "{os:?} error card width {} exceeded viewport {width}",
                card_bounds.size.width.0
            );

            // Collapsing Details hides the drawer again.
            app.press("id:error-details-toggle").unwrap();
            assert_eq!(app.screen().count("id:error-details-drawer").unwrap(), 0);
        }
    }

    #[test]
    fn stopped_error_strip_keeps_user_stop_quiet_and_upgrades_errors_reactively() {
        let mut config = EngineConfig::new(Root::of::<StoppedStripHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(900.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:stopped").unwrap();
        assert!(app.screen().matches("Stopped by you.").unwrap());
        assert_eq!(app.screen().count("id:error-details-toggle").unwrap(), 0);

        app.press("id:mode-retrying").unwrap();
        app.wait_for("Couldn\u{2019}t reach Antigravity").unwrap();
        assert!(app.screen().matches("Service Unavailable").unwrap());
        assert!(app.screen().matches("text:/Icebow retries in a moment/").unwrap());
        assert_eq!(app.screen().count("id:error-details-toggle").unwrap(), 0);

        app.press("id:mode-raw").unwrap();
        app.wait_for("id:error-details-toggle").unwrap();
        assert!(app.screen().matches("Couldn\u{2019}t reach the agent service").unwrap());
        assert_eq!(app.screen().count("text:/streamGenerateContent/").unwrap(), 0);

        app.press("id:error-details-toggle").unwrap();
        app.wait_for("id:error-details-drawer").unwrap();
        assert!(app.screen().matches("daily-cloudcode-pa.googleapis.com").unwrap());
    }

    #[component]
    fn StallWarningHarness() -> impl IntoElement {
        let body = || {
            let kept_waiting = signal(false);
            let asked_agent = signal(false);
            let restarted = signal(false);
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    button(Variant::Primary, ButtonSize::Sm, "Keep waiting")
                        .test_id("stall-keep-waiting")
                        .on_press(move || kept_waiting.set(true)),
                )
                .child(
                    button(Variant::Default, ButtonSize::Sm, "Ask agent")
                        .test_id("stall-ask-agent")
                        .on_press(move || asked_agent.set(true)),
                )
                .child(
                    button(Variant::Default, ButtonSize::Sm, "Restart")
                        .test_id("stall-restart")
                        .on_press(move || restarted.set(true)),
                )
                .child(button(Variant::Ghost, ButtonSize::Sm, "Stop").test_id("stall-stop"));
            view()
                .w_full()
                .max_w(px(520.0))
                .p_4()
                .gap_2()
                .child(stall_warning_strip(
                    "Turn has gone quiet",
                    "Quiet 5m",
                    "No progress on \u{201c}Upload universal Mac archive on updated proxy\u{201d} yet. Keep waiting, or restart?",
                    actions,
                ))
                .child(when(move || kept_waiting.get(), || label("Kept waiting", Type::Step).test_id("kept-flag")))
                .child(when(move || asked_agent.get(), || label("Asked agent", Type::Step).test_id("asked-flag")))
                .child(when(move || restarted.get(), || label("Restarted", Type::Step).test_id("restarted-flag")))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn stall_warning_strip_renders_cleanly_across_desktop_and_mobile_and_triggers_actions() {
        for (os, width) in [(Os::MacOs, 900.0), (Os::Ios, 390.0), (Os::Android, 400.0)] {
            let mut config = EngineConfig::new(Root::of::<StallWarningHarness>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
            let mut app = Headless::start(config).unwrap();

            app.wait_for("id:stall-warning").unwrap();
            assert!(app.screen().matches("Turn has gone quiet").unwrap());
            assert!(app.screen().matches("Quiet 5m").unwrap());
            assert!(app.screen().matches("text:/Upload universal Mac archive/").unwrap());
            let bounds = app.screen().layout("id:stall-warning").unwrap().unwrap().bounds;
            assert!(
                bounds.size.width.0 <= width,
                "{os:?} stall warning width {} exceeded viewport {width}",
                bounds.size.width.0
            );

            app.press("id:stall-keep-waiting").unwrap();
            app.wait_for("id:kept-flag").unwrap();
            app.press("id:stall-ask-agent").unwrap();
            app.wait_for("id:asked-flag").unwrap();
            app.press("id:stall-restart").unwrap();
            app.wait_for("id:restarted-flag").unwrap();
        }
    }
}
