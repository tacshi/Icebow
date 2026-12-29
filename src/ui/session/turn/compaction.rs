//! Timeline hairline divider for `Item::Compacted` with live progress state, token delta,
//! tap-to-expand summary drawer, and 1-tap fresh-handoff recovery when native compaction fails.

use crate::ui::room;
use icebow_proto::{CompactMode, CompactionStatus, CompactionTrigger};
use nsh_base::{text_view, theme};
use nsh_core::prelude::*;

use super::{clock, step::compacting_glyph};
use crate::{
    i18n::{Tr, said, tr, tr_args},
    timeline::{CompactionCard, Going, lasted},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, button, focus_ring},
        icons::{Icon, icon, icon_of},
        motion,
        text::{STRONG, Type, label},
    },
};

fn trigger_tag(trigger: CompactionTrigger) -> SharedString {
    match trigger {
        CompactionTrigger::Auto => tr("settings.agents.source.auto"),
        CompactionTrigger::Manual => tr("sessions.turn.compaction.manual"),
        CompactionTrigger::HostHandoff => tr("sessions.turn.compaction.fresh_handoff"),
        CompactionTrigger::Unknown => tr("sessions.turn.compaction.compacted"),
    }
}

fn spoken_divider(card: &CompactionCard, expanded: bool) -> SharedString {
    let label = said(&card.label);
    if !card.summary.is_empty() {
        let key = if expanded {
            "sessions.turn.compaction.hide_summary_a11y"
        } else {
            "sessions.turn.compaction.show_summary_a11y"
        };
        tr_args(key, &[("label", &label)])
    } else {
        label
    }
}

pub(super) fn compaction_divider(
    shown: impl Fn() -> CompactionCard + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let expanded = signal(false);
    let has_summary = move || !shown().summary.is_empty();
    let is_failed = move || shown().status == CompactionStatus::Failed;
    let is_running = move || shown().status == CompactionStatus::InProgress;
    let is_timed = move || shown().going_since_ms.is_some();
    let label_text = move || said(&shown().label);
    let summary_text = move || shown().summary;
    let trigger_text = move || trigger_tag(shown().trigger);

    let lead = dynamic(move || match shown().status {
        CompactionStatus::InProgress => compacting_glyph(12.0),
        CompactionStatus::Failed => {
            view().text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 12.0)).into_element()
        }
        CompactionStatus::Completed | CompactionStatus::Cancelled | CompactionStatus::Unknown => {
            view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Shrink, 12.0)).into_element()
        }
    });

    let pill_content = view()
        .flex_row()
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .items_center()
        .gap_1p5()
        .child(view().flex_shrink_0().child(lead))
        .child(
            label(label_text, Type::Micro)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .style_with(move |s| {
                    if is_failed() {
                        s.text_color(crate::ui::paint::DESTRUCTIVE)
                    } else if is_running() {
                        s.text_color(crate::ui::paint::FOREGROUND)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                }),
        )
        .child(when(is_timed, move || {
            let now = clock();
            let took = move || {
                shown()
                    .going_since_ms
                    .map(|since| SharedString::from(lasted((now.get() as u64).saturating_sub(since))))
                    .unwrap_or_default()
            };
            label(took, Type::Micro).flex_shrink_0().tabular_nums().text_color(crate::ui::paint::MUTED_FG)
        }))
        .child(when(has_summary, move || {
            view()
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon_of(move || if expanded.get() { Icon::ChevronUp } else { Icon::ChevronDown }, 12.0))
        }));

    let center = nsh_base::button()
        .flex_row()
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .max_w(relative(1.0))
        .overflow_hidden()
        .items_center()
        .px_2p5()
        .py_1()
        .min_h(px(if room::fingers() { 36.0 } else { 24.0 }))
        .rounded_full()
        .border_1()
        .border_color(move || if is_failed() { theme().destructive.opacity(0.35) } else { theme().border.opacity(0.8) })
        .bg(move || if expanded.get() { theme().muted } else { theme().card })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|h| h.bg(crate::ui::paint::MUTED))
        .active(|a| a.bg(|| theme().border.opacity(0.45)))
        .focus_visible(focus_ring)
        .disabled(move || !has_summary())
        .accessibility_label(move || Some(spoken_divider(&shown(), expanded.get())))
        .on_press(move || {
            if untracked(has_summary) {
                expanded.update(|open| *open = !*open);
            }
        })
        .nav_focus_in_scope_when(10, 20, false, has_summary, move || {
            if untracked(has_summary) {
                expanded.update(|open| *open = !*open);
            }
            true
        })
        .child(pill_content);

    let line = || view().flex_1().h(px(1.0)).bg(|| theme().border.opacity(0.7));

    let divider_row =
        view().w_full().flex_row().items_center().gap_2p5().py_1().child(line()).child(center).child(line());

    let recovery = when(is_failed, move || {
        view().w_full().flex_row().justify_center().pt_0p5().child(
            button(Variant::Default, ButtonSize::Sm, Tr("sessions.turn.compaction.recover_handoff"))
                .on_press(move || {
                    on_go(Going::Compact { instructions: None, mode: CompactMode::FreshHandoff });
                })
                .nav_focus_in_scope(10, 25, false, move || {
                    on_go(Going::Compact { instructions: None, mode: CompactMode::FreshHandoff });
                    true
                }),
        )
    });

    let drawer = when(
        move || expanded.get() && has_summary(),
        move || {
            view()
                .w_full()
                .px_3p5()
                .py_2p5()
                .gap_1p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::CARD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            label(Tr("sessions.turn.compaction.summary_title"), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(label(trigger_text, Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
                )
                .child(
                    text_view()
                        .text_size(px(room::prose() - 1.5))
                        .line_height(px(room::prose_line() - 2.0))
                        .text_color(crate::ui::paint::FOREGROUND)
                        .markdown(move || Some(summary_text())),
                )
        },
    );

    view().w_full().gap_1p5().child(divider_row).child(recovery).child(drawer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn CompactionBench() -> impl IntoElement {
        let failed = signal(false);
        let recovered = signal(false);
        let card = move || {
            if failed.get() {
                CompactionCard {
                    id: "c2".into(),
                    label: "Compaction failed: Not enough messages.".into(),
                    status: CompactionStatus::Failed,
                    trigger: CompactionTrigger::Manual,
                    before_tokens: Some(12_000),
                    after_tokens: None,
                    summary: SharedString::default(),
                    error: Some("Not enough messages.".into()),
                    going_since_ms: None,
                }
            } else {
                CompactionCard {
                    id: "c1".into(),
                    label: "Compacted \u{00b7} 168k \u{2192} 31k".into(),
                    status: CompactionStatus::Completed,
                    trigger: CompactionTrigger::Manual,
                    before_tokens: Some(168_000),
                    after_tokens: Some(31_000),
                    summary: "Kept tide parser fix and failing test context.".into(),
                    error: None,
                    going_since_ms: None,
                }
            }
        };
        let content = move || {
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(compaction_divider(card, move |going| {
                    if matches!(going, Going::Compact { mode: CompactMode::FreshHandoff, .. }) {
                        recovered.set(true);
                    }
                }))
                .child(
                    button(Variant::Ghost, ButtonSize::Sm, || SharedString::from("Switch to failed"))
                        .test_id("switch-failed")
                        .on_press(move || failed.set(true)),
                )
                .child(when(move || recovered.get(), || label("Recovered via handoff", Type::Micro)))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn compaction_divider_expands_summary_and_offers_fresh_handoff_recovery_on_failure() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<CompactionBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(420.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:/Compacted · 168k → 31k/").unwrap();
        assert_eq!(app.screen().count("text:/Compaction summary/").unwrap(), 0);

        app.press("label:/show summary/").unwrap();
        app.wait_for("text:/Compaction summary/").unwrap();
        app.wait_for("text:/Manual/").unwrap();

        app.press("label:/hide summary/").unwrap();
        assert_eq!(app.screen().count("text:/Compaction summary/").unwrap(), 0);

        app.press("id:switch-failed").unwrap();
        app.wait_for("text:/Compact via fresh handoff/").unwrap();
        app.press("text:/Compact via fresh handoff/").unwrap();
        app.wait_for("text:Recovered via handoff").unwrap();
    }

    #[component]
    fn RunningBench() -> impl IntoElement {
        use crate::prefs::i18n::AppLanguage;

        let done = signal(false);
        let since = nsh_core::time::unix_ms() as u64 - 65_000;
        let card = move || {
            let (label, status, going_since_ms) = if done.get() {
                ("Compacted \u{00b7} 168k \u{2192} 31k", CompactionStatus::Completed, None)
            } else {
                ("Compacting context\u{2026}", CompactionStatus::InProgress, Some(since))
            };
            CompactionCard { label: label.into(), status, going_since_ms, ..CompactionCard::default() }
        };
        let press =
            |id: &'static str| button(Variant::Ghost, ButtonSize::Sm, move || SharedString::from(id)).test_id(id);
        let content = move || {
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(compaction_divider(card, |_| {}))
                .child(press("finish").on_press(move || done.set(true)))
                .child(press("lang-ja").on_press(|| set_locale(AppLanguage::Ja.locale())))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn a_running_compaction_is_timed_in_its_divider_and_said_in_the_persons_language() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<RunningBench>().translations(crate::prefs::i18n::translations()));
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(420.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:Compacting context\u{2026}").unwrap();
        app.wait_for("text:/^1m \\d+s$/").unwrap();

        app.press("id:lang-ja").unwrap();
        app.wait_for("text:コンテキストを圧縮中\u{2026}").unwrap();

        app.press("id:finish").unwrap();
        app.wait_for("text:圧縮済み \u{00b7} 168k \u{2192} 31k").unwrap();
        assert_eq!(app.screen().count("text:/^1m \\d+s$/").unwrap(), 0);
    }
}
