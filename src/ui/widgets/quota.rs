//! Displays for agents' remaining quota, reset countdowns, and provider-granted reset tickets:
//! - [`quota_strip`]: expandable at-a-glance card above the sidebar footer (or top of a narrow desktop list).
//! - [`quota_sheet`]: modal breakdown sheet for phones, opened from the bottom capsule's Quota button.
//! - [`quota_glance_for`]: compact inline bar + percentage for Settings rows and the Line's Agent menu.
//! - [`quota_details`]: full per-window breakdown with reset countdowns and tickets for Settings.

use std::rc::Rc;

use icebow_proto::{AgentQuota, QuotaCredits, QuotaWindow, ResetTickets};
use nsh_base::theme;
use nsh_core::{
    color::{Rgba, rgb},
    element::ImageSrc,
    prelude::*,
};

use crate::timeline;
use crate::ui::{
    button::{NavFocusable, Size, Variant, button, focus_ring, pressable, small_icon_button},
    icons::{Icon, data_url, icon, icon_of},
    layout::dialog_frame_with,
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

/// Remaining percentage at or below which quota shifts from calm live ink to attention amber.
const LOW_THRESHOLD: u8 = 25;
/// Maximum scrollable height for the expanded quota breakdown on phone/compact layouts.
const EXPANDED_MAX_H_COMPACT: f32 = 280.0;
/// Maximum scrollable height for the expanded quota breakdown inside the desktop sidebar.
const EXPANDED_MAX_H_DESKTOP: f32 = 440.0;
/// Maximum visual slots per collapsed row in the sidebar quota strip (dual concentric rings fit
/// up to four providers cleanly on one line).
const MAX_ROW_SLOTS: usize = 4;
/// Color stops (remaining %, (r, g, b)) for the continuous green -> red bar ramp on light themes.
const RAMP_LIGHT: [(u8, (u8, u8, u8)); 4] = [
    (0, (0xC4, 0x2B, 0x1E)),   // red
    (25, (0xDF, 0x5E, 0x14)),  // orange
    (55, (0xD9, 0x9B, 0x00)),  // amber
    (100, (0x1E, 0x9E, 0x52)), // green
];
/// Color stops (remaining %, (r, g, b)) for the continuous green -> red bar ramp on dark themes.
const RAMP_DARK: [(u8, (u8, u8, u8)); 4] = [
    (0, (0xFF, 0x64, 0x5C)),   // red
    (25, (0xFB, 0x92, 0x3C)),  // orange
    (55, (0xF2, 0xC9, 0x4C)),  // amber
    (100, (0x3E, 0xCF, 0x7A)), // green
];

fn sample_ramp(pct: u8, stops: &[(u8, (u8, u8, u8))]) -> u32 {
    let p = pct.min(100);
    for pair in stops.windows(2) {
        let ((p0, c0), (p1, c1)) = (pair[0], pair[1]);
        if p <= p1 {
            let t = if p1 == p0 { 0.0 } else { f32::from(p - p0) / f32::from(p1 - p0) };
            let lerp =
                |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u32;
            return (lerp(c0.0, c1.0) << 16) | (lerp(c0.1, c1.1) << 8) | lerp(c0.2, c1.2);
        }
    }
    let (_, (r, g, b)) = stops[stops.len() - 1];
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Smooth green-to-red fill color for a remaining-quota progress bar (100% green -> 0% red).
fn progress_color(remaining_pct: u8, spent: bool) -> AdaptiveColor {
    let pct = if spent { 0 } else { remaining_pct.min(100) };
    AdaptiveColor::new(rgb(sample_ramp(pct, &RAMP_LIGHT)), rgb(sample_ramp(pct, &RAMP_DARK)))
}

/// Thickness of quota progress bars.
const BAR_H: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaTone {
    Healthy,
    Low,
    Spent,
    Unlimited,
}

impl QuotaTone {
    pub fn of_window(remaining_pct: u8, spent: bool) -> Self {
        if spent || remaining_pct == 0 {
            Self::Spent
        } else if remaining_pct <= LOW_THRESHOLD {
            Self::Low
        } else {
            Self::Healthy
        }
    }

    pub fn of_quota(quota: &AgentQuota) -> Self {
        Glance::of_agent(quota).tone()
    }

    fn text_color(self) -> AdaptiveColor {
        match self {
            Self::Healthy => theme().foreground,
            Self::Low => tokens::ink(Ink::AttentionText),
            Self::Spent => theme().destructive,
            Self::Unlimited => theme().muted_foreground,
        }
    }
}

/// One quota-capable agent in the expandable at-a-glance strip and sheet; `quota` is `None` while
/// its first reading is still loading or after a failed fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaEntry {
    pub id: SharedString,
    pub name: SharedString,
    pub glyph: Icon,
    pub quota: Option<AgentQuota>,
    /// Optional source computer label shown quietly in expanded views when a provider comes only
    /// from another paired computer, or is signed in there as someone else.
    pub host: Option<SharedString>,
}

/// What the strip shows for a quota-supported agent whose reading hasn't arrived or failed to load.
const UNKNOWN: &str = "\u{2014}";
/// The expanded strip's note for such an agent.
const UNKNOWN_NOTE: &str = "Couldn\u{2019}t load quota yet. Refresh to try again.";

/// What a compact glance reads: one window, if any, and whether nothing runs.
#[derive(Clone, Copy)]
struct Glance<'a> {
    quota: &'a AgentQuota,
    window: Option<&'a QuotaWindow>,
    spent: bool,
}

impl<'a> Glance<'a> {
    /// The agent as a whole: its tightest window, spent when any window is.
    fn of_agent(quota: &'a AgentQuota) -> Self {
        Self { quota, window: quota.binding_window(), spent: quota.is_spent() }
    }

    /// The agent running `model` (empty when not known): that model's pool's window, so another
    /// pool running out does not read as this one.
    fn of_model(quota: &'a AgentQuota, model: &str) -> Self {
        let window = quota.glance_window(Some(model).filter(|model| !model.is_empty()));
        Self { quota, window, spent: quota.spent || window.is_some_and(|window| window.remaining_pct == 0) }
    }

    fn tone(self) -> QuotaTone {
        match self.window {
            _ if self.spent => QuotaTone::Spent,
            Some(window) => QuotaTone::of_window(window.remaining_pct, false),
            None if self.quota.credits.as_ref().is_some_and(|credits| credits.unlimited) => QuotaTone::Unlimited,
            None => QuotaTone::Healthy,
        }
    }

    fn text(self) -> String {
        if self.spent {
            return "0%".to_owned();
        }
        if let Some(window) = self.window {
            return format!("{}%", window.remaining_pct);
        }
        match &self.quota.credits {
            Some(credits) if credits.unlimited => "Unlimited".to_owned(),
            Some(credits) => credits.balance.clone(),
            None => String::new(),
        }
    }

    fn view(self) -> View {
        let tone = self.tone();
        let bar = self.window.map(|window| quota_meter(window.remaining_pct, self.spent, Some(38.0)));
        view().flex_row().flex_shrink_0().items_center().gap_1p5().child(bar).child(
            label(SharedString::from(self.text()), Type::Micro)
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || tone.text_color()),
        )
    }
}

/// Short value text for a quota snapshot (`72%`, `0%`, `Unlimited`).
pub fn glance_text(quota: &AgentQuota) -> String {
    Glance::of_agent(quota).text()
}

/// [`glance_text`] for the agent running `model` (empty when not known).
pub fn glance_text_for(quota: &AgentQuota, model: &str) -> String {
    Glance::of_model(quota, model).text()
}

/// Concise subtitle for mobile native menus (`72% left`, `18% left · resets in 1h 42m`, `0% left · resets in 42m`),
/// scoped to the pool of `model` (empty when not known, preferring Gemini on multi-pool agents such as Antigravity).
pub fn quota_subtitle_for(quota: &AgentQuota, model: &str, now_ms: f64) -> String {
    let model = (!model.is_empty()).then_some(model);
    let binding = quota.binding_window_for(model);
    let spent = quota.spent || binding.is_some_and(|w| w.remaining_pct == 0);
    let mut parts = Vec::new();
    if spent {
        parts.push("0% left".to_owned());
    } else if let Some(binding) = binding {
        parts.push(format!("{}% left", binding.remaining_pct));
    } else if let Some(credits) = &quota.credits {
        if credits.unlimited {
            parts.push("Unlimited".to_owned());
        } else if !credits.balance.is_empty() {
            parts.push(credits.balance.clone());
        }
    }
    if let Some(binding) = binding
        && binding.resets_at_ms > 0
        && (spent || binding.remaining_pct <= LOW_THRESHOLD)
    {
        let when = timeline::resets_in(now_ms, binding.resets_at_ms);
        if when != "now" {
            parts.push(format!("resets in {when}"));
        }
    }
    parts.join(" \u{00b7} ")
}

/// Spoken label for one reset-ticket summary (`2 reset tickets`, `1 reset ticket`, `0 reset tickets`).
pub fn tickets_label(available: u32) -> String {
    match available {
        1 => "1 reset ticket".to_owned(),
        n => format!("{n} reset tickets"),
    }
}

/// Countdown phrase for a window's reset time (`Resets in 2h 14m`, `Resetting…`, or empty if unknown).
pub fn reset_phrase(now_ms: f64, resets_at_ms: u64) -> String {
    if resets_at_ms == 0 {
        return String::new();
    }
    match timeline::resets_in(now_ms, resets_at_ms).as_str() {
        "now" => "Resetting\u{2026}".to_owned(),
        left => format!("Resets in {left}"),
    }
}

/// Reusable 3pt remaining-quota bar.
pub fn quota_meter(remaining_pct: u8, spent: bool, width: Option<f32>) -> View {
    let tone = QuotaTone::of_window(remaining_pct, spent);
    let share = if spent { 0.0_f32 } else { (f32::from(remaining_pct) / 100.0).clamp(0.0, 1.0) };
    let track = view()
        .h(px(BAR_H))
        .rounded_full()
        .overflow_hidden()
        .bg(move || if tone == QuotaTone::Spent { theme().destructive.opacity(0.22) } else { theme().muted });
    let track = match width {
        Some(w) => track.w(px(w)).flex_shrink_0(),
        None => track.w_full(),
    };
    let fill = (share > 0.0).then(|| {
        let color = progress_color(remaining_pct, spent);
        view()
            .h_full()
            .rounded_full()
            .bg(move || color)
            .transition_all()
            .duration(motion::BASE)
            .ease_out()
            .w(relative(share.max(0.03)))
    });
    track.child(fill)
}

/// Compact inline meter + tabular percentage for the agent running `model` (empty when not known),
/// used on Settings' agents and the Line's Agent menu.
pub fn quota_glance_for(quota: &AgentQuota, model: &str) -> View {
    Glance::of_model(quota, model).view()
}

/// One window row in the expanded breakdown: label, live relative reset countdown, `%`, and bar.
fn window_row(window: &QuotaWindow, now_ms: f64) -> View {
    let is_spent = window.remaining_pct == 0;
    let tone = QuotaTone::of_window(window.remaining_pct, is_spent);
    let reset = reset_phrase(now_ms, window.resets_at_ms);
    let pct_text = format!("{}%", window.remaining_pct);
    let spoken = if reset.is_empty() {
        format!("{}: {pct_text} remaining", window.label)
    } else {
        format!("{}: {pct_text} remaining, {reset}", window.label)
    };
    let top = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            label(SharedString::from(window.label.clone()), Type::Micro)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(|| theme().muted_foreground),
        )
        .child((!reset.is_empty()).then(|| {
            label(SharedString::from(reset), Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .number_of_lines(1)
                .text_color(|| theme().muted_foreground)
        }))
        .child(
            label(SharedString::from(pct_text), Type::Micro)
                .flex_shrink_0()
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || tone.text_color()),
        )
        .child(left_word());
    view()
        .gap_1()
        .accessible(true)
        .role(AccessibilityRole::Progressbar)
        .label(SharedString::from(spoken))
        .child(top)
        .child(quota_meter(window.remaining_pct, is_spent, None))
}

/// Inline confirmation + callback for redeeming a provider-granted reset ticket.
#[derive(Clone)]
pub struct UseTicketAction {
    pub confirming: Signal<Option<String>>,
    pub on_use: Rc<dyn Fn(Option<String>)>,
}

struct TicketStubAction {
    action: UseTicketAction,
    confirm_key: String,
    ticket_id: Option<String>,
    spoken_target: String,
}

fn ticket_strip_height() -> f32 {
    if !is_desktop() {
        tokens::touch_target()
    } else if tokens::fingers() {
        36.0
    } else {
        34.0
    }
}

/// Decorative vertical dashed perforation separating a ticket's body from its tear-off `Use` stub.
fn ticket_perforation(active: bool) -> View {
    let dashes: Vec<View> = (0..5)
        .map(|_| {
            view()
                .w(px(1.0))
                .h(px(3.0))
                .rounded_full()
                .bg(move || if active { tokens::ink(Ink::Live).opacity(0.36) } else { theme().border })
        })
        .collect();
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.5))
        .py_1()
        .self_stretch()
        .flex_shrink_0()
        .accessibility_elements_hidden(true)
        .child(dashes)
}

/// Full-height tear-off stub button on the trailing edge of a reset ticket strip, or inline
/// `Cancel` / `Confirm` controls at matching height while confirming.
fn ticket_stub_trailing(stub: TicketStubAction, active: bool) -> impl IntoElement {
    let confirming = stub.action.confirming;
    let on_use = stub.action.on_use;
    let confirm_key = stub.confirm_key;
    let ticket_id = stub.ticket_id;
    let spoken_target = stub.spoken_target;
    dynamic(move || {
        let is_confirming = confirming.get().as_deref() == Some(confirm_key.as_str());
        if is_confirming {
            let on_use = on_use.clone();
            let ticket_id = ticket_id.clone();
            let confirm_label = SharedString::from(format!("Confirm using {spoken_target}"));
            let on_use_nav = on_use.clone();
            let ticket_id_nav = ticket_id.clone();
            return view()
                .flex_row()
                .items_center()
                .gap_1()
                .pr_1p5()
                .flex_shrink_0()
                .child(
                    button(Variant::Ghost, Size::Xs, "Cancel")
                        .on_press(move || confirming.set(None))
                        .nav_focus_in_trap(2, 100, false, move || {
                            confirming.set(None);
                            true
                        }),
                )
                .child(
                    button(Variant::Primary, Size::Xs, "Confirm")
                        .accessibility_label(confirm_label)
                        .on_press(move || {
                            confirming.set(None);
                            (on_use)(ticket_id.clone());
                        })
                        .nav_focus_in_trap(2, 101, false, move || {
                            confirming.set(None);
                            (on_use_nav)(ticket_id_nav.clone());
                            true
                        }),
                )
                .into_element();
        }
        let confirm_key_press = confirm_key.clone();
        let confirm_key_nav = confirm_key.clone();
        let use_label = SharedString::from(format!("Use {spoken_target}"));
        let tear_off = pressable()
            .self_stretch()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .min_w(px(56.0))
            .px_3()
            .rounded_tr(|| tokens::corner(Corner::Small))
            .rounded_br(|| tokens::corner(Corner::Small))
            .text_color(|| tokens::ink(Ink::Live))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| tokens::ink(Ink::Live).opacity(0.12)))
            .active(|s| s.bg(|| tokens::ink(Ink::Live).opacity(0.22)))
            .accessibility_label(use_label)
            .on_press(move || confirming.set(Some(confirm_key_press.clone())))
            .nav_focus_in_trap(2, 100, false, move || {
                confirming.set(Some(confirm_key_nav.clone()));
                true
            })
            .child(label("Use", Type::Micro).font_weight(STRONG).number_of_lines(1));
        view()
            .flex_row()
            .items_center()
            .self_stretch()
            .flex_shrink_0()
            .child(ticket_perforation(active))
            .child(tear_off)
            .into_element()
    })
}

/// One tactile reset-ticket strip: leading info, expiry (hidden while confirming so the label
/// keeps room), and an optional perforated tear-off `Use` stub on the trailing edge.
fn ticket_strip(
    lead: impl IntoElement,
    expiry: Option<SharedString>,
    active: bool,
    stub: Option<TicketStubAction>,
) -> View {
    let strip_h = ticket_strip_height();
    let confirm_state = stub.as_ref().map(|s| (s.action.confirming, s.confirm_key.clone()));
    let is_confirming_bg = confirm_state.clone();
    let is_confirming_border = confirm_state.clone();
    let exp_node = expiry.map(|says| {
        let confirm_state = confirm_state.clone();
        when(
            move || confirm_state.as_ref().is_none_or(|(sig, key)| sig.get().as_deref() != Some(key.as_str())),
            move || {
                label(says.clone(), Type::Micro)
                    .flex_shrink_0()
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(|| theme().muted_foreground)
            },
        )
    });
    let has_stub = stub.is_some();
    let body = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2()
        .pl_2p5()
        .when(has_stub, |v| v.pr_2())
        .when(!has_stub, |v| v.pr_2p5())
        .child(lead)
        .child(exp_node);
    let trailing = stub.map(|s| ticket_stub_trailing(s, active));
    view()
        .flex_row()
        .items_center()
        .min_h(px(strip_h))
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .bg(move || {
            if !active {
                return theme().muted.opacity(0.5);
            }
            let confirming =
                is_confirming_bg.as_ref().is_some_and(|(sig, key)| sig.get().as_deref() == Some(key.as_str()));
            if confirming { tokens::ink(Ink::LiveWash).opacity(0.9) } else { tokens::ink(Ink::LiveWash).opacity(0.55) }
        })
        .border_color(move || {
            if !active {
                return theme().border;
            }
            let confirming =
                is_confirming_border.as_ref().is_some_and(|(sig, key)| sig.get().as_deref() == Some(key.as_str()));
            if confirming { tokens::ink(Ink::Live).opacity(0.45) } else { tokens::ink(Ink::Live).opacity(0.22) }
        })
        .child(body)
        .child(trailing)
}

/// Reset tickets section shown in expanded quota views: quiet micro count header + tactile ticket
/// stub strips when individual items are present, or a single summary strip otherwise.
fn tickets_row(tickets: &ResetTickets, now_ms: f64, detailed: bool, use_ticket: Option<&UseTicketAction>) -> View {
    let has_any = tickets.available > 0;
    let count = SharedString::from(tickets_label(tickets.available));
    let next_expires_ms = if tickets.next_expires_ms > 0 {
        tickets.next_expires_ms
    } else {
        tickets.items.iter().filter(|item| item.expires_at_ms > 0).map(|item| item.expires_at_ms).min().unwrap_or(0)
    };
    let expiry = (next_expires_ms > 0).then(|| {
        let left = timeline::resets_in(now_ms, next_expires_ms);
        SharedString::from(if left == "now" { "Expiring soon".to_owned() } else { format!("Expires in {left}") })
    });
    let show_item_rows = detailed
        && tickets.items.iter().any(|item| !item.title.is_empty() || item.expires_at_ms > 0 || !item.id.is_empty());

    if !show_item_rows {
        let summary_lead = view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_1p5()
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(move || if has_any { tokens::ink(Ink::Live) } else { theme().muted_foreground })
                    .child(icon(Icon::Ticket, 13.0)),
            )
            .child(
                label(count, Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .font_weight(STRONG)
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(move || if has_any { tokens::ink(Ink::Live) } else { theme().muted_foreground }),
            );
        if let Some(action) = use_ticket.filter(|_| has_any) {
            return ticket_strip(
                summary_lead,
                expiry,
                has_any,
                Some(TicketStubAction {
                    action: action.clone(),
                    confirm_key: "next".to_owned(),
                    ticket_id: None,
                    spoken_target: "reset ticket".to_owned(),
                }),
            );
        }
        return view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(|| tokens::corner(Corner::Small))
            .bg(move || if has_any { tokens::ink(Ink::LiveWash) } else { theme().muted.opacity(0.6) })
            .child(summary_lead)
            .child(expiry.map(|says| {
                label(says, Type::Micro)
                    .flex_shrink_0()
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(|| theme().muted_foreground)
            }));
    }

    let any_item_expiry = tickets.items.iter().take(4).any(|item| item.expires_at_ms > 0);
    let header_expiry = (!any_item_expiry).then_some(expiry).flatten();
    let header = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(
            view()
                .flex_shrink_0()
                .text_color(move || if has_any { tokens::ink(Ink::Live) } else { theme().muted_foreground })
                .child(icon(Icon::Ticket, 13.0)),
        )
        .child(
            label(count, Type::Micro)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || if has_any { tokens::ink(Ink::Live) } else { theme().muted_foreground }),
        )
        .child(header_expiry.map(|says| {
            label(says, Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .number_of_lines(1)
                .text_color(|| theme().muted_foreground)
        }));

    let named_items: Vec<View> = tickets
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.title.is_empty() || item.expires_at_ms > 0 || !item.id.is_empty())
        .take(4)
        .map(|(idx, item)| {
            let title = if item.title.is_empty() { "Reset ticket".to_owned() } else { item.title.clone() };
            let exp = (item.expires_at_ms > 0).then(|| {
                let left = timeline::resets_in(now_ms, item.expires_at_ms);
                SharedString::from(if left == "now" { "Expiring".to_owned() } else { format!("Exp. {left}") })
            });
            let stub = has_any
                .then(|| {
                    use_ticket.map(|action| {
                        let key = if item.id.is_empty() { format!("idx:{idx}") } else { item.id.clone() };
                        let ticket_id = (!item.id.is_empty()).then(|| item.id.clone());
                        TicketStubAction {
                            action: action.clone(),
                            confirm_key: key,
                            ticket_id,
                            spoken_target: format!("reset ticket: {title}"),
                        }
                    })
                })
                .flatten();
            let title_node = label(SharedString::from(title), Type::Micro)
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(move || if has_any { theme().foreground } else { theme().muted_foreground });
            ticket_strip(title_node, exp, has_any, stub)
        })
        .collect();
    view().gap_1p5().child(header).child(view().gap_1p5().child(named_items))
}

fn credits_row(credits: &QuotaCredits) -> View {
    let says = if credits.unlimited {
        "Unlimited credits".to_owned()
    } else if !credits.balance.is_empty() {
        format!("Extra credits: {}", credits.balance)
    } else {
        "Extra credits enabled".to_owned()
    };
    view().child(label(SharedString::from(says), Type::Micro).text_color(|| theme().muted_foreground))
}

/// Full per-agent quota breakdown (reused inside Settings → Agents expanded body) with an optional
/// action to redeem a reset ticket.
pub fn quota_details_with(quota: &AgentQuota, now_ms: f64, use_ticket: Option<UseTicketAction>) -> View {
    let windows: Vec<View> = quota.windows.iter().map(|window| window_row(window, now_ms)).collect();
    let tickets = quota.reset_tickets.as_ref().map(|tickets| tickets_row(tickets, now_ms, true, use_ticket.as_ref()));
    let credits = quota.credits.as_ref().map(credits_row);
    let updated = (quota.checked_ms > 0).then(|| {
        let ago = timeline::ago(now_ms, quota.checked_ms).to_lowercase();
        label(SharedString::from(format!("Updated {ago}")), Type::Micro).text_color(|| theme().muted_foreground)
    });
    view().gap_2().child(view().gap_2().child(windows)).child(tickets).child(credits).child(updated)
}

/// One collapsed meter: a quota reading's `%` and bar, led by the agent's glyph.
/// `single` lays it out inline (`glyph | bar | %`) for a lone agent; otherwise it stacks `glyph … %` over the bar.
fn glance_meter(
    glyph: Icon,
    text: SharedString,
    remaining_pct: u8,
    spent: bool,
    tone: QuotaTone,
    single: bool,
    meter_id: &str,
) -> View {
    let pct = label(text, Type::Micro)
        .font_weight(STRONG)
        .tabular_nums()
        .number_of_lines(1)
        .text_color(move || tone.text_color());
    let bar = quota_meter(remaining_pct, spent, None).test_id(meter_id);
    let glyph_view =
        |size: f32| view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(glyph, size));
    if single {
        return view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_2()
            .child(glyph_view(14.0))
            .child(view().flex_1().min_w(px(28.0)).child(bar))
            .child(pct);
    }
    let head =
        view().flex_row().items_center().min_h(px(13.0)).gap_1().justify_between().child(glyph_view(13.0)).child(pct);
    view().flex_1().min_w(px(0.0)).gap_1().child(head).child(bar)
}

/// One stacked `tag … %` / bar meter inside a lone provider's 5h + 7d collapsed strip.
fn labeled_window_meter(tag: &'static str, window: &QuotaWindow, meter_id: &str) -> View {
    let spent = window.remaining_pct == 0;
    let tone = QuotaTone::of_window(window.remaining_pct, spent);
    let pct = label(SharedString::from(format!("{}%", window.remaining_pct)), Type::Micro)
        .font_weight(STRONG)
        .tabular_nums()
        .number_of_lines(1)
        .text_color(move || tone.text_color());
    let head = view()
        .flex_row()
        .items_center()
        .min_h(px(13.0))
        .gap_1()
        .justify_between()
        .child(label(tag, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
        .child(pct);
    let bar = quota_meter(window.remaining_pct, spent, None).test_id(meter_id);
    view().flex_1().min_w(px(0.0)).gap_1().child(head).child(bar)
}

const FIVE_HOUR_MINS: u64 = 300;
const WEEKLY_MINS: u64 = 10_080;

fn is_gemini_window(window: &QuotaWindow) -> bool {
    let starts_with_gemini = |s: &str| s.get(..6).is_some_and(|head| head.eq_ignore_ascii_case("gemini"));
    window.pool.eq_ignore_ascii_case("gemini") || starts_with_gemini(&window.id) || starts_with_gemini(&window.label)
}

/// Both the 5-hour and weekly summary windows when an agent reports both (used when a single
/// provider owns the collapsed quota strip). When the 5-hour window belongs to a named pool
/// (such as Antigravity's Gemini pool), the weekly window is matched from the same pool so
/// pools are never mixed.
fn summary_window_pair(quota: &AgentQuota) -> Option<(&QuotaWindow, &QuotaWindow)> {
    let five_h = quota.summary_window().filter(|window| window.window_mins == FIVE_HOUR_MINS)?;
    let weekly = if !five_h.pool.is_empty() {
        quota
            .windows
            .iter()
            .find(|window| window.window_mins == WEEKLY_MINS && window.pool.eq_ignore_ascii_case(&five_h.pool))?
    } else if is_gemini_window(five_h) {
        quota.windows.iter().find(|window| window.window_mins == WEEKLY_MINS && is_gemini_window(window))?
    } else {
        quota.windows.iter().find(|window| window.window_mins == WEEKLY_MINS)?
    };
    Some((five_h, weekly))
}

/// The collapsed meter for one agent: when `single` and the agent reports both 5-hour and weekly
/// windows, lays both out on one line (`glyph | 5h … % / bar | 7d … % / bar`); otherwise shows its
/// single summary window (5-hour, preferring Gemini for multi-pool agents, falling back to weekly,
/// then binding/credits).
fn glance_cell(entry: &QuotaEntry, single: bool) -> View {
    let Some(quota) = &entry.quota else { return unknown_cell(entry, single) };
    if single && let Some((five_h, weekly)) = summary_window_pair(quota) {
        let glyph = view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(entry.glyph, 14.0));
        let id_5h = format!("quota-meter-{}-5h", entry.id);
        let id_7d = format!("quota-meter-{}-7d", entry.id);
        return view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_2p5()
            .child(glyph)
            .child(labeled_window_meter("5h", five_h, &id_5h))
            .child(labeled_window_meter("7d", weekly, &id_7d));
    }
    let meter_id = format!("quota-meter-{}", entry.id);
    match quota.summary_window() {
        Some(window) => {
            let spent = window.remaining_pct == 0;
            let tone = QuotaTone::of_window(window.remaining_pct, spent);
            let text = SharedString::from(format!("{}%", window.remaining_pct));
            glance_meter(entry.glyph, text, window.remaining_pct, spent, tone, single, &meter_id)
        }
        None => {
            let spent = quota.is_spent();
            let text = SharedString::from(glance_text(quota));
            glance_meter(
                entry.glyph,
                text,
                if spent { 0 } else { 100 },
                spent,
                QuotaTone::of_quota(quota),
                single,
                &meter_id,
            )
        }
    }
}

/// A collapsed cell for a quota-supported agent whose reading hasn't loaded yet: its glyph, a dash,
/// and an empty track.
fn unknown_cell(entry: &QuotaEntry, single: bool) -> View {
    let meter_id = format!("quota-meter-{}", entry.id);
    let track = view().w_full().h(px(BAR_H)).rounded_full().bg(|| theme().muted.opacity(0.5)).test_id(&meter_id);
    let dash = label(UNKNOWN, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground);
    let glyph_view =
        |size: f32| view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(entry.glyph, size));
    if single {
        return view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_2()
            .child(glyph_view(14.0))
            .child(view().flex_1().min_w(px(28.0)).child(track))
            .child(dash);
    }
    let head =
        view().flex_row().items_center().min_h(px(13.0)).justify_between().gap_1().child(glyph_view(13.0)).child(dash);
    view().flex_1().min_w(px(0.0)).gap_1().child(head).child(track)
}

#[derive(Clone, Copy)]
struct RingArc {
    remaining_pct: u8,
    spent: bool,
}

fn svg_color(ink: AdaptiveColor) -> (String, f32) {
    let rgba = Rgba::from(color(ink));
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    (format!("#{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b)), rgba.a.clamp(0.0, 1.0))
}

fn svg_circle(cx: f32, r: f32, stroke_width: f32, ink: AdaptiveColor, extra: &str) -> String {
    let (hex, alpha) = svg_color(ink);
    let opacity = if alpha < 0.999 { format!(r#" stroke-opacity="{alpha:.3}""#) } else { String::new() };
    format!(
        r#"<circle cx="{cx:.2}" cy="{cx:.2}" r="{r:.2}" fill="none" stroke="{hex}"{opacity} stroke-width="{stroke_width:.2}"{extra}/>"#
    )
}

fn svg_ring_layer(cx: f32, r: f32, stroke_width: f32, arc: Option<RingArc>) -> String {
    match arc {
        None => svg_circle(cx, r, stroke_width, theme().muted.opacity(0.65), r#" stroke-dasharray="3 3""#),
        Some(arc) => {
            let pct = if arc.spent { 0 } else { arc.remaining_pct.min(100) };
            let track_ink = if pct == 0 { theme().destructive.opacity(0.22) } else { theme().muted };
            let mut out = svg_circle(cx, r, stroke_width, track_ink, "");
            if pct > 0 {
                let c = 2.0 * std::f32::consts::PI * r;
                let dash = ((f32::from(pct) / 100.0) * c).max(c * 0.05);
                let fill_ink = progress_color(pct, false);
                let extra = format!(
                    r#" stroke-linecap="round" stroke-dasharray="{dash:.2} {c:.2}" transform="rotate(-90 {cx:.2} {cx:.2})""#
                );
                out.push_str(&svg_circle(cx, r, stroke_width, fill_ink, &extra));
            }
            out
        }
    }
}

/// Concentric progress ring SVG with the provider glyph centered inside.
/// - `outer`: 5-hour (or single summary) window; `None` draws a dashed loading/unknown ring.
/// - `inner`: optional 7-day weekly window drawn concentrically inside `outer`.
fn provider_ring(glyph: Icon, outer: Option<RingArc>, inner: Option<RingArc>, size: f32, meter_id: &str) -> View {
    let glyph_size = if size <= 34.0 { 11.0 } else { 13.0 };
    let drawn = move || {
        let cx = size / 2.0;
        let s1 = if size >= 36.0 { 3.2 } else { 2.9 };
        let s2 = if size >= 36.0 { 2.5 } else { 2.2 };
        let gap = 2.0;
        let r1 = (size - s1) / 2.0;
        let r2 = r1 - s1 / 2.0 - gap - s2 / 2.0;
        let mut body = svg_ring_layer(cx, r1, s1, outer);
        if let Some(inner_arc) = inner {
            body.push_str(&svg_ring_layer(cx, r2, s2, Some(inner_arc)));
        }
        let markup =
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size:.0} {size:.0}">{body}</svg>"#);
        ImageSrc::from(data_url(&markup))
    };
    view()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .test_id(meter_id)
        .child(image(drawn).size(px(size)).flex_shrink_0())
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .text_color(|| theme().muted_foreground)
                .child(icon(glyph, glyph_size)),
        )
}

/// Collapsed ring cell for multi-provider (`2+`) quota strips:
/// - `pair_layout = true` (2 providers): ring beside stacked `5h` and `7d` tabular percentages.
/// - `pair_layout = false` (3+ providers): ring stacked over its tightest remaining percentage.
fn ring_cell(entry: &QuotaEntry, pair_layout: bool, compact_ring: bool) -> View {
    let meter_id = format!("quota-meter-{}", entry.id);
    let ring_size = if compact_ring { 34.0 } else { 38.0 };

    let (outer, inner, primary_text, primary_tone, secondary) = match &entry.quota {
        None => (None, None, SharedString::from(UNKNOWN), QuotaTone::Unlimited, None),
        Some(quota) => {
            if let Some((five_h, weekly)) = summary_window_pair(quota) {
                let outer_spent = quota.spent || five_h.remaining_pct == 0;
                let inner_spent = quota.spent || weekly.remaining_pct == 0;
                let outer_pct = if outer_spent { 0 } else { five_h.remaining_pct };
                let inner_pct = if inner_spent { 0 } else { weekly.remaining_pct };
                let binding_pct = outer_pct.min(inner_pct);
                let binding_spent = outer_spent || inner_spent;
                let outer_arc = RingArc { remaining_pct: outer_pct, spent: outer_spent };
                let inner_arc = RingArc { remaining_pct: inner_pct, spent: inner_spent };
                if pair_layout {
                    let outer_tone = QuotaTone::of_window(outer_pct, outer_spent);
                    let inner_tone = QuotaTone::of_window(inner_pct, inner_spent);
                    (
                        Some(outer_arc),
                        Some(inner_arc),
                        SharedString::from(format!("{outer_pct}%")),
                        outer_tone,
                        Some((SharedString::from(format!("{inner_pct}%")), inner_tone)),
                    )
                } else {
                    let binding_tone = QuotaTone::of_window(binding_pct, binding_spent);
                    (
                        Some(outer_arc),
                        Some(inner_arc),
                        SharedString::from(format!("{binding_pct}%")),
                        binding_tone,
                        None,
                    )
                }
            } else if let Some(window) = quota.summary_window() {
                let spent = quota.spent || window.remaining_pct == 0;
                let pct = if spent { 0 } else { window.remaining_pct };
                let tone = QuotaTone::of_window(pct, spent);
                (Some(RingArc { remaining_pct: pct, spent }), None, SharedString::from(format!("{pct}%")), tone, None)
            } else {
                let spent = quota.is_spent();
                let pct = if spent { 0 } else { 100 };
                let tone = QuotaTone::of_quota(quota);
                (Some(RingArc { remaining_pct: pct, spent }), None, SharedString::from(glance_text(quota)), tone, None)
            }
        }
    };

    let ring = provider_ring(entry.glyph, outer, inner, ring_size, &meter_id);

    if pair_layout {
        let meta = match secondary {
            Some((sec_text, sec_tone)) => {
                let sec_color = move || match sec_tone {
                    QuotaTone::Low | QuotaTone::Spent => sec_tone.text_color(),
                    QuotaTone::Healthy | QuotaTone::Unlimited => theme().muted_foreground,
                };
                let row_5h = view()
                    .flex_row()
                    .items_baseline()
                    .gap_1()
                    .child(label("5h", Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
                    .child(
                        label(primary_text, Type::Micro)
                            .font_weight(STRONG)
                            .tabular_nums()
                            .number_of_lines(1)
                            .text_color(move || primary_tone.text_color()),
                    )
                    .child(left_word());
                let row_7d = view()
                    .flex_row()
                    .items_baseline()
                    .gap_1()
                    .child(label("7d", Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
                    .child(
                        label(sec_text, Type::Micro)
                            .font_weight(STRONG)
                            .tabular_nums()
                            .number_of_lines(1)
                            .text_color(sec_color),
                    )
                    .child(left_word());
                view().gap_0p5().child(row_5h).child(row_7d)
            }
            None => view().child(
                label(primary_text, Type::Micro)
                    .font_weight(STRONG)
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(move || primary_tone.text_color()),
            ),
        };
        return view()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .justify_center()
            .gap_1p5()
            .child(ring)
            .child(meta);
    }

    let says_left = primary_text.ends_with('%');
    let pct_label = view()
        .flex_row()
        .items_baseline()
        .gap(px(3.0))
        .child(
            label(primary_text, Type::Micro)
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || primary_tone.text_color()),
        )
        .child(says_left.then(left_word));
    view().flex_1().min_w(px(0.0)).items_center().gap_1().child(ring).child(pct_label)
}

/// An agent's name as spoken, with its computer where two rows share the name.
fn spoken_name(entry: &QuotaEntry, among: &[QuotaEntry]) -> String {
    match &entry.host {
        Some(host) if among.iter().filter(|other| other.name == entry.name).count() > 1 => {
            format!("{} on {host}", entry.name)
        }
        _ => entry.name.to_string(),
    }
}

/// `left` beside a percentage, for it not to read as how much was used.
fn left_word() -> impl IntoElement {
    label("left", Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)
}

fn entries_summary(entries: &[QuotaEntry]) -> String {
    if let [entry] = entries
        && let Some(quota) = &entry.quota
        && let Some((five_h, weekly)) = summary_window_pair(quota)
    {
        return format!("{} 5-hour {}% left, weekly {}% left", entry.name, five_h.remaining_pct, weekly.remaining_pct);
    }
    entries
        .iter()
        .map(|entry| {
            let name = spoken_name(entry, entries);
            let Some(quota) = &entry.quota else { return format!("{name} unavailable") };
            if let Some(window) = quota.summary_window() {
                return format!("{name} {}% left", window.remaining_pct);
            }
            let text = glance_text(quota);
            if text.ends_with('%') { format!("{name} {text} left") } else { format!("{name} {text}") }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Spoken accessibility label for the phone bottom-capsule Quota button.
pub fn quota_button_spoken(entries: &[QuotaEntry]) -> SharedString {
    let summary = entries_summary(entries);
    if summary.is_empty() { SharedString::from("Quota") } else { SharedString::from(format!("Agent quota: {summary}")) }
}

/// Spoken accessibility summary for the collapsed quota strip header.
fn strip_spoken(entries: &[QuotaEntry], open: bool) -> SharedString {
    let summary = entries_summary(entries);
    let toggle = if open { "Hide reset timers and tickets" } else { "Show reset timers and tickets" };
    SharedString::from(format!("Agent quota: {summary}. {toggle}"))
}

fn updated_phrase(entries: &[QuotaEntry], now_ms: f64) -> String {
    let latest = entries.iter().filter_map(|e| e.quota.as_ref()).map(|q| q.checked_ms).max().unwrap_or(0);
    if latest == 0 {
        String::new()
    } else {
        let ago = timeline::ago(now_ms, latest).to_lowercase();
        format!("Updated {ago}")
    }
}

fn refresh_button(
    zone: crate::keybindings::NavZone,
    checking: impl Fn() -> bool + Copy + 'static,
    on_refresh: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let spin = motion();
    effect(move || {
        if checking() && !reduce_motion() {
            let _ = spin.play(MotionPreset::Spin);
        } else {
            spin.stop();
        }
    });
    small_icon_button(Icon::Refresh, || "Refresh quota".into())
        .disabled(checking)
        .bind_motion(&spin)
        .on_press(on_refresh)
        .nav_focus_scoped_when(
            zone,
            2,
            20,
            false,
            move || !checking(),
            move || {
                on_refresh();
                true
            },
        )
}

fn quota_sections(
    entries: impl Fn() -> Vec<QuotaEntry> + Copy + 'static,
    now_ms: impl Fn() -> f64 + Copy + 'static,
    spacious: bool,
) -> impl IntoElement {
    dynamic(move || {
        let list = entries();
        let now = now_ms();
        untracked(move || {
            if list.is_empty() {
                return view()
                    .child(label("No live quota readings yet.", Type::Meta).text_color(|| theme().muted_foreground));
            }
            let glyph_size = if spacious { 15.0 } else { 13.0 };
            let blocks: Vec<View> = list
                .iter()
                .enumerate()
                .map(|(idx, entry)| {
                    let agent_head = view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(view().text_color(|| theme().muted_foreground).child(icon(entry.glyph, glyph_size)))
                        .child(
                            label(entry.name.clone(), Type::Meta)
                                .flex_1()
                                .min_w(px(0.0))
                                .font_weight(STRONG)
                                .number_of_lines(1),
                        )
                        .child(entry.host.as_ref().map(|host| {
                            label(host.clone(), Type::Micro)
                                .flex_shrink_0()
                                .number_of_lines(1)
                                .text_color(|| theme().muted_foreground)
                        }));
                    let body = match &entry.quota {
                        Some(quota) => {
                            let windows: Vec<View> =
                                quota.windows.iter().map(|window| window_row(window, now)).collect();
                            let tickets = quota.reset_tickets.as_ref().map(|t| tickets_row(t, now, false, None));
                            let credits = quota.credits.as_ref().map(credits_row);
                            view().gap_1p5().child(windows).child(tickets).child(credits)
                        }
                        None => view().child(label(UNKNOWN_NOTE, Type::Micro).text_color(|| theme().muted_foreground)),
                    };
                    view()
                        .gap_1p5()
                        .style_when(
                            move || idx > 0,
                            move |s| {
                                let top = if spacious { s.pt_3() } else { s.pt_2p5() };
                                top.border_t(px(1.0)).border_color(|| theme().border)
                            },
                        )
                        .child(agent_head)
                        .child(body)
                })
                .collect();
            if spacious { view().gap_3().child(blocks) } else { view().gap_2p5().child(blocks) }
        })
    })
}

/// Modal sheet showing the per-agent quota breakdown, reset countdowns, and reset tickets
/// (used on phones, opened from the bottom capsule's Quota button).
pub fn quota_sheet(
    entries: impl Fn() -> Vec<QuotaEntry> + Copy + 'static,
    now_ms: impl Fn() -> f64 + Copy + 'static,
    checking: impl Fn() -> bool + Copy + 'static,
    on_refresh: impl Fn() + Copy + 'static,
    on_close: impl Fn() + Copy + 'static,
) -> AnyElement {
    let of = move || SharedString::from(updated_phrase(&entries(), now_ms()));
    crate::keybindings::focus_scope(
        crate::keybindings::NavZone::Session,
        || true,
        true,
        Some(Rc::new(move || {
            on_close();
            true
        })),
        move || {
            let refresh = refresh_button(crate::keybindings::NavZone::Session, checking, on_refresh);
            let body = view().px_4().pt_1().pb_4().test_id("quota-sheet").child(quota_sections(entries, now_ms, true));
            dialog_frame_with("Quota", of, on_close, refresh, body)
        },
    )
}

/// Packs collapsed strip entries into balanced rows of at most [`MAX_ROW_SLOTS`] entries each:
/// 1–3 entries stay on one row, 4 entries balance as 2+2, 5–6 entries wrap as 3+2 / 3+3, etc.
fn pack_strip_rows(count: usize) -> Vec<Vec<usize>> {
    if count == 0 {
        return Vec::new();
    }
    if count <= MAX_ROW_SLOTS {
        return vec![(0..count).collect()];
    }
    let target_rows = count.div_ceil(MAX_ROW_SLOTS);
    let row_cap = count.div_ceil(target_rows).min(MAX_ROW_SLOTS);
    (0..count).collect::<Vec<_>>().chunks(row_cap).map(|chunk| chunk.to_vec()).collect()
}

/// Expandable at-a-glance quota strip.
/// - `upward = true`: anchored above the sidebar footer (chevron points up when closed, down when open).
/// - `upward = false`: anchored near the top of a narrow desktop session feed (chevron points right → down).
pub fn quota_strip(
    entries: impl Fn() -> Vec<QuotaEntry> + Copy + 'static,
    now_ms: impl Fn() -> f64 + Copy + 'static,
    upward: bool,
    checking: impl Fn() -> bool + Copy + 'static,
    on_refresh: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    let visible = move || !entries().is_empty();
    when(visible, move || {
        let chevron = move || match (upward, open.get()) {
            (_, true) => Icon::ChevronDown,
            (true, false) => Icon::ChevronUp,
            (false, false) => Icon::ChevronRight,
        };
        let toggle = move || {
            motion::glides();
            open.update(|shown| *shown = !*shown);
        };
        let scale = motion::press_scale(false);
        let head = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .min_h(px(if tokens::fingers() { 44.0 } else { 36.0 }))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .active(move |s| s.bg(|| theme().muted).scale(scale))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(strip_spoken(&entries(), open.get())))
            .on_press(toggle)
            .nav_focus_scoped(crate::keybindings::NavZone::Sidebar, 20, 10, false, move || {
                toggle();
                true
            })
            .test_id("quota-toggle")
            .child(view().flex_1().min_w(px(0.0)).child(dynamic(move || {
                let list = entries();
                let single = list.len() == 1;
                let pair_layout = list.len() == 2;
                let packed = pack_strip_rows(list.len());
                untracked(move || {
                    let rows: Vec<View> = packed
                        .into_iter()
                        .map(|indices| {
                            let compact_ring = indices.len() >= 4;
                            let cells: Vec<View> = indices
                                .into_iter()
                                .map(|i| {
                                    if single {
                                        glance_cell(&list[i], true)
                                    } else {
                                        ring_cell(&list[i], pair_layout, compact_ring)
                                    }
                                })
                                .collect();
                            view().w_full().flex_row().items_center().gap_2().child(cells)
                        })
                        .collect();
                    view().w_full().gap_2().child(rows)
                })
            })))
            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(chevron, 14.0)));

        let body = when(
            move || open.get(),
            move || {
                let sections = quota_sections(entries, now_ms, false);
                let updated_text = move || {
                    let phrase = updated_phrase(&entries(), now_ms());
                    if phrase.is_empty() { SharedString::from("Quota") } else { SharedString::from(phrase) }
                };
                let refresh = refresh_button(crate::keybindings::NavZone::Sidebar, checking, on_refresh);
                let foot = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_1()
                    .border_t(px(1.0))
                    .border_color(|| theme().border)
                    .child(label(updated_text, Type::Micro).text_color(|| theme().muted_foreground))
                    .child(refresh);
                view()
                    .border_t(px(1.0))
                    .border_color(|| theme().border)
                    .child(
                        scroll()
                            .max_h(px(if upward { EXPANDED_MAX_H_DESKTOP } else { EXPANDED_MAX_H_COMPACT }))
                            .label("Agent quota details")
                            .child(view().px_2p5().py_2p5().child(sections)),
                    )
                    .child(foot)
            },
        );

        view()
            .rounded(|| tokens::corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .overflow_hidden()
            .test_id("quota-strip")
            .child(head)
            .child(body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_quota(pct: u8, resets_at_ms: u64, tickets: Option<u32>) -> AgentQuota {
        AgentQuota {
            checked_ms: 1_000_000,
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: pct,
                window_mins: 300,
                resets_at_ms,
                ..Default::default()
            }],
            reset_tickets: tickets.map(|available| ResetTickets { available, ..Default::default() }),
            credits: None,
            spent: false,
        }
    }

    #[test]
    fn summary_window_pair_returns_five_hour_and_weekly_from_same_pool() {
        let make_window = |id: &str, pool: &str, remaining_pct: u8, window_mins: u64| QuotaWindow {
            id: id.into(),
            label: id.into(),
            remaining_pct,
            window_mins,
            pool: pool.into(),
            ..Default::default()
        };

        let codex = AgentQuota {
            windows: vec![
                make_window("5h", "", 100, 300),
                make_window("7d", "", 60, 10_080),
                make_window("7d_extra", "", 40, 10_080),
            ],
            ..AgentQuota::default()
        };
        let pair = summary_window_pair(&codex).map(|(a, b)| (a.id.as_str(), b.id.as_str()));
        assert_eq!(pair, Some(("5h", "7d")));

        let agy = AgentQuota {
            windows: vec![
                make_window("claude-5h", "Claude/GPT", 10, 300),
                make_window("claude-7d", "Claude/GPT", 20, 10_080),
                make_window("gemini-5h", "Gemini", 85, 300),
                make_window("gemini-7d", "Gemini", 70, 10_080),
            ],
            ..AgentQuota::default()
        };
        let pair = summary_window_pair(&agy).map(|(a, b)| (a.id.as_str(), b.id.as_str()));
        assert_eq!(pair, Some(("gemini-5h", "gemini-7d")));

        let mismatched_pool = AgentQuota {
            windows: vec![
                make_window("gemini-5h", "Gemini", 85, 300),
                make_window("claude-7d", "Claude/GPT", 20, 10_080),
            ],
            ..AgentQuota::default()
        };
        assert_eq!(summary_window_pair(&mismatched_pool), None);

        let five_h_only = AgentQuota { windows: vec![make_window("5h", "", 80, 300)], ..AgentQuota::default() };
        assert_eq!(summary_window_pair(&five_h_only), None);

        let weekly_only = AgentQuota { windows: vec![make_window("7d", "", 60, 10_080)], ..AgentQuota::default() };
        assert_eq!(summary_window_pair(&weekly_only), None);
    }

    #[test]
    fn subtitle_and_reset_phrase_format_cleanly() {
        let now = 1_000_000.0;
        let two_hours = 1_000_000 + 2 * 3_600_000 + 14 * 60_000;
        let healthy = sample_quota(72, two_hours, None);
        assert_eq!(quota_subtitle_for(&healthy, "", now), "72% left");

        let low = sample_quota(18, two_hours, Some(2));
        assert_eq!(quota_subtitle_for(&low, "", now), "18% left \u{00b7} resets in 2h 14m");

        let spent = sample_quota(0, two_hours, Some(1));
        assert_eq!(quota_subtitle_for(&spent, "", now), "0% left \u{00b7} resets in 2h 14m");
        assert_eq!(reset_phrase(now, two_hours), "Resets in 2h 14m");
        assert_eq!(reset_phrase(now, 500_000), "Resetting\u{2026}");
        assert_eq!(reset_phrase(now, 0), "");

        let agy = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini · 5-hour".into(),
                    remaining_pct: 96,
                    window_mins: 300,
                    resets_at_ms: two_hours,
                    pool: "Gemini".into(),
                    models: vec!["Gemini Neon".into()],
                },
                QuotaWindow {
                    id: "gemini-weekly".into(),
                    label: "Gemini · Weekly".into(),
                    remaining_pct: 5,
                    window_mins: 10_080,
                    resets_at_ms: two_hours,
                    pool: "Gemini".into(),
                    models: vec!["Gemini Neon".into()],
                },
                QuotaWindow {
                    id: "3p-5h".into(),
                    label: "Claude/GPT · 5-hour".into(),
                    remaining_pct: 100,
                    window_mins: 300,
                    resets_at_ms: two_hours,
                    pool: "Claude/GPT".into(),
                    models: vec!["Claude Opus 5.5".into()],
                },
                QuotaWindow {
                    id: "3p-weekly".into(),
                    label: "Claude/GPT · Weekly".into(),
                    remaining_pct: 0,
                    window_mins: 10_080,
                    resets_at_ms: 1_000_000 + 43 * 3_600_000,
                    pool: "Claude/GPT".into(),
                    models: vec!["Claude Opus 5.5".into()],
                },
            ],
            ..AgentQuota::default()
        };
        assert_eq!(quota_subtitle_for(&agy, "Gemini Neon", now), "5% left \u{00b7} resets in 2h 14m");
        assert_eq!(quota_subtitle_for(&agy, "", now), "5% left \u{00b7} resets in 2h 14m");
        assert_eq!(quota_subtitle_for(&agy, "Claude Opus 5.5", now), "0% left \u{00b7} resets in 1d 19h");
    }

    #[test]
    fn worst_tone_and_button_label_summarize_entries() {
        let now = 1_000_000.0;
        let healthy = QuotaEntry {
            id: "claude".into(),
            name: "Claude Code".into(),
            glyph: Icon::Claude,
            quota: Some(sample_quota(80, 0, None)),
            host: None,
        };
        let low = QuotaEntry {
            id: "agy".into(),
            name: "Antigravity".into(),
            glyph: Icon::Antigravity,
            quota: Some(sample_quota(5, 0, None)),
            host: None,
        };
        let spent = QuotaEntry {
            id: "codex".into(),
            name: "Codex".into(),
            glyph: Icon::OpenAi,
            quota: Some(sample_quota(0, 0, None)),
            host: None,
        };
        let failed = QuotaEntry {
            id: "claude".into(),
            name: "Claude Code".into(),
            glyph: Icon::Claude,
            quota: None,
            host: None,
        };
        assert_eq!(quota_button_spoken(&[]), "Quota");
        assert_eq!(quota_button_spoken(&[spent, low]), "Agent quota: Codex 0% left, Antigravity 5% left");
        assert_eq!(quota_button_spoken(&[failed]), "Agent quota: Claude Code unavailable");
        assert_eq!(updated_phrase(&[healthy], now + 120_000.0), "Updated 2 min ago");
    }

    #[test]
    fn collapsed_strip_shows_three_providers_on_one_line_with_agy_gemini_five_hour() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn StripHarness() -> impl IntoElement {
            let entries = move || {
                vec![
                    QuotaEntry {
                        id: "claude".into(),
                        name: "Claude Code".into(),
                        glyph: Icon::Claude,
                        quota: Some(AgentQuota {
                            checked_ms: 1_000_000,
                            windows: vec![
                                QuotaWindow {
                                    id: "5h".into(),
                                    label: "5-hour".into(),
                                    remaining_pct: 92,
                                    window_mins: 300,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "7d".into(),
                                    label: "Weekly".into(),
                                    remaining_pct: 75,
                                    window_mins: 10_080,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                            ],
                            ..AgentQuota::default()
                        }),
                        host: None,
                    },
                    QuotaEntry {
                        id: "codex".into(),
                        name: "Codex".into(),
                        glyph: Icon::OpenAi,
                        quota: Some(AgentQuota {
                            checked_ms: 1_000_000,
                            windows: vec![QuotaWindow {
                                id: "7d".into(),
                                label: "Weekly".into(),
                                remaining_pct: 79,
                                window_mins: 10_080,
                                resets_at_ms: 0,
                                ..Default::default()
                            }],
                            ..AgentQuota::default()
                        }),
                        host: None,
                    },
                    QuotaEntry {
                        id: "agy".into(),
                        name: "Antigravity".into(),
                        glyph: Icon::Antigravity,
                        quota: Some(AgentQuota {
                            checked_ms: 1_000_000,
                            windows: vec![
                                QuotaWindow {
                                    id: "gemini-5h".into(),
                                    label: "Gemini \u{00b7} 5-hour".into(),
                                    remaining_pct: 45,
                                    window_mins: 300,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "gemini-7d".into(),
                                    label: "Gemini \u{00b7} Weekly".into(),
                                    remaining_pct: 56,
                                    window_mins: 10_080,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "claude-5h".into(),
                                    label: "Claude/GPT \u{00b7} 5-hour".into(),
                                    remaining_pct: 0,
                                    window_mins: 300,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "claude-7d".into(),
                                    label: "Claude/GPT \u{00b7} Weekly".into(),
                                    remaining_pct: 50,
                                    window_mins: 10_080,
                                    resets_at_ms: 0,
                                    ..Default::default()
                                },
                            ],
                            ..AgentQuota::default()
                        }),
                        host: None,
                    },
                ]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<StripHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        // Collapsed state shows dual rings with tightest in-pool %: Claude min(92,75)=75%, Codex 79%, Agy Gemini min(45,56)=45%.
        app.wait_for("75%").unwrap();
        app.wait_for("79%").unwrap();
        app.wait_for("45%").unwrap();
        assert_eq!(app.screen().count("0%").unwrap(), 0, "collapsed strip should omit Agy Claude/GPT 5h");
        assert_eq!(app.screen().count("92%").unwrap(), 0, "3+ ring label should show tightest in-pool window");
        assert_eq!(app.screen().count("Spent").unwrap(), 0, "should render 0% instead of Spent");

        // All three provider rings sit on the same horizontal row with matching square bounds.
        let claude_ring = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
        let codex_ring = app.screen().layout("id:quota-meter-codex").unwrap().unwrap().bounds;
        let agy_ring = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
        assert!(
            (claude_ring.origin.y.0 - codex_ring.origin.y.0).abs() < 0.5
                && (codex_ring.origin.y.0 - agy_ring.origin.y.0).abs() < 0.5,
            "all three provider rings should share one row: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
        );
        assert!(
            claude_ring.origin.x.0 + claude_ring.size.width.0 < codex_ring.origin.x.0
                && codex_ring.origin.x.0 + codex_ring.size.width.0 < agy_ring.origin.x.0,
            "rings should flow left-to-right on the row: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
        );
        assert!(
            (claude_ring.size.width.0 - codex_ring.size.width.0).abs() < 0.5
                && (codex_ring.size.width.0 - agy_ring.size.width.0).abs() < 0.5
                && (claude_ring.size.width.0 - claude_ring.size.height.0).abs() < 0.5,
            "all three rings should be equal squares: claude={claude_ring:?}, codex={codex_ring:?}, agy={agy_ring:?}"
        );

        // Expand and verify Claude 5h (92%), Claude/GPT 5-hour (0%), and weekly limits appear in the expanded breakdown.
        app.press("id:quota-toggle").unwrap();
        app.wait_for("Claude/GPT \u{00b7} 5-hour").unwrap();
        app.wait_for("0%").unwrap();
        app.wait_for("92%").unwrap();
        assert_eq!(app.screen().count("Spent").unwrap(), 0, "expanded view should render 0% instead of Spent");
    }

    #[test]
    fn two_providers_collapsed_strip_shows_dual_rings_with_five_hour_and_weekly() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn PairRingsHarness() -> impl IntoElement {
            let entries = move || {
                vec![
                    QuotaEntry {
                        id: "claude".into(),
                        name: "Claude Code".into(),
                        glyph: Icon::Claude,
                        quota: Some(AgentQuota {
                            checked_ms: 1_000_000,
                            windows: vec![
                                QuotaWindow {
                                    id: "5h".into(),
                                    label: "5-hour".into(),
                                    remaining_pct: 84,
                                    window_mins: 300,
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "7d".into(),
                                    label: "Weekly".into(),
                                    remaining_pct: 68,
                                    window_mins: 10_080,
                                    ..Default::default()
                                },
                            ],
                            ..AgentQuota::default()
                        }),
                        host: Some("ROCKYPC".into()),
                    },
                    QuotaEntry {
                        id: "agy".into(),
                        name: "Antigravity".into(),
                        glyph: Icon::Antigravity,
                        quota: Some(AgentQuota {
                            checked_ms: 1_000_000,
                            windows: vec![
                                QuotaWindow {
                                    id: "gemini-5h".into(),
                                    label: "Gemini \u{00b7} 5-hour".into(),
                                    remaining_pct: 93,
                                    window_mins: 300,
                                    pool: "Gemini".into(),
                                    ..Default::default()
                                },
                                QuotaWindow {
                                    id: "gemini-weekly".into(),
                                    label: "Gemini \u{00b7} Weekly".into(),
                                    remaining_pct: 74,
                                    window_mins: 10_080,
                                    pool: "Gemini".into(),
                                    ..Default::default()
                                },
                            ],
                            ..AgentQuota::default()
                        }),
                        host: None,
                    },
                ]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<PairRingsHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        app.wait_for("84%").unwrap();
        app.wait_for("68%").unwrap();
        app.wait_for("93%").unwrap();
        app.wait_for("74%").unwrap();
        assert_eq!(app.screen().count("5h").unwrap(), 2);
        assert_eq!(app.screen().count("7d").unwrap(), 2);

        let claude_ring = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
        let agy_ring = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
        assert!((claude_ring.origin.y.0 - agy_ring.origin.y.0).abs() < 0.5);
        assert!((claude_ring.size.width.0 - 38.0).abs() < 0.5);
        assert!((agy_ring.size.width.0 - 38.0).abs() < 0.5);
    }

    #[test]
    fn single_provider_collapsed_strip_omits_provider_name() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn SingleStripHarness() -> impl IntoElement {
            let entries = move || {
                vec![QuotaEntry {
                    id: "agy".into(),
                    name: "Antigravity".into(),
                    glyph: Icon::Antigravity,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "gemini-5h".into(),
                                label: "Gemini \u{00b7} 5-hour".into(),
                                remaining_pct: 81,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "claude-5h".into(),
                                label: "Claude/GPT \u{00b7} 5-hour".into(),
                                remaining_pct: 100,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: None,
                }]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SingleStripHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        app.wait_for("81%").unwrap();
        assert_eq!(app.screen().count("100%").unwrap(), 0, "collapsed agy chip should only show Gemini 5h");
        assert_eq!(app.screen().count("Antigravity").unwrap(), 0, "collapsed strip should not show provider name");

        // A lone agent renders one inline bar.
        let bar = app.screen().layout("id:quota-meter-agy").unwrap().unwrap().bounds;
        assert!(bar.size.width.0 > 100.0, "lone bar should expand inline: {bar:?}");

        app.press("id:quota-toggle").unwrap();
        app.wait_for("Antigravity").unwrap();
        app.wait_for("100%").unwrap();
    }

    #[test]
    fn single_provider_collapsed_strip_shows_five_hour_and_weekly_on_one_line() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn SinglePairHarness() -> impl IntoElement {
            let entries = move || {
                vec![QuotaEntry {
                    id: "codex".into(),
                    name: "Codex".into(),
                    glyph: Icon::OpenAi,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![
                            QuotaWindow {
                                id: "codex:primary".into(),
                                label: "5-hour".into(),
                                remaining_pct: 100,
                                window_mins: 300,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "codex:secondary".into(),
                                label: "Weekly".into(),
                                remaining_pct: 60,
                                window_mins: 10_080,
                                resets_at_ms: 0,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    host: None,
                }]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let codex_entry = QuotaEntry {
            id: "codex".into(),
            name: "Codex".into(),
            glyph: Icon::OpenAi,
            quota: Some(AgentQuota {
                checked_ms: 1_000_000,
                windows: vec![
                    QuotaWindow {
                        id: "codex:primary".into(),
                        label: "5-hour".into(),
                        remaining_pct: 100,
                        window_mins: 300,
                        ..Default::default()
                    },
                    QuotaWindow {
                        id: "codex:secondary".into(),
                        label: "Weekly".into(),
                        remaining_pct: 60,
                        window_mins: 10_080,
                        ..Default::default()
                    },
                ],
                ..AgentQuota::default()
            }),
            host: None,
        };
        assert_eq!(quota_button_spoken(&[codex_entry]), "Agent quota: Codex 5-hour 100% left, weekly 60% left");

        let mut config = EngineConfig::new(Root::of::<SinglePairHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        app.wait_for("5h").unwrap();
        app.wait_for("100%").unwrap();
        app.wait_for("7d").unwrap();
        app.wait_for("60%").unwrap();
        assert_eq!(app.screen().count("Codex").unwrap(), 0, "collapsed strip should not show provider name");

        // Both meters sit on one horizontal row with matching widths.
        let bar_5h = app.screen().layout("id:quota-meter-codex-5h").unwrap().unwrap().bounds;
        let bar_7d = app.screen().layout("id:quota-meter-codex-7d").unwrap().unwrap().bounds;
        assert!(
            (bar_5h.origin.y.0 - bar_7d.origin.y.0).abs() < 0.5,
            "5h and 7d bars should share one row: 5h={bar_5h:?}, 7d={bar_7d:?}"
        );
        assert!(
            bar_5h.origin.x.0 + bar_5h.size.width.0 < bar_7d.origin.x.0,
            "5h bar should sit to the left of 7d bar: 5h={bar_5h:?}, 7d={bar_7d:?}"
        );
        assert!(
            (bar_5h.size.width.0 - bar_7d.size.width.0).abs() < 0.5,
            "5h and 7d bars should match width: 5h={bar_5h:?}, 7d={bar_7d:?}"
        );

        app.press("id:quota-toggle").unwrap();
        app.wait_for("Codex").unwrap();
        app.wait_for("5-hour").unwrap();
        app.wait_for("Weekly").unwrap();
    }

    #[test]
    fn phone_quota_capsule_button_opens_and_closes_sheet() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        use crate::ui::layout::{BarButton, capsule};

        #[component]
        fn PhoneQuotaHarness() -> impl IntoElement {
            let open = signal(false);
            let refreshes = signal(0_usize);
            let entries = move || {
                vec![
                    QuotaEntry {
                        id: "claude".into(),
                        name: "Claude Code".into(),
                        glyph: Icon::Claude,
                        quota: Some(sample_quota(0, 1_000_000 + 3_600_000, None)),
                        host: None,
                    },
                    QuotaEntry {
                        id: "agy".into(),
                        name: "Antigravity".into(),
                        glyph: Icon::Antigravity,
                        quota: Some(sample_quota(5, 1_000_000 + 7_200_000, Some(1))),
                        host: None,
                    },
                ]
            };
            let btn = BarButton::new(
                "open-quota",
                Icon::Gauge,
                "gauge.medium",
                move || quota_button_spoken(&entries()),
                move || open.set(true),
            );
            view()
                .flex_1()
                .child(capsule([btn]))
                .child(text(move || format!("refreshes:{}", refreshes.get())).test_id("refresh-count"))
                .child(when(
                    move || open.get(),
                    move || {
                        quota_sheet(
                            entries,
                            || 1_000_000.0 + 120_000.0,
                            || false,
                            move || refreshes.update(|n| *n += 1),
                            move || open.set(false),
                        )
                    },
                ))
        }

        let mut config = EngineConfig::new(Root::of::<PhoneQuotaHarness>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:open-quota").unwrap();
        let size = app.screen().layout("id:open-quota").unwrap().unwrap().bounds.size;
        assert!(size.width.0 >= 44.0 && size.height.0 >= 44.0, "touch target too small: {size:?}");
        app.press("id:open-quota").unwrap();
        app.wait_for("id:quota-sheet").unwrap();
        app.wait_for("Claude Code").unwrap();
        app.wait_for("Antigravity").unwrap();
        app.wait_for("5%").unwrap();
        app.wait_for("1 reset ticket").unwrap();
        app.wait_for("Updated 2 min ago").unwrap();
        app.press("label:Refresh quota").unwrap();
        app.wait_for("text:refreshes:1").unwrap();
        app.press("label:Back to sessions").unwrap();
        app.wait_for_gone("id:quota-sheet", std::time::Duration::from_secs(3)).unwrap();
    }

    #[test]
    fn pack_strip_rows_balances_more_than_four_providers() {
        assert_eq!(pack_strip_rows(0), Vec::<Vec<usize>>::new());
        assert_eq!(pack_strip_rows(1), vec![vec![0]]);
        assert_eq!(pack_strip_rows(2), vec![vec![0, 1]]);
        assert_eq!(pack_strip_rows(3), vec![vec![0, 1, 2]]);
        assert_eq!(pack_strip_rows(4), vec![vec![0, 1, 2, 3]]);
        assert_eq!(pack_strip_rows(5), vec![vec![0, 1, 2], vec![3, 4]]);
        assert_eq!(pack_strip_rows(6), vec![vec![0, 1, 2], vec![3, 4, 5]]);
        assert_eq!(pack_strip_rows(7), vec![vec![0, 1, 2, 3], vec![4, 5, 6]]);
        assert_eq!(pack_strip_rows(8), vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
    }

    #[test]
    fn progress_ramp_interpolates_from_green_to_red() {
        assert_eq!(sample_ramp(100, &RAMP_LIGHT), 0x1E9E52);
        assert_eq!(sample_ramp(55, &RAMP_LIGHT), 0xD99B00);
        assert_eq!(sample_ramp(25, &RAMP_LIGHT), 0xDF5E14);
        assert_eq!(sample_ramp(0, &RAMP_LIGHT), 0xC42B1E);

        assert_eq!(sample_ramp(100, &RAMP_DARK), 0x3ECF7A);
        assert_eq!(sample_ramp(55, &RAMP_DARK), 0xF2C94C);
        assert_eq!(sample_ramp(25, &RAMP_DARK), 0xFB923C);
        assert_eq!(sample_ramp(0, &RAMP_DARK), 0xFF645C);

        let mid = sample_ramp(78, &RAMP_LIGHT);
        assert_ne!(mid, 0x1E9E52);
        assert_ne!(mid, 0xD99B00);
        assert_eq!(progress_color(50, true), progress_color(0, false));
    }

    #[test]
    fn reset_ticket_use_requires_inline_confirmation() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;
        use std::sync::{Arc, Mutex};

        static USED: std::sync::OnceLock<Arc<Mutex<Vec<Option<String>>>>> = std::sync::OnceLock::new();
        let used = USED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        used.lock().unwrap().clear();

        #[component]
        fn TicketHarness() -> impl IntoElement {
            let confirming: Signal<Option<String>> = signal(None);
            let used = USED.get().unwrap().clone();
            let quota = AgentQuota {
                checked_ms: 1_000_000,
                windows: vec![QuotaWindow {
                    id: "codex:primary".into(),
                    label: "5-hour".into(),
                    remaining_pct: 17,
                    window_mins: 300,
                    resets_at_ms: 2_000_000,
                    ..Default::default()
                }],
                reset_tickets: Some(ResetTickets {
                    available: 1,
                    next_expires_ms: 8_000_000,
                    items: vec![icebow_proto::ResetTicket {
                        id: "credit-1".into(),
                        title: "Full reset (Weekly + 5 hr)".into(),
                        expires_at_ms: 8_000_000,
                    }],
                }),
                ..Default::default()
            };
            let action = UseTicketAction { confirming, on_use: Rc::new(move |id| used.lock().unwrap().push(id)) };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(420.0)).p_3().child(quota_details_with(&quota, 1_000_000.0, Some(action.clone())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TicketHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(460.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("Full reset (Weekly + 5 hr)").unwrap();
        app.wait_for("Exp. 1h 56m").unwrap();
        let before_h = app
            .screen()
            .layout("label:Use reset ticket: Full reset (Weekly + 5 hr)")
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
            .0;
        assert!((30.0..=36.0).contains(&before_h), "expected sleek desktop ticket stub height, got {before_h}");

        app.press("Use").unwrap();
        assert!(used.lock().unwrap().is_empty(), "first tap should only reveal confirmation");
        app.wait_for("Confirm").unwrap();
        app.wait_for_gone("Exp. 1h 56m", std::time::Duration::from_secs(2)).unwrap();
        app.press("Cancel").unwrap();
        assert!(used.lock().unwrap().is_empty(), "cancel must not redeem the ticket");
        app.wait_for("Exp. 1h 56m").unwrap();

        app.press("Use").unwrap();
        app.wait_for("Confirm").unwrap();
        app.press("Confirm").unwrap();
        assert_eq!(*used.lock().unwrap(), vec![Some("credit-1".to_owned())]);
    }

    #[test]
    fn reset_ticket_summary_strip_fallback_and_mobile_touch_target() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;
        use std::sync::{Arc, Mutex};

        static SUMMARY_USED: std::sync::OnceLock<Arc<Mutex<Vec<Option<String>>>>> = std::sync::OnceLock::new();
        let used = SUMMARY_USED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        used.lock().unwrap().clear();

        #[component]
        fn SummaryTicketHarness() -> impl IntoElement {
            let confirming: Signal<Option<String>> = signal(None);
            let used = SUMMARY_USED.get().unwrap().clone();
            let quota = AgentQuota {
                checked_ms: 1_000_000,
                windows: vec![QuotaWindow {
                    id: "codex:primary".into(),
                    label: "5-hour".into(),
                    remaining_pct: 40,
                    window_mins: 300,
                    resets_at_ms: 2_000_000,
                    ..Default::default()
                }],
                reset_tickets: Some(ResetTickets { available: 2, next_expires_ms: 8_000_000, items: Vec::new() }),
                ..Default::default()
            };
            let action = UseTicketAction { confirming, on_use: Rc::new(move |id| used.lock().unwrap().push(id)) };
            view().flex_1().w(px(360.0)).p_3().child(quota_details_with(&quota, 1_000_000.0, Some(action)))
        }

        let mut config = EngineConfig::new(Root::of::<SummaryTicketHarness>());
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("2 reset tickets").unwrap();
        app.wait_for("Expires in 1h 56m").unwrap();
        let stub_size = app.screen().layout("label:Use reset ticket").unwrap().unwrap().bounds.size;
        assert!(
            stub_size.width.0 >= 44.0 && stub_size.height.0 >= 42.0,
            "mobile ticket stub touch target too small: {stub_size:?}"
        );

        app.press("label:Use reset ticket").unwrap();
        app.wait_for("Confirm").unwrap();
        app.press("Confirm").unwrap();
        assert_eq!(*used.lock().unwrap(), vec![None]);
    }

    #[test]
    fn phone_quota_sheet_renders_compact_reset_ticket_summary_pill() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        #[component]
        fn PhoneSheetTicketsHarness() -> impl IntoElement {
            let entries = move || {
                vec![QuotaEntry {
                    id: "codex".into(),
                    name: "Codex".into(),
                    glyph: Icon::OpenAi,
                    quota: Some(AgentQuota {
                        checked_ms: 1_000_000,
                        windows: vec![QuotaWindow {
                            id: "5h".into(),
                            label: "5-hour".into(),
                            remaining_pct: 100,
                            window_mins: 300,
                            resets_at_ms: 1_000_000 + 5 * 3_600_000,
                            ..Default::default()
                        }],
                        reset_tickets: Some(ResetTickets {
                            available: 2,
                            next_expires_ms: 1_000_000 + 4 * 86_400_000 + 10 * 3_600_000,
                            items: vec![
                                icebow_proto::ResetTicket {
                                    id: "t1".into(),
                                    title: "Full reset (Weekly + 5 hr)".into(),
                                    expires_at_ms: 1_000_000 + 4 * 86_400_000 + 10 * 3_600_000,
                                },
                                icebow_proto::ResetTicket {
                                    id: "t2".into(),
                                    title: "Full reset (Weekly + 5 hr)".into(),
                                    expires_at_ms: 1_000_000 + 17 * 86_400_000 + 23 * 3_600_000,
                                },
                            ],
                        }),
                        credits: Some(QuotaCredits { unlimited: false, balance: "$2.9K".into() }),
                        spent: false,
                    }),
                    host: None,
                }]
            };
            view().flex_1().child(quota_sheet(entries, || 1_000_000.0, || false, || {}, || {}))
        }

        let mut config = EngineConfig::new(Root::of::<PhoneSheetTicketsHarness>());
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:quota-sheet").unwrap();
        app.wait_for("2 reset tickets").unwrap();
        app.wait_for("Expires in 4d 10h").unwrap();
        assert_eq!(
            app.screen().count("Full reset (Weekly + 5 hr)").unwrap(),
            0,
            "quota sheet should show compact summary pill instead of per-ticket item cards"
        );
        assert_eq!(
            app.screen().count("Exp. 4d 10h").unwrap(),
            0,
            "quota sheet should use the summary pill expiry format"
        );

        let count_bounds = app.screen().layout("2 reset tickets").unwrap().unwrap().bounds;
        let expiry_bounds = app.screen().layout("Expires in 4d 10h").unwrap().unwrap().bounds;
        assert!(
            (count_bounds.origin.y.0 - expiry_bounds.origin.y.0).abs() < 2.0,
            "count and expiry should sit on the same compact pill row: count={count_bounds:?}, expiry={expiry_bounds:?}"
        );
        assert!(
            count_bounds.origin.x.0 + count_bounds.size.width.0 < expiry_bounds.origin.x.0,
            "expiry should sit to the right of count: count={count_bounds:?}, expiry={expiry_bounds:?}"
        );
    }

    #[test]
    fn strip_stays_visible_with_retry_note_when_supported_provider_fetch_fails() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn FailedFetchHarness() -> impl IntoElement {
            let entries = move || {
                vec![QuotaEntry {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    glyph: Icon::Claude,
                    quota: None,
                    host: None,
                }]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FailedFetchHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        app.wait_for(UNKNOWN).unwrap();
        let bar = app.screen().layout("id:quota-meter-claude").unwrap().unwrap().bounds;
        assert!(bar.size.width.0 > 100.0, "lone failed-fetch bar should expand inline: {bar:?}");

        app.press("id:quota-toggle").unwrap();
        app.wait_for("Claude Code").unwrap();
        app.wait_for(UNKNOWN_NOTE).unwrap();
        app.wait_for("label:Refresh quota").unwrap();
    }

    #[test]
    fn expanded_strip_shows_source_host_only_when_provided() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn FleetHostHarness() -> impl IntoElement {
            let entries = move || {
                vec![
                    QuotaEntry {
                        id: "claude-agent-acp".into(),
                        name: "Claude Code".into(),
                        glyph: Icon::Claude,
                        quota: Some(sample_quota(64, 0, None)),
                        host: Some("ROCKYPC".into()),
                    },
                    QuotaEntry {
                        id: "agy".into(),
                        name: "Antigravity".into(),
                        glyph: Icon::Antigravity,
                        quota: Some(sample_quota(95, 0, None)),
                        host: None,
                    },
                ]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().w(px(280.0)).p_2().child(quota_strip(entries, || 1_120_000.0, true, || false, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FleetHostHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:quota-toggle").unwrap();
        app.wait_for("64%").unwrap();
        app.wait_for("95%").unwrap();
        assert_eq!(app.screen().count("ROCKYPC").unwrap(), 0, "collapsed strip must stay clean without host names");

        app.press("id:quota-toggle").unwrap();
        app.wait_for("Claude Code").unwrap();
        app.wait_for("Antigravity").unwrap();
        app.wait_for("ROCKYPC").unwrap();
        assert_eq!(app.screen().count("ROCKYPC").unwrap(), 1, "only remote-only provider should show host attribution");
    }
}
