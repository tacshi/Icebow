//! Interactive timeline step rows: expandable command/tool output drawers and clickable file
//! chips with optional line-range labels (`#L560-630`).

mod command;
mod icon;
mod seen;
use crate::i18n::{said, tr_args_string, verb};
pub(super) use command::command_summary;
use seen::Sight;

use std::{rc::Rc, time::Duration};

use icebow_proto::{StepDetail, StepFile, StepKind, StepPromptAnswer, StepStatus};
use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use self::icon::is_blocked_guardian;
pub(in crate::ui::session) use self::icon::{
    STEP_ICON_SLOT, StepGlyphKind, classify_doing, classify_step, compacting_glyph, running_glyph, step_glyph,
};
use crate::{
    i18n::{Tr, tr, tr_args},
    timeline::{Going, StepKey, Viewed, is_picture},
    ui::{
        button::{NavFocusable, focus_ring, hint_on},
        icons::{Icon, icon_of},
        motion,
        text::{STRONG, Type, label, mono},
        tokens::{self},
    },
};

pub(super) const DOT_SLOT: f32 = STEP_ICON_SLOT;
const STEP_LINE: f32 = 18.0;
const DRAWER_MAX_H: f32 = 260.0;
const COPIED: Duration = Duration::from_millis(1500);

fn step_row_height() -> f32 {
    if tokens::fingers() { 28.0 } else { 20.0 }
}

const FILE_VERBS: &[&str] =
    &["Read", "Edit", "Write", "Append", "Create", "Update", "View", "Analyzed", "Analyze", "File"];

const GENERIC_FILENAMES: &[&str] =
    &["mod.rs", "lib.rs", "main.rs", "index.ts", "index.tsx", "index.js", "index.jsx", "__init__.py", "SKILL.md"];

const LOOKING_VERBS: &[&str] = &["Read", "View", "Analyzed", "Analyze"];

const EXTENSIONLESS_FILES: &[&str] =
    &["Makefile", "Dockerfile", "Containerfile", "Justfile", "Rakefile", "Gemfile", "Podfile", "LICENSE", "README"];

/// Splits trailing file line-change stats (`+N -M`, `+N`, or `-M`) from a step's label so they
/// can be drawn with tabular diff colors without changing the wire format.
pub(super) fn split_step_changes(text: &str) -> (&str, Option<&str>, Option<&str>) {
    let digits = |part: &str, sign: char| {
        part.strip_prefix(sign).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    let is_file_edit = |head: &str| {
        ["Edit ", "Write ", "Append ", "Create ", "Update ", "File "].iter().any(|verb| head.starts_with(verb))
    };
    let Some((before_last, last)) = text.rsplit_once(' ') else {
        return (text, None, None);
    };
    if digits(last, '-') {
        if let Some((head, prev)) = before_last.rsplit_once(' ')
            && digits(prev, '+')
            && !head.is_empty()
        {
            return (head, Some(prev), Some(last));
        }
        if !before_last.is_empty() && is_file_edit(before_last) {
            return (before_last, None, Some(last));
        }
    } else if digits(last, '+') && !before_last.is_empty() && is_file_edit(before_last) {
        return (before_last, Some(last), None);
    }
    (text, None, None)
}

pub(super) fn diff_badges(words: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    let added = move || {
        let whole = words();
        split_step_changes(&whole).1.map(|part| SharedString::from(part.to_owned())).unwrap_or_default()
    };
    let removed = move || {
        let whole = words();
        split_step_changes(&whole).2.map(|part| SharedString::from(part.to_owned())).unwrap_or_default()
    };
    when(
        move || {
            let whole = words();
            let (_, a, r) = split_step_changes(&whole);
            a.is_some() || r.is_some()
        },
        move || {
            view()
                .flex_row()
                .items_baseline()
                .flex_shrink_0()
                .gap_1()
                .child(when(
                    move || !added().is_empty(),
                    move || label(added, Type::Meta).tabular_nums().text_color(crate::ui::paint::SUCCESS),
                ))
                .child(when(
                    move || !removed().is_empty(),
                    move || label(removed, Type::Meta).tabular_nums().text_color(crate::ui::paint::DESTRUCTIVE),
                ))
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StepFileParts {
    pub verb: SharedString,
    pub display: SharedString,
    pub lines: Option<SharedString>,
    pub target: SharedString,
    pub full_path: SharedString,
}

fn format_line_badge(lines: (u32, u32)) -> String {
    if lines.0 == lines.1 { format!("#L{}", lines.0) } else { format!("#L{}-{}", lines.0, lines.1) }
}

fn short_file_name(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = trimmed.split(['/', '\\']).filter(|segment| !segment.is_empty()).collect();
    match parts.as_slice() {
        [] => trimmed.to_owned(),
        [only] => (*only).to_owned(),
        [.., parent, name] if GENERIC_FILENAMES.contains(name) => format!("{parent}/{name}"),
        [.., name] => (*name).to_owned(),
    }
}

fn parse_line_suffix(raw: &str) -> (&str, Option<(u32, u32)>) {
    if let Some((path, frag)) = raw.rsplit_once("#L").or_else(|| raw.rsplit_once("#l"))
        && let Some(range) = parse_range_numbers(frag)
    {
        return (path, Some(range));
    }
    if let Some((path, frag)) = raw.rsplit_once(':')
        && !path.is_empty()
        && !(path.len() == 1 && path.as_bytes()[0].is_ascii_alphabetic())
        && let Some(range) = parse_range_numbers(frag)
    {
        return (path, Some(range));
    }
    (raw, None)
}

fn parse_range_numbers(frag: &str) -> Option<(u32, u32)> {
    match frag.split_once('-') {
        Some((start, end)) => {
            let start = start.parse::<u32>().ok().filter(|&n| n > 0)?;
            let end = end.strip_prefix('L').or_else(|| end.strip_prefix('l')).unwrap_or(end);
            let end = end.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((start.min(end), start.max(end)))
        }
        None => {
            let line = frag.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((line, line))
        }
    }
}

fn looks_like_file_path(path: &str) -> bool {
    if path.is_empty()
        || path.chars().any(char::is_whitespace)
        || path.ends_with('\u{2026}')
        || path.ends_with("...")
        || path.ends_with('/')
        || path.ends_with('\\')
        || path.starts_with("http://")
        || path.starts_with("https://")
    {
        return false;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    let has_ext = name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    has_ext || EXTENSIONLESS_FILES.contains(&name)
}

/// A step's words as shown: the host's own sentences, and the verb of a command, search or
/// fetch it named, in the person's language; what the agent wrote stays as written.
fn step_words(text: &str, detail: Option<&StepDetail>) -> SharedString {
    let kind = detail.and_then(|d| d.kind);
    let command = detail.and_then(|d| d.command.as_deref()).map(str::trim);
    if let Some(run) = text.strip_prefix("Run ")
        && let Some(command) = command
        && command.split_whitespace().take(2).eq(run.split_whitespace().take(2))
    {
        return tr_args("app.step.run_command", &[("command", &run)]);
    }
    if let Some(query) = text.strip_prefix("Search ")
        && kind == Some(StepKind::Search)
    {
        return tr_args("app.step_command.search_query", &[("query", &query)]);
    }
    if let Some(url) = text.strip_prefix("Fetch ")
        && url.starts_with("http")
    {
        return tr_args("app.step.fetch_url", &[("url", &url)]);
    }
    said(text)
}

fn leading_verb(text: &str) -> Option<&str> {
    let (first, rest) = text.split_once(' ')?;
    (!rest.trim().is_empty() && FILE_VERBS.contains(&first)).then_some(first)
}

fn prefixed_file_verb(text: &str) -> Option<String> {
    let (prefix, rest) = text.split_once(": ")?;
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return None;
    }
    let verb = leading_verb(rest.trim())?;
    Some(format!("{prefix}: {verb}"))
}

/// Resolves a step's clickable file reference either from structured `StepDetail::file` or, for
/// legacy persisted steps, by parsing `<Verb> <path>[#Lstart-end]` from `text`.
pub(super) fn step_file_parts(text: &str, detail: Option<&StepDetail>) -> Option<StepFileParts> {
    let (head, _, _) = split_step_changes(text);
    if let Some(file) = detail.and_then(|d| d.file.as_ref()) {
        let path = file.path.trim();
        if path.is_empty() {
            return None;
        }
        let verb = leading_verb(head)
            .map(str::to_owned)
            .or_else(|| prefixed_file_verb(head))
            .or_else(|| match detail.and_then(|d| d.kind) {
                Some(StepKind::Read) => Some("Read".to_owned()),
                Some(StepKind::Edit) => Some("Edit".to_owned()),
                _ => None,
            })
            .unwrap_or_else(|| "File".to_owned());
        let display = short_file_name(path);
        let lines = file.lines.map(|range| SharedString::from(format_line_badge(range)));
        return Some(StepFileParts {
            verb: SharedString::from(verb),
            display: SharedString::from(display),
            lines,
            target: SharedString::from(file.target()),
            full_path: SharedString::from(path.to_owned()),
        });
    }
    let verb = leading_verb(head)?;
    let rest = head[verb.len()..].trim();
    let (path, lines) = parse_line_suffix(rest);
    if !looks_like_file_path(path) {
        return None;
    }
    let file = StepFile { path: path.to_owned(), lines };
    Some(StepFileParts {
        verb: SharedString::from(verb.to_owned()),
        display: SharedString::from(short_file_name(path)),
        lines: lines.map(|range| SharedString::from(format_line_badge(range))),
        target: SharedString::from(file.target()),
        full_path: SharedString::from(path.to_owned()),
    })
}

/// Shortens long working-directory paths (`~/dev/projects/rust/Icebow` -> `~/…/rust/Icebow`) so
/// the command prompt header stays scannable.
pub(super) fn compact_cwd(cwd: &str) -> String {
    let normalized = cwd.trim().replace('\\', "/");
    if normalized.is_empty() {
        return String::new();
    }
    let (prefix, rest) = if let Some(rest) = normalized.strip_prefix("~/") {
        ("~/", rest)
    } else if let Some(rest) = normalized.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", normalized.as_str())
    };
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() <= 2 {
        return normalized;
    }
    let tail = &parts[parts.len() - 2..];
    if prefix.is_empty() {
        format!("{}/\u{2026}/{}", parts[0], tail.join("/"))
    } else {
        format!("{prefix}\u{2026}/{}", tail.join("/"))
    }
}

pub(super) fn step_key(work_at: usize, entry_at: usize, detail: Option<&StepDetail>) -> StepKey {
    match detail.filter(|d| !d.id.is_empty()) {
        Some(detail) => StepKey::Id(SharedString::from(detail.id.clone())),
        None => StepKey::At(work_at, entry_at),
    }
}

pub(super) fn computer_chip(detail: impl Fn() -> Option<StepDetail> + Copy + 'static) -> impl IntoElement {
    let host = move || -> SharedString {
        detail()
            .and_then(|d| d.computer)
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty())
            .unwrap_or_default()
            .into()
    };
    when(
        move || !host().is_empty(),
        move || {
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.65))
                .border_1()
                .border_color(|| theme().border.opacity(0.75))
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon_of(|| Icon::Computer, 11.5))
                .child(label(host, Type::Micro).font_weight(STRONG).number_of_lines(1_u32))
        },
    )
}

fn format_command_prompt(detail: &StepDetail) -> Option<String> {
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

pub(super) fn step_status(text: &str, detail: Option<&StepDetail>) -> StepStatus {
    if detail.is_some_and(|d| d.exit_code.is_some_and(|code| code != 0)) || is_blocked_guardian(text) {
        return StepStatus::Failed;
    }
    detail.map_or(StepStatus::Done, |d| d.status)
}

fn failure_status_note(detail: Option<&StepDetail>) -> SharedString {
    let Some(detail) = detail else { return SharedString::default() };
    match (detail.exit_code, detail.status) {
        (Some(code), _) if code != 0 => tr_args("app.turn_step.exit_code", &[("code", &code)]),
        (_, StepStatus::Failed) => tr("app.turn_step.failed"),
        _ => SharedString::default(),
    }
}

/// The chip of a row's file: pressed, it opens the picture its step saw, or else the file.
fn file_chip_button(
    parts: Memo<Option<StepFileParts>>,
    sight: Memo<Sight>,
    failed: Memo<SharedString>,
    on_go: Stored<Rc<dyn Fn(Going)>>,
    on_look: Stored<Rc<dyn Fn(SharedString)>>,
) -> ButtonElement {
    let display = move || parts.with(|p| p.as_ref().map(|p| p.display.clone()).unwrap_or_default());
    let lines = move || parts.with(|p| p.as_ref().and_then(|p| p.lines.clone()));
    let full_path = move || parts.with(|p| p.as_ref().map(|p| p.full_path.clone()).unwrap_or_default());
    let spoken = move || -> Option<SharedString> {
        let p = parts.get()?;
        let does = if matches!(sight.get(), Sight::Seen(..)) { tr("app.turn_step.look_at") } else { tr("common.open") };
        let base = match p.lines {
            Some(lines) => format!("{does} {} {}", p.display, lines),
            None => format!("{does} {}", p.display),
        };
        let note = failed.get();
        Some(SharedString::from(if note.is_empty() { base } else { format!("{base}, {note}") }))
    };
    let go = move || match sight.get_untracked().picture() {
        Some(picture) => on_look.get()(picture.address),
        None => {
            if let Some(p) = parts.get_untracked() {
                on_go.get()(Going::File(p.target));
            }
        }
    };
    let address = computed(move || sight.get().picture().map(|picture| picture.address).unwrap_or_default());
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1()
        .px_1()
        .py_0p5()
        .min_h(px(step_row_height()))
        .max_w(relative(1.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .active(|s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .accessibility_label(spoken)
        .on_press(go)
        .nav_focus_in_scope(10, 20, false, move || {
            go();
            true
        })
        .child(when(move || matches!(sight.get(), Sight::Seen(..)), move || seen::thumbnail(address)).otherwise(
            move || {
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon_of(move || Icon::of_file(&full_path()), 13.0))
            },
        ))
        .child(
            label(display, Type::Step)
                .font_weight(STRONG)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(when(
            move || lines().is_some(),
            move || {
                label(move || lines().unwrap_or_default(), Type::Meta)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ))
}

fn drawer_copy_button(text_to_copy: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    let copied = signal(false);
    nsh_base::button()
        .size(px(if tokens::fingers() { 28.0 } else { 22.0 }))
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

fn format_step_output(detail: &StepDetail) -> String {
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

pub(super) fn step_drawer(detail: impl Fn() -> Option<StepDetail> + Copy + 'static) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let has_command = move || detail().and_then(|d| d.command).is_some_and(|c| !c.trim().is_empty());
    let has_output = move || detail().and_then(|d| d.output).is_some_and(|o| !o.trim().is_empty());
    let prompt =
        move || -> SharedString { detail().as_ref().and_then(format_command_prompt).unwrap_or_default().into() };
    let copy_target = move || -> SharedString {
        let Some(d) = detail() else { return SharedString::default() };
        if let Some(cmd) = d.command.filter(|c| !c.trim().is_empty()) {
            return cmd.into();
        }
        d.output.unwrap_or_default().into()
    };
    let formatted_output =
        computed(move || -> SharedString { detail().as_ref().map(format_step_output).unwrap_or_default().into() });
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

    let header = when(has_command, move || {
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

    let body =
        when(has_output, move || {
            let copy_out = when(
                move || !has_command(),
                move || view().flex_row().justify_end().pb_1().child(drawer_copy_button(copy_target)),
            );
            view()
                .w_full()
                .child(scroll().max_h(px(DRAWER_MAX_H)).w_full().child(
                    view().w_full().px_3().py_2p5().child(copy_out).child(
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
            .child(header)
            .child(body),
    )
}

fn prompt_drawer(detail: impl Fn() -> Option<StepDetail> + Copy + 'static) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let prompt = move || detail().and_then(|d| d.prompt).map(|p| *p);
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

#[cfg(test)]
fn step_row(
    words: impl Fn() -> SharedString + Copy + 'static,
    detail: impl Fn() -> Option<StepDetail> + Copy + 'static,
    times: impl Fn() -> SharedString + Copy + 'static,
    is_moment: bool,
    expanded: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    seen_step_row(words, detail, times, is_moment, expanded, on_toggle, on_go, Vec::new, |_| {}, signal(0))
}

#[derive(Clone, Copy)]
struct StepRow {
    words: Stored<Rc<dyn Fn() -> SharedString>>,
    detail: Stored<Rc<dyn Fn() -> Option<StepDetail>>>,
    times: Stored<Rc<dyn Fn() -> SharedString>>,
    is_moment: bool,
    expanded: Stored<Rc<dyn Fn() -> bool>>,
    on_toggle: Stored<Rc<dyn Fn()>>,
    on_go: Stored<Rc<dyn Fn(Going)>>,
    pictures: Stored<Rc<dyn Fn() -> Vec<Viewed>>>,
    on_look: Stored<Rc<dyn Fn(SharedString)>>,
    warm: Signal<u32>,
}

/// Renders one timeline step (or moment): clickable file chip when referencing a file, expandable
/// drawer when carrying command/output/diff details, or a quiet plain row otherwise. `pictures` are
/// those it looked at, opened by `on_look`; `warm` is shared by the rows' preview cards.
#[expect(clippy::too_many_arguments, reason = "each is a signal of its own that the row follows")]
pub(super) fn seen_step_row(
    words: impl Fn() -> SharedString + Copy + 'static,
    detail: impl Fn() -> Option<StepDetail> + Copy + 'static,
    times: impl Fn() -> SharedString + Copy + 'static,
    is_moment: bool,
    expanded: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
    pictures: impl Fn() -> Vec<Viewed> + Copy + 'static,
    on_look: impl Fn(SharedString) + Copy + 'static,
    warm: Signal<u32>,
) -> View {
    seen_step_row_inner(StepRow {
        words: stored(Rc::new(words)),
        detail: stored(Rc::new(detail)),
        times: stored(Rc::new(times)),
        is_moment,
        expanded: stored(Rc::new(expanded)),
        on_toggle: stored(Rc::new(on_toggle)),
        on_go: stored(Rc::new(on_go)),
        pictures: stored(Rc::new(pictures)),
        on_look: stored(Rc::new(on_look)),
        warm,
    })
}

fn seen_step_row_inner(row: StepRow) -> View {
    let words = move || row.words.get()();
    let detail = move || row.detail.get()();
    let times = move || row.times.get()();
    let is_moment = row.is_moment;
    let expanded = move || row.expanded.get()();
    let on_toggle = move || row.on_toggle.get()();
    let pictures = move || row.pictures.get()();
    let on_go = row.on_go;
    let on_look = row.on_look;
    let warm = row.warm;
    let arrives = motion().entering(motion::line_arrives());
    let file_parts = computed(move || {
        if is_moment {
            return None;
        }
        let text = words();
        let det = detail();
        step_file_parts(&text, det.as_ref())
    });
    let has_file = move || file_parts.with(Option::is_some);
    let expandable = move || detail().is_some_and(|d| d.is_expandable());
    let status = move || step_status(&words(), detail().as_ref());
    let sight = computed(move || {
        let mut all = pictures().into_iter();
        if let Some(first) = all.next() {
            return Sight::Seen(first, all.count());
        }
        let looked = file_parts.with(|parts| {
            parts.as_ref().is_some_and(|p| {
                let verb = p.verb.rsplit(": ").next().unwrap_or_default();
                LOOKING_VERBS.contains(&verb) && is_picture(&p.full_path)
            })
        });
        if looked && status() == StepStatus::Done { Sight::Missing } else { Sight::Nothing }
    });
    let previews = move || sight.get() != Sight::Nothing;
    let full_path = computed(move || file_parts.with(|p| p.as_ref().map(|p| p.full_path.clone()).unwrap_or_default()));
    let failed_note = computed(move || failure_status_note(detail().as_ref()));
    let summary = computed(move || if is_moment { None } else { command_summary(&words(), detail().as_ref()) });
    let kind = move || {
        if let Some((kind, _)) = summary.get() {
            return kind;
        }
        let text = words();
        let det = detail();
        classify_step(&text, det.as_ref(), is_moment)
    };
    let base = move || {
        if let Some((_, label)) = summary.get() {
            return label;
        }
        let whole = words();
        let (head, added, removed) = split_step_changes(&whole);
        let head = if added.is_some() || removed.is_some() { head } else { &whole };
        step_words(head, detail().as_ref())
    };

    let row_body = when(has_file, move || {
        let verb = move || file_parts.get().map(|p| verb(&p.verb)).unwrap_or_default();
        let toggle_diff = when(expandable, move || {
            let spoken = move || {
                let open = expanded();
                Some(if open { tr("sessions.turn.step.hide_changes") } else { tr("sessions.turn.step.show_changes") })
            };
            nsh_base::button()
                .flex_row()
                .items_center()
                .justify_center()
                .size(px(if tokens::fingers() { 28.0 } else { 20.0 }))
                .rounded(crate::ui::paint::CORNER_SM)
                .text_color(crate::ui::paint::MUTED_FG)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                .active(|s| s.bg(|| theme().border.opacity(0.6)))
                .focus_visible(focus_ring)
                .accessibility_label(spoken)
                .on_press(on_toggle)
                .nav_focus_in_scope(10, 22, false, move || {
                    on_toggle();
                    true
                })
                .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0))
        });
        let row_h = step_row_height();
        view()
            .flex_row()
            .items_start()
            .gap_1p5()
            .child(step_glyph(kind, status, row_h))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_0p5()
                    .child(
                        view()
                            .h(px(row_h))
                            .justify_center()
                            .flex_shrink_0()
                            .child(label(verb, Type::Step).text_color(crate::ui::paint::MUTED_FG)),
                    )
                    .child(
                        when(previews, move || {
                            let chip = file_chip_button(file_parts, sight, failed_note, on_go, on_look);
                            seen::previewed(chip, sight, Some(full_path), on_look, warm)
                        })
                        .otherwise(move || {
                            file_chip_button(file_parts, sight, failed_note, on_go, on_look)
                                .child(hint_on(move || full_path.get(), Placement::Top))
                        }),
                    )
                    .child(when(
                        move || sight.get() == Sight::Missing,
                        || {
                            label(Tr("sessions.turn.step.no_copy_kept"), Type::Meta)
                                .text_color(crate::ui::paint::MUTED_FG)
                        },
                    ))
                    .child(diff_badges(words))
                    .child(toggle_diff),
            )
            .child(when(
                move || !times().is_empty(),
                move || {
                    view()
                        .h(px(row_h))
                        .justify_center()
                        .flex_shrink_0()
                        .child(label(times, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
                },
            ))
    })
    .otherwise(move || {
        when(expandable, move || {
            let spoken = move || {
                let text = base();
                let det = detail();
                let where_on = det
                    .as_ref()
                    .and_then(|d| d.computer.as_deref())
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .map(|c| tr_args_string("app.turn_step.on_computer", &[("computer", &c)]))
                    .unwrap_or_default();
                let failed = failure_status_note(det.as_ref());
                let summary =
                    if failed.is_empty() { format!("{text}{where_on}") } else { format!("{text}{where_on}, {failed}") };
                Some(SharedString::from(if expanded() {
                    tr_args_string("app.turn_step.textwhere_on_hide_details", &[("text", &summary), ("where_on", &"")])
                } else {
                    tr_args_string("app.turn_step.textwhere_on_show_details", &[("text", &summary), ("where_on", &"")])
                }))
            };
            let row_h = step_row_height();
            let pad_y = ((row_h - STEP_LINE) * 0.5).max(1.0);
            nsh_base::button()
                .flex_row()
                .style_with(move |s| if is_moment { s.items_start().py(px(pad_y)) } else { s.items_center().py_0p5() })
                .gap_1p5()
                .pr_1p5()
                .min_h(px(row_h))
                .w_full()
                .max_w(relative(1.0))
                .rounded(crate::ui::paint::CORNER_SM)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
                .active(|s| s.bg(crate::ui::paint::MUTED))
                .focus_visible(focus_ring)
                .accessibility_label(spoken)
                .on_press(on_toggle)
                .nav_focus_in_scope(10, 20, false, move || {
                    on_toggle();
                    true
                })
                .child(step_glyph(kind, status, if is_moment { STEP_LINE } else { row_h }))
                .child(computer_chip(detail))
                .child(
                    label(base, Type::Step)
                        .number_of_lines(if is_moment { 2_u32 } else { 1_u32 })
                        .line_height(px(STEP_LINE))
                        .flex_1()
                        .min_w(px(0.0))
                        .style_with(move |s| {
                            if expanded() {
                                s.text_color(crate::ui::paint::FOREGROUND)
                            } else {
                                s.text_color(crate::ui::paint::MUTED_FG)
                            }
                        }),
                )
                .child(diff_badges(words))
                .child(when(
                    move || !times().is_empty(),
                    move || label(times, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
                ))
                .child(
                    view()
                        .h(px(if is_moment { STEP_LINE } else { row_h }))
                        .justify_center()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0)),
                )
        })
        .otherwise(move || {
            view()
                .flex_row()
                .items_start()
                .gap_1p5()
                .py_0p5()
                .child(step_glyph(kind, status, STEP_LINE))
                .child(computer_chip(detail))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex_row()
                        .items_baseline()
                        .gap_1p5()
                        .child(
                            label(base, Type::Step)
                                .line_height(px(STEP_LINE))
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(diff_badges(words)),
                )
                .child(when(
                    move || !times().is_empty(),
                    move || {
                        view()
                            .h(px(STEP_LINE))
                            .justify_center()
                            .flex_shrink_0()
                            .child(label(times, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
                    },
                ))
        })
    });

    let plain_sight = move || !has_file() && matches!(sight.get(), Sight::Seen(..));
    let row = view().flex_row().items_start().child(view().flex_1().min_w(px(0.0)).child(row_body)).child(when(
        plain_sight,
        move || {
            let thumb = seen::thumbnail_button(sight, on_look);
            seen::previewed(thumb, sight, None, on_look, warm)
        },
    ));

    view().bind_motion(&arrives).w_full().child(row).child(when(
        move || expandable() && expanded(),
        move || {
            when(move || detail().is_some_and(|d| d.prompt.is_some()), move || prompt_drawer(detail))
                .otherwise(move || step_drawer(detail))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_line_change_stats_split_without_touching_commands() {
        assert_eq!(split_step_changes("Edit src/main.rs +12 -4"), ("Edit src/main.rs", Some("+12"), Some("-4")));
        assert_eq!(split_step_changes("Write notes.md +8"), ("Write notes.md", Some("+8"), None));
        assert_eq!(split_step_changes("Edit old.rs -3"), ("Edit old.rs", None, Some("-3")));
        assert_eq!(split_step_changes("Read scripts/publish.sh"), ("Read scripts/publish.sh", None, None));
        assert_eq!(split_step_changes("Run git log -5"), ("Run git log -5", None, None));
    }

    #[test]
    fn step_file_parts_uses_structured_detail_and_formats_line_ranges() {
        let detail = StepDetail {
            id: "c1".into(),
            file: Some(StepFile { path: "crates/icebowd/src/store/tests.rs".into(), lines: Some((560, 630)) }),
            ..StepDetail::default()
        };
        let parts = step_file_parts("Read crates/icebowd/src/store/tests.rs", Some(&detail)).unwrap();
        assert_eq!(parts.verb.as_str(), "Read");
        assert_eq!(parts.display.as_str(), "tests.rs");
        assert_eq!(parts.lines.as_deref(), Some("#L560-630"));
        assert_eq!(parts.target.as_str(), "crates/icebowd/src/store/tests.rs#L560-L630");

        let mod_detail = StepDetail {
            id: "c2".into(),
            file: Some(StepFile { path: "src/ui/session/mod.rs".into(), lines: Some((42, 42)) }),
            ..StepDetail::default()
        };
        let mod_parts = step_file_parts("Edit src/ui/session/mod.rs +4 -2", Some(&mod_detail)).unwrap();
        assert_eq!(mod_parts.verb.as_str(), "Edit");
        assert_eq!(mod_parts.display.as_str(), "session/mod.rs");
        assert_eq!(mod_parts.lines.as_deref(), Some("#L42"));
        assert_eq!(mod_parts.target.as_str(), "src/ui/session/mod.rs#L42");

        // Legacy persisted OpenCode steps with bare `"read"` / `"API.md"` fall back to `StepKind` verb.
        let legacy_read = StepDetail {
            id: "oc1".into(),
            kind: Some(StepKind::Read),
            file: Some(StepFile { path: "/repo/API.md".into(), lines: None }),
            ..StepDetail::default()
        };
        let legacy_parts = step_file_parts("read", Some(&legacy_read)).unwrap();
        assert_eq!(legacy_parts.verb.as_str(), "Read");
        assert_eq!(legacy_parts.display.as_str(), "API.md");

        // Projected OpenCode child-session file steps keep their child prefix and verb.
        let child_parts = step_file_parts("Explore: Read API.md", Some(&legacy_read)).unwrap();
        assert_eq!(child_parts.verb.as_str(), "Explore: Read");
        assert_eq!(child_parts.display.as_str(), "API.md");
    }

    #[test]
    fn step_file_parts_falls_back_to_legacy_step_text_without_false_positives() {
        let parsed = step_file_parts("Edit src/ui/session/turn.rs +12 -4", None).unwrap();
        assert_eq!(parsed.verb.as_str(), "Edit");
        assert_eq!(parsed.display.as_str(), "turn.rs");
        assert_eq!(parsed.target.as_str(), "src/ui/session/turn.rs");

        let with_lines = step_file_parts("Analyzed crates/icebowd/src/store/tests.rs#L560-630", None).unwrap();
        assert_eq!(with_lines.verb.as_str(), "Analyzed");
        assert_eq!(with_lines.display.as_str(), "tests.rs");
        assert_eq!(with_lines.lines.as_deref(), Some("#L560-630"));
        assert_eq!(with_lines.target.as_str(), "crates/icebowd/src/store/tests.rs#L560-L630");

        assert_eq!(step_file_parts("Delete old.rs", None), None);
        assert_eq!(step_file_parts("Run cargo test -p icebowd", None), None);
        assert_eq!(step_file_parts("Read https://example.com/a.rs", None), None);
        assert_eq!(step_file_parts("Read some long description with spaces", None), None);
    }

    #[test]
    fn compact_cwd_shortens_deep_paths() {
        assert_eq!(compact_cwd("~/dev/projects/rust/Icebow"), "~/\u{2026}/rust/Icebow");
        assert_eq!(compact_cwd("~/Icebow"), "~/Icebow");
        assert_eq!(compact_cwd("/Users/rocky/code/rust/Icebow"), "/\u{2026}/rust/Icebow");
    }

    #[component]
    fn StepBench() -> impl IntoElement {
        let expanded = signal(false);
        let opened_file = signal(SharedString::default());
        let cmd_detail = StepDetail {
            id: "cmd-1".into(),
            status: StepStatus::Done,
            kind: Some(icebow_proto::StepKind::Command),
            computer: None,
            command: Some(r#"rg -n "state\.sqlite" crates/icebowd/src src"#.into()),
            cwd: Some("~/dev/projects/rust/Icebow".into()),
            output: Some("crates/icebowd/src/host/plugins/mod.rs\n6://! drains post-hooks from state.sqlite".into()),
            cut: false,
            exit_code: Some(0),
            file: None,
            subagent: None,
            prompt: None,
        };
        let file_detail = StepDetail {
            id: "file-1".into(),
            status: StepStatus::Done,
            file: Some(StepFile { path: "crates/icebowd/src/store/tests.rs".into(), lines: Some((560, 630)) }),
            ..StepDetail::default()
        };
        let cmd_detail_stored = stored(cmd_detail);
        let file_detail_stored = stored(file_detail);
        let content = move || {
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(step_row(
                    || SharedString::from("Find state.sqlite path usage"),
                    move || Some(cmd_detail_stored.get()),
                    SharedString::default,
                    false,
                    move || expanded.get(),
                    move || expanded.update(|open| *open = !*open),
                    move |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Read crates/icebowd/src/store/tests.rs"),
                    move || Some(file_detail_stored.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    move |going| {
                        if let Going::File(target) = going {
                            opened_file.set(target);
                        }
                    },
                ))
                .child(when(
                    move || !opened_file.get().is_empty(),
                    move || label(move || SharedString::from(format!("Opened {}", opened_file.get())), Type::Micro),
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn step_row_expands_command_output_and_clicks_file_chip() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<StepBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(460.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:/Find state.sqlite path usage/").unwrap();
        assert_eq!(app.screen().count("text:/drains post-hooks/").unwrap(), 0);

        app.press("label:/Find state.sqlite path usage. Show details/").unwrap();
        app.wait_for("text:/rg -n/").unwrap();
        app.wait_for("text:/drains post-hooks/").unwrap();

        app.press("label:/Find state.sqlite path usage. Hide details/").unwrap();
        assert_eq!(app.screen().count("text:/drains post-hooks/").unwrap(), 0);

        app.wait_for("text:/tests.rs/").unwrap();
        app.wait_for("text:/#L560-630/").unwrap();
        app.press("label:/Open tests.rs #L560-630/").unwrap();
        app.wait_for("text:Opened crates/icebowd/src/store/tests.rs#L560-L630").unwrap();
    }

    #[test]
    fn format_command_prompt_includes_remote_computer_and_compact_cwd() {
        let local = StepDetail {
            command: Some("git status".into()),
            cwd: Some("~/dev/projects/rust/Icebow".into()),
            ..StepDetail::default()
        };
        assert_eq!(format_command_prompt(&local).as_deref(), Some("~/\u{2026}/rust/Icebow $ git status"));

        let remote_no_cwd = StepDetail {
            computer: Some("ROCKYPC".into()),
            command: Some("Get-Content host.log".into()),
            ..StepDetail::default()
        };
        assert_eq!(format_command_prompt(&remote_no_cwd).as_deref(), Some("ROCKYPC $ Get-Content host.log"));

        let remote_with_cwd = StepDetail {
            computer: Some("ROCKYPC".into()),
            command: Some("cargo test".into()),
            cwd: Some("C:\\Users\\rocky\\Icebow".into()),
            ..StepDetail::default()
        };
        assert_eq!(
            format_command_prompt(&remote_with_cwd).as_deref(),
            Some("ROCKYPC \u{00b7} C:/\u{2026}/rocky/Icebow $ cargo test")
        );
    }

    #[component]
    fn RemoteStepBench() -> impl IntoElement {
        let expanded = signal(false);
        let remote_detail = stored(StepDetail {
            id: "job-7".into(),
            status: StepStatus::Failed,
            kind: Some(icebow_proto::StepKind::Command),
            computer: Some("ROCKYPC".into()),
            command: Some(r#"Get-Content "$env:USERPROFILE\.icebow\host.log" -Tail 100"#.into()),
            cwd: None,
            output: Some("File not found: host.log".into()),
            cut: false,
            exit_code: Some(1),
            file: None,
            subagent: None,
            prompt: None,
        });
        let content = move || {
            view().size_full().p_4().child(step_row(
                || SharedString::from("Inspect host logs"),
                move || Some(remote_detail.get()),
                SharedString::default,
                false,
                move || expanded.get(),
                move || expanded.update(|open| *open = !*open),
                move |_| {},
            ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn remote_step_row_hides_tail_exit_code_when_collapsed_and_shows_it_in_drawer() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<RemoteStepBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(320.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:ROCKYPC").unwrap();
        app.wait_for("text:Inspect host logs").unwrap();
        assert_eq!(app.screen().count("text:exit 1").unwrap(), 0);
        assert_eq!(app.screen().count("text:/File not found/").unwrap(), 0);

        app.press("label:/Inspect host logs on ROCKYPC, exit 1\\. Show details/").unwrap();
        app.wait_for("text:/ROCKYPC \\$ Get-Content/").unwrap();
        app.wait_for("text:/File not found: host.log/").unwrap();
        app.wait_for("text:Exited with code 1").unwrap();

        app.press("label:/Inspect host logs on ROCKYPC, exit 1\\. Hide details/").unwrap();
        assert_eq!(app.screen().count("text:/File not found/").unwrap(), 0);
        assert_eq!(app.screen().count("text:Exited with code 1").unwrap(), 0);
    }

    #[component]
    fn WrappedVideoStepBench() -> impl IntoElement {
        let video_detail = stored(StepDetail {
            id: "vid-1".into(),
            status: StepStatus::Done,
            file: Some(StepFile { path: "ScreenRecording_12-11-2026 08-21-09_1.mp4".into(), lines: None }),
            ..StepDetail::default()
        });
        let content = move || {
            view().w(px(340.0)).p_4().child(step_row(
                || SharedString::from("Read ScreenRecording_12-11-2026 08-21-09_1.mp4"),
                move || Some(video_detail.get()),
                SharedString::default,
                false,
                || false,
                || {},
                |_| {},
            ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn wrapped_video_file_step_aligns_dot_with_first_line_on_ios() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<WrappedVideoStepBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:/ScreenRecording_12-11-2026/")?;

        let dot = app.screen().layout("id:step-status-dot")?.ok_or("missing dot")?.bounds;
        let verb = app.screen().layout("text:/^Read$/")?.ok_or("missing Read verb")?.bounds;
        let dot_cy = dot.origin.y.0 + dot.size.height.0 / 2.0;
        let verb_cy = verb.origin.y.0 + verb.size.height.0 / 2.0;
        assert!(
            (dot_cy - verb_cy).abs() <= 1.5,
            "status dot must align vertically with Read on line 1: dot={dot:?}, verb={verb:?}"
        );
        Ok(())
    }

    #[component]
    fn ExpandableSpacingBench() -> impl IntoElement {
        let sub_a = stored(StepDetail {
            id: "sub-a".into(),
            status: StepStatus::Done,
            output: Some("brief a".into()),
            ..StepDetail::default()
        });
        let sub_b = stored(StepDetail {
            id: "sub-b".into(),
            status: StepStatus::Done,
            output: Some("brief b".into()),
            ..StepDetail::default()
        });
        let content = move || {
            view()
                .w(px(340.0))
                .p_4()
                .gap_1()
                .child(step_row(
                    || SharedString::from("Subagent \u{00b7} Settings Overflow Auditor"),
                    move || Some(sub_a.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Subagent \u{00b7} App-Wide Overflow Auditor"),
                    move || Some(sub_b.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn consecutive_expandable_steps_have_compact_spacing_on_ios() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<ExpandableSpacingBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:/Settings Overflow Auditor/")?;

        let first = app.screen().layout("text:/Settings Overflow Auditor/")?.ok_or("missing first")?.bounds;
        let second = app.screen().layout("text:/App-Wide Overflow Auditor/")?.ok_or("missing second")?.bounds;
        let pitch = second.origin.y.0 - first.origin.y.0;
        assert!(
            pitch <= 36.0,
            "consecutive expandable steps should not have a 44pt+ vertical gap: pitch={pitch}, first={first:?}, second={second:?}"
        );
        Ok(())
    }

    #[component]
    fn StepKindsBench() -> impl IntoElement {
        use icebow_proto::StepKind;
        let running = |id: &str, kind: StepKind| {
            stored(StepDetail { id: id.into(), status: StepStatus::Running, kind: Some(kind), ..StepDetail::default() })
        };
        let done = |id: &str, kind: StepKind| {
            stored(StepDetail { id: id.into(), status: StepStatus::Done, kind: Some(kind), ..StepDetail::default() })
        };
        let failed = stored(StepDetail {
            id: "f1".into(),
            status: StepStatus::Failed,
            kind: Some(StepKind::Command),
            exit_code: Some(2),
            ..StepDetail::default()
        });
        let r_think = running("r1", StepKind::Think);
        let r_cmd = running("r2", StepKind::Command);
        let r_search = running("r3", StepKind::Search);
        let r_read = running("r4", StepKind::Read);
        let r_edit = running("r5", StepKind::Edit);
        let r_web = running("r6", StepKind::Web);
        let r_tool = running("r7", StepKind::Tool);
        let r_sub = running("r8", StepKind::Subagent);
        let r_plan = running("r9", StepKind::Plan);
        let r_guard = running("r10", StepKind::Guardian);
        let r_other = running("r11", StepKind::Other);
        let d_tool = done("d1", StepKind::Tool);
        let d_guard = done("d2", StepKind::Guardian);
        let b_guard = stored(StepDetail {
            id: "f2".into(),
            status: StepStatus::Failed,
            kind: Some(StepKind::Guardian),
            ..StepDetail::default()
        });
        let content = move || {
            view()
                .w(px(360.0))
                .p_4()
                .gap_1()
                .child(step_row(
                    || SharedString::from("Thinking\u{2026}"),
                    move || Some(r_think.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Run cargo test"),
                    move || Some(r_cmd.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Search theme tokens"),
                    move || Some(r_search.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Read step.rs"),
                    move || Some(r_read.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Edit step.rs +10 -2"),
                    move || Some(r_edit.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Fetch nsh.dev docs"),
                    move || Some(r_web.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Used Docs from NSH"),
                    move || Some(r_tool.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Starting a subagent\u{2026}"),
                    move || Some(r_sub.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Writing a plan\u{2026}"),
                    move || Some(r_plan.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Guardian reviewing\u{2026}"),
                    move || Some(r_guard.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Guardian allowed: cargo test"),
                    move || Some(d_guard.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Guardian blocked: destructive command"),
                    move || Some(b_guard.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Compacting context\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Syncing repository to StudioMac\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Claiming it\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Updating PR watch\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Updating canvas\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Talking to another session\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Passed to \u{201c}Build\u{201d}: Check status"),
                    || None,
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Working\u{2026}"),
                    move || Some(r_other.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Used Docs from NSH (done)"),
                    move || Some(d_tool.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("Search all system sound APIs"),
                    move || Some(failed.get()),
                    SharedString::default,
                    false,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("You answered \"Yes\""),
                    || None,
                    SharedString::default,
                    true,
                    || false,
                    || {},
                    |_| {},
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn step_kinds_render_working_done_and_failed_icons_cleanly() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<StepKindsBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size::new(Points(420.0), Points(780.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:Thinking\u{2026}")?;
        app.wait_for("text:Guardian allowed: cargo test")?;
        app.wait_for("text:Guardian blocked: destructive command")?;
        app.wait_for("text:Talking to another session\u{2026}")?;
        app.wait_for("text:/Passed to/")?;
        app.wait_for("text:Working\u{2026}")?;
        app.wait_for("text:Used Docs from NSH (done)")?;
        app.wait_for("label:/Search all system sound APIs, exit 2\\. Show details/")?;
        assert_eq!(app.screen().count("text:exit 2")?, 0);
        app.wait_for("text:/You answered/")?;
        assert_eq!(app.screen().count("id:step-status-dot")?, 23);
        Ok(())
    }

    #[component]
    fn PromptMomentBench() -> impl IntoElement {
        let open_choice = signal(false);
        let open_qa = signal(false);
        let simple_detail = stored(StepDetail {
            id: "prompt:r1".into(),
            prompt: Some(Box::new(icebow_proto::StepPrompt {
                title: "npm install lru-cache".into(),
                what: None,
                choice: Some("Allow".into()),
                answers: Vec::new(),
                expired: false,
            })),
            ..StepDetail::default()
        });
        let choice_detail = stored(StepDetail {
            id: "prompt:pv1".into(),
            prompt: Some(Box::new(icebow_proto::StepPrompt {
                title: "Run JavaScript in live preview?".into(),
                what: Some("document.querySelector('h1').textContent".into()),
                choice: Some("Allow".into()),
                answers: Vec::new(),
                expired: false,
            })),
            ..StepDetail::default()
        });
        let qa_detail = stored(StepDetail {
            id: "prompt:q1".into(),
            prompt: Some(Box::new(icebow_proto::StepPrompt {
                title: String::new(),
                what: None,
                choice: None,
                answers: vec![
                    StepPromptAnswer {
                        header: "Database".into(),
                        question: "Which database should hold the tide tables?".into(),
                        answer: "SQLite, for now".into(),
                    },
                    StepPromptAnswer {
                        header: "Ports".into(),
                        question: "Which ports should it chart?".into(),
                        answer: "Whitby, Staithes".into(),
                    },
                ],
                expired: false,
            })),
            ..StepDetail::default()
        });
        let content = move || {
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(step_row(
                    || SharedString::from("You chose \u{201c}Allow\u{201d} \u{2014} npm install lru-cache"),
                    move || Some(simple_detail.get()),
                    SharedString::default,
                    true,
                    || false,
                    || {},
                    |_| {},
                ))
                .child(step_row(
                    || SharedString::from("You chose \u{201c}Allow\u{201d} \u{2014} Run JavaScript in live preview?"),
                    move || Some(choice_detail.get()),
                    SharedString::default,
                    true,
                    move || open_choice.get(),
                    move || open_choice.update(|open| *open = !*open),
                    |_| {},
                ))
                .child(step_row(
                    || {
                        SharedString::from(
                            "You answered Database: \u{201c}SQLite, for now\u{201d} and Ports: \u{201c}Whitby, Staithes\u{201d}",
                        )
                    },
                    move || Some(qa_detail.get()),
                    SharedString::default,
                    true,
                    move || open_qa.get(),
                    move || open_qa.update(|open| *open = !*open),
                    |_| {},
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn prompt_moment_row_expands_approval_body_and_multi_question_qa() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<PromptMomentBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size::new(Points(560.0), Points(520.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        app.wait_for("text:/You chose \u{201c}Allow\u{201d} \u{2014} npm install lru-cache/")?;
        app.wait_for("text:/Run JavaScript in live preview/")?;
        app.press("label:/Run JavaScript in live preview.*Show details/")?;
        app.wait_for("text:/document\\.querySelector\\('h1'\\)\\.textContent/")?;
        app.wait_for("label:Copy")?;

        app.press("label:/Database:.*Show details/")?;
        app.wait_for("text:Which database should hold the tide tables?")?;
        app.wait_for("text:Which ports should it chart?")?;
        app.wait_for("text:Whitby, Staithes")?;

        app.press("label:/Run JavaScript in live preview.*Hide details/")?;
        app.wait_for("label:/Run JavaScript in live preview.*Show details/")?;
        Ok(())
    }

    #[test]
    fn format_step_output_pretty_prints_minified_json_only_for_non_commands() {
        let tool = StepDetail {
            id: "t1".into(),
            kind: Some(StepKind::Tool),
            output: Some(r#"{"task_id":"bz26t37xq","ok":true}"#.into()),
            ..StepDetail::default()
        };
        assert_eq!(format_step_output(&tool), "{\n  \"ok\": true,\n  \"task_id\": \"bz26t37xq\"\n}");

        let cmd = StepDetail {
            id: "c1".into(),
            kind: Some(StepKind::Command),
            command: Some("echo '{\"a\":1}'".into()),
            output: Some(r#"{"a":1}"#.into()),
            ..StepDetail::default()
        };
        assert_eq!(format_step_output(&cmd), r#"{"a":1}"#);

        let multiline = StepDetail {
            id: "t2".into(),
            kind: Some(StepKind::Subagent),
            output: Some("{\n\"a\":1\n}".into()),
            ..StepDetail::default()
        };
        assert_eq!(format_step_output(&multiline), "{\n\"a\":1\n}");
    }
}
