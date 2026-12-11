//! Kind-specific timeline step icons and calm, UI-thread working animations.
//!
//! Each step resolves to a semantic [`StepGlyphKind`] from structured `StepDetail::kind` when
//! available, falling back to structured detail fields and text heuristics for persisted legacy
//! history and live `busy` labels. Completed and failed rows render zero active motions; only
//! currently running rows animate (and settle to a static `Ink::Live` glyph under reduced motion).

use alton_proto::{StepDetail, StepKind, StepStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::{Icon, icon, svg_layer},
    motion,
    status::tidal_drop,
    tokens::{self, Ink},
};

pub(super) const STEP_ICON_SLOT: f32 = 16.0;
const STEP_ICON_SIZE: f32 = 13.0;

const COMMAND_CHEVRON_SVG: &str = r#"<polyline points="4 17 10 11 4 5"/>"#;
const COMMAND_CURSOR_SVG: &str = r#"<line x1="12" x2="20" y1="19" y2="19"/>"#;
const EYE_OUTLINE_SVG: &str = r#"<path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/>"#;
const EYE_PUPIL_SVG: &str = r#"<circle cx="12" cy="12" r="3"/>"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::ui::session) enum StepGlyphKind {
    Think,
    Command,
    Search,
    Read,
    Edit,
    Web,
    Tool,
    Subagent,
    Plan,
    Moment,
    Other,
}

impl From<StepKind> for StepGlyphKind {
    fn from(kind: StepKind) -> Self {
        match kind {
            StepKind::Think => Self::Think,
            StepKind::Command => Self::Command,
            StepKind::Search => Self::Search,
            StepKind::Read => Self::Read,
            StepKind::Edit => Self::Edit,
            StepKind::Web => Self::Web,
            StepKind::Tool => Self::Tool,
            StepKind::Subagent => Self::Subagent,
            StepKind::Plan => Self::Plan,
            StepKind::Other => Self::Other,
        }
    }
}

impl StepGlyphKind {
    pub(super) fn resting_icon(self) -> Option<Icon> {
        match self {
            Self::Think => Some(Icon::Lightbulb),
            Self::Command => Some(Icon::Terminal),
            Self::Search => Some(Icon::Search),
            Self::Read => Some(Icon::Eye),
            Self::Edit => Some(Icon::Edit),
            Self::Web => Some(Icon::Globe),
            Self::Tool => Some(Icon::Plug),
            Self::Subagent => Some(Icon::Fork),
            Self::Plan => Some(Icon::Plan),
            Self::Moment => Some(Icon::Comment),
            Self::Other => None,
        }
    }
}

fn starts_with_parallel_running(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && text[digits..].starts_with(" running")
}

fn classify_file_verb(text: &str) -> Option<StepGlyphKind> {
    let first = text.split_whitespace().next()?;
    match first {
        "Read" | "View" | "Viewed" | "Analyzed" | "Analyze" | "Inspect" | "Inspecting" => Some(StepGlyphKind::Read),
        "Edit" | "Edited" | "Write" | "Wrote" | "Append" | "Create" | "Created" | "Update" | "Updated" | "Delete"
        | "Deleted" | "Move" | "Moved" | "Patch" => Some(StepGlyphKind::Edit),
        "Search" | "Find" | "Grep" | "Glob" | "List" => Some(StepGlyphKind::Search),
        _ => None,
    }
}

/// Resolves the semantic visual kind for a timeline step or live `busy` indicator.
pub(in crate::ui::session) fn classify_step(text: &str, detail: Option<&StepDetail>, is_moment: bool) -> StepGlyphKind {
    if is_moment {
        return StepGlyphKind::Moment;
    }
    if let Some(kind) = detail.and_then(|d| d.kind)
        && kind != StepKind::Other
    {
        return kind.into();
    }
    let trimmed = text.trim();
    if let Some(d) = detail {
        if d.subagent.is_some() {
            return StepGlyphKind::Subagent;
        }
        if d.file.is_some() {
            return classify_file_verb(trimmed).unwrap_or(StepGlyphKind::Read);
        }
        if d.command.is_some() || d.exit_code.is_some() || d.computer.is_some() {
            return StepGlyphKind::Command;
        }
    }
    classify_text(trimmed)
}

fn classify_text(text: &str) -> StepGlyphKind {
    if text.is_empty() {
        return StepGlyphKind::Other;
    }
    // Generic / fallback busy strings keep Alton's Tidal Drop.
    if text == "Working\u{2026}" || text == "Working" || text == "Working..." || text.starts_with("Compacting context")
    {
        return StepGlyphKind::Other;
    }

    // Think
    if text == "Thinking\u{2026}"
        || text == "Thinking"
        || text == "Thinking..."
        || text.starts_with("Thought ")
        || text.starts_with("Thinking ")
    {
        return StepGlyphKind::Think;
    }

    // Plan / to-dos (checked before Edit so "Writing a plan…" maps to Plan)
    if text.starts_with("Writing a plan")
        || text.starts_with("Plan ")
        || text.starts_with("Planning")
        || text.contains(" in progress \u{00b7} ")
    {
        return StepGlyphKind::Plan;
    }

    // Subagents / workflows / companion sessions / roles
    if text.starts_with("Starting a subagent")
        || text.starts_with("Starting a workflow")
        || text.starts_with("Checking on subagents")
        || text.starts_with("Checked on subagents")
        || text.starts_with("Stopped subagents")
        || text.starts_with("Subagent")
        || text.starts_with("Define subagent")
        || text.starts_with("Message subagent")
        || text.starts_with("Stop subagent")
        || text.starts_with("Wait for subagents")
        || text.starts_with("Workflow")
        || text.starts_with("Swarm")
        || text.starts_with("Start worker ")
        || text.starts_with("Stopped worker ")
        || text.starts_with("Checked on the swarm")
        || text.starts_with("Working in another session")
        || text.starts_with("Talking to another session")
        || text.starts_with("Waiting for another session")
        || text.starts_with("Checking right-side roles")
        || text.starts_with("Reading role ")
        || text.starts_with("Asking to configure a role")
        || (text.starts_with("Start ") && text.contains(" workers"))
    {
        return StepGlyphKind::Subagent;
    }

    // Web / fetch / live preview (checked before Read so "Inspecting preview DOM…" maps to Web)
    if text.starts_with("Fetching")
        || text.starts_with("Fetch ")
        || text.starts_with("Web ")
        || text.starts_with("Browse ")
        || text.starts_with("Opening live dev preview")
        || text.starts_with("Inspecting preview ")
        || text.starts_with("Reading preview ")
        || text.starts_with("Interacting with preview")
    {
        return StepGlyphKind::Web;
    }

    // Commands / terminals / remote execution
    if text.starts_with("Running a command")
        || text.starts_with("Managing remote command")
        || text.starts_with("Starting dev server")
        || text.starts_with("Stopping dev server")
        || text.starts_with("Looking at your terminals")
        || text.starts_with("Reading terminal output")
        || text.starts_with("Checked on a command")
        || text.starts_with("Stopped a command")
        || text.starts_with("Run ")
        || text.starts_with("Ran ")
        || text.starts_with("Ran:")
        || text.starts_with("Waiting for ")
        || starts_with_parallel_running(text)
    {
        return StepGlyphKind::Command;
    }

    // Search
    if text.starts_with("Searching")
        || text.starts_with("Looking at your computers")
        || text.starts_with("Checking available models")
    {
        return StepGlyphKind::Search;
    }

    // Read
    if text.starts_with("Reading\u{2026}")
        || text.starts_with("Reading...")
        || text.starts_with("Reading canvas")
        || text.starts_with("Reading CI logs")
    {
        return StepGlyphKind::Read;
    }

    // Edit / write / draw
    if text.starts_with("Editing")
        || text.starts_with("Writing\u{2026}")
        || text.starts_with("Writing...")
        || text.starts_with("Writing a file")
        || text.starts_with("Deleting a file")
        || text.starts_with("Moving a file")
        || text.starts_with("Drawing\u{2026}")
        || text.starts_with("Updating canvas")
    {
        return StepGlyphKind::Edit;
    }

    // MCP / plugins / Alton integrations
    if text.starts_with("MCP Tool ")
        || text.starts_with("mcp__")
        || text.starts_with("Used ")
        || text.starts_with("Opening canvas")
        || text.starts_with("Linking GitHub ")
        || text.starts_with("Updating PR watch")
        || text.starts_with("Asking for GitHub approval")
        || text.starts_with("Claiming it")
        || text.starts_with("Letting it go")
        || text.starts_with("Asking you to allow it")
        || text.starts_with("Proposing plugin")
    {
        return StepGlyphKind::Tool;
    }

    classify_file_verb(text).unwrap_or(StepGlyphKind::Other)
}

fn static_glyph(kind: StepGlyphKind, color: impl Fn() -> AdaptiveColor + Copy + 'static) -> AnyElement {
    match kind.resting_icon() {
        Some(glyph) => view()
            .size(px(STEP_ICON_SLOT))
            .items_center()
            .justify_center()
            .text_color(color)
            .child(icon(glyph, STEP_ICON_SIZE))
            .into_element(),
        None => view().size(px(5.0)).rounded_full().bg(color).into_element(),
    }
}

fn running_glyph(kind: StepGlyphKind) -> AnyElement {
    if kind == StepGlyphKind::Other {
        return tidal_drop(Ink::Live).into_element();
    }
    if reduce_motion() {
        return static_glyph(kind, || tokens::ink(Ink::Live));
    }

    match kind {
        StepGlyphKind::Think => {
            let glow = motion();
            let bulb = motion();
            let _ = glow.play(motion::step_think_glow());
            let _ = bulb.play(motion::step_think_bulb());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .absolute()
                        .top(px(2.5))
                        .size(px(7.5))
                        .rounded_full()
                        .bg(|| tokens::ink(Ink::Live))
                        .bind_motion(&glow),
                )
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(|| tokens::ink(Ink::Live))
                        .bind_motion(&bulb)
                        .child(icon(Icon::Lightbulb, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Command => {
            let cursor = motion();
            let _ = cursor.play(motion::step_command_cursor());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .child(svg_layer(COMMAND_CHEVRON_SVG, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&cursor)
                        .child(svg_layer(COMMAND_CURSOR_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Search => {
            let scan = motion();
            let _ = scan.play(motion::step_search_scan());
            view()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .bind_motion(&scan)
                .child(icon(Icon::Search, STEP_ICON_SIZE))
                .into_element()
        }
        StepGlyphKind::Read => {
            let pupil = motion();
            let _ = pupil.play(motion::step_read_pupil());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .child(svg_layer(EYE_OUTLINE_SVG, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&pupil)
                        .child(svg_layer(EYE_PUPIL_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Edit => {
            let stroke = motion();
            let _ = stroke.play(motion::step_edit_write());
            view()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .bind_motion(&stroke)
                .child(icon(Icon::Edit, STEP_ICON_SIZE))
                .into_element()
        }
        StepGlyphKind::Web => {
            let halo = motion();
            let globe = motion();
            let _ = halo.play(motion::step_halo_pulse());
            let _ = globe.play(motion::step_gentle_breath(1800.0));
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .child(view().absolute().size(px(13.0)).rounded_full().bg(|| tokens::ink(Ink::Live)).bind_motion(&halo))
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(|| tokens::ink(Ink::Live))
                        .bind_motion(&globe)
                        .child(icon(Icon::Globe, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Tool => {
            let halo = motion();
            let plug = motion();
            let _ = halo.play(motion::step_halo_pulse());
            let _ = plug.play(motion::step_tool_pulse());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .child(view().absolute().size(px(12.0)).rounded_full().bg(|| tokens::ink(Ink::Live)).bind_motion(&halo))
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(|| tokens::ink(Ink::Live))
                        .bind_motion(&plug)
                        .child(icon(Icon::Plug, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Subagent => {
            let pulse = motion();
            let _ = pulse.play(motion::step_gentle_breath(1500.0));
            view()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .bind_motion(&pulse)
                .child(icon(Icon::Fork, STEP_ICON_SIZE))
                .into_element()
        }
        StepGlyphKind::Plan => {
            let pulse = motion();
            let _ = pulse.play(motion::step_gentle_breath(1600.0));
            view()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(|| tokens::ink(Ink::Live))
                .bind_motion(&pulse)
                .child(icon(Icon::Plan, STEP_ICON_SIZE))
                .into_element()
        }
        StepGlyphKind::Moment => static_glyph(kind, || tokens::ink(Ink::Live)),
        StepGlyphKind::Other => tidal_drop(Ink::Live).into_element(),
    }
}

/// Renders the left-gutter icon for a timeline step or live working indicator.
///
/// Memoizes `(kind, status)` so unrelated reactive updates (like the 1s elapsed timer in `going()`)
/// never recreate or restart an active running animation.
pub(in crate::ui::session) fn step_glyph(
    kind: impl Fn() -> StepGlyphKind + Copy + 'static,
    status: impl Fn() -> StepStatus + Copy + 'static,
    line_height: f32,
) -> View {
    let state = computed(move || (kind(), status()));
    view()
        .w(px(STEP_ICON_SLOT))
        .h(px(line_height))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .accessibility_elements_hidden(true)
        .test_id("step-status-dot")
        .child(dynamic(move || {
            let (kind, status) = state.get();
            untracked(|| match status {
                StepStatus::Running => running_glyph(kind),
                StepStatus::Failed => static_glyph(kind, || theme().destructive),
                StepStatus::Done | StepStatus::Unknown => static_glyph(kind, move || {
                    if kind == StepGlyphKind::Other { theme().border } else { theme().muted_foreground.opacity(0.75) }
                }),
            })
        }))
}

#[cfg(test)]
mod tests {
    use alton_proto::{StepFile, StepSubagent};

    use super::*;

    #[test]
    fn structured_kind_takes_precedence_over_text_heuristics() {
        let detail = StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() };
        assert_eq!(classify_step("Read Docs from NSH", Some(&detail), false), StepGlyphKind::Tool);
    }

    #[test]
    fn moment_always_classifies_as_moment() {
        assert_eq!(classify_step("You answered \"Only Option\"", None, true), StepGlyphKind::Moment);
    }

    #[test]
    fn legacy_structured_details_infer_kind_without_explicit_field() {
        let read_file = StepDetail {
            file: Some(StepFile { path: "src/main.rs".into(), lines: Some((1, 20)) }),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("Read src/main.rs", Some(&read_file), false), StepGlyphKind::Read);
        assert_eq!(classify_step("Edit src/main.rs +4 -1", Some(&read_file), false), StepGlyphKind::Edit);

        let cmd = StepDetail { command: Some("rg foo src".into()), ..StepDetail::default() };
        assert_eq!(classify_step("Search all system sound APIs", Some(&cmd), false), StepGlyphKind::Command);

        let sub = StepDetail {
            subagent: Some(Box::new(StepSubagent { role: "Auditor".into(), ..StepSubagent::default() })),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("Auditor", Some(&sub), false), StepGlyphKind::Subagent);
    }

    #[test]
    fn live_busy_labels_map_to_distinct_working_icons() {
        assert_eq!(classify_step("Thinking\u{2026}", None, false), StepGlyphKind::Think);
        assert_eq!(classify_step("Running a command\u{2026}", None, false), StepGlyphKind::Command);
        assert_eq!(classify_step("2 running \u{00b7} cargo test", None, false), StepGlyphKind::Command);
        assert_eq!(classify_step("Searching\u{2026}", None, false), StepGlyphKind::Search);
        assert_eq!(classify_step("Searching tools\u{2026}", None, false), StepGlyphKind::Search);
        assert_eq!(classify_step("Reading\u{2026}", None, false), StepGlyphKind::Read);
        assert_eq!(classify_step("Editing\u{2026}", None, false), StepGlyphKind::Edit);
        assert_eq!(classify_step("Writing\u{2026}", None, false), StepGlyphKind::Edit);
        assert_eq!(classify_step("Writing a plan\u{2026}", None, false), StepGlyphKind::Plan);
        assert_eq!(classify_step("Fetching\u{2026}", None, false), StepGlyphKind::Web);
        assert_eq!(classify_step("Inspecting preview DOM\u{2026}", None, false), StepGlyphKind::Web);
        assert_eq!(classify_step("Used Docs from NSH", None, false), StepGlyphKind::Tool);
        assert_eq!(classify_step("Starting a subagent\u{2026}", None, false), StepGlyphKind::Subagent);
        assert_eq!(classify_step("Working\u{2026}", None, false), StepGlyphKind::Other);
    }

    #[test]
    fn split_layer_svg_parts_draw_cleanly() {
        for body in [COMMAND_CHEVRON_SVG, COMMAND_CURSOR_SVG, EYE_OUTLINE_SVG, EYE_PUPIL_SVG] {
            let markup = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
            );
            let drawing = nsh_core::svg::drawing(&markup).expect("valid split-layer SVG");
            assert!(!drawing.ops.is_empty());
        }
    }
}
