//! Inline timeline unified quiet card for delegated subagents and swarm workers: renders a
//! single `theme().card` surface matching `todos_card` with a subtle `1.5px` top-edge live sheen
//! while active. A single subagent promotes its own role directly to the card row without a
//! redundant cluster header or footer; multiple parallel subagents share one hairline-divided
//! card with a compact summary header, live `tabular_nums` elapsed timers, collapsed-by-default
//! rows surfacing the active 1-line step while running (or 1-line outcome once settled), and
//! expandable latest-6 step rails plus Brief / Result drawers.

use crate::ui::room;
use std::time::Duration;

use icebow_proto::{StepDetail, StepKind, StepStatus, StepSubagent, SubagentStep};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{brief_text, step::step_key};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline::StepKey,
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon, icon_of},
        motion,
        session::parallel_tree::{
            MARK_W, ROW_LINE, TreeStep, TreeStepStatus, TreeTone, branch_status_mark, concise_outcome,
            disclosure_chevron, format_elapsed_ms, inset_step_rail_list, live_clock_ms, live_settled, quiet_panel_card,
            step_icon_for, tree_divider,
        },
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

const MAX_EXPANDED_STEPS: usize = 6;
const BRIEF_MAX_H: f32 = 140.0;
const RESULT_MAX_H: f32 = 200.0;
const COPIED: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubagentRun {
    pub key: StepKey,
    pub role: SharedString,
    pub kind: Option<SharedString>,
    pub model: Option<SharedString>,
    pub workspace: Option<SharedString>,
    pub count: Option<u32>,
    pub status: StepStatus,
    pub activity: Option<SharedString>,
    pub steps: Vec<SubagentStep>,
    pub started_ms: Option<u64>,
    pub finished_ms: Option<u64>,
    pub brief: Option<SharedString>,
    pub result: Option<SharedString>,
    pub cut: bool,
}

impl SubagentRun {
    fn is_expandable(&self) -> bool {
        !self.steps.is_empty()
            || self.brief.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.result.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    fn tone(&self, live: bool) -> TreeTone {
        match self.status {
            StepStatus::Running if live => TreeTone::Running,
            StepStatus::Failed => TreeTone::Failed,
            StepStatus::Running | StepStatus::Done | StepStatus::Unknown => TreeTone::Done,
        }
    }

    fn tree_steps(&self, live: bool) -> Vec<TreeStep> {
        let is_running = live && self.status == StepStatus::Running;
        if !self.steps.is_empty() {
            return self
                .steps
                .iter()
                .map(|step| {
                    let status = match step.status {
                        StepStatus::Running if is_running => TreeStepStatus::Running,
                        StepStatus::Failed => TreeStepStatus::Failed,
                        StepStatus::Running | StepStatus::Done | StepStatus::Unknown => TreeStepStatus::Done,
                    };
                    TreeStep { text: SharedString::from(step.text.clone()), kind: step.kind, status }
                })
                .collect();
        }
        if is_running && let Some(act) = self.activity.as_ref().filter(|s| !s.trim().is_empty()) {
            return vec![TreeStep {
                text: act.clone(),
                kind: StepSubagent::infer_step_kind(act.as_str()),
                status: TreeStepStatus::Running,
            }];
        }
        Vec::new()
    }

    fn live_step(&self, live: bool) -> Option<TreeStep> {
        if !(live && self.status == StepStatus::Running) {
            return None;
        }
        let steps = self.tree_steps(live);
        steps
            .iter()
            .rev()
            .find(|s| s.status == TreeStepStatus::Running && !s.text.trim().is_empty())
            .or_else(|| steps.iter().rev().find(|s| !s.text.trim().is_empty()))
            .cloned()
    }

    fn expanded_steps(&self, live: bool) -> Vec<TreeStep> {
        let mut steps = self.tree_steps(live);
        let drop_n = steps.len().saturating_sub(MAX_EXPANDED_STEPS);
        if drop_n > 0 {
            steps.drain(..drop_n);
        }
        steps
    }

    fn outcome_line(&self, live: bool) -> Option<SharedString> {
        if live && self.status == StepStatus::Running {
            return None;
        }
        self.result.as_deref().and_then(concise_outcome)
    }

    fn elapsed_ms(&self, now_ms: u64, live: bool) -> Option<u64> {
        let start = self.started_ms?;
        if live && self.status == StepStatus::Running {
            Some(now_ms.saturating_sub(start))
        } else {
            self.finished_ms.map(|end| end.saturating_sub(start))
        }
    }
}

fn is_spawn_receipt(text: &str) -> bool {
    text.starts_with("Created the following subagent")
        || text.contains("\nCreated the following subagent")
        || text.starts_with("Launched subagent ")
}

fn is_legacy_brief_echo(output: &str, brief: Option<&str>) -> bool {
    let out = output.trim();
    if out.is_empty() || is_spawn_receipt(out) {
        return true;
    }
    let Some(brief) = brief.map(str::trim).filter(|b| !b.is_empty()) else {
        return false;
    };
    out == brief || out.ends_with(brief)
}

fn parse_legacy_meta(output: &str) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let trimmed = output.trim();
    if trimmed.is_empty() || is_spawn_receipt(trimmed) {
        return (None, None, None, None);
    }
    let (header, rest) = match trimmed.split_once("\n\n") {
        Some((head, body))
            if head.starts_with("Model: ") || head.starts_with("Workspace: ") || head.starts_with("Type: ") =>
        {
            (Some(head), body.trim())
        }
        None if trimmed.starts_with("Model: ")
            || trimmed.starts_with("Workspace: ")
            || trimmed.starts_with("Type: ") =>
        {
            (Some(trimmed), "")
        }
        _ => (None, trimmed),
    };
    let (mut kind, mut model, mut workspace) = (None, None, None);
    if let Some(head) = header {
        for part in head.split('\u{00b7}') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("Type:").map(str::trim).filter(|s| !s.is_empty()) {
                kind = Some(v.to_owned());
            } else if let Some(v) = part.strip_prefix("Model:").map(str::trim).filter(|s| !s.is_empty()) {
                model = Some(v.to_owned());
            } else if let Some(v) = part.strip_prefix("Workspace:").map(str::trim).filter(|s| !s.is_empty()) {
                workspace = Some(v.to_owned());
            }
        }
    }
    let body = (!rest.is_empty()).then(|| rest.to_owned());
    (kind, model, workspace, body)
}

/// Extracts a structured [`SubagentRun`] from a timeline step when it represents a delegated
/// subagent or swarm worker (supporting both structured `StepSubagent` metadata and legacy steps).
pub(super) fn extract_subagent_run(
    work_at: usize,
    entry_at: usize,
    text: &str,
    detail: Option<&StepDetail>,
    live: bool,
) -> Option<SubagentRun> {
    let key = step_key(work_at, entry_at, detail);
    if let Some(detail) = detail
        && let Some(sub) = detail.subagent.as_ref()
    {
        let role = if !sub.role.trim().is_empty() {
            sub.role.trim().to_owned()
        } else {
            text.strip_prefix("Subagent \u{00b7} ")
                .or_else(|| text.strip_prefix("Swarm \u{00b7} Start "))
                .unwrap_or(text)
                .trim()
                .to_owned()
        };
        let status = if !live && detail.status == StepStatus::Running { StepStatus::Done } else { detail.status };
        let non_empty =
            |opt: Option<&str>| opt.map(str::trim).filter(|s| !s.is_empty()).map(|s| SharedString::from(s.to_owned()));
        let brief = non_empty(sub.brief.as_deref());
        let result = (status != StepStatus::Running)
            .then(|| {
                detail
                    .output
                    .as_deref()
                    .map(str::trim)
                    .filter(|out| !is_legacy_brief_echo(out, sub.brief.as_deref()))
                    .map(|out| SharedString::from(out.to_owned()))
            })
            .flatten();
        let activity = (status == StepStatus::Running).then(|| non_empty(sub.activity.as_deref())).flatten();
        return Some(SubagentRun {
            key,
            role: SharedString::from(role),
            kind: non_empty(sub.kind.as_deref()),
            model: non_empty(sub.model.as_deref()),
            workspace: non_empty(sub.workspace.as_deref()),
            count: sub.count,
            status,
            activity,
            steps: sub.steps.clone(),
            started_ms: sub.started_ms,
            finished_ms: sub.finished_ms,
            brief,
            result,
            cut: detail.cut,
        });
    }

    // Legacy fallback for persisted timelines without `StepDetail::subagent`.
    let (role, legacy_kind) = if let Some(role) = text.strip_prefix("Subagent \u{00b7} ") {
        (role.trim(), None)
    } else {
        (text.strip_prefix("Swarm \u{00b7} Start ")?.trim(), Some("swarm"))
    };
    if role.is_empty() {
        return None;
    }
    let raw_status = detail.map_or(StepStatus::Done, |d| d.status);
    let status = if !live && raw_status == StepStatus::Running { StepStatus::Done } else { raw_status };
    let (kind, model, workspace, body) =
        detail.and_then(|d| d.output.as_deref()).map(parse_legacy_meta).unwrap_or((None, None, None, None));
    let (brief, result) = if status == StepStatus::Running { (body, None) } else { (None, body) };
    Some(SubagentRun {
        key,
        role: SharedString::from(role.to_owned()),
        kind: kind.or_else(|| legacy_kind.map(str::to_owned)).map(SharedString::from),
        model: model.map(SharedString::from),
        workspace: workspace.map(SharedString::from),
        count: None,
        status,
        activity: None,
        steps: Vec::new(),
        started_ms: None,
        finished_ms: None,
        brief: brief.map(SharedString::from),
        result: result.map(SharedString::from),
        cut: detail.is_some_and(|d| d.cut),
    })
}

fn copy_result_button(text_to_copy: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    let copied = signal(false);
    nsh_base::button()
        .size(px(if room::fingers() { 28.0 } else { 22.0 }))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().border.opacity(0.6)))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(if copied.get() { tr("common.copied") } else { tr("sessions.turn.subagents.copy_result") })
        })
        .on_press(move || {
            let value = untracked(text_to_copy);
            if value.is_empty() {
                return;
            }
            drop(set_clipboard_text(value.to_string()));
            copied.set(true);
            spawn(async move {
                timer(COPIED).await;
                let _ = copied.try_set(false);
            });
        })
        .nav_focus_in_scope(10, 35, false, move || {
            let value = untracked(text_to_copy);
            if !value.is_empty() {
                drop(set_clipboard_text(value.to_string()));
                copied.set(true);
                spawn(async move {
                    timer(COPIED).await;
                    let _ = copied.try_set(false);
                });
            }
            true
        })
        .child(icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 12.0))
}

fn summarize_cluster(runs: &[SubagentRun], live: bool) -> (SharedString, TreeTone) {
    let running = runs.iter().filter(|r| live && r.status == StepStatus::Running).count();
    let failed = runs.iter().filter(|r| r.status == StepStatus::Failed).count();
    let done = runs.len().saturating_sub(running + failed);
    if running > 0 {
        let text = if done > 0 {
            tr_args_string("sessions.turn.subagents.running_done", &[("running", &running), ("done", &done)])
        } else if running == 1 {
            tr_string("common.running")
        } else {
            tr_args_string("sessions.turn.subagents.running_count", &[("count", &running)])
        };
        (SharedString::from(text), TreeTone::Running)
    } else if failed > 0 {
        let text = if done > 0 {
            tr_args_string("sessions.turn.subagents.failed_done", &[("failed", &failed), ("done", &done)])
        } else if failed == 1 {
            tr_string("sessions.turn.subagents.failed")
        } else {
            tr_args_string("sessions.turn.work.failed_count", &[("count", &failed)])
        };
        (SharedString::from(text), TreeTone::Failed)
    } else {
        let text = if runs.len() == 1 {
            tr_string("common.done")
        } else {
            tr_args_string("sessions.turn.subagents.done_count", &[("count", &runs.len())])
        };
        (SharedString::from(text), TreeTone::Done)
    }
}

fn cluster_elapsed_ms(runs: &[SubagentRun], live: bool, now_ms: u64) -> Option<u64> {
    let earliest = runs.iter().filter_map(|r| r.started_ms).min()?;
    let any_running = runs.iter().any(|r| live && r.status == StepStatus::Running);
    let max_finished = runs.iter().filter_map(|r| r.finished_ms).max();
    let end = if any_running { max_finished.map_or(now_ms, |fin| now_ms.max(fin)) } else { max_finished? };
    Some(end.saturating_sub(earliest))
}

fn subagent_meta_summary(run: &SubagentRun, single: bool, is_running: bool, has_steps: bool) -> Option<SharedString> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(kind) = run.kind.as_deref().filter(|s| !s.is_empty()) {
        parts.push(kind.to_owned());
    }
    if let Some(ws) = run.workspace.as_deref().filter(|s| !s.is_empty()) {
        parts.push(ws.to_owned());
    }
    if let Some(model) = run.model.as_deref().filter(|s| !s.is_empty()) {
        parts.push(model.to_owned());
    }
    if let Some(count) = run.count.filter(|&n| n > 1) {
        parts.push(format!("\u{00d7}{count}"));
    }
    if single && parts.is_empty() {
        parts.push(tr_string("sessions.turn.subagents.one"));
    }
    if single && is_running && !has_steps {
        parts.push(tr_string("common.running"));
    }
    if parts.is_empty() { None } else { Some(SharedString::from(parts.join(" \u{00b7} "))) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RowSubtitle {
    text: SharedString,
    icon: Option<(Option<StepKind>, TreeStepStatus)>,
    failed: bool,
}

fn row_subtitle(subtitle: Memo<Option<RowSubtitle>>) -> impl IntoElement {
    let icon_state = computed(move || subtitle.get().and_then(|s| s.icon));
    let text_val = move || subtitle.get().map(|s| s.text).unwrap_or_default();
    let is_failed = move || subtitle.get().is_some_and(|s| s.failed);
    when(
        move || subtitle.get().is_some(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .min_h(px(16.0))
                .min_w(px(0.0))
                .child(when(
                    move || icon_state.get().is_some(),
                    move || {
                        dynamic(move || {
                            icon_state
                                .get()
                                .map(|(kind, status)| untracked(move || step_icon_for(kind, status)))
                                .unwrap_or_else(|| view().into_element())
                        })
                    },
                ))
                .child(label(text_val, Type::Micro).flex_1().min_w(px(0.0)).number_of_lines(1).style_with(move |s| {
                    if is_failed() {
                        s.text_color(crate::ui::paint::DESTRUCTIVE)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                }))
        },
    )
}

fn tone_pill_colors(tone: TreeTone) -> (AdaptiveColor, AdaptiveColor) {
    match tone {
        TreeTone::Running => (tokens::ink(Ink::LiveWash), tokens::ink(Ink::Live)),
        TreeTone::Done => (tokens::ink(Ink::SuccessWash), tokens::ink(Ink::Success)),
        TreeTone::Failed => (tokens::ink(Ink::DangerWash), theme().destructive),
        TreeTone::Attention => (tokens::ink(Ink::AttentionWash), tokens::ink(Ink::AttentionText)),
        TreeTone::QuietDone | TreeTone::Idle => (theme().muted, theme().muted_foreground),
    }
}

fn subagent_row(
    run: ReadSignal<SubagentRun>,
    is_single: impl Fn() -> bool + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    clock: Signal<f64>,
    is_open: impl Fn(&StepKey) -> bool + Copy + 'static,
    on_toggle_key: impl Fn(StepKey) + Copy + 'static,
) -> View {
    let key = move || run.with(|r| r.key.clone());
    let expanded = move || is_open(&key());
    let expandable = move || run.with(SubagentRun::is_expandable);
    let is_expanded = move || expandable() && expanded();
    let status = move || run.with(|r| r.status);
    let role = move || run.with(|r| r.role.clone());
    let tone = move || run.with(|r| r.tone(live()));
    let is_running = move || tone() == TreeTone::Running;
    let settled_live = live_settled(is_running);

    let on_toggle = move || {
        if untracked(expandable) {
            on_toggle_key(untracked(key));
        }
    };

    let mark = dynamic(move || {
        let t = tone();
        let animate = settled_live.get();
        untracked(move || branch_status_mark(t, animate))
    });

    let status_text = move || -> SharedString {
        match status() {
            StepStatus::Running if live() => tr("common.running"),
            StepStatus::Failed => tr("sessions.turn.subagents.failed"),
            StepStatus::Running | StepStatus::Done | StepStatus::Unknown => tr("common.done"),
        }
    };

    let elapsed_text = move || {
        let is_live = live();
        let now = if is_live && status() == StepStatus::Running { clock.get() as u64 } else { 0 };
        run.with(|r| r.elapsed_ms(now, is_live).map(format_elapsed_ms))
    };

    let subtitle = computed(move || -> Option<RowSubtitle> {
        let is_live = live();
        let open = expanded();
        let single = is_single();
        run.with(|r| {
            if !open {
                if let Some(step) = r.live_step(is_live) {
                    return Some(RowSubtitle {
                        text: step.text,
                        icon: Some((step.kind, step.status)),
                        failed: step.status == TreeStepStatus::Failed,
                    });
                }
                if let Some(line) = r.outcome_line(is_live) {
                    return Some(RowSubtitle { text: line, icon: None, failed: r.status == StepStatus::Failed });
                }
            }
            let running = is_live && r.status == StepStatus::Running;
            let has_steps = !r.tree_steps(is_live).is_empty();
            subagent_meta_summary(r, single, running, has_steps).map(|text| RowSubtitle {
                text,
                icon: None,
                failed: false,
            })
        })
    });

    let spoken = move || {
        let is_live = live();
        let open = expanded();
        let state = status_text();
        run.with(|r| {
            let note =
                (!open).then(|| r.live_step(is_live).map(|s| s.text).or_else(|| r.outcome_line(is_live))).flatten();
            let state_with_note = match note {
                Some(note) => {
                    let clean = note.trim_end_matches(['.', '\u{3002}']);
                    if clean.is_empty() { state } else { SharedString::from(format!("{state}, {clean}")) }
                }
                None => state,
            };
            Some(if r.is_expandable() {
                let key = if open {
                    "sessions.turn.subagents.row_hide_a11y"
                } else {
                    "sessions.turn.subagents.row_show_a11y"
                };
                tr_args(key, &[("role", &r.role), ("state", &state_with_note)])
            } else {
                SharedString::from(format!("{}, {state_with_note}", r.role))
            })
        })
    };

    let header_btn = nsh_base::button()
        .w_full()
        .flex_row()
        .items_start()
        .gap_2()
        .px_2()
        .py(px(7.0))
        .min_h(px(if room::fingers() { room::touch_target() } else { 36.0 }))
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.5)))
        .active(|s| s.bg(|| theme().muted.opacity(0.75)))
        .focus_visible(focus_ring)
        .disabled(move || !expandable())
        .expanded(move || expandable().then(expanded))
        .accessibility_label(spoken)
        .on_press(on_toggle)
        .nav_focus_in_scope_when(10, 30, false, expandable, move || {
            on_toggle();
            true
        })
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    label(role, Type::Step)
                        .line_height(px(ROW_LINE))
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::FOREGROUND)
                        .min_w(px(0.0)),
                )
                .child(row_subtitle(subtitle)),
        )
        .child(
            view()
                .h(px(ROW_LINE))
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(when(
                    move || elapsed_text().is_some() || status() == StepStatus::Failed,
                    move || {
                        label(move || elapsed_text().unwrap_or_else(status_text), Type::Micro)
                            .tabular_nums()
                            .style_with(move |s| {
                                if elapsed_text().is_none() && status() == StepStatus::Failed {
                                    s.text_color(crate::ui::paint::DESTRUCTIVE)
                                } else {
                                    s.text_color(crate::ui::paint::MUTED_FG)
                                }
                            })
                    },
                ))
                .child(when(expandable, move || {
                    view()
                        .size(px(20.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .child(disclosure_chevron(expanded))
                })),
        );

    let steps_list = when(
        move || is_expanded() && !run.with(|r| r.expanded_steps(live()).is_empty()),
        move || {
            dynamic(move || {
                let current_tone = tone();
                let steps = run.with(|r| r.expanded_steps(live()));
                untracked(move || {
                    view().px_2().pt_0p5().pb_2().child(inset_step_rail_list(steps, current_tone, MARK_W, 8.0))
                })
            })
        },
    );

    let details = when(
        move || is_expanded() && run.with(|r| r.brief.is_some() || r.result.is_some()),
        move || {
            let arrives = motion().entering(motion::line_arrives());
            let brief = move || run.with(|r| r.brief.clone());
            let result = move || run.with(|r| r.result.clone());
            let is_cut = move || run.with(|r| r.cut);
            let is_failed = move || status() == StepStatus::Failed;

            let brief_block = when(
                move || brief().is_some(),
                move || {
                    view()
                        .gap_1()
                        .child(
                            view().flex_row().items_center().child(
                                view()
                                    .px_1p5()
                                    .h(px(17.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .bg(crate::ui::paint::MUTED)
                                    .child(
                                        label(Tr("sessions.turn.subagents.brief"), Type::Micro)
                                            .font_weight(STRONG)
                                            .text_color(crate::ui::paint::MUTED_FG),
                                    ),
                            ),
                        )
                        .child(
                            scroll()
                                .max_h(px(BRIEF_MAX_H))
                                .w_full()
                                .child(brief_text(move || brief().unwrap_or_default(), Type::Meta)),
                        )
                },
            );

            let divider = when(
                move || brief().is_some() && result().is_some(),
                || view().h(px(0.5)).bg(|| theme().border.opacity(0.75)),
            );

            let result_block = when(
                move || result().is_some(),
                move || {
                    view()
                        .gap_1()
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
                                        .gap_1p5()
                                        .child(
                                            view()
                                                .px_1p5()
                                                .h(px(17.0))
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(4.0))
                                                .bg(move || {
                                                    if is_failed() {
                                                        tokens::ink(Ink::DangerWash)
                                                    } else {
                                                        tokens::ink(Ink::SuccessWash)
                                                    }
                                                })
                                                .child(
                                                    label(Tr("sessions.turn.subagents.result"), Type::Micro)
                                                        .font_weight(STRONG)
                                                        .style_with(move |s| {
                                                            if is_failed() {
                                                                s.text_color(crate::ui::paint::DESTRUCTIVE)
                                                            } else {
                                                                s.text_color(crate::ui::paint::SUCCESS)
                                                            }
                                                        }),
                                                ),
                                        )
                                        .child(when(is_cut, || {
                                            label(Tr("sessions.turn.subagents.truncated"), Type::Micro)
                                                .text_color(crate::ui::paint::MUTED_FG)
                                        })),
                                )
                                .child(copy_result_button(move || result().unwrap_or_default())),
                        )
                        .child(
                            scroll()
                                .max_h(px(RESULT_MAX_H))
                                .w_full()
                                .child(brief_text(move || result().unwrap_or_default(), Type::Meta)),
                        )
                },
            );

            view()
                .bind_motion(&arrives)
                .ml(px(32.0))
                .mr_2()
                .mb_2()
                .p_2p5()
                .gap_2()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::CARD)
                .border_1()
                .border_color(|| theme().border.opacity(0.8))
                .child(brief_block)
                .child(divider)
                .child(result_block)
        },
    );

    view()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .bg(move || if is_expanded() { theme().muted.opacity(0.36) } else { theme().card.opacity(0.0) })
        .border_color(move || if is_expanded() { theme().border.opacity(0.75) } else { theme().border.opacity(0.0) })
        .child(header_btn)
        .child(steps_list)
        .child(details)
}

/// Collapsible inline unified quiet card grouping one or more consecutive delegated subagent
/// steps inside a turn's work stretch.
pub(super) fn subagents_card(
    runs: impl Fn() -> Vec<SubagentRun> + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    is_open: impl Fn(&StepKey) -> bool + Copy + 'static,
    on_toggle_key: impl Fn(StepKey) + Copy + 'static,
) -> View {
    let open = signal(true);
    let any_running = move || live() && runs().iter().any(|r| r.status == StepStatus::Running);
    let clock = live_clock_ms(any_running);
    let count = move || runs().len();
    let is_single = move || count() <= 1;
    let heading = move || -> SharedString {
        if count() == 1 { tr("sessions.turn.subagents.one") } else { tr("sessions.turn.subagents.many") }
    };
    let summary = move || summarize_cluster(&runs(), live());
    let summary_text = move || summary().0;
    let summary_tone = move || summary().1;
    let cluster_elapsed = move || {
        let now = if any_running() { clock.get() as u64 } else { 0 };
        cluster_elapsed_ms(&runs(), live(), now).map(format_elapsed_ms)
    };

    let cluster_head = when(
        move || !is_single(),
        move || {
            let toggle = move || {
                open.update(|v| *v = !*v);
            };
            let emblem = view()
                .size(px(22.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(6.5))
                .transition_colors()
                .duration(motion::BASE)
                .bg(move || tone_pill_colors(summary_tone()).0)
                .text_color(move || tone_pill_colors(summary_tone()).1)
                .accessibility_elements_hidden(true)
                .child(icon(Icon::Subagents, 13.5));
            let status_pill = view()
                .px_1p5()
                .h(px(19.0))
                .flex_shrink_1()
                .min_w(px(0.0))
                .items_center()
                .justify_center()
                .rounded(px(5.5))
                .transition_colors()
                .duration(motion::BASE)
                .bg(move || tone_pill_colors(summary_tone()).0)
                .child(
                    label(summary_text, Type::Micro)
                        .font_weight(STRONG)
                        .tabular_nums()
                        .number_of_lines(1)
                        .text_color(move || tone_pill_colors(summary_tone()).1),
                );
            nsh_base::button()
                .w_full()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .min_h(px(if room::fingers() { room::touch_target() } else { 38.0 }))
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
                .active(|s| s.bg(|| theme().muted.opacity(0.75)))
                .focus_visible(focus_ring)
                .expanded(move || Some(open.get()))
                .accessibility_label(move || {
                    let key = if open.get() {
                        "sessions.turn.subagents.hide_a11y"
                    } else {
                        "sessions.turn.subagents.show_a11y"
                    };
                    Some(tr_args(key, &[("heading", &heading()), ("summary", &summary_text())]))
                })
                .on_press(toggle)
                .nav_focus_in_scope(10, 25, false, move || {
                    toggle();
                    true
                })
                .child(emblem)
                .child(
                    label(heading, Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .child(status_pill)
                .child(view().flex_1().min_w(px(4.0)))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .flex_shrink_0()
                        .child(when(
                            move || cluster_elapsed().is_some(),
                            move || {
                                label(move || cluster_elapsed().unwrap_or_default(), Type::Micro)
                                    .tabular_nums()
                                    .text_color(crate::ui::paint::MUTED_FG)
                            },
                        ))
                        .child(
                            view()
                                .size(px(20.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .child(disclosure_chevron(move || open.get())),
                        ),
                )
        },
    );

    let rows = when(
        move || is_single() || open.get(),
        move || {
            view().child(when(move || !is_single(), tree_divider)).child(view().p_1p5().gap_1().child(each(
                runs,
                |r: &SubagentRun| r.key.clone(),
                move |run, _| subagent_row(run, is_single, live, clock, is_open, on_toggle_key),
            )))
        },
    );

    quiet_panel_card(any_running, view().child(cluster_head).child(rows)).shadow_sm().test_id("subagents-card")
}

#[cfg(test)]
mod tests {
    use icebow_proto::{StepKind, StepSubagent, SubagentStep};

    use super::*;
    use crate::timeline::Folds;

    #[test]
    fn extract_subagent_run_separates_brief_and_result_and_hides_spawn_receipt() {
        let detail = StepDetail {
            id: "sub_1".into(),
            status: StepStatus::Running,
            output: Some("Model: flash \u{00b7} Workspace: branch\n\nAudit settings for overflow.".into()),
            subagent: Some(Box::new(StepSubagent {
                role: "Settings Overflow Auditor".into(),
                kind: Some("research".into()),
                model: Some("flash".into()),
                workspace: Some("branch".into()),
                brief: Some("Audit settings for overflow.".into()),
                activity: Some("Reading plugins.rs".into()),
                agent_id: Some("conv-1".into()),
                count: None,
                steps: vec![SubagentStep {
                    text: "Reading plugins.rs".into(),
                    kind: Some(StepKind::Read),
                    status: StepStatus::Running,
                }],
                started_ms: Some(1_000),
                finished_ms: None,
            })),
            ..StepDetail::default()
        };
        let run = extract_subagent_run(0, 1, "Subagent \u{00b7} Settings Overflow Auditor", Some(&detail), true)
            .expect("structured subagent run");
        assert_eq!(run.role.as_str(), "Settings Overflow Auditor");
        assert_eq!(run.kind.as_deref(), Some("research"));
        assert_eq!(run.model.as_deref(), Some("flash"));
        assert_eq!(run.workspace.as_deref(), Some("branch"));
        assert_eq!(run.activity.as_deref(), Some("Reading plugins.rs"));
        assert_eq!(run.brief.as_deref(), Some("Audit settings for overflow."));
        assert_eq!(run.steps.len(), 1);
        assert_eq!(run.started_ms, Some(1_000));
        assert_eq!(run.result, None, "legacy fallback brief echo must not duplicate as result");

        let ts_receipt_detail = StepDetail {
            status: StepStatus::Done,
            output: Some(
                "Created At: 2026-12-11T21:41:52+08:00\nCompleted At: 2026-12-11T21:42:10+08:00\nCreated the following subagent:\n{\n  \"conversationId\": \"conv-1\"\n}"
                    .into(),
            ),
            ..detail.clone()
        };
        let ts_receipt =
            extract_subagent_run(0, 1, "Subagent \u{00b7} Settings Overflow Auditor", Some(&ts_receipt_detail), true)
                .expect("timestamped receipt run");
        assert_eq!(ts_receipt.result, None, "timestamped spawn receipt must never render as result");

        let done_detail = StepDetail {
            status: StepStatus::Done,
            output: Some("Found 6 overflow rows in plugins.rs.".into()),
            ..detail
        };
        let done = extract_subagent_run(0, 1, "Subagent \u{00b7} Settings Overflow Auditor", Some(&done_detail), true)
            .expect("completed subagent run");
        assert_eq!(done.status, StepStatus::Done);
        assert_eq!(done.activity, None);
        assert_eq!(done.brief.as_deref(), Some("Audit settings for overflow."));
        assert_eq!(done.result.as_deref(), Some("Found 6 overflow rows in plugins.rs."));
    }

    #[test]
    fn subagents_cluster_renders_rows_chips_and_structured_brief_result_without_overflow_on_ios() -> Result<(), String>
    {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SubagentsBench() -> impl IntoElement {
            let folds = signal(Folds::default());
            let runs = stored(vec![
                SubagentRun {
                    key: StepKey::Id("sub-1".into()),
                    role: "Settings Overflow Auditor".into(),
                    kind: Some("research".into()),
                    model: None,
                    workspace: None,
                    count: None,
                    status: StepStatus::Running,
                    activity: Some("Reading plugins.rs".into()),
                    steps: vec![
                        SubagentStep {
                            text: "Searching src/screens/settings".into(),
                            kind: Some(StepKind::Search),
                            status: StepStatus::Done,
                        },
                        SubagentStep {
                            text: "Reading plugins.rs".into(),
                            kind: Some(StepKind::Read),
                            status: StepStatus::Running,
                        },
                    ],
                    started_ms: Some(1_000),
                    finished_ms: None,
                    brief: Some("Audit src/screens/settings for mobile overflow.".into()),
                    result: None,
                    cut: false,
                },
                SubagentRun {
                    key: StepKey::Id("sub-2".into()),
                    role: "App-Wide Overflow Auditor".into(),
                    kind: Some("research".into()),
                    model: Some("pro".into()),
                    workspace: Some("branch".into()),
                    count: None,
                    status: StepStatus::Done,
                    activity: None,
                    steps: vec![SubagentStep {
                        text: "Checked 14 screens".into(),
                        kind: Some(StepKind::Read),
                        status: StepStatus::Done,
                    }],
                    started_ms: Some(1_000),
                    finished_ms: Some(5_700),
                    brief: Some("Audit remaining screens for narrow overflow.".into()),
                    result: Some("Found 19 confirmed horizontal overflow bugs.".into()),
                    cut: false,
                },
            ]);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(343.0)).p_3().child(subagents_card(
                    move || runs.get(),
                    || true,
                    move |k| folds.with(|f| f.step_open(k)),
                    move |k| folds.update(|f| f.turn_step(k)),
                ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SubagentsBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        app.wait_for("text:/1 running \u{00b7} 1 done/")?;
        app.wait_for("text:Settings Overflow Auditor")?;
        // Running branch is collapsed by default: surfaces only its live active step inline and in a11y label.
        app.wait_for("text:Reading plugins.rs")?;
        assert_eq!(app.screen().count("text:Searching src/screens/settings")?, 0);
        assert_eq!(
            app.screen().count("label:/Settings Overflow Auditor, Running, Reading plugins\\.rs\\. Show details/")?,
            1
        );
        assert_eq!(app.screen().accessibility_state("label:/Settings Overflow Auditor/")?.expanded, Some(false));
        app.wait_for("text:App-Wide Overflow Auditor")?;
        // Completed branch shows concise outcome and elapsed time while keeping steps collapsed.
        app.wait_for("text:4.7s")?;
        app.wait_for("text:/Found 19 confirmed horizontal overflow bugs/")?;
        assert_eq!(
            app.screen().count(
                "label:/App-Wide Overflow Auditor, Done, Found 19 confirmed horizontal overflow bugs\\. Show details/"
            )?,
            1
        );
        assert_eq!(app.screen().count("text:Checked 14 screens")?, 0);

        let card = app.screen().layout("id:subagents-card")?.ok_or("missing subagents-card")?.bounds;
        let role_b = app.screen().layout("text:App-Wide Overflow Auditor")?.ok_or("missing role b")?.bounds;
        assert!(
            role_b.origin.x.0 + role_b.size.width.0 <= card.origin.x.0 + card.size.width.0 + 0.5,
            "subagent row must stay within card bounds on 375px iOS: card={card:?}, role={role_b:?}"
        );

        // Tapping the running subagent expands its step trail and BRIEF, and tapping again collapses it.
        app.press("label:/Settings Overflow Auditor/")?;
        app.wait_for("text:Searching src/screens/settings")?;
        app.wait_for("text:Reading plugins.rs")?;
        app.wait_for("text:BRIEF")?;
        assert_eq!(app.screen().count("label:/Settings Overflow Auditor, Running\\. Hide details/")?, 1);
        assert_eq!(app.screen().accessibility_state("label:/Settings Overflow Auditor/")?.expanded, Some(true));
        app.press("label:/Settings Overflow Auditor/")?;
        assert_eq!(app.screen().count("text:Searching src/screens/settings")?, 0);
        app.wait_for("text:Reading plugins.rs")?;

        // Tapping the completed subagent expands its sub-steps trail plus structured BRIEF and RESULT sections.
        app.press("label:/App-Wide Overflow Auditor/")?;
        app.wait_for("text:Checked 14 screens")?;
        app.wait_for("text:BRIEF")?;
        app.wait_for("text:RESULT")?;

        // Tapping the cluster header collapses all rows cleanly.
        app.press("label:/Subagents, 1 running/")?;
        assert_eq!(app.screen().count("text:Settings Overflow Auditor")?, 0);
        Ok(())
    }

    #[test]
    fn parallel_running_subagents_stay_collapsed_with_inline_active_step_and_bounded_drawer() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn twelve_steps(prefix: &str) -> Vec<SubagentStep> {
            (1..=12)
                .map(|idx| SubagentStep {
                    text: format!(
                        "Run cd /Users/shibang/.icebow/worktrees/w-xm5z6z/Icebow; grep -n \"{prefix}-step-{idx}\" src/screens/sessions/team.rs"
                    ),
                    kind: Some(StepKind::Command),
                    status: if idx == 12 { StepStatus::Running } else { StepStatus::Done },
                })
                .collect()
        }

        #[component]
        fn ParallelRunningBench() -> impl IntoElement {
            let folds = signal(Folds::default());
            let runs = signal(vec![
                SubagentRun {
                    key: StepKey::Id("std".into()),
                    role: "Standards review of team UI".into(),
                    kind: Some("general-purpose".into()),
                    model: None,
                    workspace: None,
                    count: None,
                    status: StepStatus::Running,
                    activity: None,
                    steps: twelve_steps("std"),
                    started_ms: Some(1_000),
                    finished_ms: None,
                    brief: Some("Check team UI against NSH design standards.".into()),
                    result: None,
                    cut: false,
                },
                SubagentRun {
                    key: StepKey::Id("spec".into()),
                    role: "Spec review of team UI".into(),
                    kind: Some("general-purpose".into()),
                    model: None,
                    workspace: None,
                    count: None,
                    status: StepStatus::Running,
                    activity: None,
                    steps: twelve_steps("spec"),
                    started_ms: Some(1_000),
                    finished_ms: None,
                    brief: Some("Check team UI against the feature spec.".into()),
                    result: None,
                    cut: false,
                },
            ]);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(460.0))
                    .p_3()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .on_press(move || {
                                runs.update(|list| {
                                    for step in &mut list[0].steps {
                                        step.status = StepStatus::Done;
                                    }
                                    list[0].steps.remove(0);
                                    list[0].steps.push(SubagentStep {
                                        text: "Read src/ui/session/turn/subagents.rs".into(),
                                        kind: Some(StepKind::Read),
                                        status: StepStatus::Running,
                                    });
                                });
                            })
                            .child(text("Advance")),
                    )
                    .child(
                        nsh_base::button()
                            .on_press(move || {
                                runs.update(|list| {
                                    list[0].status = StepStatus::Done;
                                    list[0].finished_ms = Some(60_500);
                                    for step in &mut list[0].steps {
                                        step.status = StepStatus::Done;
                                    }
                                    list[0].result = Some("No blocking issues found.".into());
                                });
                            })
                            .child(text("Finish")),
                    )
                    .child(subagents_card(
                        move || runs.get(),
                        || true,
                        move |k| folds.with(|f| f.step_open(k)),
                        move |k| folds.update(|f| f.turn_step(k)),
                    ))
            })
        }

        let config = EngineConfig::new(Root::of::<ParallelRunningBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Both running subagents stay collapsed: only their active step 12 appears inline.
        app.wait_for("text:/std-step-12/")?;
        app.wait_for("text:/spec-step-12/")?;
        assert_eq!(app.screen().count("text:/std-step-1\"/")?, 0);
        assert_eq!(app.screen().count("text:/spec-step-1\"/")?, 0);

        let collapsed_card = app.screen().layout("id:subagents-card")?.ok_or("missing card")?.bounds;
        assert!(
            collapsed_card.size.height.0 <= 180.0,
            "2 parallel running subagents with 12 steps each must stay compact while collapsed: {collapsed_card:?}"
        );

        // Advancing the active step updates the inline preview and screen-reader label without expanding earlier steps.
        app.press("text:Advance")?;
        app.wait_for("text:Read src/ui/session/turn/subagents.rs")?;
        assert_eq!(
            app.screen().count(
                "label:/Standards review of team UI, Running, Read src/ui/session/turn/subagents\\.rs\\. Show details/"
            )?,
            1
        );
        assert_eq!(app.screen().count("text:/std-step-8\"/")?, 0);

        // Expanding reveals metadata, only the latest 6 steps (including the live running step visibly inside the card),
        // and BRIEF without an inner scroll area hiding the active step below the fold.
        app.press("label:/Standards review of team UI/")?;
        app.wait_for("text:general-purpose")?;
        app.wait_for("text:/std-step-8\"/")?;
        app.wait_for("text:Read src/ui/session/turn/subagents.rs")?;
        app.wait_for("text:BRIEF")?;
        assert_eq!(app.screen().count("text:/std-step-7\"/")?, 0, "steps older than the latest 6 stay omitted");
        let expanded_card = app.screen().layout("id:subagents-card")?.ok_or("missing expanded card")?.bounds;
        let active_step_bounds =
            app.screen().layout("text:Read src/ui/session/turn/subagents.rs")?.ok_or("missing active step")?.bounds;
        let brief_bounds = app.screen().layout("text:BRIEF")?.ok_or("missing BRIEF")?.bounds;
        assert!(
            active_step_bounds.size.height.0 > 0.0
                && active_step_bounds.origin.y.0 >= expanded_card.origin.y.0
                && active_step_bounds.origin.y.0 + active_step_bounds.size.height.0 <= brief_bounds.origin.y.0 + 0.5
                && active_step_bounds.origin.y.0 + active_step_bounds.size.height.0
                    <= expanded_card.origin.y.0 + expanded_card.size.height.0 + 0.5,
            "current running step must remain visible above BRIEF inside the expanded card: card={expanded_card:?}, step={active_step_bounds:?}, brief={brief_bounds:?}"
        );

        // Collapsing again restores the compact inline view; finishing swaps to the 1-line outcome.
        app.press("label:/Standards review of team UI/")?;
        assert_eq!(app.screen().count("text:/std-step-8\"/")?, 0);
        app.press("text:Finish")?;
        app.wait_for("text:No blocking issues found.")?;
        assert_eq!(app.screen().count("text:Read src/ui/session/turn/subagents.rs")?, 0);
        Ok(())
    }

    #[test]
    fn single_running_subagent_promotes_role_without_duplicate_header_or_footer_on_ios() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SingleSubagentBench() -> impl IntoElement {
            let folds = signal(Folds::default());
            let runs = stored(vec![SubagentRun {
                key: StepKey::Id("sub-only".into()),
                role: "Panel Host Watch Migrator".into(),
                kind: None,
                model: None,
                workspace: None,
                count: None,
                status: StepStatus::Running,
                activity: None,
                steps: Vec::new(),
                started_ms: Some(1_000),
                finished_ms: None,
                brief: Some("Migrate panel host watch listeners to MyGo v1.0.".into()),
                result: None,
                cut: false,
            }]);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().w(px(343.0)).p_3().child(subagents_card(
                    move || runs.get(),
                    || true,
                    move |k| folds.with(|f| f.step_open(k)),
                    move |k| folds.update(|f| f.turn_step(k)),
                ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SingleSubagentBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        app.wait_for("text:Panel Host Watch Migrator")?;
        app.wait_for("text:/Subagent \u{00b7} Running/")?;
        assert_eq!(app.screen().count("text:1 agent")?, 0, "no hardcoded English '1 agent' subtitle");
        assert_eq!(app.screen().count("text:Time")?, 0, "no duplicate Time footer");

        let card = app.screen().layout("id:subagents-card")?.ok_or("missing subagents-card")?.bounds;
        assert!(card.size.height.0 <= 72.0, "single running subagent without steps stays compact: {card:?}");

        app.press("label:/Panel Host Watch Migrator/")?;
        app.wait_for("text:BRIEF")?;
        Ok(())
    }

    #[test]
    fn cluster_elapsed_ms_handles_mixed_running_finished_and_missing_end() {
        let base_run = |id: &str, status: StepStatus, started_ms: Option<u64>, finished_ms: Option<u64>| SubagentRun {
            key: StepKey::Id(SharedString::from(id.to_owned())),
            role: SharedString::from(id.to_owned()),
            kind: None,
            model: None,
            workspace: None,
            count: None,
            status,
            activity: None,
            steps: Vec::new(),
            started_ms,
            finished_ms,
            brief: None,
            result: None,
            cut: false,
        };
        let mixed = vec![
            base_run("a", StepStatus::Done, Some(10_000), Some(299_000)),
            base_run("b", StepStatus::Running, Some(10_000), None),
        ];
        // Live clock ahead of finished sibling uses live wall clock.
        assert_eq!(cluster_elapsed_ms(&mixed, true, 320_000), Some(310_000));
        // Even if client wall clock lags behind host clock, cluster elapsed never undercuts a finished sibling.
        assert_eq!(cluster_elapsed_ms(&mixed, true, 20_100), Some(289_000));
        // Settled cluster without any finish timestamp omits elapsed instead of showing 0.0s.
        let no_end = vec![base_run("a", StepStatus::Done, Some(10_000), None)];
        assert_eq!(cluster_elapsed_ms(&no_end, false, 99_000), None);
    }
}
