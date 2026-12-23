//! Inline timeline parallel-run tree card for delegated subagents and swarm workers: groups
//! consecutive subagent steps into one framed tree card with a blur-crossfading live status pill,
//! curved semantic connectors (blue while running, green on completion, red on failure),
//! GPU-shimmering active sub-steps with pulsing skeleton placeholders, live elapsed timers,
//! completion auto-collapse to a one-line outcome takeaway, and structured Brief / Result drawers.

use std::time::Duration;

use icebow_proto::{StepDetail, StepStatus, StepSubagent, SubagentStep};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{brief_text, step::step_key};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline::StepKey,
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon_of},
        motion,
        session::parallel_tree::{
            TreeFooterMetric, TreeStep, TreeStepStatus, TreeTone, auto_collapse_hold, branch_on_trunk,
            branch_status_mark, concise_outcome, disclosure_chevron, fork_header_row, format_elapsed_ms, header_badge,
            live_clock_ms, nested_step_row, outcome_row, parallel_tree_card, parallel_tree_shell, pending_skeleton_row,
            status_pill, tree_footer, tree_meta_chip,
        },
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
    },
};

const ROW_LINE: f32 = 20.0;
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
        .size(px(if tokens::fingers() { 28.0 } else { 22.0 }))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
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

fn cluster_footer_metrics(runs: &[SubagentRun], live: bool, now_ms: u64) -> Vec<TreeFooterMetric> {
    let mut metrics = Vec::new();
    let earliest = runs.iter().filter_map(|r| r.started_ms).min();
    if let Some(start) = earliest {
        let any_running = runs.iter().any(|r| live && r.status == StepStatus::Running);
        let end = if any_running { now_ms } else { runs.iter().filter_map(|r| r.finished_ms).max().unwrap_or(start) };
        metrics.push(TreeFooterMetric {
            label: SharedString::from("Time"),
            value: format_elapsed_ms(end.saturating_sub(start)),
        });
    }
    let total_steps: usize = runs.iter().map(|r| r.tree_steps(live).len()).sum();
    if total_steps > 0 {
        metrics.push(TreeFooterMetric {
            label: SharedString::from("Steps"),
            value: SharedString::from(total_steps.to_string()),
        });
    }
    if runs.len() > 1 {
        let settled = runs.iter().filter(|r| !live || r.status != StepStatus::Running).count();
        metrics.push(TreeFooterMetric {
            label: SharedString::from("Done"),
            value: SharedString::from(format!("{settled}/{}", runs.len())),
        });
    }
    metrics
}

fn subagent_branch(
    run: ReadSignal<SubagentRun>,
    at: ReadSignal<usize>,
    total: impl Fn() -> usize + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    clock: Signal<u64>,
    is_open: impl Fn(&StepKey) -> bool + Copy + 'static,
    on_toggle_key: impl Fn(StepKey) + Copy + 'static,
) -> View {
    let body_ref = element_ref();
    let key = move || run.with(|r| r.key.clone());
    let expanded = move || is_open(&key());
    let expandable = move || run.with(SubagentRun::is_expandable);
    let status = move || run.with(|r| r.status);
    let role = move || run.with(|r| r.role.clone());
    let tone = move || run.with(|r| r.tone(live()));
    let is_running = move || tone() == TreeTone::Running;
    let is_last = move || at.get() + 1 >= total();
    let holding_collapse = auto_collapse_hold(is_running, body_ref);
    let show_steps = move || is_running() || holding_collapse.get() || expanded();

    let on_toggle = move || {
        if untracked(expandable) {
            motion::tree_branch_glides(body_ref);
            on_toggle_key(untracked(key));
        }
    };

    let mark = dynamic(move || {
        let t = tone();
        untracked(|| branch_status_mark(t))
    });

    let chips = dynamic(move || {
        let r = run.get();
        let mut items: Vec<AnyElement> = Vec::new();
        if let Some(kind) = r.kind {
            items.push(tree_meta_chip(kind).into_element());
        }
        if let Some(ws) = r.workspace {
            items.push(tree_meta_chip(ws).into_element());
        }
        if let Some(model) = r.model {
            items.push(tree_meta_chip(model).into_element());
        }
        if let Some(count) = r.count.filter(|&n| n > 1) {
            items.push(tree_meta_chip(SharedString::from(format!("\u{00d7}{count}"))).into_element());
        }
        if items.is_empty() {
            return view().into_element();
        }
        view().flex_row().flex_wrap().items_center().gap_1().children(items).into_element()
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
        let now = if is_live && status() == StepStatus::Running { clock.get() } else { 0 };
        run.with(|r| r.elapsed_ms(now, is_live).map(format_elapsed_ms))
    };

    let spoken = move || {
        let r = run.get();
        let state = status_text();
        Some(if r.is_expandable() {
            let key = if expanded() {
                "sessions.turn.subagents.row_hide_a11y"
            } else {
                "sessions.turn.subagents.row_show_a11y"
            };
            tr_args(key, &[("role", &r.role), ("state", &state)])
        } else {
            SharedString::from(format!("{}, {state}", r.role))
        })
    };

    let header_btn = nsh_base::button()
        .w_full()
        .flex_row()
        .items_start()
        .gap_2()
        .px_1p5()
        .py(px(3.0))
        .rounded(|| tokens::corner(Corner::Small))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.55)))
        .active(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .disabled(move || !expandable())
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
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    label(role, Type::Step)
                        .line_height(px(ROW_LINE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(|| theme().foreground)
                        .min_w(px(0.0))
                        .flex_shrink(1.0),
                )
                .child(chips),
        )
        .child(
            view()
                .h(px(ROW_LINE))
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(when(
                    move || {
                        elapsed_text().is_some()
                            || (status() == StepStatus::Running && live())
                            || status() == StepStatus::Failed
                    },
                    move || {
                        label(move || elapsed_text().unwrap_or_else(status_text), Type::Micro)
                            .tabular_nums()
                            .style_with(move |s| {
                                if elapsed_text().is_none() && status() == StepStatus::Failed {
                                    s.text_color(|| theme().destructive)
                                } else {
                                    s.text_color(|| theme().muted_foreground)
                                }
                            })
                    },
                ))
                .child(when(expandable, move || disclosure_chevron(expanded))),
        );

    let steps_list = when(show_steps, move || {
        view().pl(px(6.0)).child(dynamic(move || {
            let current_tone = tone();
            let steps = run.with(|r| r.tree_steps(live()));
            let has_outcome = run.with(|r| r.outcome_line(live()).is_some());
            untracked(move || {
                if steps.is_empty() {
                    if current_tone == TreeTone::Running {
                        return pending_skeleton_row(current_tone);
                    }
                    return view().into_element();
                }
                let len = steps.len();
                let rows: Vec<AnyElement> = steps
                    .into_iter()
                    .enumerate()
                    .map(|(i, step)| nested_step_row(step, current_tone, i + 1 == len, has_outcome))
                    .collect();
                view().children(rows).into_element()
            })
        }))
    });

    let outcome = when(
        move || !expanded() && run.with(|r| r.outcome_line(live()).is_some()),
        move || {
            view().pl(px(6.0)).child(dynamic(move || {
                let current_tone = tone();
                let line = run.with(|r| r.outcome_line(live())).unwrap_or_default();
                untracked(move || outcome_row(line, current_tone))
            }))
        },
    );

    let details = when(
        move || expandable() && expanded() && run.with(|r| r.brief.is_some() || r.result.is_some()),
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
                            label(Tr("sessions.turn.subagents.brief"), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(|| theme().muted_foreground),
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
                || view().h(px(0.5)).bg(|| theme().border.opacity(0.7)),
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
                                            label(Tr("sessions.turn.subagents.result"), Type::Micro)
                                                .font_weight(STRONG)
                                                .style_with(move |s| {
                                                    if is_failed() {
                                                        s.text_color(|| theme().destructive)
                                                    } else {
                                                        s.text_color(|| tokens::ink(Ink::Success))
                                                    }
                                                }),
                                        )
                                        .child(when(is_cut, || {
                                            label(Tr("sessions.turn.subagents.truncated"), Type::Micro)
                                                .text_color(|| theme().muted_foreground)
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
                .ml(px(22.0))
                .mt_1p5()
                .p_2p5()
                .gap_2()
                .rounded(|| tokens::corner(Corner::Small))
                .bg(|| theme().muted.opacity(0.45))
                .border_1()
                .border_color(|| theme().border.opacity(0.6))
                .child(brief_block)
                .child(divider)
                .child(result_block)
        },
    );

    let content = view().element_ref(&body_ref).child(header_btn).child(steps_list).child(outcome).child(details);
    branch_on_trunk(tone, is_last, content)
}

/// Collapsible inline parallel-run tree card grouping one or more consecutive delegated subagent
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
    let heading = move || -> SharedString {
        if count() == 1 { tr("sessions.turn.subagents.one") } else { tr("sessions.turn.subagents.many") }
    };
    let subtitle = move || -> SharedString {
        let n = count();
        if n <= 1 { SharedString::from("1 agent") } else { SharedString::from(format!("{n} agents in parallel")) }
    };
    let fork_caption = move || SharedString::from(format!("Split into {} parallel tasks", count()));
    let summary = move || summarize_cluster(&runs(), live());
    let summary_text = move || summary().0;
    let summary_tone = move || summary().1;

    let head = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .gap_2p5()
        .px_1()
        .py_0p5()
        .min_h(px(if tokens::fingers() { 40.0 } else { 34.0 }))
        .rounded(|| tokens::corner(Corner::Small))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
        .active(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let key =
                if open.get() { "sessions.turn.subagents.hide_a11y" } else { "sessions.turn.subagents.show_a11y" };
            Some(tr_args(key, &[("heading", &heading()), ("summary", &summary_text())]))
        })
        .on_press(move || open.update(|v| *v = !*v))
        .nav_focus_in_scope(10, 25, false, move || {
            open.update(|v| *v = !*v);
            true
        })
        .child(header_badge(Icon::Fork))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(1.0))
                .child(
                    label(heading, Type::Step).font_weight(STRONG).number_of_lines(1).text_color(|| theme().foreground),
                )
                .child(label(subtitle, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)),
        )
        .child(status_pill(summary_text, summary_tone))
        .child(disclosure_chevron(move || open.get()));

    let inner = when(
        move || open.get(),
        move || {
            parallel_tree_card(view().child(when(move || count() > 1, move || fork_header_row(fork_caption))).child(
                each(
                    runs,
                    |r: &SubagentRun| r.key.clone(),
                    move |run, at| subagent_branch(run, at, count, live, clock, is_open, on_toggle_key),
                ),
            ))
        },
    );

    let footer = when(
        move || open.get(),
        move || {
            tree_footer(move || {
                let now = if any_running() { clock.get() } else { 0 };
                cluster_footer_metrics(&runs(), live(), now)
            })
        },
    );

    parallel_tree_shell(head, inner, footer).test_id("subagents-card")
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
        app.wait_for("text:Reading plugins.rs")?;
        app.wait_for("text:App-Wide Overflow Auditor")?;
        // Completed branch shows concise green outcome and elapsed time while keeping steps auto-collapsed.
        app.wait_for("text:4.7s")?;
        app.wait_for("text:/Found 19 confirmed horizontal overflow bugs/")?;
        assert_eq!(app.screen().count("text:Checked 14 screens")?, 0);

        let card = app.screen().layout("id:subagents-card")?.ok_or("missing subagents-card")?.bounds;
        let role_b = app.screen().layout("text:App-Wide Overflow Auditor")?.ok_or("missing role b")?.bounds;
        assert!(
            role_b.origin.x.0 + role_b.size.width.0 <= card.origin.x.0 + card.size.width.0 + 0.5,
            "subagent row must stay within card bounds on 375px iOS: card={card:?}, role={role_b:?}"
        );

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
}
