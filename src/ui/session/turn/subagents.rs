//! Inline timeline cluster card for delegated subagents and swarm workers: groups consecutive
//! subagent steps into one collapsible card with live status pills, role/preset chips, activity
//! lines, and structured Brief / Result drawers.

use std::time::Duration;

use icebow_proto::{StepDetail, StepStatus};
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
        status::crisp_ring,
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
    },
};

const MARK_W: f32 = 16.0;
const ROW_LINE: f32 = 19.0;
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
    pub brief: Option<SharedString>,
    pub result: Option<SharedString>,
    pub cut: bool,
}

impl SubagentRun {
    fn is_expandable(&self) -> bool {
        self.brief.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self.result.as_deref().is_some_and(|s| !s.trim().is_empty())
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
        brief: brief.map(SharedString::from),
        result: result.map(SharedString::from),
        cut: detail.is_some_and(|d| d.cut),
    })
}

fn meta_chip(text_val: SharedString) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(label(text_val, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
}

fn status_mark(status: StepStatus, live: bool) -> AnyElement {
    let slot = view().w(px(MARK_W)).h(px(ROW_LINE)).items_center().justify_center().flex_shrink_0();
    match status {
        StepStatus::Running if live => slot.child(crisp_ring(Ink::Live, 12.0)).into_element(),
        StepStatus::Failed => slot.text_color(|| theme().destructive).child(icon(Icon::Close, 13.0)).into_element(),
        StepStatus::Running | StepStatus::Done | StepStatus::Unknown => {
            slot.text_color(|| tokens::ink(Ink::Success)).child(icon(Icon::Check, 13.5)).into_element()
        }
    }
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

fn summarize_cluster(runs: &[SubagentRun], live: bool) -> (SharedString, ClusterTone) {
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
        (SharedString::from(text), ClusterTone::Running)
    } else if failed > 0 {
        let text = if done > 0 {
            tr_args_string("sessions.turn.subagents.failed_done", &[("failed", &failed), ("done", &done)])
        } else if failed == 1 {
            tr_string("sessions.turn.subagents.failed")
        } else {
            tr_args_string("sessions.turn.work.failed_count", &[("count", &failed)])
        };
        (SharedString::from(text), ClusterTone::Failed)
    } else {
        let text = if runs.len() == 1 {
            tr_string("common.done")
        } else {
            tr_args_string("sessions.turn.subagents.done_count", &[("count", &runs.len())])
        };
        (SharedString::from(text), ClusterTone::Done)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClusterTone {
    Running,
    Done,
    Failed,
}

fn subagent_row(
    run: ReadSignal<SubagentRun>,
    at: ReadSignal<usize>,
    live: impl Fn() -> bool + Copy + 'static,
    is_open: impl Fn(&StepKey) -> bool + Copy + 'static,
    on_toggle_key: impl Fn(StepKey) + Copy + 'static,
) -> View {
    let key = move || run.with(|r| r.key.clone());
    let expanded = move || is_open(&key());
    let expandable = move || run.with(SubagentRun::is_expandable);
    let status = move || run.with(|r| r.status);
    let role = move || run.with(|r| r.role.clone());
    let activity = move || run.with(|r| r.activity.clone());
    let on_toggle = move || {
        if untracked(expandable) {
            on_toggle_key(untracked(key));
        }
    };

    let mark = dynamic(move || {
        let st = status();
        let is_live = live();
        untracked(|| status_mark(st, is_live))
    });

    let chips = dynamic(move || {
        let r = run.get();
        let mut items: Vec<AnyElement> = Vec::new();
        if let Some(kind) = r.kind {
            items.push(meta_chip(kind).into_element());
        }
        if let Some(ws) = r.workspace {
            items.push(meta_chip(ws).into_element());
        }
        if let Some(model) = r.model {
            items.push(meta_chip(model).into_element());
        }
        if let Some(count) = r.count.filter(|&n| n > 1) {
            items.push(meta_chip(SharedString::from(format!("\u{00d7}{count}"))).into_element());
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
        .px_3()
        .py_2()
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.5)))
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
                .gap_0p5()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(role, Type::Step)
                                .line_height(px(ROW_LINE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(|| theme().foreground),
                        )
                        .child(chips),
                )
                .child(when(
                    move || activity().is_some(),
                    move || {
                        label(move || activity().unwrap_or_default(), Type::Micro)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground)
                    },
                )),
        )
        .child(
            view()
                .h(px(ROW_LINE))
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(label(status_text, Type::Micro).font_weight(FontWeight::MEDIUM).style_with(
                    move |s| match status() {
                        StepStatus::Running if live() => s.text_color(|| theme().foreground),
                        StepStatus::Failed => s.text_color(|| theme().destructive),
                        StepStatus::Running | StepStatus::Done | StepStatus::Unknown => {
                            s.text_color(|| tokens::ink(Ink::Success))
                        }
                    },
                ))
                .child(when(expandable, move || {
                    view()
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground)
                        .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 12.5))
                })),
        );

    let details = when(
        move || expandable() && expanded(),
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
                .mx_3()
                .mb_2p5()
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

    view()
        .child(when(move || at.get() > 0, || view().ml(px(36.0)).h(px(0.5)).bg(|| theme().border.opacity(0.55))))
        .child(header_btn)
        .child(details)
}

/// Collapsible inline card grouping one or more consecutive delegated subagent steps inside a
/// turn's work stretch.
pub(super) fn subagents_card(
    runs: impl Fn() -> Vec<SubagentRun> + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    is_open: impl Fn(&StepKey) -> bool + Copy + 'static,
    on_toggle_key: impl Fn(StepKey) + Copy + 'static,
) -> View {
    let open = signal(true);
    let heading = move || -> SharedString {
        if runs().len() == 1 { tr("sessions.turn.subagents.one") } else { tr("sessions.turn.subagents.many") }
    };
    let summary = move || summarize_cluster(&runs(), live());
    let summary_text = move || summary().0;
    let summary_tone = move || summary().1;
    let chevron = move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight };

    let pill = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(1.5))
        .rounded_full()
        .style_with(move |s| match summary_tone() {
            ClusterTone::Running => s.bg(|| tokens::ink(Ink::LiveWash)),
            ClusterTone::Done => s.bg(|| tokens::ink(Ink::Success).opacity(0.13)),
            ClusterTone::Failed => s.bg(|| tokens::ink(Ink::DangerWash)),
        })
        .child(when(move || summary_tone() == ClusterTone::Running && !open.get(), || crisp_ring(Ink::Live, 11.0)))
        .child(label(summary_text, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1).style_with(
            move |s| match summary_tone() {
                ClusterTone::Running => s.text_color(|| theme().foreground),
                ClusterTone::Done => s.text_color(|| tokens::ink(Ink::Success)),
                ClusterTone::Failed => s.text_color(|| theme().destructive),
            },
        ));

    let head = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .min_h(px(if tokens::fingers() { 40.0 } else { 34.0 }))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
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
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Fork, 13.5)))
        .child(label(heading, Type::Step).font_weight(STRONG).number_of_lines(1).text_color(|| theme().foreground))
        .child(pill)
        .child(view().flex_1().min_w(px(0.0)))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(chevron, 13.5)));

    let rows = when(
        move || open.get(),
        move || {
            view().border_t(px(0.5)).border_color(|| theme().border.opacity(0.7)).child(each(
                runs,
                |r: &SubagentRun| r.key.clone(),
                move |run, at| subagent_row(run, at, live, is_open, on_toggle_key),
            ))
        },
    );

    view()
        .w_full()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .overflow_hidden()
        .test_id("subagents-card")
        .child(head)
        .child(rows)
}

#[cfg(test)]
mod tests {
    use icebow_proto::StepSubagent;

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

        let card = app.screen().layout("id:subagents-card")?.ok_or("missing subagents-card")?.bounds;
        let role_b = app.screen().layout("text:App-Wide Overflow Auditor")?.ok_or("missing role b")?.bounds;
        assert!(
            role_b.origin.x.0 + role_b.size.width.0 <= card.origin.x.0 + card.size.width.0 + 0.5,
            "subagent row must stay within card bounds on 375px iOS: card={card:?}, role={role_b:?}"
        );

        // Tapping the completed subagent reveals structured BRIEF and RESULT sections.
        assert_eq!(app.screen().count("text:/Found 19 confirmed/")?, 0);
        app.press("label:/App-Wide Overflow Auditor/")?;
        app.wait_for("text:BRIEF")?;
        app.wait_for("text:RESULT")?;
        app.wait_for("text:/Found 19 confirmed horizontal overflow bugs/")?;

        // Tapping the cluster header collapses all rows cleanly.
        app.press("label:/Subagents, 1 running/")?;
        assert_eq!(app.screen().count("text:Settings Overflow Auditor")?, 0);
        Ok(())
    }
}
