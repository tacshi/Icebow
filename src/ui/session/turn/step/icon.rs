//! Kind-specific timeline step icons and calm, UI-thread working animations.
//!
//! Each step resolves to a semantic [`StepGlyphKind`] from structured `StepDetail::kind` when
//! available, falling back to structured detail fields and text heuristics for persisted legacy
//! history and live `busy` labels. Completed and failed rows render zero active motions; only
//! currently running rows animate (and settle to a static `Ink::Live` glyph under reduced motion).

use icebow_proto::{StepDetail, StepKind, StepStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::{Icon, crossed_icon, icon, svg_layer},
    motion,
    status::blinking_terminal,
    tokens::{self, Ink},
};

pub(in crate::ui::session) const STEP_ICON_SLOT: f32 = 16.0;
const STEP_ICON_SIZE: f32 = 13.0;

const EYE_OUTLINE_SVG: &str = r#"<path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/>"#;
const EYE_PUPIL_SVG: &str = r#"<circle cx="12" cy="12" r="3"/>"#;

// S1: Guardian shield outline + internal scan bar
const SHIELD_OUTLINE_SVG: &str = r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#;
const SHIELD_SCAN_SVG: &str = r#"<line x1="7.5" y1="12" x2="16.5" y2="12"/>"#;

// A1: Compaction inward-squeezing diagonal arrows (split Icon::Shrink)
const SHRINK_TR_SVG: &str = r#"<path d="M20 10h-6V4"/><path d="m14 10 7-7"/>"#;
const SHRINK_BL_SVG: &str = r#"<path d="M4 14h6v6"/><path d="m3 21 7-7"/>"#;

// A3: Claim / Lock split layers (split Icon::Lock)
const LOCK_BODY_SVG: &str = r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2"/>"#;
const LOCK_SHACKLE_SVG: &str = r#"<path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#;

// A4: GitHub / PR split layers (split Icon::PullRequest)
const PR_STEM_SVG: &str =
    r#"<circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7"/><line x1="6" x2="6" y1="9" y2="21"/>"#;
const PR_NODE_SVG: &str = r#"<circle cx="18" cy="18" r="3"/>"#;

// A5: Subagent / Swarm split layers (split Icon::Subagents)
const SUBAGENT_HEAD_SVG: &str = r#"<path d="M10 7V3.5H7"/><rect width="14" height="10.5" x="3" y="7" rx="2"/>"#;
const SUBAGENT_EYES_SVG: &str = r#"<path d="M7.5 11.25v2"/><path d="M12.5 11.25v2"/>"#;
const SUBAGENT_BEHIND_SVG: &str = r#"<path d="M21 11v7.5a2.5 2.5 0 0 1-2.5 2.5H8"/>"#;

// A6: Plan / Checklist split layers (split Icon::Plan)
const PLAN_FRAME_SVG: &str = r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>"#;
const PLAN_ROW_1_SVG: &str = r#"<path d="M12 11h4"/><path d="M8 11h.01"/>"#;
const PLAN_ROW_2_SVG: &str = r#"<path d="M12 16h4"/><path d="M8 16h.01"/>"#;

// Inter-session relay / handoff split layers (split Icon::MessageForward)
const RELAY_BUBBLE_SVG: &str = r#"<path d="M21 12v3a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h7"/>"#;
const RELAY_ARROW_SVG: &str = r#"<path d="M15 3h6v6"/><path d="m13 11 8-8"/>"#;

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
    Guardian,
    Compact,
    Remote,
    Lock,
    GitHub,
    Canvas,
    Relay,
    Moment,
    Comment,
    Automation,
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
            StepKind::Guardian => Self::Guardian,
            StepKind::Comment => Self::Comment,
            StepKind::Automation => Self::Automation,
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
            Self::Subagent => Some(Icon::Subagents),
            Self::Plan => Some(Icon::Plan),
            Self::Guardian => Some(Icon::Shield),
            Self::Compact => Some(Icon::Shrink),
            Self::Remote => Some(Icon::Computer),
            Self::Lock => Some(Icon::Lock),
            Self::GitHub => Some(Icon::PullRequest),
            Self::Canvas => Some(Icon::Canvas),
            Self::Relay => Some(Icon::MessageForward),
            Self::Moment | Self::Comment => Some(Icon::Comment),
            Self::Automation => Some(Icon::Refresh),
            Self::Other => None,
        }
    }

    /// How a failed step of this kind is drawn: a glyph of its own where the kind has a natural
    /// failed form, or else its resting glyph crossed, so failure never rests on color alone.
    pub(super) fn failed_look(self) -> FailedLook {
        match self {
            Self::Guardian => FailedLook::Own(Icon::ShieldBlocked),
            Self::Command => FailedLook::Own(Icon::TerminalFailed),
            Self::Search => FailedLook::Own(Icon::SearchFailed),
            other => other.resting_icon().map_or(FailedLook::Own(Icon::Close), FailedLook::Crossed),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FailedLook {
    Own(Icon),
    Crossed(Icon),
}

/// Returns whether `text` represents a blocked Guardian or read-only verdict (used to render the
/// destructive `Icon::ShieldBlocked` state even for legacy persisted rows without `StepStatus::Failed`).
pub(in crate::ui::session) fn is_blocked_guardian(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("Guardian blocked:") || trimmed.starts_with("Read-only blocked:")
}

fn starts_with_parallel_running(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && text[digits..].starts_with(" running")
}

fn is_session_relay_text(text: &str) -> bool {
    text.starts_with("Passed to ")
        || text.starts_with("Started a session:")
        || text.starts_with("Started a session on ")
        || text.starts_with("Started a new team:")
        || text.starts_with("Started a new team on ")
        || text.starts_with("Talking to another session")
        || text.starts_with("Working in another session")
        || text.starts_with("Waiting for another session")
        || text.starts_with("Could not start a session")
        || text.starts_with("Could not message another session")
        || text.starts_with("Could not wait for another session")
        || text.starts_with("The new session finished:")
        || (text.starts_with("Asked ") && !text.starts_with("Asked by ") && text.contains(": "))
        || (text.starts_with('\u{201c}') && text.contains(" finished: "))
        || text
            .split_once(" finished: ")
            .is_some_and(|(who, _)| !who.is_empty() && !who.contains(':') && who.split_whitespace().count() <= 6)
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

/// Returns whether `text` is a Guardian review label (such as Codex's `Guardian Review` tool call).
fn is_guardian_review_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.eq_ignore_ascii_case("Guardian Review")
        || trimmed
            .strip_prefix("Guardian Review")
            .or_else(|| trimmed.strip_prefix("Guardian review"))
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' ') || rest.starts_with('\u{2026}'))
}

fn is_guardian_review_step(text: &str, detail: Option<&StepDetail>) -> bool {
    detail.is_some_and(|d| d.id.starts_with("guardian_assessment")) || is_guardian_review_text(text)
}

fn is_claim_text(text: &str) -> bool {
    text.starts_with("Claiming ")
        || text.starts_with("Claimed ")
        || text.starts_with("Released ")
        || text.starts_with("Letting it go")
        || text.starts_with("Could not claim resource")
        || text.starts_with("Could not release claim")
        || (text.starts_with("Waiting for ") && text.contains(", held by "))
        || text == "MCP Tool claim"
        || text == "MCP Tool release_claim"
        || text == "mcp__icebow__claim"
        || text == "mcp__icebow__release_claim"
}

/// Resolves the semantic visual kind for a Glance tile's live activity line using an optional
/// pre-inferred [`StepKind`] and falling back to text heuristics.
pub(in crate::ui::session) fn classify_doing(text: &str, kind: Option<StepKind>) -> StepGlyphKind {
    let trimmed = text.trim();
    let subject = trimmed.strip_prefix("Waiting on ").map(str::trim).filter(|s| !s.is_empty()).unwrap_or(trimmed);
    if let Some(kind) = kind
        && kind != StepKind::Other
    {
        if kind == StepKind::Think && is_guardian_review_text(subject) {
            return StepGlyphKind::Guardian;
        }
        if kind == StepKind::Tool && is_claim_text(subject) {
            return StepGlyphKind::Lock;
        }
        return kind.into();
    }
    classify_text(subject)
}

/// Resolves the semantic visual kind for a timeline step or live `busy` indicator.
pub(in crate::ui::session) fn classify_step(text: &str, detail: Option<&StepDetail>, is_moment: bool) -> StepGlyphKind {
    if is_moment {
        return detail.and_then(|d| d.kind).map_or(StepGlyphKind::Moment, Into::into);
    }
    let trimmed = text.trim();
    let subject = trimmed.strip_prefix("Waiting on ").map(str::trim).filter(|s| !s.is_empty()).unwrap_or(trimmed);
    if let Some(kind) = detail.and_then(|d| d.kind)
        && kind != StepKind::Other
    {
        // Codex reports its Guardian Review assessment tool call with ACP `kind: "think"`.
        // Reclassify persisted or legacy-daemon Guardian Review steps so they render the shield.
        if kind == StepKind::Think && is_guardian_review_step(subject, detail) {
            return StepGlyphKind::Guardian;
        }
        if kind == StepKind::Tool && is_claim_text(subject) {
            return StepGlyphKind::Lock;
        }
        return kind.into();
    }
    if detail.is_some_and(|d| d.id.starts_with("guardian_assessment")) {
        return StepGlyphKind::Guardian;
    }
    if let Some(d) = detail {
        if d.subagent.is_some() {
            return StepGlyphKind::Subagent;
        }
        if d.file.is_some() {
            return classify_file_verb(subject).unwrap_or(StepGlyphKind::Read);
        }
        if d.command.is_some() || d.exit_code.is_some() || d.computer.is_some() {
            return StepGlyphKind::Command;
        }
    }
    let classified = classify_text(subject);
    if classified == StepGlyphKind::Other && detail.is_some_and(|d| d.tool.is_some()) {
        return StepGlyphKind::Tool;
    }
    classified
}

fn classify_text(text: &str) -> StepGlyphKind {
    if text.is_empty() {
        return StepGlyphKind::Other;
    }
    // Generic fallback busy strings render the three-dot Working cadence (W3).
    if text == "Working\u{2026}" || text == "Working" || text == "Working..." {
        return StepGlyphKind::Other;
    }

    // Compaction (A1)
    if text.starts_with("Compacting context") || text.starts_with("Compacted") || text.starts_with("Compaction ") {
        return StepGlyphKind::Compact;
    }

    // Guardian & read-only permission verdicts / live reviews (S1)
    if text.starts_with("Guardian allowed:")
        || text.starts_with("Guardian blocked:")
        || text.starts_with("Guardian reviewing")
        || is_guardian_review_text(text)
        || text.starts_with("Read-only allowed:")
        || text.starts_with("Read-only blocked:")
    {
        return StepGlyphKind::Guardian;
    }

    // Remote host connection / repository sync (A2)
    if text.starts_with("Connecting to ")
        || text.starts_with("Syncing repository to ")
        || text.starts_with("Checked your computers")
        || text.starts_with("Could not check your computers")
    {
        return StepGlyphKind::Remote;
    }

    // Resource claim / lock (A3; checked before generic "Waiting for " -> Command)
    if is_claim_text(text) {
        return StepGlyphKind::Lock;
    }

    // GitHub PR / issue / watch / approval / connected forges (A4)
    if text.starts_with("Linking GitHub ")
        || text.starts_with("Linked GitHub ")
        || text.starts_with("Could not link GitHub ")
        || text.starts_with("Updating PR watch")
        || text.starts_with("Updated PR watch")
        || text.starts_with("Stopped PR watch")
        || text.starts_with("Could not update PR watch")
        || text.starts_with("Asking for GitHub approval")
        || text.starts_with("Could not ask for GitHub approval")
        || text.starts_with("Checked connected forges")
        || text.starts_with("Listed forge repositories")
        || text.starts_with("Listed pull requests")
        || text.starts_with("Listed issues")
        || text.starts_with("Read pull request")
        || text.starts_with("Read issue")
        || text.starts_with("Read connected forges")
        || text.starts_with("Could not read connected forges")
    {
        return StepGlyphKind::GitHub;
    }

    // Stage Canvas (A8; checked before Read/Edit so "Reading canvas…" / "Updating canvas…" map here)
    if text.starts_with("Opening canvas")
        || text.starts_with("Updating canvas")
        || text.starts_with("Reading canvas")
        || text.starts_with("Updated canvas")
        || text.starts_with("Read canvas")
        || text.starts_with("Could not open canvas")
        || text.starts_with("Could not update canvas")
        || text.starts_with("Could not read canvas")
    {
        return StepGlyphKind::Canvas;
    }

    // Inter-session relay / handoff (message_session / start_session / wait_for_session)
    if is_session_relay_text(text) {
        return StepGlyphKind::Relay;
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
        || text.starts_with("Searching web")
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
        || text.starts_with("Stop background")
        || text.starts_with("Stop task")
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
        || text.starts_with("Reading CI logs")
        || text.starts_with("Loading skill")
        || text.starts_with("Load skill")
        || text.starts_with("Loaded skill")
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
    {
        return StepGlyphKind::Edit;
    }

    // MCP / plugins / Icebow integrations
    if text.starts_with("MCP Tool ")
        || text.starts_with("mcp__")
        || text.starts_with("Used ")
        || text.starts_with("Asking you to allow it")
        || text.starts_with("Proposing plugin")
    {
        return StepGlyphKind::Tool;
    }

    classify_file_verb(text).unwrap_or(StepGlyphKind::Other)
}

fn static_icon(glyph: Option<Icon>, color: impl Fn() -> AdaptiveColor + Copy + 'static) -> AnyElement {
    match glyph {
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

fn static_glyph(kind: StepGlyphKind, color: impl Fn() -> AdaptiveColor + Copy + 'static) -> AnyElement {
    static_icon(kind.resting_icon(), color)
}

fn failed_glyph(kind: StepGlyphKind, color: impl Fn() -> AdaptiveColor + Copy + 'static) -> AnyElement {
    match kind.failed_look() {
        FailedLook::Own(glyph) => static_icon(Some(glyph), color),
        FailedLook::Crossed(glyph) => view()
            .size(px(STEP_ICON_SLOT))
            .items_center()
            .justify_center()
            .text_color(color)
            .child(crossed_icon(glyph, STEP_ICON_SIZE))
            .into_element(),
    }
}

/// W3 — Three-Dot Cadence: three crisp live dots in a calm horizontal wave on generic `Working…`
/// rows. Settles to three still graduated dots under reduced motion.
fn working_dots(ink: Ink) -> AnyElement {
    let dot_size = 2.6;
    if reduce_motion() {
        return view()
            .size(px(STEP_ICON_SLOT))
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(2.0))
            .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink).opacity(0.45)))
            .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink).opacity(0.75)))
            .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink)))
            .into_element();
    }

    let d1 = motion();
    let d2 = motion();
    let d3 = motion();
    let _ = d1.play(motion::step_working_dot(0.0));
    let _ = d2.play(motion::step_working_dot(180.0));
    let _ = d3.play(motion::step_working_dot(360.0));
    view()
        .size(px(STEP_ICON_SLOT))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink)).bind_motion(&d1))
        .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink)).bind_motion(&d2))
        .child(view().size(px(dot_size)).rounded_full().bg(move || tokens::ink(ink)).bind_motion(&d3))
        .into_element()
}

/// A1 — Compacting Context Inward Squeeze: split `Icon::Shrink` whose opposing diagonal arrows
/// compress gently inward. Shared by both the timeline compaction divider and live `Compacting…` rows.
pub(in crate::ui::session) fn compacting_glyph(size: f32) -> AnyElement {
    let slot = size.max(12.0);
    if reduce_motion() {
        return view()
            .size(px(slot))
            .items_center()
            .justify_center()
            .text_color(crate::ui::paint::LIVE)
            .child(icon(Icon::Shrink, size))
            .into_element();
    }

    let tr = motion();
    let bl = motion();
    let _ = tr.play(motion::step_compact_arrow(1.0, -1.0));
    let _ = bl.play(motion::step_compact_arrow(-1.0, 1.0));
    view()
        .relative()
        .size(px(slot))
        .items_center()
        .justify_center()
        .text_color(crate::ui::paint::LIVE)
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bind_motion(&tr)
                .child(svg_layer(SHRINK_TR_SVG, size)),
        )
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bind_motion(&bl)
                .child(svg_layer(SHRINK_BL_SVG, size)),
        )
        .into_element()
}

pub(in crate::ui::session) fn running_glyph(kind: StepGlyphKind) -> AnyElement {
    if kind == StepGlyphKind::Other {
        return working_dots(Ink::Live);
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
                        .bg(crate::ui::paint::LIVE)
                        .bind_motion(&glow),
                )
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(crate::ui::paint::LIVE)
                        .bind_motion(&bulb)
                        .child(icon(Icon::Lightbulb, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Command => view()
            .size(px(STEP_ICON_SLOT))
            .items_center()
            .justify_center()
            .child(blinking_terminal(Ink::Live, STEP_ICON_SIZE))
            .into_element(),
        StepGlyphKind::Search => {
            let scan = motion();
            let _ = scan.play(motion::step_search_scan());
            view()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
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
                .text_color(crate::ui::paint::LIVE)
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
                .text_color(crate::ui::paint::LIVE)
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
                .child(view().absolute().size(px(13.0)).rounded_full().bg(crate::ui::paint::LIVE).bind_motion(&halo))
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(crate::ui::paint::LIVE)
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
                .child(view().absolute().size(px(12.0)).rounded_full().bg(crate::ui::paint::LIVE).bind_motion(&halo))
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .text_color(crate::ui::paint::LIVE)
                        .bind_motion(&plug)
                        .child(icon(Icon::Plug, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // A5: Subagent / Swarm — the front agent's eyes and the agent behind it light in turn
        StepGlyphKind::Subagent => {
            let eyes = motion();
            let behind = motion();
            let _ = eyes.play(motion::step_subagent_turn(false));
            let _ = behind.play(motion::step_subagent_turn(true));
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(svg_layer(SUBAGENT_HEAD_SVG, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&eyes)
                        .child(svg_layer(SUBAGENT_EYES_SVG, STEP_ICON_SIZE)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&behind)
                        .child(svg_layer(SUBAGENT_BEHIND_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // A6: Plan / Checklist — sequential cascade down the clipboard lines
        StepGlyphKind::Plan => {
            let row1 = motion();
            let row2 = motion();
            let _ = row1.play(motion::step_plan_row(false));
            let _ = row2.play(motion::step_plan_row(true));
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(svg_layer(PLAN_FRAME_SVG, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&row1)
                        .child(svg_layer(PLAN_ROW_1_SVG, STEP_ICON_SIZE)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&row2)
                        .child(svg_layer(PLAN_ROW_2_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // S1: Guardian Shield Scan — breathing shield outline + vertical internal scan bar
        StepGlyphKind::Guardian => {
            let shell = motion();
            let scan = motion();
            let _ = shell.play(motion::step_shield_shell());
            let _ = scan.play(motion::step_shield_scan());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(
                    view()
                        .size(px(STEP_ICON_SLOT))
                        .items_center()
                        .justify_center()
                        .bind_motion(&shell)
                        .child(svg_layer(SHIELD_OUTLINE_SVG, STEP_ICON_SIZE)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&scan)
                        .child(svg_layer(SHIELD_SCAN_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // A1: Compacting Context — inward opposing arrows
        StepGlyphKind::Compact => view()
            .size(px(STEP_ICON_SLOT))
            .items_center()
            .justify_center()
            .child(compacting_glyph(STEP_ICON_SIZE))
            .into_element(),
        // A2: Remote Host / Sync — monitor outline with pulsing live screen core + ping halo
        StepGlyphKind::Remote => {
            let dot = motion();
            let halo = motion();
            let _ = dot.play(motion::step_remote_dot());
            let _ = halo.play(motion::step_remote_halo());
            let pad = (STEP_ICON_SLOT - STEP_ICON_SIZE) / 2.0;
            let cx = pad + STEP_ICON_SIZE * 0.5;
            let cy = pad + STEP_ICON_SIZE * (10.0 / 24.0);
            let dot_d = 2.6;
            let halo_d = 3.2;
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(icon(Icon::Computer, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .left(px(cx - halo_d / 2.0))
                        .top(px(cy - halo_d / 2.0))
                        .size(px(halo_d))
                        .rounded_full()
                        .bg(crate::ui::paint::LIVE)
                        .bind_motion(&halo),
                )
                .child(
                    view()
                        .absolute()
                        .left(px(cx - dot_d / 2.0))
                        .top(px(cy - dot_d / 2.0))
                        .size(px(dot_d))
                        .rounded_full()
                        .bg(crate::ui::paint::LIVE)
                        .bind_motion(&dot),
                )
                .into_element()
        }
        // A3: Resource Claim — padlock with gently lifting & seating shackle
        StepGlyphKind::Lock => {
            let shackle = motion();
            let body = motion();
            let _ = shackle.play(motion::step_lock_shackle());
            let _ = body.play(motion::step_lock_body());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&shackle)
                        .child(svg_layer(LOCK_SHACKLE_SVG, STEP_ICON_SIZE)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&body)
                        .child(svg_layer(LOCK_BODY_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // A4: GitHub / PR — stem + pulsing incoming branch node + ripple ring
        StepGlyphKind::GitHub => {
            let node = motion();
            let ring = motion();
            let _ = node.play(motion::step_github_node());
            let _ = ring.play(motion::step_github_ring());
            let pad = (STEP_ICON_SLOT - STEP_ICON_SIZE) / 2.0;
            let ring_d = 4.0;
            let nx = pad + STEP_ICON_SIZE * (18.0 / 24.0) - ring_d / 2.0;
            let ny = pad + STEP_ICON_SIZE * (18.0 / 24.0) - ring_d / 2.0;
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(
                    view()
                        .absolute()
                        .left(px(nx))
                        .top(px(ny))
                        .size(px(ring_d))
                        .rounded_full()
                        .bg(crate::ui::paint::LIVE)
                        .bind_motion(&ring),
                )
                .child(svg_layer(PR_STEM_SVG, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&node)
                        .child(svg_layer(PR_NODE_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        // A8: Stage Canvas — frame with gently pulsing inner viewport bar
        StepGlyphKind::Canvas => {
            let inner = motion();
            let _ = inner.play(motion::step_canvas_inner());
            let pad = (STEP_ICON_SLOT - STEP_ICON_SIZE) / 2.0;
            let bar_w = 5.6;
            let bar_h = 1.4;
            let bx = pad + (STEP_ICON_SIZE - bar_w) / 2.0;
            let by = pad + STEP_ICON_SIZE * (14.5 / 24.0) - bar_h / 2.0;
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(icon(Icon::Canvas, STEP_ICON_SIZE))
                .child(
                    view()
                        .absolute()
                        .left(px(bx))
                        .top(px(by))
                        .w(px(bar_w))
                        .h(px(bar_h))
                        .rounded_full()
                        .bg(crate::ui::paint::LIVE)
                        .bind_motion(&inner),
                )
                .into_element()
        }
        // Inter-session relay — quiet bubble breath + diagonal outgoing handoff arrow
        StepGlyphKind::Relay => {
            let bubble = motion();
            let arrow = motion();
            let _ = bubble.play(motion::step_relay_bubble());
            let _ = arrow.play(motion::step_relay_arrow());
            view()
                .relative()
                .size(px(STEP_ICON_SLOT))
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::LIVE)
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&bubble)
                        .child(svg_layer(RELAY_BUBBLE_SVG, STEP_ICON_SIZE)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .bind_motion(&arrow)
                        .child(svg_layer(RELAY_ARROW_SVG, STEP_ICON_SIZE)),
                )
                .into_element()
        }
        StepGlyphKind::Moment | StepGlyphKind::Comment | StepGlyphKind::Automation => {
            static_glyph(kind, || tokens::ink(Ink::Live))
        }
        StepGlyphKind::Other => working_dots(Ink::Live),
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
                StepStatus::Failed => failed_glyph(kind, || theme().destructive),
                StepStatus::Done | StepStatus::Unknown => static_glyph(kind, move || {
                    if kind == StepGlyphKind::Other { theme().border } else { theme().muted_foreground.opacity(0.75) }
                }),
            })
        }))
}

#[cfg(test)]
mod tests {
    use icebow_proto::{StepFile, StepSubagent};

    use super::*;

    #[test]
    fn structured_kind_takes_precedence_over_text_heuristics() {
        let detail = StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() };
        assert_eq!(classify_step("Read Docs from NSH", Some(&detail), false), StepGlyphKind::Tool);
        assert_eq!(classify_doing("Read Docs from NSH", Some(StepKind::Tool)), StepGlyphKind::Tool);
        assert_eq!(classify_doing("Read src/ui/settings/key.rs", None), StepGlyphKind::Read);
        assert_eq!(classify_doing("Working\u{2026}", None), StepGlyphKind::Other);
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
    fn a_moment_has_the_icon_of_the_kind_it_names() {
        let planned = StepDetail { kind: Some(StepKind::Plan), ..StepDetail::default() };
        assert_eq!(classify_step("Finished task 1: Store drafts", Some(&planned), true), StepGlyphKind::Plan);
        assert_eq!(classify_step("Finished", Some(&StepDetail::default()), true), StepGlyphKind::Moment);
        assert_eq!(classify_step("Finished", None, true), StepGlyphKind::Moment);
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

        // S1: Guardian & read-only verdicts + async review + Codex Guardian Review
        assert_eq!(classify_step("Guardian allowed: cargo test", None, false), StepGlyphKind::Guardian);
        assert_eq!(classify_step("Guardian blocked: rm -rf /", None, false), StepGlyphKind::Guardian);
        assert_eq!(classify_step("Guardian reviewing\u{2026}", None, false), StepGlyphKind::Guardian);
        assert_eq!(classify_step("Guardian Review", None, false), StepGlyphKind::Guardian);
        assert_eq!(classify_doing("Guardian Review", None), StepGlyphKind::Guardian);
        assert_eq!(classify_doing("Guardian Review", Some(StepKind::Think)), StepGlyphKind::Guardian);
        let legacy_codex_guardian =
            StepDetail { id: "guardian_assessment:7f93".into(), kind: Some(StepKind::Think), ..StepDetail::default() };
        assert_eq!(classify_step("Guardian Review", Some(&legacy_codex_guardian), false), StepGlyphKind::Guardian);
        let think_detail = StepDetail { kind: Some(StepKind::Think), ..StepDetail::default() };
        assert_eq!(classify_step("Guardian Review", Some(&think_detail), false), StepGlyphKind::Guardian);
        assert_eq!(classify_step("Checking required guidance", Some(&think_detail), false), StepGlyphKind::Think);
        assert_eq!(classify_step("Read-only allowed: git status", None, false), StepGlyphKind::Guardian);
        assert_eq!(classify_step("Read-only blocked: write outside", None, false), StepGlyphKind::Guardian);
        assert!(is_blocked_guardian("Guardian blocked: destructive"));
        assert!(is_blocked_guardian("Read-only blocked: write denied"));
        assert!(!is_blocked_guardian("Guardian allowed: cargo test"));
        assert_eq!(StepGlyphKind::Guardian.resting_icon(), Some(Icon::Shield));
        assert_eq!(StepGlyphKind::Guardian.failed_look(), FailedLook::Own(Icon::ShieldBlocked));
        assert_eq!(StepGlyphKind::Command.resting_icon(), Some(Icon::Terminal));
        assert_eq!(StepGlyphKind::Command.failed_look(), FailedLook::Own(Icon::TerminalFailed));
        assert_eq!(StepGlyphKind::Subagent.resting_icon(), Some(Icon::Subagents));
        assert_eq!(StepGlyphKind::Other.resting_icon(), None);
        assert_eq!(StepGlyphKind::Other.failed_look(), FailedLook::Own(Icon::Close));
        assert_eq!(StepGlyphKind::Search.failed_look(), FailedLook::Own(Icon::SearchFailed));
        assert_eq!(StepGlyphKind::Read.failed_look(), FailedLook::Crossed(Icon::Eye));
        assert_eq!(StepGlyphKind::Edit.failed_look(), FailedLook::Crossed(Icon::Edit));
        assert_eq!(StepGlyphKind::Tool.failed_look(), FailedLook::Crossed(Icon::Plug));

        // A1: Compaction
        assert_eq!(classify_step("Compacting context\u{2026}", None, false), StepGlyphKind::Compact);
        // A2: Remote host / sync
        assert_eq!(classify_step("Connecting to StudioMac\u{2026}", None, false), StepGlyphKind::Remote);
        assert_eq!(classify_step("Syncing repository to StudioMac\u{2026}", None, false), StepGlyphKind::Remote);
        // A3: Claim / lock
        assert_eq!(classify_step("Claiming it\u{2026}", None, false), StepGlyphKind::Lock);
        assert_eq!(classify_step("Claimed Icebow iOS build folder", None, false), StepGlyphKind::Lock);
        assert_eq!(classify_step("Released Icebow iOS build folder", None, false), StepGlyphKind::Lock);
        assert_eq!(classify_step("Letting it go\u{2026}", None, false), StepGlyphKind::Lock);
        assert_eq!(
            classify_step(
                "MCP Tool claim",
                Some(&StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() }),
                false,
            ),
            StepGlyphKind::Lock
        );
        assert_eq!(classify_doing("Claiming it\u{2026}", Some(StepKind::Tool)), StepGlyphKind::Lock);
        assert_eq!(
            classify_step("Waiting for the screen, held by \u{201c}Build\u{201d}", None, false),
            StepGlyphKind::Lock
        );
        // A4: GitHub / PR
        assert_eq!(classify_step("Linking GitHub item\u{2026}", None, false), StepGlyphKind::GitHub);
        assert_eq!(classify_step("Updating PR watch\u{2026}", None, false), StepGlyphKind::GitHub);
        assert_eq!(classify_step("Asking for GitHub approval\u{2026}", None, false), StepGlyphKind::GitHub);
        // A8: Stage Canvas
        assert_eq!(classify_step("Opening canvas\u{2026}", None, false), StepGlyphKind::Canvas);
        assert_eq!(classify_step("Updating canvas\u{2026}", None, false), StepGlyphKind::Canvas);
        assert_eq!(classify_step("Reading canvas\u{2026}", None, false), StepGlyphKind::Canvas);
        // Inter-session relay / handoff
        assert_eq!(
            classify_step(
                "Passed to \u{201c}Connecting Icebow And Rex Via Tailscale\u{201d}: Heads up from w1277",
                None,
                false
            ),
            StepGlyphKind::Relay
        );
        assert_eq!(classify_step("Started a session: Look around", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Started a session on Studio PC: Look around", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Started a new team: Build abilities", None, false), StepGlyphKind::Relay);
        assert_eq!(
            classify_step("Started a new team on Studio PC: Build abilities", None, false),
            StepGlyphKind::Relay
        );
        assert_eq!(classify_step("Asked The studio PC: Build it", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("The new session finished: Looked.", None, false), StepGlyphKind::Relay);
        assert_eq!(
            classify_step("\u{201c}Connecting Icebow And Rex Via Tailscale\u{201d} finished: Done.", None, false),
            StepGlyphKind::Relay
        );
        assert_eq!(classify_step("The studio PC finished: Done.", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Talking to another session\u{2026}", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Working in another session\u{2026}", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Waiting for another session\u{2026}", None, false), StepGlyphKind::Relay);
        assert_eq!(StepGlyphKind::Relay.resting_icon(), Some(Icon::MessageForward));
        assert_eq!(StepGlyphKind::Relay.failed_look(), FailedLook::Crossed(Icon::MessageForward));
        // Codex directive steps (Comment & Automation)
        let comment_detail = StepDetail {
            kind: Some(StepKind::Comment),
            file: Some(icebow_proto::StepFile { path: "src/auth.rs".into(), lines: Some((42, 48)) }),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("[P1] Check null", Some(&comment_detail), false), StepGlyphKind::Comment);
        assert_eq!(StepGlyphKind::Comment.resting_icon(), Some(Icon::Comment));
        let auto_detail = StepDetail { kind: Some(StepKind::Automation), ..StepDetail::default() };
        assert_eq!(classify_step("Updated nightly digest", Some(&auto_detail), false), StepGlyphKind::Automation);
        assert_eq!(StepGlyphKind::Automation.resting_icon(), Some(Icon::Refresh));
        // OpenCode skill and web search fallbacks
        assert_eq!(classify_step("Load skill android-reverse-engineering", None, false), StepGlyphKind::Read);
        assert_eq!(classify_step("Loading skill\u{2026}", None, false), StepGlyphKind::Read);
        assert_eq!(classify_step("Searching web\u{2026}", None, false), StepGlyphKind::Web);
        // "Waiting on …" live busy prefix preserves the underlying step's icon
        assert_eq!(classify_step("Waiting on Run settings UI headless tests", None, false), StepGlyphKind::Command);
        let edit_detail = StepDetail {
            file: Some(icebow_proto::StepFile { path: "src/foo.rs".into(), lines: None }),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("Waiting on Edit src/foo.rs", Some(&edit_detail), false), StepGlyphKind::Edit);
        let guardian_think = StepDetail { kind: Some(StepKind::Think), ..StepDetail::default() };
        assert_eq!(classify_step("Waiting on Guardian Review", Some(&guardian_think), false), StepGlyphKind::Guardian);

        // Finished & failed Icebow own-tool steps with bespoke glyph kinds
        let list_detail = StepDetail {
            id: "ag1".into(),
            tool: Some(Box::new(icebow_proto::StepTool {
                server: Some("icebow".into()),
                name: "list_computers".into(),
                input: None,
            })),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("Checked your computers", Some(&list_detail), false), StepGlyphKind::Remote);
        assert_eq!(classify_step("Checked your computers", None, false), StepGlyphKind::Remote);
        let generic_tool_detail = StepDetail {
            id: "ext1".into(),
            tool: Some(Box::new(icebow_proto::StepTool {
                server: Some("linear".into()),
                name: "search_issues".into(),
                input: None,
            })),
            ..StepDetail::default()
        };
        assert_eq!(classify_step("Custom MCP label", Some(&generic_tool_detail), false), StepGlyphKind::Tool);
        assert_eq!(classify_step("Could not check your computers: offline", None, false), StepGlyphKind::Remote);
        assert_eq!(classify_step("Linked GitHub item", None, false), StepGlyphKind::GitHub);
        assert_eq!(classify_step("Read pull request", None, false), StepGlyphKind::GitHub);
        assert_eq!(classify_step("Updated canvas", None, false), StepGlyphKind::Canvas);
        assert_eq!(classify_step("Read canvas", None, false), StepGlyphKind::Canvas);
        assert_eq!(classify_step("Could not open canvas: too large", None, false), StepGlyphKind::Canvas);
        assert_eq!(classify_step("Could not start a session: invalid worktree", None, false), StepGlyphKind::Relay);
        assert_eq!(classify_step("Could not claim resource: missing what", None, false), StepGlyphKind::Lock);
    }
}
