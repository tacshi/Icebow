//! Direction A (Left-Rail Event Card) for host-managed background watch & command wakes
//! (`watch_background` workflow completions, timeouts, command exits, and stopped tasks).
//!
//! Keeps Icebow's established left-rail system-card grammar (matching PR Watch and sidecar cards)
//! while surfacing a clickable `Run #…` link, rich watch titles that preserve inline session
//! mentions (e.g. `w-hyk8wh`), literal monospace command titles, structured failed-job pills,
//! tail-scrolled error output previews, and a collapsible `Next step` / `Output` disclosure.

use std::{cell::Cell, rc::Rc};

use icebow_proto::Quote;
use nsh_base::{text_view, text_view::MarkdownOptions, theme};
use nsh_core::prelude::*;

use super::{Tone, accent_color, badge_bg, badge_fg};
use crate::{
    i18n::{tr, tr_args, tr_count},
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    ui::{
        button::{NavFocusable, Size, action_badge, bindable, focus_ring, sized_button},
        icons::{Icon, icon, icon_of},
        is_safe_http_url,
        line::Fill,
        motion, room,
        session::turn::{
            prose::{numbered_code_blocks, quotable},
            words,
        },
        text::{STRONG, Type, label, mono, mono_family},
        tokens::{self, Ink},
    },
};

const WORKFLOW_PREFIX: &str = "Background watch finished: ";
const TIMEOUT_PREFIX: &str = "Background watch timed out after ";
const COMMAND_PREFIX: &str = "Background command finished: ";
const COMMAND_TIMEOUT_PREFIX: &str = "Background command timed out after ";
const STOPPED_PREFIX: &str = "The user stopped background task ";
const STOPPED_SUFFIX: &str = ". Do not restart it unless asked.";
const NEXT_STEP_MARKER: &str = "Next step you noted:";
const RECENT_OUTPUT_HEADER: &str = "Recent output:\n```";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::session::turn) enum BackgroundKind {
    Workflow,
    Command,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui::session::turn) enum BackgroundOutcome {
    /// GitHub Actions / workflow conclusion (`"success"`, `"failure"`, `"cancelled"`, etc.).
    Workflow(SharedString),
    /// Workflow polling timed out after `secs` seconds.
    TimedOut { secs: u64 },
    /// Workspace background command completed with an optional exit code.
    Command { exit_code: Option<i32> },
    /// Workspace background command timed out after `secs` seconds.
    CommandTimedOut { secs: u64 },
    /// User stopped a background task manually.
    Stopped { task_id: SharedString },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui::session::turn) struct BackgroundNotice {
    pub kind: BackgroundKind,
    pub title: SharedString,
    pub outcome: BackgroundOutcome,
    pub run_id: Option<SharedString>,
    pub run_url: Option<SharedString>,
    pub jobs_passed: Option<usize>,
    pub failed_jobs: Vec<SharedString>,
    pub output: Option<SharedString>,
    pub next_step: Option<SharedString>,
}

impl BackgroundNotice {
    pub(in crate::ui::session::turn) fn fallback(raw: SharedString) -> Self {
        Self {
            kind: BackgroundKind::Workflow,
            title: raw,
            outcome: BackgroundOutcome::Workflow(SharedString::from("completed")),
            run_id: None,
            run_url: None,
            jobs_passed: None,
            failed_jobs: Vec::new(),
            output: None,
            next_step: None,
        }
    }

    fn tone(&self) -> Tone {
        match &self.outcome {
            BackgroundOutcome::Workflow(raw) => match raw.to_ascii_lowercase().as_str() {
                "success" => Tone::Success,
                "failure" | "startup_failure" => Tone::Destructive,
                "timed_out" | "action_required" => Tone::Attention,
                "cancelled" | "canceled" | "skipped" | "neutral" | "stale" => Tone::Quiet,
                _ => Tone::Live,
            },
            BackgroundOutcome::TimedOut { .. } | BackgroundOutcome::CommandTimedOut { .. } => Tone::Attention,
            BackgroundOutcome::Command { exit_code: Some(0) } => Tone::Success,
            BackgroundOutcome::Command { exit_code: Some(_) } => Tone::Destructive,
            BackgroundOutcome::Command { exit_code: None } | BackgroundOutcome::Stopped { .. } => Tone::Quiet,
        }
    }

    fn is_cancelled(&self) -> bool {
        matches!(
            &self.outcome,
            BackgroundOutcome::Workflow(raw) if matches!(raw.to_ascii_lowercase().as_str(), "cancelled" | "canceled")
        )
    }

    fn kind_icon(&self) -> Icon {
        match self.kind {
            BackgroundKind::Workflow => Icon::Eye,
            BackgroundKind::Command => Icon::Terminal,
            BackgroundKind::Task => Icon::Stop,
        }
    }

    fn kind_label(&self) -> SharedString {
        match self.kind {
            BackgroundKind::Workflow => tr("sessions.turn.background.watch"),
            BackgroundKind::Command => tr("sessions.turn.background.command"),
            BackgroundKind::Task => tr("sessions.turn.background.task"),
        }
    }

    fn status_badge(&self) -> SharedString {
        match &self.outcome {
            BackgroundOutcome::Workflow(raw) => match raw.to_ascii_lowercase().as_str() {
                "success" => tr("sessions.turn.background.passed"),
                "failure" | "startup_failure" => tr("sessions.turn.background.failed"),
                "timed_out" => tr("sessions.turn.background.timed_out"),
                "cancelled" | "canceled" => tr("sessions.turn.background.cancelled"),
                "skipped" => tr("sessions.turn.background.skipped"),
                "neutral" => tr("sessions.turn.background.neutral"),
                "stale" => tr("sessions.turn.background.stale"),
                "action_required" => tr("sessions.turn.background.needs_action"),
                other => SharedString::from(capitalize_outcome(other)),
            },
            BackgroundOutcome::TimedOut { .. } | BackgroundOutcome::CommandTimedOut { .. } => {
                tr("sessions.turn.background.timed_out")
            }
            BackgroundOutcome::Command { exit_code: Some(0) } => tr("sessions.turn.background.succeeded"),
            BackgroundOutcome::Command { exit_code: Some(code) } => {
                tr_args("sessions.turn.background.exit_code", &[("code", code)])
            }
            BackgroundOutcome::Command { exit_code: None } => tr("sessions.turn.background.ended"),
            BackgroundOutcome::Stopped { .. } => tr("sessions.turn.background.stopped"),
        }
    }

    fn show_output_inline(&self) -> bool {
        self.output.is_some()
            && matches!(
                self.outcome,
                BackgroundOutcome::Command { exit_code: Some(code) } if code != 0
            )
            || (self.output.is_some() && matches!(self.outcome, BackgroundOutcome::CommandTimedOut { .. }))
    }

    fn drawer_output(&self) -> Option<SharedString> {
        (!self.show_output_inline()).then(|| self.output.clone()).flatten()
    }

    fn has_drawer(&self) -> bool {
        self.next_step.is_some() || self.drawer_output().is_some()
    }

    fn has_fact(&self) -> bool {
        !self.failed_jobs.is_empty()
            || self.jobs_passed.is_some()
            || matches!(
                self.outcome,
                BackgroundOutcome::TimedOut { .. }
                    | BackgroundOutcome::CommandTimedOut { .. }
                    | BackgroundOutcome::Stopped { .. }
                    | BackgroundOutcome::Command { exit_code: Some(0) }
            )
            || (matches!(self.outcome, BackgroundOutcome::Command { exit_code: Some(code) } if code != 0)
                && !self.show_output_inline())
    }
}

/// Parses a host-generated background watch, command, timeout, or stop wakeup message into a
/// structured [`BackgroundNotice`]. Returns `None` for ordinary user messages.
pub(in crate::ui::session::turn) fn parse_background_notice(text: &str) -> Option<BackgroundNotice> {
    let trimmed = text.trim();
    if trimmed.starts_with(WORKFLOW_PREFIX) {
        return parse_workflow_finished(trimmed);
    }
    if trimmed.starts_with(TIMEOUT_PREFIX) {
        return parse_workflow_timeout(trimmed);
    }
    if trimmed.starts_with(COMMAND_PREFIX) {
        return parse_command_finished(trimmed);
    }
    if trimmed.starts_with(COMMAND_TIMEOUT_PREFIX) {
        return parse_command_timeout(trimmed);
    }
    if trimmed.starts_with(STOPPED_PREFIX) {
        return parse_task_stopped(trimmed);
    }
    None
}

fn parse_workflow_finished(text: &str) -> Option<BackgroundNotice> {
    let (first_line, rest) = split_first_line(text);
    let after = first_line.strip_prefix(WORKFLOW_PREFIX)?;
    let without_dot = after.strip_suffix('.')?;
    let (name_raw, outcome_with_paren) = without_dot.rsplit_once(" (")?;
    let outcome = outcome_with_paren.strip_suffix(')')?.trim();
    let name = name_raw.trim();
    if name.is_empty() || !is_outcome_token(outcome) {
        return None;
    }

    let (meta_section, next_step) = split_next_step(rest);
    let mut run_id = None;
    let mut run_url = None;
    let mut jobs_passed = None;
    let mut failed_jobs = Vec::new();

    for line in meta_section.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(after_run) = line.strip_prefix("Run #")
            && let Some((id, url)) = after_run.split_once(": ")
            && is_digits(id)
        {
            run_id = Some(SharedString::from(id.to_owned()));
            let url = url.trim();
            if is_safe_http_url(url) {
                run_url = Some(SharedString::from(url.to_owned()));
            }
        } else if let Some(after_failed) = line.strip_prefix("Failed jobs:") {
            failed_jobs = split_job_names(after_failed);
        } else if let Some(after_all) = line.strip_prefix("All ")
            && let Some(count_str) = after_all
                .strip_suffix(" jobs finished cleanly.")
                .or_else(|| after_all.strip_suffix(" job finished cleanly."))
            && let Ok(n) = count_str.trim().parse::<usize>()
        {
            jobs_passed = Some(n);
        }
    }

    Some(BackgroundNotice {
        kind: BackgroundKind::Workflow,
        title: SharedString::from(name.to_owned()),
        outcome: BackgroundOutcome::Workflow(SharedString::from(outcome.to_owned())),
        run_id,
        run_url,
        jobs_passed,
        failed_jobs,
        output: None,
        next_step,
    })
}

fn parse_workflow_timeout(text: &str) -> Option<BackgroundNotice> {
    let (first_line, rest) = split_first_line(text);
    let after = first_line.strip_prefix(TIMEOUT_PREFIX)?;
    let (secs_str, tail) = after.split_once("s: ")?;
    let secs = secs_str.trim().parse::<u64>().ok()?;
    let without_dot = tail.strip_suffix('.')?;
    let (title_raw, run_id) = match without_dot.rsplit_once(" (run #") {
        Some((name, id_paren)) => match id_paren.strip_suffix(')').filter(|id| is_digits(id)) {
            Some(id) => (name.trim(), Some(SharedString::from(id.to_owned()))),
            None => (without_dot.trim(), None),
        },
        None => (without_dot.trim(), None),
    };
    if title_raw.is_empty() {
        return None;
    }
    let (_, next_step) = split_next_step(rest);

    Some(BackgroundNotice {
        kind: BackgroundKind::Workflow,
        title: SharedString::from(title_raw.to_owned()),
        outcome: BackgroundOutcome::TimedOut { secs },
        run_id,
        run_url: None,
        jobs_passed: None,
        failed_jobs: Vec::new(),
        output: None,
        next_step,
    })
}

fn parse_command_finished(text: &str) -> Option<BackgroundNotice> {
    let (header, rest) = split_command_sections(text);
    let after = header.strip_prefix(COMMAND_PREFIX)?;
    let without_dot = after.strip_suffix('.')?;

    let (name_raw, exit_code) = if let Some(name) = without_dot.strip_suffix(" succeeded (exit 0)") {
        (name, Some(0))
    } else if let Some(name) = without_dot.strip_suffix(" ended") {
        (name, None)
    } else if let Some((name, code_paren)) = without_dot.rsplit_once(" failed (exit ") {
        let code = code_paren.strip_suffix(')')?.trim().parse::<i32>().ok()?;
        (name, Some(code))
    } else {
        return None;
    };

    let name = name_raw.trim();
    if name.is_empty() {
        return None;
    }

    let (output, next_step) = parse_command_body(rest);

    Some(BackgroundNotice {
        kind: BackgroundKind::Command,
        title: SharedString::from(name.to_owned()),
        outcome: BackgroundOutcome::Command { exit_code },
        run_id: None,
        run_url: None,
        jobs_passed: None,
        failed_jobs: Vec::new(),
        output,
        next_step,
    })
}

fn parse_command_timeout(text: &str) -> Option<BackgroundNotice> {
    let (header, rest) = split_command_sections(text);
    let after = header.strip_prefix(COMMAND_TIMEOUT_PREFIX)?;
    let (secs_str, tail) = after.split_once("s: ")?;
    let secs = secs_str.trim().parse::<u64>().ok()?;
    let name = tail.strip_suffix('.')?.trim();
    if name.is_empty() {
        return None;
    }
    let (output, next_step) = parse_command_body(rest);

    Some(BackgroundNotice {
        kind: BackgroundKind::Command,
        title: SharedString::from(name.to_owned()),
        outcome: BackgroundOutcome::CommandTimedOut { secs },
        run_id: None,
        run_url: None,
        jobs_passed: None,
        failed_jobs: Vec::new(),
        output,
        next_step,
    })
}

/// Splits a command wakeup into its header (which may span multiple lines for unnamed multi-line
/// commands) and the optional body starting at `Recent output:` or `Next step you noted:`.
fn split_command_sections(text: &str) -> (&str, &str) {
    let out_marker = format!("\n\n{RECENT_OUTPUT_HEADER}");
    let note_marker = format!("\n\n{NEXT_STEP_MARKER}");
    let cut = match (text.find(&out_marker), text.find(&note_marker)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    match cut {
        Some(at) => (text[..at].trim(), text[at + 2..].trim_start()),
        None => (text.trim(), ""),
    }
}

fn parse_command_body(rest: &str) -> (Option<SharedString>, Option<SharedString>) {
    let trimmed = rest.trim_start();
    if let Some(after_header) = trimmed.strip_prefix(RECENT_OUTPUT_HEADER) {
        let body = after_header.strip_prefix('\n').unwrap_or(after_header);
        let note_sep = format!("\n```\n\n{NEXT_STEP_MARKER}");
        if let Some((out_raw, note_raw)) = body.rsplit_once(&note_sep) {
            return (non_empty_shared(out_raw), non_empty_shared(note_raw));
        }
        if let Some(out_raw) = body.strip_suffix("\n```") {
            return (non_empty_shared(out_raw), None);
        }
        if let Some(out_raw) = body.strip_suffix("```") {
            return (non_empty_shared(out_raw), None);
        }
    }
    let (_, next_step) = split_next_step(trimmed);
    (None, next_step)
}

fn parse_task_stopped(text: &str) -> Option<BackgroundNotice> {
    let middle = text.strip_prefix(STOPPED_PREFIX)?.strip_suffix(STOPPED_SUFFIX)?;
    let (quoted_name, id_paren) = middle.rsplit_once(" (")?;
    let task_id = id_paren.strip_suffix(')')?.trim();
    if task_id.is_empty() || task_id.chars().any(char::is_whitespace) {
        return None;
    }
    let title = unquote_rust_debug(quoted_name.trim())?;
    if title.is_empty() {
        return None;
    }

    Some(BackgroundNotice {
        kind: BackgroundKind::Task,
        title: SharedString::from(title),
        outcome: BackgroundOutcome::Stopped { task_id: SharedString::from(task_id.to_owned()) },
        run_id: None,
        run_url: None,
        jobs_passed: None,
        failed_jobs: Vec::new(),
        output: None,
        next_step: None,
    })
}

/// Splits comma-separated workflow job names while keeping commas inside parentheses or brackets
/// intact (e.g. GitHub Actions matrix names like `test (ubuntu-latest, stable)`).
fn split_job_names(raw: &str) -> Vec<SharedString> {
    let mut jobs = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let piece = raw[start..idx].trim();
                if !piece.is_empty() {
                    jobs.push(SharedString::from(piece.to_owned()));
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        jobs.push(SharedString::from(tail.to_owned()));
    }
    jobs
}

fn split_first_line(text: &str) -> (&str, &str) {
    match text.split_once('\n') {
        Some((first, rest)) => (first.trim(), rest),
        None => (text.trim(), ""),
    }
}

fn split_next_step(rest: &str) -> (&str, Option<SharedString>) {
    let trimmed = rest.trim();
    if let Some(after) = trimmed.strip_prefix(NEXT_STEP_MARKER) {
        return ("", non_empty_shared(after));
    }
    let double_sep = format!("\n\n{NEXT_STEP_MARKER}");
    if let Some((before, after)) = trimmed.split_once(&double_sep) {
        return (before, non_empty_shared(after));
    }
    let single_sep = format!("\n{NEXT_STEP_MARKER}");
    if let Some((before, after)) = trimmed.split_once(&single_sep) {
        return (before, non_empty_shared(after));
    }
    (trimmed, None)
}

fn non_empty_shared(raw: &str) -> Option<SharedString> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_outcome_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn capitalize_outcome(raw: &str) -> String {
    let spaced = raw.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn unquote_rust_debug(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '0' => out.push('\0'),
                'u' => {
                    if chars.next() != Some('{') {
                        return None;
                    }
                    let mut hex = String::with_capacity(6);
                    loop {
                        match chars.next()? {
                            '}' => break,
                            h if h.is_ascii_hexdigit() && hex.len() < 6 => hex.push(h),
                            _ => return None,
                        }
                    }
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn format_timeout_duration(secs: u64) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 { format!("{h}h") } else { format!("{h}h {m}m") }
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 { format!("{m}m") } else { format!("{m}m {s}s") }
    } else {
        format!("{secs}s")
    }
}

fn run_link_view(notice: impl Fn() -> BackgroundNotice + Copy + 'static) -> impl IntoElement {
    when(
        move || notice().run_id.is_some(),
        move || {
            let has_url = move || notice().run_url.is_some();
            let run_label = move || {
                let id = notice().run_id.unwrap_or_default();
                tr_args("sessions.turn.background.run_ref", &[("id", &id)])
            };
            when(has_url, move || {
                let scale = motion::press_scale(false);
                let go = move || {
                    if let Some(url) = untracked(notice).run_url
                        && is_safe_http_url(&url)
                    {
                        drop(open_url(url.to_string()));
                    }
                };
                sized_button(Size::Xs)
                    .test_id("background-run-link")
                    .px_1p5()
                    .cursor(Cursor::Pointer)
                    .text_color(|| tokens::ink(Ink::Link))
                    .hover(|s| s.bg(crate::ui::paint::LIVE_WASH))
                    .active(move |s| s.bg(|| tokens::ink(Ink::Live).opacity(0.18)).scale(scale))
                    .accessibility_label(move || {
                        let id = notice().run_id.unwrap_or_default();
                        Some(tr_args("sessions.turn.background.open_run_a11y", &[("id", &id)]))
                    })
                    .on_press(go)
                    .nav_focus_in_scope(10, 20, false, move || {
                        go();
                        true
                    })
                    .child(mono(run_label, Type::Micro).font_weight(FontWeight::MEDIUM).tabular_nums())
                    .child(icon(Icon::External, 11.0))
            })
            .otherwise(move || {
                mono(run_label, Type::Micro)
                    .tabular_nums()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .test_id("background-run-ref")
            })
        },
    )
}

fn title_view(notice: impl Fn() -> BackgroundNotice + Copy + 'static) -> impl IntoElement {
    let title_text = move || notice().title;
    let is_command = move || notice().kind == BackgroundKind::Command;
    when(is_command, move || {
        words::literal(text_view(), title_text)
            .font_family(mono_family)
            .selectable(true)
            .text_size(px(Type::Step.size()))
            .line_height(px(20.0))
            .font_weight(STRONG)
            .text_color(crate::ui::paint::FOREGROUND)
            .test_id("background-title-command")
    })
    .otherwise(move || {
        words::reading(
            text_view(),
            title_text,
            MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
            Vec::new(),
            Fill::Page,
        )
        .selectable(true)
        .text_size(px(Type::Body.size()))
        .line_height(px(21.0))
        .font_weight(STRONG)
        .text_color(crate::ui::paint::FOREGROUND)
        .test_id("background-title")
    })
}

fn outcome_fact_view(notice: impl Fn() -> BackgroundNotice + Copy + 'static) -> impl IntoElement {
    dynamic(move || {
        let cur = notice();
        if !cur.failed_jobs.is_empty() {
            let quiet = cur.is_cancelled();
            let heading = if quiet {
                tr("sessions.turn.background.stopped_jobs")
            } else {
                tr("sessions.turn.background.failed_jobs")
            };
            let mut row = view()
                .test_id(if quiet { "background-stopped-jobs" } else { "background-failed-jobs" })
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(label(heading, Type::Meta).text_color(crate::ui::paint::MUTED_FG));
            for job in cur.failed_jobs {
                let pill = if quiet {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::MUTED)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Stop, 10.0)))
                        .child(
                            label(job, Type::Micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                } else {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::DANGER_WASH)
                        .border_1()
                        .border_color(|| theme().destructive.opacity(0.22))
                        .child(view().text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 11.0)))
                        .child(
                            label(job, Type::Micro)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(crate::ui::paint::DESTRUCTIVE),
                        )
                };
                row = row.child(pill);
            }
            return row.into_element();
        }
        if let Some(n) = cur.jobs_passed {
            let summary =
                tr_count("sessions.turn.background.all_jobs_one", "sessions.turn.background.all_jobs_many", n);
            return view()
                .test_id("background-jobs-passed")
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(view().flex_shrink_0().text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 13.0)))
                .child(label(summary, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
                .into_element();
        }
        match &cur.outcome {
            BackgroundOutcome::TimedOut { secs } => {
                let dur = format_timeout_duration(*secs);
                let msg = tr_args("sessions.turn.background.stopped_after", &[("duration", &dur)]);
                view()
                    .test_id("background-timed-out")
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::ATTENTION_TEXT)
                            .child(icon(Icon::Clock, 13.0)),
                    )
                    .child(label(msg, Type::Meta).tabular_nums().text_color(crate::ui::paint::ATTENTION_TEXT))
                    .into_element()
            }
            BackgroundOutcome::CommandTimedOut { secs } => {
                let dur = format_timeout_duration(*secs);
                let msg = tr_args("sessions.turn.background.timed_out_after", &[("duration", &dur)]);
                view()
                    .test_id("background-command-timed-out")
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::ATTENTION_TEXT)
                            .child(icon(Icon::Clock, 13.0)),
                    )
                    .child(label(msg, Type::Meta).tabular_nums().text_color(crate::ui::paint::ATTENTION_TEXT))
                    .into_element()
            }
            BackgroundOutcome::Stopped { task_id } => {
                let task_id = task_id.clone();
                view()
                    .test_id("background-stopped")
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        label(tr("sessions.turn.background.stopped_by_you"), Type::Meta)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(label("\u{00b7}", Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                    .child(mono(task_id, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                    .into_element()
            }
            BackgroundOutcome::Command { exit_code: Some(0) } => view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(view().flex_shrink_0().text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 13.0)))
                .child(
                    label(tr("sessions.turn.background.exited_zero"), Type::Meta)
                        .tabular_nums()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element(),
            BackgroundOutcome::Command { exit_code: Some(code) } if !cur.show_output_inline() => {
                let msg = tr_args("sessions.turn.background.exited_code", &[("code", code)]);
                label(msg, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG).into_element()
            }
            _ => view().into_element(),
        }
    })
}

fn output_well(text: impl Fn() -> SharedString + 'static, max_height: f32) -> impl IntoElement {
    let scroller = element_ref();
    let scrolled = Cell::new(false);
    scroll()
        .test_id("background-output-well")
        .element_ref(&scroller)
        .max_h(px(max_height))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(|| theme().muted.opacity(0.65))
        .border_1()
        .border_color(|| theme().border.opacity(0.65))
        .child(
            view()
                .px_2p5()
                .py_2()
                .on_layout(move |bounds: &Bounds<Points>| {
                    if bounds.size.height.0 > 0.0 && !scrolled.replace(true) {
                        scroller.scroll_to_end(false);
                    }
                })
                .child(mono(text, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND)),
        )
}

fn disclosure_label(notice: &BackgroundNotice, open: bool) -> SharedString {
    let has_output = notice.drawer_output().is_some();
    let has_note = notice.next_step.is_some();
    if open {
        if has_output {
            tr("sessions.turn.background.hide_details")
        } else {
            tr("sessions.turn.background.hide_next_step")
        }
    } else if has_output && has_note {
        tr("sessions.turn.background.output_and_next_step")
    } else if has_output {
        tr("sessions.turn.background.output")
    } else {
        tr("sessions.turn.background.next_step")
    }
}

fn disclosure_a11y_label(notice: &BackgroundNotice, open: bool) -> SharedString {
    let has_output = notice.drawer_output().is_some();
    let has_note = notice.next_step.is_some();
    match (has_output, has_note, open) {
        (true, true, true) => tr("sessions.turn.background.hide_details_a11y"),
        (true, true, false) => tr("sessions.turn.background.show_details_a11y"),
        (true, false, true) => tr("sessions.turn.background.hide_output_a11y"),
        (true, false, false) => tr("sessions.turn.background.show_output_a11y"),
        (false, _, true) => tr("sessions.turn.background.hide_next_step_a11y"),
        (false, _, false) => tr("sessions.turn.background.show_next_step_a11y"),
    }
}

/// Direction A: Left-aligned Event Card for background watches and commands, with a 3.5px semantic
/// accent rail, structured metadata header + clickable `Run #…` link, rich title preserving inline
/// session chips (or literal monospace for commands), outcome facts/tail-scrolled output preview,
/// and a collapsible `Next step` / `Output` disclosure.
pub(in crate::ui::session::turn) fn background_card(
    notice: impl Fn() -> BackgroundNotice + Copy + 'static,
    on_ask: impl Fn(Quote) + Copy + 'static,
    acts: View,
    shown: Signal<bool>,
) -> impl IntoElement {
    let open = signal(false);
    let active_sig = signal(false);
    let active = move || active_sig.get();

    // Never register `CardHandlers::primary`: settled background cards must not hijack
    // Option+Enter (`ComposerSendTo`) or TV remote hold-OK. Only register `inspect` when a
    // disclosure drawer exists.
    if let Some(kb) = current_keybindings()
        && untracked(notice).has_drawer()
    {
        let inspect: Rc<dyn Fn() -> bool> = Rc::new(move || {
            if untracked(notice).has_drawer() {
                open.update(|v| *v = !*v);
                true
            } else {
                false
            }
        });
        let card_id =
            kb.register_card(CardPriority::Notice, CardHandlers { inspect: Some(inspect), ..CardHandlers::default() });
        effect(move || active_sig.set(kb.is_active_card(card_id)));
    }

    let tone = move || notice().tone();
    let badge_view = view()
        .test_id("background-status-pill")
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(move || badge_bg(tone()))
        .role(AccessibilityRole::Status)
        .child(view().size(px(5.0)).rounded_full().bg(move || accent_color(tone())))
        .child(
            label(move || notice().status_badge(), Type::Micro)
                .font_weight(STRONG)
                .tabular_nums()
                .text_color(move || badge_fg(tone())),
        );

    let header = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .flex_1()
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(icon_of(move || notice().kind_icon(), 13.0)),
                )
                .child(
                    label(move || notice().kind_label(), Type::Meta)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(badge_view),
        )
        .child(run_link_view(notice));

    let inline_output = when(
        move || notice().show_output_inline(),
        move || output_well(move || notice().output.unwrap_or_default(), 140.0),
    );

    let disclosure = when(
        move || notice().has_drawer(),
        move || {
            let toggle = bindable(
                ActionId::CardInspect,
                nsh_base::button()
                    .test_id("background-note-toggle")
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
                    .accessibility_label(move || Some(disclosure_a11y_label(&notice(), open.get())))
                    .on_press(move || open.update(|v| *v = !*v))
                    .nav_focus_in_scope(10, 25, false, move || {
                        open.update(|v| *v = !*v);
                        true
                    })
                    .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0))
                    .child(label(move || disclosure_label(&notice(), open.get()), Type::Micro))
                    .child(action_badge(ActionId::CardInspect, false, active)),
            );

            let drawer = when(
                move || open.get(),
                move || {
                    let has_drawer_output = move || notice().drawer_output().is_some();
                    let has_note = move || notice().next_step.is_some();
                    let note_text = move || notice().next_step.unwrap_or_default();
                    view()
                        .test_id("background-note-drawer")
                        .mt_1()
                        .pt_2p5()
                        .gap_2()
                        .border_t(px(1.0))
                        .border_color(|| theme().border.opacity(0.75))
                        .child(when(has_drawer_output, move || {
                            output_well(move || notice().drawer_output().unwrap_or_default(), 200.0)
                        }))
                        .child(when(has_note, move || {
                            view()
                                .rounded(crate::ui::paint::CORNER_MD)
                                .bg(|| theme().muted.opacity(0.55))
                                .px_3()
                                .py_2p5()
                                .gap_1()
                                .child(
                                    label(tr("sessions.turn.background.next_step_heading"), Type::Micro)
                                        .font_weight(STRONG)
                                        .text_color(crate::ui::paint::MUTED_FG),
                                )
                                .child(quotable(
                                    numbered_code_blocks(words::reading(
                                        text_view(),
                                        note_text,
                                        MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() },
                                        Vec::new(),
                                        Fill::Bubble,
                                    ))
                                    .gap_1p5()
                                    .text_size(px(room::prose() - 1.0))
                                    .line_height(px(room::prose_line() - 1.0))
                                    .text_color(crate::ui::paint::FOREGROUND),
                                    note_text,
                                    on_ask,
                                ))
                        }))
                },
            );

            view().gap_0p5().child(toggle).child(drawer)
        },
    );

    let rail = view().w(px(3.5)).flex_shrink_0().bg(move || accent_color(tone()));

    let card = view()
        .test_id("background-card")
        .w_full()
        .flex_row()
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(rail)
        .child(
            view()
                .flex_1()
                .min_w_0()
                .px_3p5()
                .py_2p5()
                .gap_1p5()
                .child(header)
                .child(title_view(notice))
                .child(when(move || notice().has_fact(), move || outcome_fact_view(notice)))
                .child(inline_output)
                .child(disclosure),
        );

    view()
        .group()
        .w_full()
        .items_start()
        .gap_1()
        .pt_1()
        .on_long_press(move || shown.update(|shown| *shown = !*shown))
        .child(card)
        .child(acts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_workflow_success_with_parentheses_in_title() {
        let raw = "Background watch finished: Checks on #851 (freeze fix) (success).\n\
                   Run #52848609770: https://github.com/tacshi/Icebow/actions/runs/52848609770\n\
                   All 8 jobs finished cleanly.\n\n\
                   Next step you noted: Read the result of each job of run 52848609770 for pull request #851.";
        let parsed = parse_background_notice(raw).expect("workflow success should parse");
        assert_eq!(parsed.kind, BackgroundKind::Workflow);
        assert_eq!(parsed.title.as_ref(), "Checks on #851 (freeze fix)");
        assert_eq!(parsed.tone(), Tone::Success);
        assert_eq!(parsed.run_id.as_deref(), Some("52848609770"));
        assert_eq!(parsed.run_url.as_deref(), Some("https://github.com/tacshi/Icebow/actions/runs/52848609770"));
        assert_eq!(parsed.jobs_passed, Some(8));
        assert!(parsed.failed_jobs.is_empty());
        assert_eq!(
            parsed.next_step.as_deref(),
            Some("Read the result of each job of run 52848609770 for pull request #851.")
        );
    }

    #[test]
    fn parses_workflow_failure_with_matrix_jobs_containing_commas() {
        let raw = "Background watch finished: Full checks on w-hyk8wh (failure).\n\
                   Run #52846987099: https://github.com/tacshi/Icebow/actions/runs/52846987099\n\
                   Failed jobs: test (ubuntu-latest, stable), lint (macos-15, arm64), Windows\n\n\
                   Next step you noted: Inspect failed logs with read_ci_logs.";
        let parsed = parse_background_notice(raw).expect("workflow failure should parse");
        assert_eq!(parsed.title.as_ref(), "Full checks on w-hyk8wh");
        assert_eq!(parsed.tone(), Tone::Destructive);
        assert_eq!(parsed.run_id.as_deref(), Some("52846987099"));
        assert_eq!(
            parsed.failed_jobs,
            vec![
                SharedString::from("test (ubuntu-latest, stable)"),
                SharedString::from("lint (macos-15, arm64)"),
                SharedString::from("Windows"),
            ]
        );
        assert_eq!(parsed.jobs_passed, None);
        assert_eq!(parsed.next_step.as_deref(), Some("Inspect failed logs with read_ci_logs."));
    }

    #[test]
    fn rejects_unsafe_run_url_while_keeping_run_id() {
        let raw = "Background watch finished: Deploy (success).\n\
                   Run #42: javascript:alert(1)";
        let parsed = parse_background_notice(raw).expect("workflow should still parse");
        assert_eq!(parsed.run_id.as_deref(), Some("42"));
        assert_eq!(parsed.run_url, None);
    }

    #[test]
    fn parses_workflow_timeout_and_neutral_stale_statuses() {
        let raw = "Background watch timed out after 1800s: Release v2026.12.1 (run #52841104210).";
        let parsed = parse_background_notice(raw).expect("timeout should parse");
        assert_eq!(parsed.kind, BackgroundKind::Workflow);
        assert_eq!(parsed.title.as_ref(), "Release v2026.12.1");
        assert_eq!(parsed.outcome, BackgroundOutcome::TimedOut { secs: 1800 });
        assert_eq!(parsed.tone(), Tone::Attention);
        assert_eq!(parsed.run_id.as_deref(), Some("52841104210"));
        assert_eq!(parsed.run_url, None);
        assert!(!parsed.has_drawer());

        let neutral = parse_background_notice("Background watch finished: Gate (neutral).").unwrap();
        assert_eq!(neutral.tone(), Tone::Quiet);
        assert_eq!(neutral.status_badge().as_ref(), "Neutral");
        let stale = parse_background_notice("Background watch finished: Gate (stale).").unwrap();
        assert_eq!(stale.tone(), Tone::Quiet);
        assert_eq!(stale.status_badge().as_ref(), "Stale");
    }

    #[test]
    fn parses_command_failure_timeout_multiline_and_success() {
        let raw = "Background command finished: cargo test -p icebowd failed (exit 101).\n\n\
                   Recent output:\n```\nrunning 12 tests\ntest fail ... FAILED\n```\n\n\
                   Next step you noted: Fix the failing test.";
        let parsed = parse_background_notice(raw).expect("command failure should parse");
        assert_eq!(parsed.kind, BackgroundKind::Command);
        assert_eq!(parsed.title.as_ref(), "cargo test -p icebowd");
        assert_eq!(parsed.outcome, BackgroundOutcome::Command { exit_code: Some(101) });
        assert_eq!(parsed.tone(), Tone::Destructive);
        assert!(parsed.show_output_inline());
        assert_eq!(parsed.output.as_deref(), Some("running 12 tests\ntest fail ... FAILED"));
        assert_eq!(parsed.next_step.as_deref(), Some("Fix the failing test."));

        let timed_out = parse_background_notice(
            "Background command timed out after 1800s: cargo test -p icebowd.\n\n\
             Recent output:\n```\nrunning slow_test\n```\n\n\
             Next step you noted: Investigate deadlock.",
        )
        .expect("timed-out command should parse");
        assert_eq!(timed_out.kind, BackgroundKind::Command);
        assert_eq!(timed_out.title.as_ref(), "cargo test -p icebowd");
        assert_eq!(timed_out.outcome, BackgroundOutcome::CommandTimedOut { secs: 1800 });
        assert_eq!(timed_out.tone(), Tone::Attention);
        assert!(timed_out.show_output_inline());
        assert_eq!(timed_out.output.as_deref(), Some("running slow_test"));
        assert_eq!(timed_out.next_step.as_deref(), Some("Investigate deadlock."));

        let multiline = parse_background_notice(
            "Background command finished: set -e\ncargo test failed (exit 1).\n\n\
             Recent output:\n```\nboom\n```",
        )
        .expect("multiline command should parse");
        assert_eq!(multiline.title.as_ref(), "set -e\ncargo test");
        assert_eq!(multiline.outcome, BackgroundOutcome::Command { exit_code: Some(1) });
        assert_eq!(multiline.output.as_deref(), Some("boom"));

        let ok = parse_background_notice(
            "Background command finished: cargo test succeeded (exit 0).\n\n\
             Recent output:\n```\ntest result: ok. 4 passed\n```",
        )
        .expect("command success should parse");
        assert_eq!(ok.tone(), Tone::Success);
        assert!(!ok.show_output_inline());
        assert_eq!(ok.drawer_output().as_deref(), Some("test result: ok. 4 passed"));
        assert!(ok.has_drawer());
    }

    #[test]
    fn parses_command_ended_and_task_stopped_with_unicode_escapes() {
        let ended = parse_background_notice("Background command finished: npm run build ended.")
            .expect("ended command should parse");
        assert_eq!(ended.outcome, BackgroundOutcome::Command { exit_code: None });
        assert_eq!(ended.tone(), Tone::Quiet);

        let raw_stopped = format!(
            "The user stopped background task {:?} (watch-3). Do not restart it unless asked.",
            "Deploy ⚠️ \"v2\""
        );
        let stopped = parse_background_notice(&raw_stopped).expect("stopped task with emoji should parse");
        assert_eq!(stopped.kind, BackgroundKind::Task);
        assert_eq!(stopped.title.as_ref(), "Deploy ⚠️ \"v2\"");
        assert_eq!(stopped.outcome, BackgroundOutcome::Stopped { task_id: SharedString::from("watch-3") });
        assert_eq!(stopped.tone(), Tone::Quiet);
    }

    #[test]
    fn ignores_regular_user_messages() {
        assert!(parse_background_notice("Background watch finished.").is_none());
        assert!(parse_background_notice("Background watch finished: maybe (not sure what happened).").is_none());
        assert!(parse_background_notice("Can you watch the background build?").is_none());
        assert!(parse_background_notice("The user stopped background task yesterday.").is_none());
    }

    #[test]
    fn formats_timeout_durations_cleanly() {
        assert_eq!(format_timeout_duration(45), "45s");
        assert_eq!(format_timeout_duration(90), "1m 30s");
        assert_eq!(format_timeout_duration(1800), "30m");
        assert_eq!(format_timeout_duration(7200), "2h");
        assert_eq!(format_timeout_duration(5400), "1h 30m");
    }

    #[test]
    fn background_card_never_claims_card_primary_and_only_registers_inspect_when_needed() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::keybindings::{Binding, Keybindings, KeybindingsConfig};

        static COMPOSER_SEND_TO_HITS: AtomicUsize = AtomicUsize::new(0);
        COMPOSER_SEND_TO_HITS.store(0, Ordering::SeqCst);

        #[component]
        fn KeybindingsBench() -> impl IntoElement {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            // Bind ComposerSendTo to Option+Enter (`alt+enter`), the exact key shared with CardPrimary.
            cfg.add_binding(ActionId::ComposerSendTo, Binding::key("alt+enter"), Os::MacOs, true, &[]);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);
            kb.register_action(ActionId::ComposerSendTo, || {
                COMPOSER_SEND_TO_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            let result = signal(SharedString::from("pending"));
            let with_link = || {
                parse_background_notice(
                    "Background watch finished: Checks on #851 (success).\n\
                     Run #52848609770: https://github.com/tacshi/Icebow/actions/runs/52848609770\n\
                     All 1 job finished cleanly.",
                )
                .unwrap()
            };
            let with_note = || {
                parse_background_notice(
                    "Background watch finished: Checks on #852 (failure).\n\
                     Run #52848609771: https://github.com/tacshi/Icebow/actions/runs/52848609771\n\n\
                     Next step you noted: Inspect logs.",
                )
                .unwrap()
            };
            let show_note = signal(false);
            let check = move || {
                let primary = kb.dispatch_action(ActionId::CardPrimary);
                let alt_enter = kb.dispatch_keystroke("alt+enter");
                let inspect = kb.dispatch_action(ActionId::CardInspect);
                result.set(SharedString::from(format!(
                    "primary:{primary} alt_enter:{alt_enter} send_to:{} inspect:{inspect}",
                    COMPOSER_SEND_TO_HITS.load(Ordering::SeqCst)
                )));
            };
            let content = move || {
                view()
                    .w(px(520.0))
                    .gap_2()
                    .child(when(
                        move || !show_note.get(),
                        move || background_card(with_link, |_| {}, view(), signal(false)),
                    ))
                    .child(when(
                        move || show_note.get(),
                        move || background_card(with_note, |_| {}, view(), signal(false)),
                    ))
                    .child(text(move || result.get()))
                    .child(nsh_base::button().test_id("check-kb").on_press(check).child(text("Check")))
                    .child(
                        nsh_base::button()
                            .test_id("switch-note")
                            .on_press(move || show_note.set(true))
                            .child(text("Switch")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<KeybindingsBench>().translations(crate::i18n::translations()));
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(720.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("1 job finished cleanly").unwrap();
        // Card with Run URL but no drawer: Option+Enter still reaches ComposerSendTo,
        // CardPrimary is false, CardInspect is false, and no browser URL is opened.
        app.press("id:check-kb").unwrap();
        app.wait_for("text:primary:false alt_enter:true send_to:1 inspect:false").unwrap();
        assert!(app.screen().opened_urls().is_empty());

        // Card with Run URL AND Next step drawer: CardPrimary is STILL false and Option+Enter
        // STILL reaches ComposerSendTo, while CardInspect opens the drawer.
        app.press("id:switch-note").unwrap();
        app.wait_for("Next step").unwrap();
        app.press("id:check-kb").unwrap();
        app.wait_for("text:primary:false alt_enter:true send_to:2 inspect:true").unwrap();
        app.wait_for("id:background-note-drawer").unwrap();
        assert!(app.screen().opened_urls().is_empty());
    }

    #[test]
    fn background_card_renders_run_link_failed_jobs_and_collapsible_next_step() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn BackgroundCardBench() -> impl IntoElement {
            let notice = || {
                parse_background_notice(
                    "Background watch finished: Full checks on #849 (failure).\n\
                     Run #52846987099: https://github.com/tacshi/Icebow/actions/runs/52846987099\n\
                     Failed jobs: test (ubuntu-latest, stable), Windows\n\n\
                     Next step you noted: Inspect failed logs with read_ci_logs.",
                )
                .unwrap()
            };
            let content = move || view().w(px(520.0)).child(background_card(notice, |_| {}, view(), signal(false)));
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(content).into_element()
            } else {
                content().into_element()
            }
        }

        for (os, width, expected_h, min_w) in
            [(Os::MacOs, 900.0, 24.0, 24.0), (Os::Ios, 400.0, 28.0, 44.0), (Os::Android, 400.0, 28.0, 48.0)]
        {
            let mut config =
                EngineConfig::new(Root::of::<BackgroundCardBench>().translations(crate::i18n::translations()));
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(640.0));
            let mut app = Headless::start(config).unwrap();

            app.wait_for("Background watch").unwrap();
            app.wait_for("Failed").unwrap();
            app.wait_for("Run #52846987099").unwrap();
            app.wait_for("Full checks on #849").unwrap();
            app.wait_for("test (ubuntu-latest, stable)").unwrap();
            app.wait_for("Windows").unwrap();
            app.wait_for("id:background-note-toggle").unwrap();
            assert_eq!(app.screen().count("id:background-note-drawer").unwrap(), 0);

            let layout = app.screen().layout("id:background-run-link").unwrap().unwrap();
            assert!(!layout.clipped, "{os:?} run link must not be clipped");
            assert!(
                (layout.bounds.size.height.0 - expected_h).abs() < 0.5,
                "{os:?} run link height should be {expected_h}, got {}",
                layout.bounds.size.height.0
            );
            assert!(
                layout.bounds.size.width.0 >= min_w,
                "{os:?} run link width should be >= {min_w}, got {}",
                layout.bounds.size.width.0
            );

            // Pressing the Run link opens the validated GitHub Actions URL.
            app.press("id:background-run-link").unwrap();
            assert_eq!(
                app.screen().opened_urls(),
                &["https://github.com/tacshi/Icebow/actions/runs/52846987099".to_owned()]
            );

            // Expand Next step drawer and collapse it back.
            app.press("id:background-note-toggle").unwrap();
            app.wait_for("id:background-note-drawer").unwrap();
            app.wait_for("Next step you noted").unwrap();
            app.wait_for("text:/Inspect failed logs/").unwrap();

            app.press("id:background-note-toggle").unwrap();
            assert_eq!(app.screen().count("id:background-note-drawer").unwrap(), 0);
        }
    }

    #[test]
    fn command_card_preserves_literal_underscores_scrolls_output_to_end_and_labels_output_toggle() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn CommandBench() -> impl IntoElement {
            let failed = || {
                let mut lines = String::new();
                for i in 1..=30 {
                    lines.push_str(&format!("line {i}\n"));
                }
                lines.push_str("FAILED tests/__init__.py::test_boom");
                parse_background_notice(&format!(
                    "Background command finished: pytest tests/__init__.py failed (exit 1).\n\n\
                     Recent output:\n```\n{lines}\n```"
                ))
                .unwrap()
            };
            let succeeded = || {
                parse_background_notice(
                    "Background command finished: cargo check succeeded (exit 0).\n\n\
                     Recent output:\n```\nFinished dev profile\n```",
                )
                .unwrap()
            };
            let timed_out = || {
                parse_background_notice(
                    "Background command timed out after 1800s: cargo test.\n\n\
                     Recent output:\n```\nstill running slow_test\n```",
                )
                .unwrap()
            };
            let cancelled = || {
                parse_background_notice(
                    "Background watch finished: Legacy run (cancelled).\n\
                     Failed jobs: Linux",
                )
                .unwrap()
            };
            let content = move || {
                view()
                    .w(px(560.0))
                    .gap_2()
                    .child(background_card(failed, |_| {}, view(), signal(false)))
                    .child(background_card(succeeded, |_| {}, view(), signal(false)))
                    .child(background_card(timed_out, |_| {}, view(), signal(false)))
                    .child(background_card(cancelled, |_| {}, view(), signal(false)))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<CommandBench>().translations(crate::i18n::translations()));
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(720.0), Points(900.0));
        let mut app = Headless::start(config).unwrap();
        app.first_render().unwrap();

        // Command title is rendered literally without Markdown bolding `__init__`.
        app.wait_for("pytest tests/__init__.py").unwrap();
        assert_eq!(app.screen().count("id:background-title-command").unwrap(), 3);

        // Output-only disclosure uses output-specific screen reader labels, not "next step".
        assert!(app.screen().matches("label:Show command output").unwrap());
        app.press("id:background-note-toggle").unwrap();
        assert!(app.screen().matches("label:Hide command output").unwrap());

        // Failed & timed-out command output wells open scrolled to the end (y > 0) so errors are visible.
        app.wait_for("id:background-output-well >> nth=0").unwrap();
        assert!(
            app.screen()
                .commands()
                .iter()
                .any(|(_, c)| matches!(c, nsh_core::Command::ScrollTo { y, animated: false, .. } if y.0 > 0.0)),
            "failed/timed-out output well must scroll to the bottom (y > 0) where errors appear; got {:?}",
            app.screen().commands()
        );
        app.wait_for("Timed out after 30m").unwrap();
        app.wait_for("text:/still running slow_test/").unwrap();

        // Legacy cancelled run with Failed jobs renders neutral stopped-jobs pills, not red failed-jobs.
        assert_eq!(app.screen().count("id:background-stopped-jobs").unwrap(), 1);
        assert_eq!(app.screen().count("id:background-failed-jobs").unwrap(), 0);
    }

    #[test]
    fn history_renders_background_wakes_with_session_chips_and_supports_find() {
        use icebow_proto::SessionState;
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::{
            timeline::{Block, Said},
            ui::line::{Mentions, Named, Naming},
            ui::session::turn::{Finding, history, said_by_person},
        };

        struct BenchMentions;
        impl Mentions for BenchMentions {
            fn computers(&self) -> Vec<SharedString> {
                Vec::new()
            }
            fn named(&self, id: &str, _: Option<&str>) -> Option<Named> {
                (id == "w-hyk8wh").then(|| Named {
                    title: "Moving sessions between computers".into(),
                    folders: vec!["Icebow".into()],
                    state: SessionState::Running,
                    on: None,
                })
            }
            fn open(&self, _: &str, _: Option<&str>) {}
            fn opens_files(&self) -> bool {
                false
            }
            fn open_file(&self, _: &str) {}
        }

        let wake_fail_check = Said {
            text: SharedString::from(
                "Background watch finished: Full checks on w-hyk8wh (failure).\n\
                 Run #52846987099: https://github.com/tacshi/Icebow/actions/runs/52846987099\n\
                 Failed jobs: Windows\n\n\
                 Next step you noted: Inspect failed logs.",
            ),
            ..Said::default()
        };
        let wake_pass_check = Said {
            text: SharedString::from(
                "Background watch finished: Checks on #851 (freeze fix) (success).\n\
                 Run #52848609770: https://github.com/tacshi/Icebow/actions/runs/52848609770\n\
                 All 8 jobs finished cleanly.",
            ),
            ..Said::default()
        };
        let wake_timeout_check = Said {
            text: SharedString::from("Background watch timed out after 1800s: Release v2026.12.1 (run #52841104210)."),
            ..Said::default()
        };
        assert!(!said_by_person(&wake_fail_check));
        assert!(!said_by_person(&wake_pass_check));
        assert!(!said_by_person(&wake_timeout_check));

        #[component]
        fn TimelineBench() -> impl IntoElement {
            let naming: Naming = Rc::new(BenchMentions);
            let query = signal(Some("freeze fix".to_owned()));
            let finding = Finding::provide(move || query.get());
            let blocks = stored(Rc::new(vec![
                Block::Said(Said {
                    text: SharedString::from(
                        "Background watch finished: Checks on #851 (freeze fix) (success).\n\
                         Run #52848609770: https://github.com/tacshi/Icebow/actions/runs/52848609770\n\
                         All 8 jobs finished cleanly.",
                    ),
                    ..Said::default()
                }),
                Block::Said(Said {
                    text: SharedString::from(
                        "Background watch finished: Full checks on w-hyk8wh (failure).\n\
                         Run #52846987099: https://github.com/tacshi/Icebow/actions/runs/52846987099\n\
                         Failed jobs: Windows\n\n\
                         Next step you noted: secret-hidden-note.",
                    ),
                    ..Said::default()
                }),
                Block::Said(Said {
                    text: SharedString::from("Background command finished: pytest tests/__init__.py failed (exit 1)."),
                    ..Said::default()
                }),
                Block::Said(Said {
                    text: SharedString::from(
                        "Background watch timed out after 1800s: Release v2026.12.1 (run #52841104210).",
                    ),
                    ..Said::default()
                }),
            ]));
            let content = move || {
                view()
                    .w(px(600.0))
                    .gap_2()
                    .child(text(move || {
                        let (at, total) = finding.at();
                        format!("found:{at}/{total}")
                    }))
                    .child(
                        nsh_base::button()
                            .test_id("find-cmd")
                            .on_press(move || query.set(Some("__init__".to_owned())))
                            .child(text("Find cmd")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("find-hidden")
                            .on_press(move || query.set(Some("secret-hidden-note".to_owned())))
                            .child(text("Find hidden")),
                    )
                    .child(history(
                        move || blocks.get(),
                        Some(naming.clone()),
                        |_| {},
                        |_, _| {},
                        |_| {},
                        |_| {},
                        |_| {},
                    ))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<TimelineBench>().translations(crate::i18n::translations()));
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(720.0), Points(900.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("All 8 jobs finished cleanly").unwrap();
        app.wait_for("Moving sessions between computers").unwrap();
        app.wait_for("Stopped watching after 30m").unwrap();
        assert_eq!(app.screen().count("id:background-card").unwrap(), 4);
        assert_eq!(app.screen().count("id:background-run-link").unwrap(), 2);
        assert_eq!(app.screen().count("id:background-run-ref").unwrap(), 1);
        assert_eq!(app.screen().count("id:background-note-toggle").unwrap(), 1);

        // Find matches always-visible workflow and literal command titles, and ignores hidden drawers.
        app.wait_for("text:found:1/1").unwrap();
        app.press("id:find-cmd").unwrap();
        app.wait_for("text:found:1/1").unwrap();
        app.press("id:find-hidden").unwrap();
        app.wait_for("text:found:0/0").unwrap();

        // Verify the new Clock glyph parses cleanly as a vector drawing.
        let drawing = nsh_core::svg::drawing(&Icon::Clock.bar_symbol()).expect("valid Clock SVG");
        assert!(!drawing.ops.is_empty());
    }
}
