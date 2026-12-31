//! Quiet context window progress ring, Compact popover/sheet, and dismissible high-context nudge
//! bar for the composer Line.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{CompactMode, ContextUsage};
use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, dialog, input, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, color::Rgba, element::ImageSrc, prelude::*};

use super::menu::card;
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, button, focus_ring, hint_on, small_icon_button},
        icons::{Icon, data_url},
        layout::{BarButton, PageBar, stack, stacked},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

const POPOVER_W: f32 = 276.0;
const RING_SIZE: f32 = 14.0;
const WARN_PCT: u8 = 70;
const HIGH_PCT: u8 = 88;
const NUDGE_PCT: u8 = 80;
const IDLE_NUDGE_PCT: u8 = WARN_PCT;
const IDLE_NUDGE_TOKENS: u64 = 100_000;
const IDLE_NUDGE_MS: u64 = 5 * 60 * 1000;

/// Live context window telemetry for the currently open session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshot {
    pub used: u64,
    pub size: u64,
    pub cost_micro: Option<u64>,
    pub currency: Option<SharedString>,
    /// What the session went through so far, its subagents too.
    pub tokens: Option<u64>,
    pub compactions: usize,
    pub working: bool,
}

impl ContextSnapshot {
    pub fn percent(&self) -> Option<u8> {
        ContextUsage { used: self.used, size: self.size, ..ContextUsage::default() }.percent()
    }
}

/// Formats cumulative session cost in micro-units cleanly (`$0.06`, `<$0.01`, `0.12 EUR`).
pub fn format_cost(cost_micro: u64, currency: Option<&str>) -> SharedString {
    let usd = currency.is_none_or(|c| c.eq_ignore_ascii_case("USD"));
    if cost_micro == 0 {
        return SharedString::default();
    }
    let cents = (cost_micro + 5_000) / 10_000;
    if cost_micro > 0 && cents == 0 {
        return if usd { "<$0.01".into() } else { format!("<0.01 {}", currency.unwrap_or_default()).into() };
    }
    let whole = cents / 100;
    let frac = cents % 100;
    if usd {
        format!("${whole}.{frac:02}").into()
    } else {
        format!("{whole}.{frac:02} {}", currency.unwrap_or_default()).into()
    }
}

/// Returns a short, non-intrusive nudge reason when a resting session would benefit from
/// compaction: either utilization reached 80%+ or warning-level utilization (70%+ and 100k+
/// tokens) has been idle past typical prompt-cache TTL (5 minutes).
pub fn context_nudge_reason(used: u64, size: u64, resting: bool, idle_ms: u64) -> Option<SharedString> {
    if !resting || used == 0 {
        return None;
    }
    let pct = (ContextUsage { used, size, ..ContextUsage::default() }).percent()?;
    if pct >= NUDGE_PCT {
        return Some(tr_args("app.line_context.context_at_pct", &[("pct", &pct)]));
    }
    if pct >= IDLE_NUDGE_PCT && used >= IDLE_NUDGE_TOKENS && idle_ms >= IDLE_NUDGE_MS {
        return Some(tr_args("app.line_context.context_at_pct_idle", &[("pct", &pct)]));
    }
    None
}

fn svg_color(ink: AdaptiveColor) -> (String, f32) {
    let ink = Rgba::from(color(ink));
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    (format!("#{:02x}{:02x}{:02x}", byte(ink.r), byte(ink.g), byte(ink.b)), ink.a.clamp(0.0, 1.0))
}

pub(super) const CONTEXT_MENU_ID: &str = "context\u{1e}open";

pub(super) fn context_is_high(pct: Option<u8>) -> bool {
    pct.is_some_and(|p| p >= WARN_PCT)
}

pub(super) fn context_alert_color(pct: Option<u8>) -> Option<AdaptiveColor> {
    match pct {
        Some(p) if p >= HIGH_PCT => Some(theme().destructive),
        Some(p) if p >= WARN_PCT => Some(tokens::ink(Ink::Attention)),
        _ => None,
    }
}

pub(super) fn context_menu_item(snap: &ContextSnapshot) -> MenuButtonItem {
    let subtitle: SharedString = match snap.percent() {
        Some(pct) => format!("{pct}% \u{00b7} {}", token_summary(snap)).into(),
        None => token_summary(snap),
    };
    MenuButtonItem::new(CONTEXT_MENU_ID, tr("app.line_context.context_window"))
        .icon("gauge.medium")
        .svg(Icon::Gauge.bar_symbol())
        .subtitle(subtitle)
}

pub(super) fn context_sheet(
    snapshot: impl Fn() -> ContextSnapshot + Copy + 'static,
    open: Signal<bool>,
    on_compact: impl Fn(Option<String>, CompactMode) + Copy + 'static,
) -> impl IntoElement {
    let focus = signal(String::new());
    let run = move |mode: CompactMode| {
        let instructions = {
            let raw = focus.get_untracked();
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        focus.set(String::new());
        open.set(false);
        on_compact(instructions, mode);
    };
    let close = move || open.set(false);
    when(
        move || open.get(),
        move || {
            let done = BarButton::new("done-context", Icon::Check, "checkmark", || tr("common.done"), close);
            let keyboard = || keyboard_height().0 > 0.0;
            let body = view().flex_1().min_h(px(0.0)).pb_keyboard().child(
                scroll().flex_1().min_h(px(0.0)).keyboard_taps(KeyboardTaps::Handled).child(
                    view()
                        .px_safe_area()
                        .pb_safe_area()
                        .style_when(keyboard, |s| s.pb(px(0.0)))
                        .child(view().p_4().child(popover_body(snapshot, focus, run))),
                ),
            );
            let page =
                stacked("context", Some(PageBar::new(|| tr("app.line_context.context")).trail([done])), || {}, body);
            dialog()
                .presentation(ModalPresentation::FormSheet)
                .detents(vec![SheetDetent::Medium, SheetDetent::Large])
                .grabber(true)
                .on_cancel(close)
                .child(stack(page, None::<View>))
        },
    )
}

fn ring_ink(pct: Option<u8>) -> AdaptiveColor {
    match pct {
        Some(p) if p >= HIGH_PCT => theme().destructive,
        Some(p) if p >= WARN_PCT => tokens::ink(Ink::Attention),
        _ => theme().foreground.opacity(0.68),
    }
}

fn tone_text_ink(pct: Option<u8>) -> AdaptiveColor {
    match pct {
        Some(p) if p >= HIGH_PCT => theme().destructive,
        Some(p) if p >= WARN_PCT => tokens::ink(Ink::AttentionText),
        _ => theme().muted_foreground,
    }
}

fn context_ring(pct: impl Fn() -> Option<u8> + Copy + 'static, size: f32) -> impl IntoElement {
    let drawn = move || {
        let ratio = pct().map_or(0.25_f32, |p| (p as f32 / 100.0).clamp(0.0, 1.0));
        let radius = 5.8_f32;
        let around = 2.0 * std::f32::consts::PI * radius;
        let filled = around * ratio;
        let (track, track_a) = svg_color(theme().foreground.opacity(0.14));
        let (ink, ink_a) = svg_color(ring_ink(pct()));
        let arc = if filled > 0.0 {
            format!(
                r#"<circle cx="8" cy="8" r="{radius}" fill="none" stroke="{ink}" stroke-opacity="{ink_a:.3}" stroke-width="1.85" stroke-linecap="round" stroke-dasharray="{filled:.3} {around:.3}" transform="rotate(-90 8 8)"/>"#
            )
        } else {
            String::new()
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="{radius}" fill="none" stroke="{track}" stroke-opacity="{track_a:.3}" stroke-width="1.85"/>{arc}</svg>"#
        );
        ImageSrc::from(data_url(&svg))
    };
    image(drawn).size(px(size)).flex_shrink_0()
}

fn token_summary(snap: &ContextSnapshot) -> SharedString {
    if snap.size > 0 {
        format!("{} / {} tokens", ContextUsage::format_tokens(snap.used), ContextUsage::format_tokens(snap.size)).into()
    } else {
        format!("{} tokens", ContextUsage::format_tokens(snap.used)).into()
    }
}

/// What the session took so far: its tokens and its cost, each when the agent says it.
fn spent(snap: &ContextSnapshot) -> SharedString {
    let tokens = snap.tokens.filter(|tokens| *tokens > 0).map(|tokens| {
        tr_args("app.line_context.n_tokens_in_all", &[("n", &ContextUsage::format_tokens(tokens))]).to_string()
    });
    let cost = format_cost(snap.cost_micro.unwrap_or_default(), snap.currency.as_deref()).to_string();
    let said: Vec<String> = tokens.into_iter().chain((!cost.is_empty()).then_some(cost)).collect();
    said.join(" \u{b7} ").into()
}

fn compaction_history(count: usize) -> Option<SharedString> {
    match count {
        0 => None,
        1 => Some(tr("app.line_context.compacted_once")),
        n => Some(tr_args("app.line_context.compacted_n_times", &[("n", &n)])),
    }
}

fn with_compactions(text: SharedString, count: usize) -> SharedString {
    match compaction_history(count) {
        Some(history) => format!("{text} · {history}").into(),
        None => text,
    }
}

fn trigger_spoken(snap: &ContextSnapshot) -> SharedString {
    match snap.percent() {
        Some(pct) => tr_args_string(
            "app.line_context.context_window_used_of_total_tokens_pct",
            &[
                ("used", &ContextUsage::format_tokens(snap.used)),
                ("total", &ContextUsage::format_tokens(snap.size)),
                ("pct", &pct),
            ],
        )
        .into(),
        None => {
            tr_args("app.line_context.context_window_used_tokens", &[("used", &ContextUsage::format_tokens(snap.used))])
        }
    }
}

fn trigger_chip(
    snapshot: impl Fn() -> ContextSnapshot + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let pct = move || snapshot().percent();
    let short_text = move || {
        let snap = snapshot();
        match snap.percent() {
            Some(p) => SharedString::from(format!("{p}%")),
            None => SharedString::from(ContextUsage::format_tokens(snap.used)),
        }
    };
    let tip = move || -> SharedString {
        let snap = snapshot();
        with_compactions(
            tr_args("app.line_context.context_window_model", &[("model", &token_summary(&snap))]),
            snap.compactions,
        )
    };
    let tone = move || tone_text_ink(pct());
    let show_text = move || !room::compact();
    let height = ButtonSize::Xs.height();
    let reach = if is_desktop() { 0.0 } else { ((room::touch_target() - height) / 2.0).max(0.0) };
    nsh_base::button()
        .test_id("context-meter")
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .h(px(height))
        .when(reach > 0.0, |b| b.hit_slop(EdgeInsets { top: px(reach), bottom: px(reach), ..Default::default() }))
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED))
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(|| theme().border.opacity(0.45)))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let snap = snapshot();
            Some(with_compactions(trigger_spoken(&snap), snap.compactions))
        })
        .child(hint_on(tip, Placement::Top))
        .child(context_ring(pct, RING_SIZE))
        .child(when(show_text, move || {
            label(short_text, Type::Meta).font_weight(FontWeight::MEDIUM).tabular_nums().text_color(tone)
        }))
}

fn popover_body(
    snapshot: impl Fn() -> ContextSnapshot + Copy + 'static,
    focus: Signal<String>,
    on_run: impl Fn(CompactMode) + Copy + 'static,
) -> View {
    let pct = move || snapshot().percent();
    let pct_label = move || pct().map(|p| SharedString::from(format!("{p}%"))).unwrap_or_default();
    let tokens_line = move || token_summary(&snapshot());
    let spent_line = move || spent(&snapshot());
    let history = move || compaction_history(snapshot().compactions);
    let working = move || snapshot().working;
    let pct_ratio = move || pct().map_or(0.0_f32, |p| (p as f32 / 100.0).clamp(0.0, 1.0));

    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(label(Tr("app.line_context.context_window_2"), Type::Step).font_weight(STRONG))
        .child(when(
            move || pct().is_some(),
            move || {
                label(pct_label, Type::Step).font_weight(STRONG).tabular_nums().text_color(move || tone_text_ink(pct()))
            },
        ));

    let bar = when(
        move || snapshot().size > 0,
        move || {
            view().w_full().h(px(4.0)).rounded_full().overflow_hidden().bg(|| theme().foreground.opacity(0.10)).child(
                view()
                    .h_full()
                    .rounded_full()
                    .w(move || relative(pct_ratio().max(if pct_ratio() > 0.0 { 0.03 } else { 0.0 })))
                    .bg(move || match pct() {
                        Some(p) if p >= HIGH_PCT => theme().destructive,
                        Some(p) if p >= WARN_PCT => tokens::ink(Ink::Attention),
                        _ => tokens::ink(Ink::Live),
                    }),
            )
        },
    );

    let stats = view()
        .gap_0p5()
        .child(label(tokens_line, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
        .child(when(
            move || !spent_line().is_empty(),
            move || label(spent_line, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
        ))
        // The meter's tooltip says it on a desktop; a touch screen has no tooltips.
        .child(when(
            move || !is_desktop() && history().is_some(),
            move || label(move || history().unwrap_or_default(), Type::Micro).text_color(crate::ui::paint::MUTED_FG),
        ));

    let field = input()
        .test_id("compact-focus-input")
        .value(move || focus.get())
        .on_change(move |text: &str| focus.set(text.to_owned()))
        .on_submit(move |_: &str| {
            if !untracked(working) {
                on_run(CompactMode::Auto);
            }
        })
        .placeholder(tr_string("app.line_context.keep_focus_on_optional"))
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(Tr("app.line_context.focus_instructions_for_compaction"))
        .w_full()
        .h(px(room::small() + 4.0))
        .px_2p5()
        .text_size(px(if room::fingers() { 16.0 } else { 13.0 }))
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .text_color(crate::ui::paint::FOREGROUND)
        .focus_visible(focus_ring);

    let actions = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(
            button(Variant::Primary, ButtonSize::Sm, || tr("app.line_context.compact_now"))
                .test_id("compact-now")
                .disabled(working)
                .on_press(move || on_run(CompactMode::Auto))
                .nav_focus_ring_scoped_when(
                    NavZone::Session,
                    0,
                    0,
                    true,
                    move || !working(),
                    move || {
                        on_run(CompactMode::Auto);
                        true
                    },
                ),
        )
        .child(
            button(Variant::Ghost, ButtonSize::Sm, || tr("app.line_context.compact_reset"))
                .test_id("compact-reset")
                .disabled(working)
                .on_press(move || on_run(CompactMode::FreshHandoff))
                .nav_focus_scoped_when(
                    NavZone::Session,
                    0,
                    10,
                    false,
                    move || !working(),
                    move || {
                        on_run(CompactMode::FreshHandoff);
                        true
                    },
                ),
        );

    let busy_note = when(working, move || {
        label(Tr("app.line_context.wait_for_the_current_turn_to_finish_befo"), Type::Micro)
            .text_pretty()
            .text_color(crate::ui::paint::MUTED_FG)
    });

    view().gap_2p5().child(header).child(bar).child(stats).child(field).child(actions).child(busy_note)
}

/// Quiet composer context meter chip with anchored popover (desktop) or native sheet (mobile).
pub struct ContextMeter<Snapshot, Compact> {
    pub snapshot: Snapshot,
    pub on_compact: Compact,
}

impl<Snapshot, Compact> ContextMeter<Snapshot, Compact>
where
    Snapshot: Fn() -> ContextSnapshot + Copy + 'static,
    Compact: Fn(Option<String>, CompactMode) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { snapshot, on_compact } = self;
        let open = signal(false);
        let focus = signal(String::new());
        let run = move |mode: CompactMode| {
            let instructions = {
                let raw = focus.get_untracked();
                let trimmed = raw.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            };
            focus.set(String::new());
            open.set(false);
            on_compact(instructions, mode);
        };

        if !is_desktop() {
            return view()
                .child(trigger_chip(snapshot, move || open.get()).on_press(move || open.set(true)))
                .child(context_sheet(snapshot, open, on_compact))
                .into_element();
        }

        let trigger = trigger_chip(snapshot, move || open.get()).nav_focus_scoped(
            crate::keybindings::NavZone::Session,
            2,
            50,
            false,
            move || {
                open.update(|now| *now = !*now);
                true
            },
        );
        motion::animate_popover(
            popover()
                .open(move || Some(open.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(now, _) = event {
                        open.set(*now);
                    }
                })
                .placement(Placement::Top)
                .align(Align::End)
                .offset(px(8.0))
                .margin(px(room::MARGIN))
                .trigger(trigger)
                .child(dynamic(move || {
                    focus_scope(
                        NavZone::Session,
                        move || open.get(),
                        true,
                        Some(Rc::new(move || {
                            open.set(false);
                            true
                        })),
                        move || card(POPOVER_W).p_3().child(popover_body(snapshot, focus, run)),
                    )
                })),
            Placement::Top,
            Align::End,
        )
        .into_element()
    }
}

/// Dismissible inline offer bar shown above the Line when a resting session has high context
/// utilization or a large idle context window. Never hijacks Enter.
pub struct ContextNudgeBar<Reason, Pct, Compact, Dismiss> {
    pub reason: Reason,
    pub percent: Pct,
    pub on_compact: Compact,
    pub on_dismiss: Dismiss,
}

impl<Reason, Pct, Compact, Dismiss> ContextNudgeBar<Reason, Pct, Compact, Dismiss>
where
    Reason: Fn() -> SharedString + Copy + 'static,
    Pct: Fn() -> Option<u8> + Copy + 'static,
    Compact: Fn() + Copy + 'static,
    Dismiss: Fn() + Copy + 'static,
{
    pub fn build(self) -> View {
        let Self { reason, percent, on_compact, on_dismiss } = self;
        let bar = view().test_id("context-nudge").w_full().flex_row().items_center().gap_2().px_2p5().py_1p5();
        let bar = if super::afloat() {
            super::afloat_surface(bar.pl_3p5().pr_1p5().rounded_full())
        } else {
            bar.border_b_1().border_color(|| theme().border.opacity(0.65))
        };
        bar.child(context_ring(percent, 13.0))
            .child(
                label(reason, Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(
                button(Variant::Default, ButtonSize::Sm, || tr("app.line_context.compact"))
                    .test_id("context-nudge-compact")
                    .on_press(on_compact)
                    .nav_focus_scoped(NavZone::Session, 1, 70, false, move || {
                        on_compact();
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::Close, || tr("app.line_context.dismiss_context_suggestion"))
                    .test_id("context-nudge-dismiss")
                    .on_press(on_dismiss)
                    .nav_focus_scoped(NavZone::Session, 1, 72, false, move || {
                        on_dismiss();
                        true
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_costs_and_evaluates_nudge_thresholds() {
        assert!(format_cost(0, Some("USD")).is_empty());
        assert_eq!(format_cost(60_000, Some("USD")), "$0.06");
        assert_eq!(format_cost(1_245_000, Some("USD")), "$1.25");
        assert_eq!(format_cost(2_500, Some("USD")), "<$0.01");
        assert_eq!(format_cost(50_000, Some("EUR")), "0.05 EUR");

        assert_eq!(context_nudge_reason(170_000, 200_000, false, 0), None, "never nudge while working");
        assert_eq!(context_nudge_reason(140_000, 200_000, true, 10_000), None, "70% fresh session is quiet");
        assert_eq!(context_nudge_reason(168_000, 200_000, true, 10_000).as_deref(), Some("Context at 84%"));
        assert_eq!(
            context_nudge_reason(204_000, 1_000_000, true, 10 * 60 * 1000),
            None,
            "low percentage on a large context window does not nudge even when idle"
        );
        assert_eq!(
            context_nudge_reason(118_000, 1_000_000, true, 6 * 60 * 1000),
            None,
            "12% of a 1M window does not nudge"
        );
        assert_eq!(
            context_nudge_reason(204_000, 0, true, 10 * 60 * 1000),
            None,
            "unknown context window size does not nudge"
        );
        assert_eq!(
            context_nudge_reason(140_000, 200_000, true, 6 * 60 * 1000).as_deref(),
            Some("Context at 70% \u{00b7} idle")
        );
        assert_eq!(
            context_nudge_reason(720_000, 1_000_000, true, 6 * 60 * 1000).as_deref(),
            Some("Context at 72% \u{00b7} idle")
        );
        assert_eq!(
            context_nudge_reason(48_000, 64_000, true, 10 * 60 * 1000),
            None,
            "under 100k idle tokens does not nudge below 80%"
        );
    }

    #[component]
    fn MeterBench() -> impl IntoElement {
        let snap = signal(ContextSnapshot {
            used: 142_000,
            size: 200_000,
            cost_micro: Some(48_000),
            currency: Some("USD".into()),
            tokens: Some(1_240_000),
            compactions: 1,
            working: false,
        });
        let last = signal(SharedString::default());
        let content = move || {
            let meter = ContextMeter {
                snapshot: move || snap.get(),
                on_compact: move |instructions: Option<String>, mode: CompactMode| {
                    last.set(SharedString::from(format!("{mode:?}|{}", instructions.unwrap_or_default())));
                },
            }
            .build();
            view()
                .size_full()
                .p_4()
                .justify_end()
                .items_end()
                .child(label(move || last.get(), Type::Micro).test_id("dispatched"))
                .child(meter)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn context_meter_opens_popover_and_dispatches_compact_with_focus() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<MeterBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(420.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:context-meter").unwrap();
        app.hover("id:context-meter").unwrap();
        app.wait_for("text:/Compacted once/").unwrap();
        app.press("id:context-meter").unwrap();
        app.wait_for("text:/Context window/").unwrap();
        app.wait_for("text:/142k \\/ 200k tokens/").unwrap();
        app.wait_for("text:/^1\\.2M tokens in all \u{b7} \\$0\\.05$/").unwrap();

        app.type_text("id:compact-focus-input", "keep auth diff").unwrap();
        app.press("id:compact-now").unwrap();
        app.wait_for("text:Auto|keep auth diff").unwrap();

        app.press("id:context-meter").unwrap();
        app.wait_for("id:compact-reset").unwrap();
        app.press("id:compact-reset").unwrap();
        app.wait_for("text:FreshHandoff|").unwrap();
    }

    #[test]
    fn a_touch_screen_says_in_the_sheet_what_a_desktop_says_in_the_tooltip() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<MeterBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size { width: px(390.0), height: px(700.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:context-meter").unwrap();
        assert_eq!(app.screen().count("text:/Compacted once/").unwrap(), 0);
        app.press("id:context-meter").unwrap();
        app.wait_for("text:/^Compacted once$/").unwrap();
    }

    #[component]
    fn NudgeBench() -> impl IntoElement {
        let status = signal(SharedString::default());
        let content = move || {
            let bar = ContextNudgeBar {
                reason: || SharedString::from("Context at 84%"),
                percent: || Some(84),
                on_compact: move || status.set("compacted".into()),
                on_dismiss: move || status.set("dismissed".into()),
            }
            .build();
            view().size_full().p_4().child(bar).child(label(move || status.get(), Type::Micro))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn context_nudge_bar_compacts_or_dismisses_cleanly() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<NudgeBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(240.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:/Context at 84%/").unwrap();
        app.press("id:context-nudge-compact").unwrap();
        app.wait_for("text:compacted").unwrap();
        app.press("id:context-nudge-dismiss").unwrap();
        app.wait_for("text:dismissed").unwrap();
    }
}
