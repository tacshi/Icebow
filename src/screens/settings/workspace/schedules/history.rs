//! Compact recent-outcome dots and collapsible per-schedule run history panel.

use icebow_proto::{Call, RunOutcome, RunRecord};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::SLOW;
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr},
    screens::settings::workspace::Open,
    timeline,
    ui::{
        Icon, Ink, NavFocusable, RowIconTone, Type, format_elapsed_ms, ink, label, note, row_ghost_icon_button, rule,
    },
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

/// The runs of a schedule, each with a way to its session. `order` is their place among what the
/// arrow keys go through: one for all of them, as they follow each other down the page.
pub(super) fn panel(desk: Desk, host: Host, open: Open, state: Signal<HistoryState>, order: u16) -> impl IntoElement {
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
                    let sid = stored(sid);
                    let open_run = move || {
                        open.set(None);
                        desk.open_on(&host, &sid.get());
                    };
                    let which = format!("{}, {meta}", outcome_label(outcome));
                    row_ghost_icon_button(
                        || Icon::External,
                        RowIconTone::Neutral,
                        || false,
                        || tr("settings.schedules.open_run"),
                        move || SharedString::from(format!("{}: {which}", tr("settings.schedules.open_run"))),
                    )
                    .on_press(open_run)
                    .nav_focus_in_trap(2, order, false, move || {
                        open_run();
                        true
                    })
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

#[cfg(test)]
mod tests {
    use icebow_proto::SessionId;
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::keybindings::{Keybindings, KeybindingsConfig, NavAction, NavMode, NavZone, focus_scope};

    #[component]
    fn RunsBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(runs)
    }

    fn runs() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-schedule-runs-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.current();
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&home);
        });
        let run = |outcome, session: Option<&str>| RunRecord {
            id: 1,
            session: session.map(|id| SessionId(id.into())),
            begun_ms: 1_000,
            ended_ms: None,
            outcome,
            detail: String::new(),
            summary: String::new(),
        };
        let runs = vec![run(RunOutcome::Quiet, Some("w-quiet")), run(RunOutcome::Missed, None)];
        let (open, state) = (signal(Some("schedules")), signal(HistoryState::Loaded(runs)));
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);
        let settings = focus_scope(
            NavZone::Session,
            || true,
            true,
            None,
            move || view().child(panel(desk, host, open, state, 14)),
        );
        let navigate = nsh_base::button().test_id("navigate").on_press(move || kb.nav().set_mode(NavMode::Navigate));
        let confirm = nsh_base::button().test_id("confirm").on_press(move || {
            kb.nav().dispatch_action(NavAction::Confirm, false, || false);
        });
        view()
            .w(px(640.0))
            .p_4()
            .child(navigate.child(text("Navigate")))
            .child(confirm.child(text("Confirm")))
            .child(text(move || if open.get().is_some() { "Settings open" } else { "Settings closed" }))
            .child(settings)
    }

    /// The runs on a computer, as only there do the arrow keys go through what is on screen.
    fn on_a_computer() -> Result<Headless, String> {
        let mut config = EngineConfig::new(Root::of::<RunsBench>());
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        config.viewport = nsh_core::Size::new(Points(680.0), Points(320.0));
        Headless::start(config).map_err(|why| why.to_string())
    }

    #[test]
    fn each_run_that_had_a_session_opens_it_with_an_icon_named_for_that_run() -> Result<(), String> {
        let mut app = on_a_computer()?;
        app.wait_for("label:/^Open session: All clear, /")?;
        assert_eq!(app.screen().count("label:/^Open session: /")?, 1);
        assert_eq!(app.screen().count("text:/^(Open|Last) session$/")?, 0);
        Ok(())
    }

    #[test]
    fn a_run_is_opened_with_the_arrow_keys_too() -> Result<(), String> {
        let mut app = on_a_computer()?;
        app.wait_for("label:/^Open session: All clear, /")?;
        app.wait_for("text:Settings open")?;
        app.press("id:navigate")?;
        app.press("id:confirm")?;
        app.wait_for("text:Settings closed")?;
        Ok(())
    }
}
