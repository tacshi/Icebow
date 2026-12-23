//! Shared parallel-agent execution tree component used by both inline delegated subagents
//! (`src/ui/session/turn/subagents.rs`) and the Team & Board workspace
//! (`src/screens/sessions/team.rs`).
//!
//! Renders an outer framed header with a blur-crossfading live status pill, an inner card holding
//! a curved semantic branching tree (blue while active, green when completed, amber when awaiting
//! approval, red on failure), GPU-shimmering active sub-steps with pulsing skeleton placeholders,
//! live elapsed timers, completion auto-collapse to a one-line outcome takeaway, and an optional
//! tabular-numeral telemetry footer.

use std::{sync::OnceLock, time::Duration};

use icebow_proto::StepKind;
use nsh_base::theme;
use nsh_core::{
    prelude::*,
    shader::{Shader, TransitionKey},
    time::unix_ms,
};

use crate::ui::{
    icons::{Icon, icon, icon_of},
    motion,
    status::crisp_ring,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

const TRUNK_W: f32 = 20.0;
const NEST_W: f32 = 18.0;
const MARK_W: f32 = 16.0;
const ROW_LINE: f32 = 20.0;
const TICK_MS: Duration = Duration::from_millis(100);
const AUTO_COLLAPSE_DELAY: Duration = Duration::from_millis(550);

const SHIMMER_WGSL: &str = r#"
struct Uniforms {
    highlight: vec4f,
}

fn shade(uv: vec2f) -> vec4f {
    let c = sample_content(uv);
    if (c.a <= 0.001) {
        return vec4f(0.0);
    }
    let cycle = fract(nsh.time * 0.58);
    let pos = cycle * 2.2 - 0.55;
    let band = exp(-pow((uv.x - pos) * 4.2, 2.0));
    let mixed = mix(c.rgb, uniforms.highlight.rgb, band * 0.72);
    return vec4f(mixed, c.a);
}
"#;

const BLUR_CROSSFADE_WGSL: &str = r#"
fn sample_blur_from(uv: vec2f, r: f32) -> vec4f {
    let d = vec2f(r / max(nsh.size.x, 1.0), r / max(nsh.size.y, 1.0));
    let c0 = sample_from(uv);
    let c1 = sample_from(uv + vec2f(d.x, 0.0));
    let c2 = sample_from(uv - vec2f(d.x, 0.0));
    let c3 = sample_from(uv + vec2f(0.0, d.y));
    let c4 = sample_from(uv - vec2f(0.0, d.y));
    return (c0 * 2.0 + c1 + c2 + c3 + c4) / 6.0;
}

fn sample_blur_to(uv: vec2f, r: f32) -> vec4f {
    let d = vec2f(r / max(nsh.size.x, 1.0), r / max(nsh.size.y, 1.0));
    let c0 = sample_to(uv);
    let c1 = sample_to(uv + vec2f(d.x, 0.0));
    let c2 = sample_to(uv - vec2f(d.x, 0.0));
    let c3 = sample_to(uv + vec2f(0.0, d.y));
    let c4 = sample_to(uv - vec2f(0.0, d.y));
    return (c0 * 2.0 + c1 + c2 + c3 + c4) / 6.0;
}

fn shade(uv: vec2f) -> vec4f {
    let p = clamp(nsh.progress, 0.0, 1.0);
    let blur_amt = sin(p * 3.14159265) * 3.2;
    let a = sample_blur_from(uv, blur_amt);
    let b = sample_blur_to(uv, blur_amt);
    return mix(a, b, smoothstep(0.0, 1.0, p));
}
"#;

fn shimmer_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER
        .get_or_init(|| {
            Shader::compile(SHIMMER_WGSL)
                .map_err(|e| log::warn!("parallel_tree shimmer shader compile failed: {e}"))
                .ok()
        })
        .clone()
}

fn blur_crossfade_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER
        .get_or_init(|| {
            Shader::compile(BLUR_CROSSFADE_WGSL)
                .map_err(|e| log::warn!("parallel_tree blur crossfade shader compile failed: {e}"))
                .ok()
        })
        .clone()
}

fn svg_data_url(markup: &str) -> String {
    let mut url = String::from("data:image/svg+xml,");
    for byte in markup.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

fn branch_elbow_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        svg_data_url(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 24" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"><path d="M 7 0 L 7 8 Q 7 13 12 13 L 19 13"/></svg>"#,
        )
    })
}

fn nested_elbow_url() -> &'static str {
    static URL: OnceLock<String> = OnceLock::new();
    URL.get_or_init(|| {
        svg_data_url(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 22" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"><path d="M 7.5 0 L 7.5 7 Q 7.5 11.5 12 11.5 L 17 11.5"/></svg>"#,
        )
    })
}

/// Semantic tone of a parallel-run card, status pill, or individual branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeTone {
    Running,
    Done,
    Attention,
    Failed,
    Idle,
}

impl TreeTone {
    pub fn rail_color(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live),
            TreeTone::Done => tokens::ink(Ink::Success),
            TreeTone::Attention => tokens::ink(Ink::Attention),
            TreeTone::Failed => theme().destructive,
            TreeTone::Idle => theme().border,
        }
    }

    pub fn nested_rail_color(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live).opacity(0.62),
            TreeTone::Done => tokens::ink(Ink::Success).opacity(0.45),
            TreeTone::Attention => tokens::ink(Ink::Attention).opacity(0.55),
            TreeTone::Failed => theme().destructive.opacity(0.5),
            TreeTone::Idle => theme().border.opacity(0.85),
        }
    }

    pub fn pill_bg(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::LiveWash),
            TreeTone::Done => tokens::ink(Ink::Success).opacity(0.13),
            TreeTone::Attention => tokens::ink(Ink::AttentionWash),
            TreeTone::Failed => tokens::ink(Ink::DangerWash),
            TreeTone::Idle => theme().muted,
        }
    }

    pub fn pill_border(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live).opacity(0.24),
            TreeTone::Done => tokens::ink(Ink::Success).opacity(0.26),
            TreeTone::Attention => tokens::ink(Ink::Attention).opacity(0.32),
            TreeTone::Failed => theme().destructive.opacity(0.28),
            TreeTone::Idle => theme().border,
        }
    }

    pub fn pill_fg(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live),
            TreeTone::Done => tokens::ink(Ink::Success),
            TreeTone::Attention => tokens::ink(Ink::AttentionText),
            TreeTone::Failed => theme().destructive,
            TreeTone::Idle => theme().muted_foreground,
        }
    }
}

/// Lifecycle state of one nested sub-step inside a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeStepStatus {
    Running,
    Done,
    Failed,
}

/// One nested sub-step displayed on a branch's inner curved rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeStep {
    pub text: SharedString,
    pub kind: Option<StepKind>,
    pub status: TreeStepStatus,
}

/// One metric cell rendered in the tree card's bottom telemetry strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFooterMetric {
    pub label: SharedString,
    pub value: SharedString,
}

/// Formats an elapsed duration in compact tabular-numeral style (`0.3s`, `4.7s`, `1m 12s`).
pub fn format_elapsed_ms(ms: u64) -> SharedString {
    if ms < 60_000 {
        let tenths = (ms + 50) / 100;
        let secs = tenths / 10;
        let frac = tenths % 10;
        SharedString::from(format!("{secs}.{frac}s"))
    } else if ms < 3_600_000 {
        let total_secs = ms / 1000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        SharedString::from(format!("{mins}m {secs:02}s"))
    } else {
        let total_mins = ms / 60_000;
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        SharedString::from(format!("{hours}h {mins:02}m"))
    }
}

/// Extracts a clean, single-line plain-text outcome takeaway from Markdown output.
pub fn concise_outcome(text: &str) -> Option<SharedString> {
    let mut fenced = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.is_empty() {
            continue;
        }
        let cleaned = line
            .trim_start_matches(['#', '>', ' ', '\t'])
            .trim_start_matches("- ")
            .trim_start_matches("* ")
            .trim_start_matches("• ")
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        const MAX_CHARS: usize = 96;
        let mut chars = cleaned.chars();
        let truncated: String = chars.by_ref().take(MAX_CHARS).collect();
        return Some(SharedString::from(if chars.next().is_some() {
            format!("{}\u{2026}", truncated.trim_end())
        } else {
            truncated
        }));
    }
    None
}

/// Creates a lightweight wall-clock signal (`unix_ms`) that ticks every 100ms only while
/// `active()` holds, stopping immediately once all branches settle.
pub fn live_clock_ms(active: impl Fn() -> bool + Copy + 'static) -> Signal<u64> {
    let now = signal(unix_ms().max(0.0) as u64);
    let running = signal(false);
    effect(move || {
        let is_active = active();
        if is_active && !running.get_untracked() {
            running.set(true);
            let _ = now.try_set(unix_ms().max(0.0) as u64);
            spawn(async move {
                while untracked(|| running.try_get()).unwrap_or(false) {
                    timer(TICK_MS).await;
                    if !untracked(|| running.try_get()).unwrap_or(false) {
                        break;
                    }
                    if !now.try_set(unix_ms().max(0.0) as u64) {
                        break;
                    }
                }
            });
        } else if !is_active && running.get_untracked() {
            running.set(false);
        }
    });
    now
}

/// Tracks whether a branch should remain briefly expanded right after transitioning live from
/// `Running` → `Done`, before auto-collapsing with a smooth `LayoutAnimation`.
pub fn auto_collapse_hold(is_active: impl Fn() -> bool + Copy + 'static, slot_ref: ElementRef) -> Signal<bool> {
    let was_active = signal(untracked(is_active));
    let holding = signal(false);
    effect(move || {
        let now_active = is_active();
        let prev = was_active.get_untracked();
        if prev && !now_active {
            was_active.set(false);
            if motion::is_reduced() {
                holding.set(false);
            } else {
                holding.set(true);
                spawn(async move {
                    timer(AUTO_COLLAPSE_DELAY).await;
                    motion::tree_branch_glides(slot_ref);
                    let _ = holding.try_set(false);
                });
            }
        } else if !prev && now_active {
            was_active.set(true);
            holding.set(false);
        }
    });
    holding
}

/// Renders a dark leading icon badge matching the framed parallel-run header.
pub fn header_badge(glyph: Icon) -> View {
    let sz = if tokens::fingers() { 34.0 } else { 30.0 };
    view()
        .size(px(sz))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .accessibility_elements_hidden(true)
        .child(icon(glyph, if tokens::fingers() { 16.0 } else { 15.0 }))
}

/// Live status pill with semantic tinting, animated indicator, and GPU blur-crossfade transitions
/// when the label or tone changes.
pub fn status_pill(
    text: impl Fn() -> SharedString + Copy + 'static,
    tone: impl Fn() -> TreeTone + Copy + 'static,
) -> AnyElement {
    let pill_inner = move || {
        let current_tone = tone();
        let lead: AnyElement = match current_tone {
            TreeTone::Running | TreeTone::Attention => {
                let dot_motion = motion();
                if !motion::is_reduced() {
                    let _ = dot_motion.play(motion::status_dot_pulse());
                }
                let dot_color = match current_tone {
                    TreeTone::Attention => Ink::Attention,
                    _ => Ink::Live,
                };
                view()
                    .bind_motion(&dot_motion)
                    .size(px(6.0))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(move || tokens::ink(dot_color))
                    .into_element()
            }
            TreeTone::Done => view()
                .flex_shrink_0()
                .text_color(|| tokens::ink(Ink::Success))
                .child(icon(Icon::Check, 11.5))
                .into_element(),
            TreeTone::Failed => {
                view().flex_shrink_0().text_color(|| theme().destructive).child(icon(Icon::Close, 11.0)).into_element()
            }
            TreeTone::Idle => view()
                .size(px(5.5))
                .rounded_full()
                .flex_shrink_0()
                .bg(|| theme().muted_foreground.opacity(0.55))
                .into_element(),
        };

        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1p5()
            .px_2p5()
            .py(px(3.0))
            .rounded_full()
            .border_1()
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .bg(move || current_tone.pill_bg())
            .border_color(move || current_tone.pill_border())
            .child(lead)
            .child(
                label(text, Type::Micro)
                    .font_weight(FontWeight::MEDIUM)
                    .number_of_lines(1)
                    .tabular_nums()
                    .text_color(move || current_tone.pill_fg()),
            )
            .into_element()
    };

    let body = dynamic(move || {
        let _ = tone();
        let _ = text();
        untracked(pill_inner)
    });

    if !motion::is_reduced()
        && shaders_available()
        && let Some(prog) = blur_crossfade_shader()
    {
        shader_transition()
            .flex_shrink_0()
            .source(prog)
            .duration(Duration::from_millis(motion::BASE as u64))
            .value(move || TransitionKey::from(format!("{:?}:{}", tone(), text()).as_str()))
            .child(body)
            .into_element()
    } else {
        view().flex_shrink_0().child(body).into_element()
    }
}

/// Branch status mark (`16×20pt` slot): spinning blue ring while running, filled green check circle
/// when done, amber beacon when awaiting the user, or filled destructive circle on failure.
pub fn branch_status_mark(tone: TreeTone) -> AnyElement {
    let slot = view().w(px(MARK_W)).h(px(ROW_LINE)).items_center().justify_center().flex_shrink_0();
    match tone {
        TreeTone::Running => slot.child(crisp_ring(Ink::Live, 13.0)).into_element(),
        TreeTone::Done => slot
            .child(
                view()
                    .size(px(15.0))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(|| tokens::ink(Ink::Success))
                    .text_color(|| theme().card)
                    .child(icon(Icon::Check, 10.0)),
            )
            .into_element(),
        TreeTone::Attention => slot
            .child(
                view()
                    .size(px(14.0))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(|| tokens::ink(Ink::AttentionWash))
                    .child(view().size(px(7.5)).rounded_full().bg(|| tokens::ink(Ink::Attention))),
            )
            .into_element(),
        TreeTone::Failed => slot
            .child(
                view()
                    .size(px(15.0))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(|| theme().destructive)
                    .text_color(|| theme().card)
                    .child(icon(Icon::Close, 9.5)),
            )
            .into_element(),
        TreeTone::Idle => slot
            .child(
                view().size(px(12.0)).rounded_full().border_1().border_color(|| theme().muted_foreground.opacity(0.45)),
            )
            .into_element(),
    }
}

fn step_icon_for(kind: Option<StepKind>, status: TreeStepStatus) -> AnyElement {
    let slot = view().w(px(14.0)).h(px(16.0)).items_center().justify_center().flex_shrink_0();
    if status == TreeStepStatus::Failed {
        return slot
            .child(
                view()
                    .size(px(12.5))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(|| theme().destructive)
                    .text_color(|| theme().card)
                    .child(icon(Icon::Close, 8.0)),
            )
            .into_element();
    }
    let glyph = match kind {
        Some(StepKind::Search) => Icon::Search,
        Some(StepKind::Read) => Icon::File,
        Some(StepKind::Edit) => Icon::Edit,
        Some(StepKind::Command) => Icon::Terminal,
        Some(StepKind::Web) => Icon::Globe,
        Some(StepKind::Think) => Icon::Lightbulb,
        Some(StepKind::Plan) => Icon::Plan,
        Some(StepKind::Subagent) => Icon::Fork,
        Some(StepKind::Guardian) => Icon::Shield,
        Some(StepKind::Comment) => Icon::Comment,
        Some(StepKind::Automation) => Icon::Bolt,
        Some(StepKind::Tool | StepKind::Other) | None => Icon::Plug,
    };
    let tint = move || match status {
        TreeStepStatus::Running => tokens::ink(Ink::Live),
        TreeStepStatus::Done => theme().muted_foreground,
        TreeStepStatus::Failed => theme().destructive,
    };
    slot.text_color(tint).child(icon(glyph, 12.0)).into_element()
}

/// Renders an active text label with a GPU luminance shimmer sweep (or plain static text when
/// paused / reduced motion / shaders unavailable).
pub fn shimmer_label(text: SharedString, active: bool) -> AnyElement {
    let inner = label(text, Type::Micro)
        .flex_1()
        .min_w(px(0.0))
        .number_of_lines(2)
        .text_color(move || if active { theme().muted_foreground } else { theme().muted_foreground });

    if active
        && !motion::is_reduced()
        && shaders_available()
        && let Some(prog) = shimmer_shader()
    {
        shader_effect()
            .flex_1()
            .min_w(px(0.0))
            .source(prog)
            .uniform("highlight", move || color(theme().foreground))
            .paused(false)
            .child(inner)
            .into_element()
    } else {
        inner.into_element()
    }
}

/// Renders one nested sub-step row on a branch's inner curved rail.
pub fn nested_step_row(step: TreeStep, branch_tone: TreeTone, is_last: bool, has_below: bool) -> AnyElement {
    let arrives = motion().entering(motion::tree_row_arrives());
    let text_el: AnyElement = match step.status {
        TreeStepStatus::Running => shimmer_label(step.text, true),
        TreeStepStatus::Failed => label(step.text, Type::Micro)
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(2)
            .text_color(|| theme().destructive)
            .into_element(),
        TreeStepStatus::Done => label(step.text, Type::Micro)
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(2)
            .text_color(|| theme().muted_foreground)
            .into_element(),
    };
    let continue_rail = !is_last || has_below;

    view()
        .bind_motion(&arrives)
        .relative()
        .flex_row()
        .items_start()
        .min_h(px(22.0))
        .child(
            view()
                .relative()
                .w(px(NEST_W))
                .self_stretch()
                .flex_shrink_0()
                .accessibility_elements_hidden(true)
                .child(when(
                    move || continue_rail,
                    move || {
                        view()
                            .absolute()
                            .left(px(6.9))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(1.25))
                            .transition_colors()
                            .duration(motion::BASE)
                            .bg(move || branch_tone.nested_rail_color())
                    },
                ))
                .child(
                    view()
                        .w(px(NEST_W))
                        .h(px(22.0))
                        .transition_colors()
                        .duration(motion::BASE)
                        .text_color(move || branch_tone.nested_rail_color())
                        .child(svg(nested_elbow_url()).w(px(NEST_W)).h(px(22.0))),
                ),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_1p5()
                .pt(px(3.0))
                .pb(px(2.0))
                .child(step_icon_for(step.kind, step.status))
                .child(text_el),
        )
        .into_element()
}

/// Pulsing skeleton placeholder shown on a running branch before its first sub-step arrives.
pub fn pending_skeleton_row(branch_tone: TreeTone) -> AnyElement {
    let breath = motion();
    if !motion::is_reduced() {
        let _ = breath.play(motion::glows());
    }
    view()
        .relative()
        .flex_row()
        .items_center()
        .min_h(px(22.0))
        .accessibility_elements_hidden(true)
        .child(
            view()
                .w(px(NEST_W))
                .h(px(22.0))
                .flex_shrink_0()
                .text_color(move || branch_tone.nested_rail_color())
                .child(svg(nested_elbow_url()).w(px(NEST_W)).h(px(22.0))),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .pt(px(3.0))
                .child(crisp_ring(Ink::Live, 11.0))
                .child(view().bind_motion(&breath).w(px(108.0)).h(px(7.5)).rounded_full().bg(|| theme().muted)),
        )
        .into_element()
}

/// Concise 1-line green (or attention/error) outcome row pinned directly beneath a settled branch.
pub fn outcome_row(text: SharedString, tone: TreeTone) -> AnyElement {
    let arrives = motion().entering(motion::tree_row_arrives());
    let mark: AnyElement = match tone {
        TreeTone::Done => view()
            .size(px(14.0))
            .rounded_full()
            .items_center()
            .justify_center()
            .bg(|| tokens::ink(Ink::Success))
            .text_color(|| theme().card)
            .child(icon(Icon::Check, 9.5))
            .into_element(),
        TreeTone::Attention => view()
            .size(px(13.0))
            .rounded_full()
            .items_center()
            .justify_center()
            .bg(|| tokens::ink(Ink::AttentionWash))
            .child(view().size(px(6.5)).rounded_full().bg(|| tokens::ink(Ink::Attention)))
            .into_element(),
        TreeTone::Failed => view()
            .size(px(14.0))
            .rounded_full()
            .items_center()
            .justify_center()
            .bg(|| theme().destructive)
            .text_color(|| theme().card)
            .child(icon(Icon::Close, 9.0))
            .into_element(),
        TreeTone::Running | TreeTone::Idle => {
            view().size(px(6.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.5)).into_element()
        }
    };
    let text_color = move || match tone {
        TreeTone::Done => tokens::ink(Ink::Success),
        TreeTone::Attention => tokens::ink(Ink::AttentionText),
        TreeTone::Failed => theme().destructive,
        TreeTone::Running | TreeTone::Idle => theme().muted_foreground,
    };
    let stem_color = move || tone.nested_rail_color();

    view()
        .bind_motion(&arrives)
        .flex_row()
        .items_center()
        .gap_2()
        .pt(px(2.0))
        .pb(px(1.0))
        .child(
            view()
                .relative()
                .w(px(MARK_W))
                .h(px(18.0))
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(
                    view()
                        .absolute()
                        .top(px(-5.0))
                        .h(px(7.0))
                        .w(px(1.25))
                        .transition_colors()
                        .duration(motion::BASE)
                        .bg(stem_color),
                )
                .child(mark),
        )
        .child(
            label(text, Type::Micro)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_color),
        )
        .into_element()
}

/// Optional fork caption (`⑂ Split into N parallel tasks`) at the top of the inner card.
pub fn fork_header_row(text: impl Fn() -> SharedString + Copy + 'static) -> View {
    view()
        .relative()
        .flex_row()
        .items_center()
        .gap_1p5()
        .pb(px(6.0))
        .child(
            view()
                .w(px(15.0))
                .h(px(16.0))
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground)
                .child(icon(Icon::Fork, 13.0)),
        )
        .child(
            label(text, Type::Micro).flex_1().min_w(px(0.0)).number_of_lines(1).text_color(|| theme().muted_foreground),
        )
        .child(
            view()
                .absolute()
                .left(px(6.5))
                .top(px(16.0))
                .bottom(px(0.0))
                .w(px(1.25))
                .bg(|| theme().border.opacity(0.9))
                .accessibility_elements_hidden(true),
        )
}

/// Wraps a branch body with the left-side vertical trunk and curved semantic L-elbow.
pub fn branch_on_trunk(
    tone: impl Fn() -> TreeTone + Copy + 'static,
    is_last: impl Fn() -> bool + Copy + 'static,
    content: impl IntoElement,
) -> View {
    let arrives = motion().entering(motion::tree_row_arrives());
    view()
        .bind_motion(&arrives)
        .relative()
        .flex_row()
        .items_start()
        .child(
            view()
                .relative()
                .w(px(TRUNK_W))
                .self_stretch()
                .flex_shrink_0()
                .accessibility_elements_hidden(true)
                .child(when(
                    move || !is_last(),
                    || {
                        view()
                            .absolute()
                            .left(px(6.5))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(1.25))
                            .bg(|| theme().border.opacity(0.9))
                    },
                ))
                .child(
                    view()
                        .w(px(TRUNK_W))
                        .h(px(24.0))
                        .transition_colors()
                        .duration(motion::BASE)
                        .ease_out()
                        .text_color(move || tone().rail_color())
                        .child(svg(branch_elbow_url()).w(px(TRUNK_W)).h(px(24.0))),
                ),
        )
        .child(view().flex_1().min_w(px(0.0)).pb(px(8.0)).child(content))
}

/// Compact muted metadata chip (`research`, `branch`, `pro`, `ROCKYPC`).
pub fn tree_meta_chip(text_val: SharedString) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(label(text_val, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
}

/// Compact disclosure chevron (`>` when collapsed, `⌄` when expanded).
pub fn disclosure_chevron(expanded: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .flex_shrink_0()
        .text_color(|| theme().muted_foreground)
        .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 12.5))
}

/// Bottom telemetry bar displaying real tabular-numeral metrics separated by hairline dividers.
pub fn tree_footer(metrics: impl Fn() -> Vec<TreeFooterMetric> + Copy + 'static) -> AnyElement {
    when(
        move || !metrics().is_empty(),
        move || {
            let items = dynamic(move || {
                let list = metrics();
                let mut cells: Vec<AnyElement> = Vec::with_capacity(list.len() * 2);
                for (i, metric) in list.into_iter().enumerate() {
                    if i > 0 {
                        cells.push(
                            view()
                                .w(px(0.5))
                                .h(px(22.0))
                                .bg(|| theme().border.opacity(0.8))
                                .flex_shrink_0()
                                .into_element(),
                        );
                    }
                    cells.push(
                        view()
                            .gap(px(1.0))
                            .flex_shrink_0()
                            .child(
                                label(metric.label, Type::Micro)
                                    .number_of_lines(1)
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(
                                label(metric.value, Type::Step)
                                    .font_weight(FontWeight::MEDIUM)
                                    .tabular_nums()
                                    .number_of_lines(1)
                                    .text_color(|| theme().foreground),
                            )
                            .into_element(),
                    );
                }
                view().flex_row().flex_wrap().items_center().gap_3().px_1().pt_0p5().children(cells).into_element()
            });
            view().child(items)
        },
    )
    .into_element()
}

/// Outer rounded frame (`theme().muted` wash) hosting a parallel-run header, inner `theme().card`
/// tree surface, and optional telemetry footer.
pub fn parallel_tree_shell(header: impl IntoElement, inner_body: impl IntoElement, footer: impl IntoElement) -> View {
    view()
        .w_full()
        .p_2p5()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| theme().muted.opacity(0.52))
        .border_1()
        .border_color(|| theme().border.opacity(0.85))
        .child(header)
        .child(inner_body)
        .child(footer)
}

/// Inner crisp surface card (`theme().card`) inside [`parallel_tree_shell`].
pub fn parallel_tree_card(content: impl IntoElement) -> View {
    view()
        .w_full()
        .px_3()
        .pt_2p5()
        .pb_1()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border.opacity(0.85))
        .overflow_hidden()
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_shimmer_and_blur_crossfade_shaders_compile_cleanly() {
        let shimmer = Shader::compile(SHIMMER_WGSL).expect("shimmer WGSL must compile");
        assert!(shimmer.animated(), "shimmer shader reads nsh.time");
        assert!(shimmer.uniforms().iter().any(|u| u.name.as_ref() == "highlight"));

        let blur = Shader::compile(BLUR_CROSSFADE_WGSL).expect("blur crossfade WGSL must compile");
        assert!(!blur.animated(), "blur transition reads nsh.progress, not nsh.time");
    }

    #[test]
    fn curved_elbow_svgs_parse_and_rasterize_cleanly() {
        for url in [branch_elbow_url(), nested_elbow_url()] {
            let raw = url.strip_prefix("data:image/svg+xml,").expect("svg data url");
            let mut decoded = Vec::new();
            let bytes = raw.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'%' && i + 2 < bytes.len() {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                    decoded.push(u8::from_str_radix(hex, 16).unwrap());
                    i += 3;
                } else {
                    decoded.push(bytes[i]);
                    i += 1;
                }
            }
            let markup = String::from_utf8(decoded).unwrap().replace("currentColor", "#000");
            let drawing = nsh_core::svg::drawing(&markup).expect("elbow svg drawing");
            assert!(!drawing.ops.is_empty());
        }
    }

    #[test]
    fn elapsed_formatting_and_concise_outcome_clean_markdown() {
        assert_eq!(format_elapsed_ms(0).as_str(), "0.0s");
        assert_eq!(format_elapsed_ms(340).as_str(), "0.3s");
        assert_eq!(format_elapsed_ms(4_740).as_str(), "4.7s");
        assert_eq!(format_elapsed_ms(72_000).as_str(), "1m 12s");
        assert_eq!(format_elapsed_ms(3_660_000).as_str(), "1h 01m");

        assert_eq!(
            concise_outcome("```rust\nignored()\n```\n## **3 bikes** over `80 Nm`\nMore details").as_deref(),
            Some("3 bikes over 80 Nm")
        );
        assert_eq!(concise_outcome("   \n  "), None);
    }
}
