//! Compact recent-outcome dots and collapsible per-schedule run history panel.

use icebow_proto::{Call, RunOutcome, RunRecord};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::SLOW;
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr, tr_string},
    screens::settings::workspace::Open,
    timeline,
    ui::{Ink, Type, format_elapsed_ms, ink, label, note, row_button, rule},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum HistoryState {
    Loading,
    Loaded(Vec<RunRecord>),
    Error(String),
}

pub(super) fn outcome_label(outcome: RunOutcome) -> SharedString {
    tr(match outcome {
        RunOutcome::Running => "settings.schedules.outcome.running",
        RunOutcome::Quiet => "settings.schedules.outcome.quiet",
        RunOutcome::Attention => "settings.schedules.outcome.attention",
        RunOutcome::Failed => "settings.schedules.outcome.failed",
        RunOutcome::Skipped => "settings.schedules.outcome.skipped",
        RunOutcome::Missed => "settings.schedules.outcome.missed",
        RunOutcome::Unknown => "settings.schedules.outcome.attention",
    })
}

fn outcome_color(outcome: RunOutcome) -> AdaptiveColor {
    match outcome {
        RunOutcome::Attention | RunOutcome::Running => ink(Ink::Live),
        RunOutcome::Failed => theme().destructive,
        RunOutcome::Quiet | RunOutcome::Skipped | RunOutcome::Missed | RunOutcome::Unknown => theme().muted_foreground,
    }
}

/// Compact inline row of up to 5 recent notable outcomes (left-to-right chronological).
pub(super) fn recent_dots(outcomes: Vec<RunOutcome>) -> AnyElement {
    if outcomes.is_empty() {
        return view().into_element();
    }
    let mut strip = view().flex_row().items_center().gap_1().flex_shrink_0();
    for outcome in outcomes {
        strip = strip.child(view().size(px(6.0)).rounded_full().bg(move || match outcome {
            RunOutcome::Attention | RunOutcome::Running => ink(Ink::Live),
            RunOutcome::Failed => theme().destructive,
            RunOutcome::Quiet => theme().muted_foreground.opacity(0.6),
            RunOutcome::Skipped | RunOutcome::Missed | RunOutcome::Unknown => theme().muted_foreground.opacity(0.32),
        }));
    }
    strip.into_element()
}

pub(super) fn fetch_history(host: Host, schedule_id: String, state: Signal<HistoryState>) {
    state.set(HistoryState::Loading);
    let asker = host.asker();
    drop(spawn(async move {
        let call = Call::ScheduleRuns { id: schedule_id, limit: Some(15) };
        match asker.answer(call, SLOW).await {
            Ok(answer) => match serde_json::from_value::<Vec<RunRecord>>(answer["runs"].clone()) {
                Ok(runs) => {
                    let _ = state.try_set(HistoryState::Loaded(runs));
                }
                Err(why) => {
                    let _ = state.try_set(HistoryState::Error(why.to_string()));
                }
            },
            Err(why) => {
                let _ = state.try_set(HistoryState::Error(why));
            }
        }
    }));
}

fn format_run_meta(now_ms: f64, run: &RunRecord) -> String {
    let ago = timeline::ago(now_ms, run.begun_ms);
    match run.ended_ms.filter(|&end| end > run.begun_ms) {
        Some(end) => format!("{ago} \u{00b7} {}", format_elapsed_ms(end - run.begun_ms)),
        None => ago,
    }
}

pub(super) fn panel(desk: Desk, host: Host, open: Open, state: Signal<HistoryState>) -> impl IntoElement {
    dynamic(move || match state.get() {
        HistoryState::Loading => {
            view().pl(px(40.0)).pb_2().child(note(Tr("settings.schedules.history_loading"))).into_element()
        }
        HistoryState::Error(why) => view()
            .pl(px(40.0))
            .pb_2()
            .child(label(SharedString::from(why), Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
            .into_element(),
        HistoryState::Loaded(runs) if runs.is_empty() => {
            view().pl(px(40.0)).pb_2().child(note(Tr("settings.schedules.history_empty"))).into_element()
        }
        HistoryState::Loaded(runs) => {
            let now = host.now_ms();
            let mut list = view()
                .ml(px(40.0))
                .mb_2()
                .px_3()
                .py_1p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(|| theme().muted.opacity(0.35));
            for (idx, run) in runs.into_iter().enumerate() {
                if idx > 0 {
                    list = list.child(rule());
                }
                let outcome = run.outcome;
                let meta = SharedString::from(format_run_meta(now, &run));
                let body_text = if !run.summary.trim().is_empty() {
                    run.summary.trim().to_owned()
                } else {
                    run.detail.trim().to_owned()
                };
                let session = run.session.clone();
                let open_btn = session.map(|sid| {
                    let sid_click = sid.clone();
                    row_button(SharedString::from(tr_string("settings.schedules.open_last")), false).on_press(
                        move || {
                            open.set(None);
                            desk.open_on(&host, &sid_click);
                        },
                    )
                });
                let head = view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        label(outcome_label(outcome), Type::Micro)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || outcome_color(outcome)),
                    )
                    .child(
                        label(meta, Type::Micro).flex_shrink(1.0).min_w(px(0.0)).text_color(crate::ui::paint::MUTED_FG),
                    );
                let mut left = view().flex_1().min_w(px(0.0)).gap_0p5().child(head);
                if !body_text.is_empty() {
                    left = left.child(
                        label(SharedString::from(body_text), Type::Micro)
                            .number_of_lines(2)
                            .text_color(crate::ui::paint::MUTED_FG),
                    );
                }
                list = list.child(view().py_1p5().flex_row().items_center().gap_2().child(left).child(open_btn));
            }
            list.into_element()
        }
    })
}
