//! Expandable step drawers for shell commands, MCP/host tools (header, sanitized arguments, and
//! output), and resolved approval/question prompt moments.

use std::time::Duration;

use std::sync::Arc;

use icebow_proto::{StepDetail, StepKind, StepPromptAnswer, StepStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{DOT_SLOT, compact_cwd};
use crate::{
    i18n::{Tr, tr, tr_args},
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon_of},
        motion, room,
        text::{STRONG, Type, label, mono},
    },
};

const DRAWER_MAX_H: f32 = 260.0;
const ARGS_MAX_H: f32 = 140.0;
const COPIED: Duration = Duration::from_millis(1500);

pub(super) fn format_command_prompt(detail: &StepDetail) -> Option<String> {
    let cmd = detail.command.as_deref().map(str::trim).filter(|c| !c.is_empty())?;
    let host = detail.computer.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let cwd = detail.cwd.as_deref().map(compact_cwd).filter(|c| !c.is_empty());
    Some(match (host, cwd) {
        (Some(host), Some(cwd)) => format!("{host} \u{00b7} {cwd} $ {cmd}"),
        (Some(host), None) => format!("{host} $ {cmd}"),
        (None, Some(cwd)) => format!("{cwd} $ {cmd}"),
        (None, None) => format!("$ {cmd}"),
    })
}

fn drawer_copy_button(text_to_copy: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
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
        .accessibility_label(move || Some(if copied.get() { tr("common.copied") } else { tr("common.copy") }))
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
        .nav_focus_in_scope(10, 25, false, move || {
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
        .child(icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 12.5))
}

pub(super) fn format_step_output(detail: &StepDetail) -> String {
    let Some(raw) = detail.output.as_deref() else {
        return String::new();
    };
    let is_command =
        detail.kind == Some(StepKind::Command) || detail.command.as_deref().is_some_and(|c| !c.trim().is_empty());
    if is_command {
        return raw.to_owned();
    }
    let trimmed = raw.trim();
    if !trimmed.contains('\n')
        && ((trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return pretty;
    }
    raw.to_owned()
}

pub(in crate::ui::session::turn) fn step_drawer(detail: impl Fn() -> Option<Arc<StepDetail>> + Copy + 'static) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let has_command =
        move || detail().as_deref().and_then(|d| d.command.as_deref()).is_some_and(|c| !c.trim().is_empty());
    let tool_name = move || -> SharedString {
        detail()
            .as_deref()
            .and_then(|d| d.tool.as_deref())
            .map(|t| t.display_name())
            .filter(|name| !name.is_empty())
            .unwrap_or_default()
            .into()
    };
    let has_tool = move || !has_command() && !tool_name().is_empty();
    let has_header = move || has_command() || has_tool();
    let tool_input = move || -> SharedString {
        detail()
            .as_deref()
            .and_then(|d| d.tool.as_deref())
            .and_then(|t| t.input.as_deref())
            .filter(|i| !i.trim().is_empty())
            .unwrap_or_default()
            .to_owned()
            .into()
    };
    let has_tool_input = move || !has_command() && !tool_input().is_empty();
    let has_output =
        move || detail().as_deref().and_then(|d| d.output.as_deref()).is_some_and(|o| !o.trim().is_empty());
    let has_both_tool_sections = move || has_tool_input() && has_output();
    let prompt =
        move || -> SharedString { detail().as_deref().and_then(format_command_prompt).unwrap_or_default().into() };
    let copy_target = move || -> SharedString {
        let Some(d) = detail() else { return SharedString::default() };
        if let Some(cmd) = d.command.as_deref().filter(|c| !c.trim().is_empty()) {
            return cmd.to_owned().into();
        }
        if let Some(out) = d.output.as_deref().filter(|o| !o.trim().is_empty()) {
            return out.to_owned().into();
        }
        if let Some(tool) = d.tool.as_deref() {
            if let Some(input) = tool.input.as_deref().filter(|i| !i.trim().is_empty()) {
                return input.to_owned().into();
            }
            let name = tool.display_name();
            if !name.is_empty() {
                return name.into();
            }
        }
        SharedString::default()
    };
    let formatted_output =
        computed(move || -> SharedString { detail().as_deref().map(format_step_output).unwrap_or_default().into() });
    let output_text = move || formatted_output.get();
    let is_cut = move || detail().is_some_and(|d| d.cut);
    let empty_note = move || -> SharedString {
        let Some(d) = detail() else { return SharedString::default() };
        if d.status == StepStatus::Running {
            return tr("sessions.turn.step.running");
        }
        if let Some(code) = d.exit_code.filter(|&c| c != 0) {
            return tr_args("sessions.turn.step.exited_code", &[("code", &code)]);
        }
        if d.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            return tr("sessions.turn.step.no_output");
        }
        SharedString::default()
    };
    let non_zero_exit = move || -> SharedString {
        let Some(d) = detail() else { return SharedString::default() };
        match d.exit_code {
            Some(code) if code != 0 => tr_args("sessions.turn.step.exited_code", &[("code", &code)]),
            _ => SharedString::default(),
        }
    };

    let command_header = when(has_command, move || {
        view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(|| theme().muted.opacity(0.45))
            .style_when(
                move || has_output() || !empty_note().is_empty(),
                |s| s.border_b_1().border_color(|| theme().border.opacity(0.7)),
            )
            .child(
                mono(prompt, Type::Micro)
                    .selectable(true)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::FOREGROUND),
            )
            .child(drawer_copy_button(copy_target))
    });

    let tool_header = when(has_tool, move || {
        view()
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(|| theme().muted.opacity(0.45))
            .style_when(
                move || has_tool_input() || has_output() || !empty_note().is_empty(),
                |s| s.border_b_1().border_color(|| theme().border.opacity(0.7)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::MUTED_FG)
                            .child(icon_of(|| Icon::Plug, 12.0)),
                    )
                    .child(
                        mono(tool_name, Type::Micro)
                            .selectable(true)
                            .flex_1()
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    ),
            )
            .child(when(move || !has_both_tool_sections(), move || drawer_copy_button(copy_target)))
    });

    let args_body = when(has_tool_input, move || {
        view()
            .w_full()
            .bg(|| theme().muted.opacity(0.18))
            .style_when(
                move || has_output() || !empty_note().is_empty(),
                |s| s.border_b_1().border_color(|| theme().border.opacity(0.7)),
            )
            .child(
                scroll().max_h(px(ARGS_MAX_H)).w_full().child(
                    view()
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .child(
                            view()
                                .w_full()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    label(Tr("sessions.turn.step.arguments"), Type::Micro)
                                        .font_weight(STRONG)
                                        .text_color(crate::ui::paint::MUTED_FG),
                                )
                                .child(when(has_both_tool_sections, move || drawer_copy_button(tool_input))),
                        )
                        .child(mono(tool_input, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND)),
                ),
            )
    });

    let body =
        when(has_output, move || {
            let copy_out = when(
                move || !has_header(),
                move || view().flex_row().justify_end().pb_1().child(drawer_copy_button(copy_target)),
            );
            let output_heading = when(has_tool_input, move || {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(Tr("sessions.turn.step.output"), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(drawer_copy_button(output_text))
            });
            view()
                .w_full()
                .child(scroll().max_h(px(DRAWER_MAX_H)).w_full().child(
                    view().w_full().px_3().py_2p5().gap_1().child(copy_out).child(output_heading).child(
                        mono(output_text, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND),
                    ),
                ))
                .child(when(
                    move || is_cut() || !non_zero_exit().is_empty(),
                    move || {
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .border_t_1()
                            .border_color(|| theme().border.opacity(0.6))
                            .bg(|| theme().muted.opacity(0.25))
                            .child(when(is_cut, || {
                                label(Tr("sessions.turn.step.output_truncated"), Type::Micro)
                                    .text_color(crate::ui::paint::MUTED_FG)
                            }))
                            .child(when(
                                move || !non_zero_exit().is_empty(),
                                move || {
                                    label(non_zero_exit, Type::Micro)
                                        .tabular_nums()
                                        .text_color(crate::ui::paint::DESTRUCTIVE)
                                },
                            ))
                    },
                ))
        })
        .otherwise(move || {
            when(
                move || !empty_note().is_empty(),
                move || {
                    let failed = move || detail().is_some_and(|d| d.exit_code.is_some_and(|c| c != 0));
                    view().w_full().px_3().py_2().child(label(empty_note, Type::Micro).style_with(move |s| {
                        if failed() {
                            s.text_color(crate::ui::paint::DESTRUCTIVE)
                        } else {
                            s.text_color(crate::ui::paint::MUTED_FG)
                        }
                    }))
                },
            )
        });

    view().bind_motion(&arrives).w_full().pl(px(DOT_SLOT + 6.0)).pt_1().pb_0p5().child(
        view()
            .w_full()
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::CARD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .overflow_hidden()
            .child(command_header)
            .child(tool_header)
            .child(args_body)
            .child(body),
    )
}

pub(super) fn prompt_drawer(detail: impl Fn() -> Option<Arc<StepDetail>> + Copy + 'static) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let prompt = move || detail().as_deref().and_then(|d| d.prompt.as_deref().cloned());
    let title = move || -> SharedString { prompt().map(|p| p.title).unwrap_or_default().into() };
    let status_label = move || -> SharedString {
        let Some(p) = prompt() else { return SharedString::default() };
        if p.expired {
            return tr("sessions.turn.step.expired");
        }
        p.choice.map(SharedString::from).unwrap_or_default()
    };
    let is_expired = move || prompt().is_some_and(|p| p.expired);
    let what = move || -> SharedString { prompt().and_then(|p| p.what).unwrap_or_default().into() };
    let has_what = move || !what().trim().is_empty();
    let answers = move || prompt().map(|p| p.answers.into_iter().enumerate().collect::<Vec<_>>()).unwrap_or_default();
    let has_answers = move || prompt().is_some_and(|p| !p.answers.is_empty());
    let show_header = move || {
        let Some(p) = prompt() else { return false };
        if let [only] = p.answers.as_slice()
            && only.question.trim() == p.title.trim()
            && p.choice.is_none()
            && !p.expired
        {
            return false;
        }
        !p.title.trim().is_empty() || p.choice.is_some() || p.expired
    };

    let header = when(show_header, move || {
        view()
            .w_full()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(|| theme().muted.opacity(0.45))
            .style_when(
                move || has_what() || has_answers(),
                |s| s.border_b_1().border_color(|| theme().border.opacity(0.7)),
            )
            .child(when(
                move || !title().trim().is_empty(),
                move || {
                    label(title, Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .text_pretty()
                        .selectable(true)
                        .flex_1()
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::FOREGROUND)
                },
            ))
            .child(when(
                move || !status_label().is_empty(),
                move || {
                    label(status_label, Type::Micro).flex_shrink_0().style_with(move |s| {
                        if is_expired() {
                            s.text_color(crate::ui::paint::DESTRUCTIVE)
                        } else {
                            s.text_color(crate::ui::paint::MUTED_FG)
                        }
                    })
                },
            ))
    });

    let what_body = when(has_what, move || {
        view().w_full().child(
            scroll().max_h(px(DRAWER_MAX_H)).w_full().child(
                view()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        mono(what, Type::Micro)
                            .selectable(true)
                            .flex_1()
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(drawer_copy_button(what)),
            ),
        )
    });

    let answers_body = when(has_answers, move || {
        let skipped = move || prompt().is_some_and(|p| p.choice.is_some());
        let row = move |item: ReadSignal<(usize, StepPromptAnswer)>, _| {
            let idx = item.with_untracked(|(i, _)| *i);
            let header_text = move || SharedString::from(item.with(|(_, qa)| qa.header.clone()));
            let question_text = move || SharedString::from(item.with(|(_, qa)| qa.question.clone()));
            let answer_text = move || SharedString::from(item.with(|(_, qa)| qa.answer.clone()));
            let has_ans = move || !answer_text().trim().is_empty();
            let empty_ans = move || {
                if skipped() { tr("app.turn_step.skipped") } else { tr("app.turn_step.no_answer") }
            };
            view()
                .w_full()
                .gap_1()
                .style_when(move || idx > 0, |s| s.pt_2().border_t_1().border_color(|| theme().border.opacity(0.55)))
                .child(when(
                    move || !header_text().is_empty(),
                    move || label(header_text, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG),
                ))
                .child(
                    label(question_text, Type::Meta)
                        .text_pretty()
                        .selectable(true)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(
                    when(has_ans, move || {
                        label(answer_text, Type::Step)
                            .text_pretty()
                            .selectable(true)
                            .text_color(crate::ui::paint::FOREGROUND)
                    })
                    .otherwise(move || label(empty_ans, Type::Meta).text_color(crate::ui::paint::MUTED_FG)),
                )
        };
        view().w_full().child(scroll().max_h(px(DRAWER_MAX_H)).w_full().child(
            view().w_full().px_3().py_2p5().gap_2().child(each(
                answers,
                |(idx, _): &(usize, StepPromptAnswer)| *idx,
                row,
            )),
        ))
    });

    view().bind_motion(&arrives).w_full().pl(px(DOT_SLOT + 6.0)).pt_1().pb_0p5().child(
        view()
            .w_full()
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::CARD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .overflow_hidden()
            .child(header)
            .child(what_body)
            .child(answers_body),
    )
}
