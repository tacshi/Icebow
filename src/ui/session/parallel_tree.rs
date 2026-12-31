//! Shared unified quiet card primitives used by both inline delegated subagents
//! (`src/ui/session/turn/subagents.rs`) and the Team & Board roster
//! (`src/screens/sessions/team.rs`).
//!
//! Renders a single `theme().card` surface matching `todos_card` with a subtle `1.5px` GPU
//! top-edge live sheen while work is active, a clean `16px` leading status-mark spine
//! (`crisp_ring` while running, crisp check on completion, attention beacon, or destructive close
//! on failure), straight `1px` vertical hairline rails for real streamed sub-steps (no dangling
//! elbows or empty skeleton rows), live `tabular_nums` elapsed timers, and smooth auto-collapse
//! to a 1-line outcome takeaway.

use std::{sync::OnceLock, time::Duration};

use icebow_proto::StepKind;
use nsh_base::theme;
use nsh_core::{prelude::*, shader::Shader};

use crate::timeline::HostClock;
use crate::ui::{
    icons::{Icon, icon, icon_of},
    motion,
    status::crisp_ring,
    text::{Type, label},
    tokens::{self, Ink},
};

pub const MARK_W: f32 = 16.0;
pub const ROW_LINE: f32 = 20.0;
const TICK_MS: Duration = Duration::from_millis(100);
const AUTO_COLLAPSE_DELAY: Duration = Duration::from_millis(300);

const SHIMMER_WGSL: &str = r#"
struct Uniforms {
    highlight: vec4f,
}

fn shade(uv: vec2f) -> vec4f {
    let c = sample_content(uv);
    if (c.a <= 0.001) {
        return vec4f(0.0);
    }
    let cycle = fract(nsh.time * 0.44);
    let pos = cycle * 2.2 - 0.6;
    let band = exp(-pow((uv.x - pos) * 3.8, 2.0));
    let mixed = mix(c.rgb, uniforms.highlight.rgb, band * 0.45);
    return vec4f(mixed, c.a);
}
"#;

const EDGE_SHEEN_WGSL: &str = r#"
fn shade(uv: vec2f) -> vec4f {
    let c = sample_content(uv);
    if (c.a <= 0.001) {
        return vec4f(0.0);
    }
    let cycle = fract(nsh.time * 0.38);
    let pos = cycle * 2.1 - 0.55;
    let dist = (uv.x - pos) * 4.4;
    let band = exp(-dist * dist);
    let edge = smoothstep(0.0, 0.08, uv.x) * smoothstep(1.0, 0.92, uv.x);
    return vec4f(c.rgb, c.a * band * edge * 0.72);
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

fn edge_sheen_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER
        .get_or_init(|| {
            Shader::compile(EDGE_SHEEN_WGSL)
                .map_err(|e| log::warn!("parallel_tree edge sheen shader compile failed: {e}"))
                .ok()
        })
        .clone()
}

/// Semantic tone of a parallel-agent card header or individual agent row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeTone {
    Running,
    Done,
    /// A finished turn that can still be woken again (muted check mark).
    QuietDone,
    Attention,
    Failed,
    Idle,
}

impl TreeTone {
    pub fn rail_color(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live).opacity(0.32),
            TreeTone::Done | TreeTone::QuietDone => theme().border.opacity(0.75),
            TreeTone::Attention => tokens::ink(Ink::Attention).opacity(0.42),
            TreeTone::Failed => theme().destructive.opacity(0.42),
            TreeTone::Idle => theme().border.opacity(0.65),
        }
    }

    pub fn glyph_color(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live),
            TreeTone::Done => tokens::ink(Ink::Success),
            TreeTone::Attention => tokens::ink(Ink::AttentionText),
            TreeTone::Failed => theme().destructive,
            TreeTone::QuietDone | TreeTone::Idle => theme().muted_foreground,
        }
    }

    pub fn summary_color(self) -> AdaptiveColor {
        match self {
            TreeTone::Running => tokens::ink(Ink::Live),
            TreeTone::Attention => tokens::ink(Ink::AttentionText),
            TreeTone::Failed => theme().destructive,
            TreeTone::Done | TreeTone::QuietDone | TreeTone::Idle => theme().muted_foreground,
        }
    }
}

/// Lifecycle state of one nested sub-step inside an agent row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeStepStatus {
    Running,
    Done,
    Failed,
}

/// One nested sub-step displayed on an agent row's straight vertical rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeStep {
    pub text: SharedString,
    pub kind: Option<StepKind>,
    pub status: TreeStepStatus,
}

/// Formats an elapsed duration in compact tabular-numeral style (`0.3s`, `4.7s`, `1m 12s`).
pub fn format_elapsed_ms(ms: u64) -> SharedString {
    if ms < 59_950 {
        let tenths = (ms + 50) / 100;
        let secs = tenths / 10;
        let frac = tenths % 10;
        SharedString::from(format!("{secs}.{frac}s"))
    } else if ms < 3_600_000 {
        let total_secs = ms.max(60_000) / 1000;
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

/// The time on the computer shown ([`HostClock`]), told every 100ms only while `active()` holds
/// (and the enclosing pane is visible), stopping once all agents settle.
pub fn live_clock_ms(active: impl Fn() -> bool + Copy + 'static) -> Signal<f64> {
    let pane_active = crate::keybindings::PaneActive::current();
    HostClock::provided().every(TICK_MS, move || active() && pane_active.is_none_or(|gate| gate.get()))
}

/// Tracks whether a live agent row just transitioned from active to settled (for playing the
/// one-shot status mark settle animation only on live completions, never on initial mount).
pub fn live_settled(is_active: impl Fn() -> bool + Copy + 'static) -> Signal<bool> {
    let active = computed(is_active);
    let was_active = signal(active.get_untracked());
    let settled_live = signal(false);
    effect(move || {
        let now_active = active.get();
        let prev = was_active.get_untracked();
        if prev && !now_active {
            was_active.set(false);
            settled_live.set(true);
        } else if !prev && now_active {
            was_active.set(true);
            settled_live.set(false);
        }
    });
    settled_live
}

/// Tracks whether an agent row should remain briefly expanded right after transitioning live from
/// `Running` → settled, and whether it just settled live (for the crisp mark settle animation),
/// before auto-collapsing in place.
pub fn auto_collapse_hold(is_active: impl Fn() -> bool + Copy + 'static) -> (Signal<bool>, Signal<bool>) {
    let settled_live = live_settled(is_active);
    let holding = signal(false);
    effect(move || {
        if settled_live.get() {
            if motion::is_reduced() {
                holding.set(false);
            } else {
                holding.set(true);
                spawn(async move {
                    timer(AUTO_COLLAPSE_DELAY).await;
                    let _ = holding.try_set(false);
                });
            }
        } else {
            holding.set(false);
        }
    });
    (holding, settled_live)
}

/// Subtle `1.5px` top-edge live sheen gliding calmly along the card's upper border while any
/// agent is active. Unmounts cleanly when settled; renders a quiet static hairline under reduced
/// motion or when GPU shaders are unavailable.
pub fn top_edge_sheen(active: impl Fn() -> bool + Copy + 'static) -> AnyElement {
    let pane_active = crate::keybindings::PaneActive::current();
    when(active, move || {
        let arrives = motion().entering(motion::line_arrives());
        let bar = view().w_full().h(px(1.5)).bg(crate::ui::paint::LIVE);
        let inner: AnyElement = if !motion::is_reduced()
            && shaders_available()
            && let Some(prog) = edge_sheen_shader()
        {
            shader_effect()
                .w_full()
                .h(px(1.5))
                .source(prog)
                .paused(move || {
                    !pane_active.is_none_or(|gate| gate.get())
                        || lifecycle() == nsh_core::platform::Lifecycle::Background
                })
                .child(bar)
                .into_element()
        } else {
            view().w_full().h(px(1.5)).bg(|| tokens::ink(Ink::Live).opacity(0.32)).into_element()
        };
        view()
            .bind_motion(&arrives)
            .test_id("live-edge-sheen")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(1.5))
            .accessibility_elements_hidden(true)
            .child(inner)
    })
    .into_element()
}

/// Outer quiet panel card (`Corner::Large`, `14pt`) designed to hold `6pt`-inset concentric
/// `Corner::Small` (`7pt`) rows (used across the Team and Tasks tabs and inline timeline cards),
/// with an optional subtle `1.5px` top-edge live sheen while `active()` holds.
pub fn quiet_panel_card(active: impl Fn() -> bool + Copy + 'static, content: impl IntoElement) -> View {
    view()
        .relative()
        .w_full()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .overflow_hidden()
        .child(content)
        .child(top_edge_sheen(active))
}

/// Inset hairline divider between sibling concentric rows inside a `quiet_panel_card`, aligned
/// to `leading_spine`.
pub fn inset_row_divider(leading_spine: f32) -> View {
    view()
        .ml(px(leading_spine))
        .mr_3()
        .my(px(2.0))
        .h(px(0.5))
        .bg(|| theme().border.opacity(0.65))
        .accessibility_elements_hidden(true)
}

/// Full-width hairline divider separating a cluster header from its agent rows.
pub fn tree_divider() -> View {
    view().w_full().h(px(0.5)).bg(|| theme().border.opacity(0.75)).accessibility_elements_hidden(true)
}

/// Leading `16×20pt` glyph slot for cluster headers (`Icon::Subagents`, `Icon::People`), tinted by tone.
pub fn tree_header_glyph(glyph: Icon, tone: impl Fn() -> TreeTone + Copy + 'static) -> View {
    view()
        .w(px(MARK_W))
        .h(px(ROW_LINE))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .transition_colors()
        .duration(motion::BASE)
        .ease_out()
        .text_color(move || tone().glyph_color())
        .accessibility_elements_hidden(true)
        .child(icon(glyph, 14.5))
}

/// Branch status mark (`16×20pt` slot): spinning `crisp_ring` while running, crisp check on
/// completion, amber beacon when waiting on the user, or destructive close on failure.
/// Matches `todos_card`'s quiet icon grammar; plays a crisp settle pop only when `animate_settle`
/// is true (live transition from running).
pub fn branch_status_mark(tone: TreeTone, animate_settle: bool) -> AnyElement {
    let slot = view().w(px(MARK_W)).h(px(ROW_LINE)).items_center().justify_center().flex_shrink_0();
    match tone {
        TreeTone::Running => slot.child(crisp_ring(Ink::Live, 13.5)).into_element(),
        TreeTone::Done => {
            let mark = view().text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 14.0));
            let mark = if animate_settle {
                let settle = motion().entering(motion::tree_mark_settles());
                mark.bind_motion(&settle)
            } else {
                mark
            };
            slot.child(mark).into_element()
        }
        TreeTone::QuietDone => {
            let mark = view().text_color(|| theme().muted_foreground.opacity(0.8)).child(icon(Icon::Check, 14.0));
            let mark = if animate_settle {
                let settle = motion().entering(motion::tree_mark_settles());
                mark.bind_motion(&settle)
            } else {
                mark
            };
            slot.child(mark).into_element()
        }
        TreeTone::Attention => slot
            .child(
                view()
                    .size(px(14.0))
                    .rounded_full()
                    .items_center()
                    .justify_center()
                    .bg(crate::ui::paint::ATTENTION_WASH)
                    .child(view().size(px(7.0)).rounded_full().bg(crate::ui::paint::ATTENTION)),
            )
            .into_element(),
        TreeTone::Failed => {
            let mark = view().text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.0));
            let mark = if animate_settle {
                let settle = motion().entering(motion::tree_mark_settles());
                mark.bind_motion(&settle)
            } else {
                mark
            };
            slot.child(mark).into_element()
        }
        TreeTone::Idle => {
            slot.child(view().size(px(7.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.5))).into_element()
        }
    }
}

pub fn step_icon_for(kind: Option<StepKind>, status: TreeStepStatus) -> AnyElement {
    let slot = view()
        .w(px(14.0))
        .h(px(16.0))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .accessibility_elements_hidden(true);
    if status == TreeStepStatus::Failed {
        return slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 11.0)).into_element();
    }
    let glyph = match kind {
        Some(StepKind::Search) => Icon::Search,
        Some(StepKind::Read) => Icon::Eye,
        Some(StepKind::Edit) => Icon::Edit,
        Some(StepKind::Command) => Icon::Terminal,
        Some(StepKind::Web) => Icon::Globe,
        Some(StepKind::Think) => Icon::Lightbulb,
        Some(StepKind::Plan) => Icon::Plan,
        Some(StepKind::Subagent) => Icon::Subagents,
        Some(StepKind::Guardian) => Icon::Shield,
        Some(StepKind::Comment) => Icon::Comment,
        Some(StepKind::Automation) => Icon::Bolt,
        Some(StepKind::Tool | StepKind::Other) | None => Icon::Plug,
    };
    let tint = move || match status {
        TreeStepStatus::Running => tokens::ink(Ink::Live),
        TreeStepStatus::Done => theme().muted_foreground.opacity(0.75),
        TreeStepStatus::Failed => theme().destructive,
    };
    slot.text_color(tint).child(icon(glyph, 12.0)).into_element()
}

/// Renders an active step label with a calm GPU luminance shimmer sweep (or plain static text
/// when paused / reduced motion / shaders unavailable).
pub fn shimmer_label(text: SharedString, active: bool) -> AnyElement {
    if active
        && !motion::is_reduced()
        && shaders_available()
        && let Some(prog) = shimmer_shader()
    {
        let pane_active = crate::keybindings::PaneActive::current();
        let inner =
            label(text, Type::Micro).flex_1().min_w(px(0.0)).number_of_lines(2).text_color(crate::ui::paint::MUTED_FG);
        shader_effect()
            .flex_1()
            .min_w(px(0.0))
            .source(prog)
            .uniform("highlight", move || color(theme().foreground))
            .paused(move || {
                !pane_active.is_none_or(|gate| gate.get()) || lifecycle() == nsh_core::platform::Lifecycle::Background
            })
            .child(inner)
            .into_element()
    } else {
        label(text, Type::Micro)
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(2)
            .text_color(move || if active { theme().foreground } else { theme().muted_foreground })
            .into_element()
    }
}

fn step_rail_rows(steps: Vec<TreeStep>) -> Vec<AnyElement> {
    steps
        .into_iter()
        .map(|step| {
            let arrives = motion().entering(motion::tree_row_arrives());
            let text_el: AnyElement = match step.status {
                TreeStepStatus::Running => shimmer_label(step.text, true),
                TreeStepStatus::Failed => label(step.text, Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(2)
                    .text_color(crate::ui::paint::DESTRUCTIVE)
                    .into_element(),
                TreeStepStatus::Done => label(step.text, Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(2)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element(),
            };
            view()
                .bind_motion(&arrives)
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_h(px(18.0))
                .child(step_icon_for(step.kind, step.status))
                .child(text_el)
                .into_element()
        })
        .collect()
}

/// Straight `1px` hairline-railed list of real sub-steps aligned directly beneath the `16px`
/// leading status mark center (`19.5pt` from the card's leading edge, text aligned at `36pt`).
pub fn step_rail_list(steps: Vec<TreeStep>, branch_tone: TreeTone) -> AnyElement {
    if steps.is_empty() {
        return view().into_element();
    }
    let rows = step_rail_rows(steps);
    view()
        .pr_3()
        .pb_2p5()
        .child(
            view()
                .ml(px(19.5))
                .pl(px(15.5))
                .border_l(px(1.0))
                .transition_colors()
                .duration(motion::BASE)
                .ease_out()
                .border_color(move || branch_tone.rail_color())
                .gap_1()
                .children(rows),
        )
        .into_element()
}

/// Hairline-railed sub-step list rendered inside a padded concentric member surface, centering
/// its `1px` vertical rail beneath a `mark_w` leading slot and aligning step icons to `mark_w + gap_w`.
pub fn inset_step_rail_list(steps: Vec<TreeStep>, branch_tone: TreeTone, mark_w: f32, gap_w: f32) -> AnyElement {
    if steps.is_empty() {
        return view().into_element();
    }
    let rail_left = (mark_w / 2.0 - 0.5).max(0.0);
    let content_pad = (mark_w + gap_w - rail_left - 1.0).max(0.0);
    let rows = step_rail_rows(steps);
    view()
        .ml(px(rail_left))
        .pl(px(content_pad))
        .border_l(px(1.0))
        .transition_colors()
        .duration(motion::BASE)
        .ease_out()
        .border_color(move || branch_tone.rail_color())
        .gap_1()
        .children(rows)
        .into_element()
}

/// Compact muted inline metadata label (borderless micro text) for team/agent metadata.
pub fn tree_meta_text(text_val: SharedString) -> Text {
    label(text_val, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
}

/// Compact disclosure chevron (`>` when collapsed, `⌄` when expanded).
pub fn disclosure_chevron(expanded: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .flex_shrink_0()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 12.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_shimmer_and_edge_sheen_shaders_compile_cleanly() {
        let shimmer = Shader::compile(SHIMMER_WGSL).expect("shimmer WGSL must compile");
        assert!(shimmer.animated(), "shimmer shader reads nsh.time");
        assert!(shimmer.uniforms().iter().any(|u| u.name.as_ref() == "highlight"));

        let sheen = Shader::compile(EDGE_SHEEN_WGSL).expect("edge sheen WGSL must compile");
        assert!(sheen.animated(), "edge sheen shader reads nsh.time");
    }

    #[test]
    fn elapsed_formatting_and_concise_outcome_clean_markdown() {
        assert_eq!(format_elapsed_ms(0).as_str(), "0.0s");
        assert_eq!(format_elapsed_ms(340).as_str(), "0.3s");
        assert_eq!(format_elapsed_ms(4_740).as_str(), "4.7s");
        assert_eq!(format_elapsed_ms(59_949).as_str(), "59.9s");
        assert_eq!(format_elapsed_ms(59_950).as_str(), "1m 00s");
        assert_eq!(format_elapsed_ms(60_000).as_str(), "1m 00s");
        assert_eq!(format_elapsed_ms(72_000).as_str(), "1m 12s");
        assert_eq!(format_elapsed_ms(3_660_000).as_str(), "1h 01m");

        assert_eq!(
            concise_outcome("```rust\nignored()\n```\n## **3 bikes** over `80 Nm`\nMore details").as_deref(),
            Some("3 bikes over 80 Nm")
        );
        assert_eq!(concise_outcome("   \n  "), None);
    }

    #[test]
    fn live_clock_keeps_ticking_when_upstream_state_updates_while_active() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn ClockBench() -> impl IntoElement {
            let runs = signal(vec![true, true]);
            let any_running = move || runs.with(|list| list.iter().any(|&r| r));
            let clock = live_clock_ms(any_running);
            let settled_one = signal(false);
            let pre_ticks = signal(0_u32);
            let post_ticks = signal(0_u32);
            effect(move || {
                let _ = clock.get();
                if settled_one.get_untracked() {
                    post_ticks.update(|n| *n += 1);
                } else {
                    pre_ticks.update(|n| *n += 1);
                }
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(
                        nsh_base::button()
                            .on_press(move || {
                                settled_one.set(true);
                                runs.set(vec![false, true]);
                            })
                            .child(text("Settle One")),
                    )
                    .child(text(move || format!("pre:{} post:{}", pre_ticks.get(), post_ticks.get())))
            })
        }

        let config = EngineConfig::new(Root::of::<ClockBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        // Wait for at least two clock reads, then mutate upstream `runs` while `any_running` stays true.
        app.wait_for("text:/pre:([2-9]|[1-9][0-9]+) post:0/")?;
        app.press("text:Settle One")?;
        // Clock must keep ticking after the upstream update (regression: previously froze forever).
        app.wait_for("text:/post:([3-9]|[1-9][0-9]+)/")?;
        Ok(())
    }

    #[test]
    fn auto_collapse_hold_completes_when_upstream_state_updates_during_hold() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn CollapseBench() -> impl IntoElement {
            let state = signal((true, 0_u32));
            let (holding, settled) = auto_collapse_hold(move || state.with(|s| s.0));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(nsh_base::button().on_press(move || state.set((false, 1))).child(text("Finish")))
                    .child(nsh_base::button().on_press(move || state.set((false, 2))).child(text("Update")))
                    .child(text(move || format!("holding:{} settled:{}", holding.get(), settled.get())))
            })
        }

        let config = EngineConfig::new(Root::of::<CollapseBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:holding:false settled:false")?;
        app.press("text:Finish")?;
        app.wait_for("text:holding:true settled:true")?;
        // Updating the upstream signal while settled must not cancel the 300ms auto-collapse timer.
        app.press("text:Update")?;
        app.wait_for("text:holding:false settled:true")?;
        Ok(())
    }

    #[test]
    fn live_settled_marks_only_live_running_to_settled_transitions() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SettledBench() -> impl IntoElement {
            let active = signal(true);
            let settled = live_settled(move || active.get());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(nsh_base::button().on_press(move || active.set(false)).child(text("Settle")))
                    .child(nsh_base::button().on_press(move || active.set(true)).child(text("Restart")))
                    .child(text(move || format!("settled:{}", settled.get())))
            })
        }

        let config = EngineConfig::new(Root::of::<SettledBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:settled:false")?;
        app.press("text:Settle")?;
        app.wait_for("text:settled:true")?;
        app.press("text:Restart")?;
        app.wait_for("text:settled:false")?;
        Ok(())
    }
}
