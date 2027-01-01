//! Displays for agents' remaining quota, reset countdowns, and provider-granted reset tickets:
//! - [`quota_strip`]: expandable at-a-glance card above the sidebar footer (or top of a narrow desktop list).
//! - [`quota_sheet`]: modal breakdown sheet for phones, opened from the bottom capsule's Quota button.
//! - [`quota_glance_for`]: compact inline bar + percentage for Settings rows and the Line's Agent menu.
//! - [`quota_details`]: full per-window breakdown with reset countdowns and tickets for Settings.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{AgentQuota, QuotaWindow, ResetTickets};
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
    text::{STRONG, Type, label, mono},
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
/// Diameter of a collapsed strip ring.
const RING: f32 = 26.0;
/// Line height of the two stacked readings beside a 2-provider ring, matching `RING` height.
const RING_LINE_H: f32 = RING / 2.0;
/// Color stops (remaining %, (r, g, b)) for the calm botanical green -> red ramp on light themes.
const RAMP_LIGHT: [(u8, (u8, u8, u8)); 4] = [
    (0, (0xB4, 0x28, 0x1E)),   // destructive red
    (25, (0xD0, 0x64, 0x2A)),  // terracotta orange
    (55, (0xC8, 0x92, 0x1F)),  // muted ochre-amber
    (100, (0x1E, 0x7F, 0x62)), // botanical sage-teal
];
/// Color stops (remaining %, (r, g, b)) for the calm botanical green -> red ramp on dark themes.
const RAMP_DARK: [(u8, (u8, u8, u8)); 4] = [
    (0, (0xFF, 0x7B, 0x72)),   // coral red
    (25, (0xF0, 0x8E, 0x54)),  // warm orange
    (55, (0xE8, 0xBF, 0x52)),  // soft amber
    (100, (0x4E, 0xC4, 0x9E)), // botanical teal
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
const BAR_H: f32 = 4.0;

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
const UNKNOWN_NOTE: &str = "app.widgets_quota.unavailable";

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
            Some(credits) if credits.unlimited => tr_string("app.widgets_quota.unlimited"),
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
        parts.push(tr_args_string("i18n_fixes.pct_left", &[("pct", &0)]));
    } else if let Some(binding) = binding {
        parts.push(tr_args_string("i18n_fixes.pct_left", &[("pct", &binding.remaining_pct)]));
    } else if let Some(credits) = &quota.credits {
        if credits.unlimited {
            parts.push(tr_string("app.widgets_quota.unlimited"));
        } else if !credits.balance.is_empty() {
            parts.push(credits.balance.clone());
        }
    }
    if let Some(binding) = binding
        && binding.resets_at_ms > 0
        && (spent || binding.remaining_pct <= LOW_THRESHOLD)
    {
        let when = timeline::resets_in(now_ms, binding.resets_at_ms);
        if when != tr_string("app.time.now") {
            parts.push(tr_args_string("app.widgets_quota.resets_in_when", &[("when", &when)]));
        }
    }
    parts.join(" \u{00b7} ")
}

/// Spoken label for one reset-ticket summary (`2 reset tickets`, `1 reset ticket`, `0 reset tickets`).
pub fn tickets_label(available: u32) -> String {
    match available {
        1 => tr_string("app.widgets_quota.1_reset_ticket"),
        n => tr_args_string("app.widgets_quota.n_reset_tickets", &[("n", &n)]),
    }
}

/// Compact countdown and its spoken equivalent.
fn reset_phrase(now_ms: f64, resets_at_ms: u64) -> (String, String) {
    if resets_at_ms == 0 {
        return Default::default();
    }
    if resets_at_ms as f64 <= now_ms {
        let resetting = tr_string("app.widgets_quota.resetting");
        return (resetting.clone(), resetting);
    }
    let left = timeline::resets_in(now_ms, resets_at_ms);
    (
        tr_args_string("app.sessions_feed.in_time", &[("time", &left)]),
        tr_args_string("app.widgets_quota.resets_in_left", &[("left", &left)]),
    )
}

/// Reusable 3pt remaining-quota bar.
pub fn quota_meter(remaining_pct: u8, spent: bool, width: Option<f32>) -> View {
    let tone = QuotaTone::of_window(remaining_pct, spent);
    let share = if spent { 0.0_f32 } else { (f32::from(remaining_pct) / 100.0).clamp(0.0, 1.0) };
    let track = view().h(px(BAR_H)).rounded_full().overflow_hidden().bg(move || {
        if tone == QuotaTone::Spent { theme().destructive.opacity(0.20) } else { theme().foreground.opacity(0.095) }
    });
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
    let (countdown, reset) = reset_phrase(now_ms, window.resets_at_ms);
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
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child((!reset.is_empty()).then(|| {
            label(SharedString::from(countdown), Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .number_of_lines(1)
                .text_color(crate::ui::paint::MUTED_FG)
        }))
        .child(
            label(SharedString::from(pct_text), Type::Micro)
                .flex_shrink_0()
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || tone.text_color()),
        );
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
        room::touch_target()
    } else if room::fingers() {
        36.0
    } else {
        34.0
    }
}

/// Decorative vertical dashed perforation separating a ticket's body from its tear-off `Use` stub.
fn ticket_perforation() -> View {
    let dashes: Vec<View> = (0..5)
        .map(|_| view().w(px(1.0)).h(px(3.0)).rounded_full().bg(move || tokens::ink(Ink::Live).opacity(0.36)))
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
fn ticket_stub_trailing(stub: TicketStubAction) -> impl IntoElement {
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
            let confirm_label =
                tr_args("app.widgets_quota.confirm_using_spoken_target", &[("spoken_target", &spoken_target)]);
            let on_use_nav = on_use.clone();
            let ticket_id_nav = ticket_id.clone();
            return view()
                .flex_row()
                .items_center()
                .gap_1()
                .pr_1p5()
                .flex_shrink_0()
                .child(
                    button(Variant::Ghost, Size::Xs, Tr("common.cancel"))
                        .on_press(move || confirming.set(None))
                        .nav_focus_in_trap(2, 100, false, move || {
                            confirming.set(None);
                            true
                        }),
                )
                .child(
                    button(Variant::Primary, Size::Xs, Tr("app.widgets_quota.confirm"))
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
        let use_label = tr_args("app.widgets_quota.use_spoken_target", &[("spoken_target", &spoken_target)]);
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
            .text_color(crate::ui::paint::LIVE)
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
            .child(label(Tr("app.ui_line.use"), Type::Micro).font_weight(STRONG).number_of_lines(1));
        view()
            .flex_row()
            .items_center()
            .self_stretch()
            .flex_shrink_0()
            .child(ticket_perforation())
            .child(tear_off)
            .into_element()
    })
}

/// One tactile reset-ticket strip: leading info, expiry (hidden while confirming so the label
/// keeps room), and an optional perforated tear-off `Use` stub on the trailing edge.
fn ticket_strip(lead: impl IntoElement, expiry: Option<SharedString>, stub: Option<TicketStubAction>) -> View {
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
                    .text_color(crate::ui::paint::MUTED_FG)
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
    let trailing = stub.map(ticket_stub_trailing);
    view()
        .flex_row()
        .items_center()
        .min_h(px(strip_h))
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .bg(move || {
            let confirming =
                is_confirming_bg.as_ref().is_some_and(|(sig, key)| sig.get().as_deref() == Some(key.as_str()));
            if confirming { tokens::ink(Ink::LiveWash).opacity(0.9) } else { tokens::ink(Ink::LiveWash).opacity(0.55) }
        })
        .border_color(move || {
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
    let count = SharedString::from(tickets_label(tickets.available));
    let next_expires_ms = if tickets.next_expires_ms > 0 {
        tickets.next_expires_ms
    } else {
        tickets.items.iter().filter(|item| item.expires_at_ms > 0).map(|item| item.expires_at_ms).min().unwrap_or(0)
    };
    let expiry = (next_expires_ms > 0).then(|| {
        let left = timeline::resets_in(now_ms, next_expires_ms);
        SharedString::from(if left == tr_string("app.time.now") {
            tr_string("app.widgets_quota.expiring_soon")
        } else {
            tr_args_string("app.widgets_quota.expires_in_left", &[("left", &left)])
        })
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
            .child(view().flex_shrink_0().text_color(move || tokens::ink(Ink::Live)).child(icon(Icon::Ticket, 13.0)))
            .child(
                label(count, Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .font_weight(STRONG)
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(move || tokens::ink(Ink::Live)),
            );
        if let Some(action) = use_ticket {
            return ticket_strip(
                summary_lead,
                expiry,
                Some(TicketStubAction {
                    action: action.clone(),
                    confirm_key: "next".to_owned(),
                    ticket_id: None,
                    spoken_target: tr_string("app.widgets_quota.reset_ticket_2"),
                }),
            );
        }
        return view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(move || tokens::ink(Ink::LiveWash))
            .child(summary_lead)
            .child(expiry.map(|says| {
                label(says, Type::Micro)
                    .flex_shrink_0()
                    .tabular_nums()
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::MUTED_FG)
            }));
    }

    let any_item_expiry = tickets.items.iter().take(4).any(|item| item.expires_at_ms > 0);
    let header_expiry = (!any_item_expiry).then_some(expiry).flatten();
    let header = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(view().flex_shrink_0().text_color(move || tokens::ink(Ink::Live)).child(icon(Icon::Ticket, 13.0)))
        .child(
            label(count, Type::Micro)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(STRONG)
                .tabular_nums()
                .number_of_lines(1)
                .text_color(move || tokens::ink(Ink::Live)),
        )
        .child(header_expiry.map(|says| {
            label(says, Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .number_of_lines(1)
                .text_color(crate::ui::paint::MUTED_FG)
        }));

    let named_items: Vec<View> = tickets
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.title.is_empty() || item.expires_at_ms > 0 || !item.id.is_empty())
        .take(4)
        .map(|(idx, item)| {
            let title =
                if item.title.is_empty() { tr_string("app.widgets_quota.reset_ticket") } else { item.title.clone() };
            let exp = (item.expires_at_ms > 0).then(|| {
                let left = timeline::resets_in(now_ms, item.expires_at_ms);
                SharedString::from(if left == tr_string("app.time.now") {
                    tr_string("app.widgets_quota.expiring")
                } else {
                    tr_args_string("app.widgets_quota.exp_left", &[("left", &left)])
                })
            });
            let stub = use_ticket.map(|action| {
                let key = if item.id.is_empty() { format!("idx:{idx}") } else { item.id.clone() };
                let ticket_id = (!item.id.is_empty()).then(|| item.id.clone());
                TicketStubAction {
                    action: action.clone(),
                    confirm_key: key,
                    ticket_id,
                    spoken_target: tr_args_string("app.widgets_quota.reset_ticket_title", &[("title", &title)]),
                }
            });
            let title_node = label(SharedString::from(title), Type::Micro)
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(crate::ui::paint::FOREGROUND);
            ticket_strip(title_node, exp, stub)
        })
        .collect();
    view().gap_1p5().child(header).child(view().gap_1p5().child(named_items))
}

fn quota_rows(quota: &AgentQuota, now_ms: f64, detailed: bool, use_ticket: Option<&UseTicketAction>) -> View {
    let mut rows: Vec<View> = quota.windows.iter().map(|window| window_row(window, now_ms)).collect();
    if rows.is_empty() {
        let balance = glance_text(quota);
        if !balance.is_empty() {
            rows.push(
                view().child(label(SharedString::from(balance), Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
            );
        }
    }
    if let Some(tickets) = quota.reset_tickets.as_ref().filter(|tickets| tickets.available > 0) {
        rows.push(tickets_row(tickets, now_ms, detailed, use_ticket));
    }
    let body = if detailed { view().gap_2() } else { view().gap_1p5() };
    body.child(rows)
}

/// Full per-agent quota breakdown (reused inside Settings → Agents expanded body) with an optional
/// action to redeem a reset ticket.
pub fn quota_details_with(quota: &AgentQuota, now_ms: f64, use_ticket: Option<UseTicketAction>) -> View {
    let updated = stale_label(quota.checked_ms, now_ms)
        .map(|text| label(text, Type::Micro).text_color(crate::ui::paint::MUTED_FG));
    quota_rows(quota, now_ms, true, use_ticket.as_ref()).child(updated)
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
    let glyph_view = |size: f32| view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, size));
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
        .child(label(tag, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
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
        let glyph = view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(entry.glyph, 14.0));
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
    let dash = label(UNKNOWN, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
    let glyph_view =
        |size: f32| view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(entry.glyph, size));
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
        None => svg_circle(cx, r, stroke_width, theme().foreground.opacity(0.16), r#" stroke-dasharray="3 3""#),
        Some(arc) => {
            let pct = if arc.spent { 0 } else { arc.remaining_pct.min(100) };
            let track_ink = if pct == 0 { theme().destructive.opacity(0.20) } else { theme().foreground.opacity(0.10) };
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
fn provider_ring(glyph: Icon, outer: Option<RingArc>, inner: Option<RingArc>, meter_id: &str) -> View {
    let drawn = move || {
        type RingKey = (Option<RingArc>, Option<RingArc>, [u32; 4], [u32; 4]);
        thread_local! {
            static RING_CACHE: std::cell::RefCell<std::collections::HashMap<RingKey, SharedString>> =
                std::cell::RefCell::new(std::collections::HashMap::with_capacity(64));
        }
        let fg = Rgba::from(color(theme().foreground));
        let dest = Rgba::from(color(theme().destructive));
        let key: RingKey = (
            outer,
            inner,
            [fg.r.to_bits(), fg.g.to_bits(), fg.b.to_bits(), fg.a.to_bits()],
            [dest.r.to_bits(), dest.g.to_bits(), dest.b.to_bits(), dest.a.to_bits()],
        );
        if let Some(hit) = RING_CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return ImageSrc::from(hit);
        }
        let cx = RING / 2.0;
        let (s1, s2, gap) = (2.2, 1.8, 1.2);
        let r1 = (RING - s1) / 2.0;
        let r2 = r1 - s1 / 2.0 - gap - s2 / 2.0;
        let mut body = svg_ring_layer(cx, r1, s1, outer);
        if let Some(inner_arc) = inner {
            body.push_str(&svg_ring_layer(cx, r2, s2, Some(inner_arc)));
        }
        let markup =
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {RING:.0} {RING:.0}">{body}</svg>"#);
        let encoded = SharedString::from(data_url(&markup));
        RING_CACHE.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() >= 256 {
                map.clear();
            }
            map.insert(key, encoded.clone());
        });
        ImageSrc::from(encoded)
    };
    view()
        .relative()
        .size(px(RING))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .test_id(meter_id)
        .child(image(drawn).size(px(RING)).flex_shrink_0())
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(glyph, 10.0)),
        )
}

/// Collapsed ring cell for multi-provider (`2+`) quota strips:
/// - `pair_layout = true` (2 providers): ring beside stacked `5h` and `7d` tabular percentages.
/// - `pair_layout = false` (3+ providers): ring beside its tightest remaining percentage.
fn ring_cell(entry: &QuotaEntry, pair_layout: bool) -> View {
    let meter_id = format!("quota-meter-{}", entry.id);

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

    let ring = provider_ring(entry.glyph, outer, inner, &meter_id);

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
                    .h(px(RING_LINE_H))
                    .child(label("5h", Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
                    .child(
                        label(primary_text, Type::Micro)
                            .font_weight(STRONG)
                            .tabular_nums()
                            .number_of_lines(1)
                            .text_color(move || primary_tone.text_color()),
                    );
                let row_7d = view()
                    .flex_row()
                    .items_baseline()
                    .gap_1()
                    .h(px(RING_LINE_H))
                    .child(label("7d", Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
                    .child(
                        label(sec_text, Type::Micro)
                            .font_weight(STRONG)
                            .tabular_nums()
                            .number_of_lines(1)
                            .text_color(sec_color),
                    );
                view().child(row_5h).child(row_7d)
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

    let pct_color = move || match primary_tone {
        QuotaTone::Healthy => theme().foreground.opacity(0.88),
        other => other.text_color(),
    };
    let pct_label =
        label(primary_text, Type::Micro).font_weight(STRONG).tabular_nums().number_of_lines(1).text_color(pct_color);
    // Equal-width vertical gauge column: concentric ring above its centered reading so 3–4
    // providers stay legible and 1:1 paired even in a narrow 240pt sidebar.
    view().flex_1().min_w(px(0.0)).items_center().justify_center().gap(px(3.0)).child(ring).child(pct_label)
}

/// An agent's name as spoken, with its computer where two rows share the name.
fn spoken_name(entry: &QuotaEntry, among: &[QuotaEntry]) -> String {
    match &entry.host {
        Some(host) if among.iter().filter(|other| other.name == entry.name).count() > 1 => {
            tr_args_string("i18n_fixes.what_on_host", &[("what", &entry.name), ("host", host)])
        }
        _ => entry.name.to_string(),
    }
}

fn entries_summary(entries: &[QuotaEntry]) -> String {
    if let [entry] = entries
        && let Some(quota) = &entry.quota
        && let Some((five_h, weekly)) = summary_window_pair(quota)
    {
        return tr_args_string(
            "i18n_fixes.quota_two_windows",
            &[("name", &entry.name), ("five", &five_h.remaining_pct), ("week", &weekly.remaining_pct)],
        );
    }
    entries
        .iter()
        .map(|entry| {
            let name = spoken_name(entry, entries);
            let Some(quota) = &entry.quota else {
                return tr_args_string("i18n_fixes.quota_unavailable", &[("name", &name)]);
            };
            if let Some(window) = quota.summary_window() {
                let left = tr_args_string("i18n_fixes.pct_left", &[("pct", &window.remaining_pct)]);
                return format!("{name} {left}");
            }
            let text = glance_text(quota);
            if text.ends_with('%') {
                tr_args_string("i18n_fixes.quota_item_left", &[("name", &name), ("value", &text)])
            } else {
                format!("{name} {text}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Spoken accessibility label for the phone bottom-capsule Quota button.
pub fn quota_button_spoken(entries: &[QuotaEntry]) -> SharedString {
    let summary = entries_summary(entries);
    if summary.is_empty() {
        tr("app.widgets_quota.quota")
    } else {
        tr_args("app.widgets_quota.agent_quota_summary", &[("summary", &summary)])
    }
}

/// Spoken accessibility summary for the collapsed quota strip header.
fn strip_spoken(entries: &[QuotaEntry], open: bool) -> SharedString {
    let summary = entries_summary(entries);
    let toggle = if open {
        tr("app.widgets_quota.hide_reset_timers_and_tickets")
    } else {
        tr("app.widgets_quota.show_reset_timers_and_tickets")
    };
    tr_args("app.widgets_quota.agent_quota_summary_toggle", &[("summary", &summary), ("toggle", &toggle)])
}

fn stale_label(checked_ms: u64, now_ms: f64) -> Option<SharedString> {
    const FRESH_MS: f64 = 5.0 * 60_000.0;
    (checked_ms > 0 && now_ms - checked_ms as f64 >= FRESH_MS).then(|| {
        let ago = timeline::ago(now_ms, checked_ms).to_lowercase();
        tr_args("app.widgets_quota.updated_ago", &[("ago", &ago)])
    })
}

/// The age of the oldest reading shown, so that one fresh agent does not hide another's stale one.
fn updated_phrase(entries: &[QuotaEntry], now_ms: f64) -> SharedString {
    let checks = entries.iter().filter_map(|e| e.quota.as_ref()).map(|q| q.checked_ms);
    let oldest = checks.filter(|at| *at > 0).min().unwrap_or(0);
    stale_label(oldest, now_ms).unwrap_or_default()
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
    small_icon_button(Icon::Refresh, || tr("app.widgets_quota.refresh_quota"))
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
                return view().child(
                    label(Tr("app.widgets_quota.no_live_quota_readings_yet"), Type::Meta)
                        .text_color(crate::ui::paint::MUTED_FG),
                );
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
                        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(entry.glyph, glyph_size)))
                        .child(
                            label(entry.name.clone(), Type::Meta)
                                .flex_1()
                                .min_w(px(0.0))
                                .font_weight(STRONG)
                                .number_of_lines(1),
                        )
                        .child(entry.host.as_ref().map(|host| {
                            view()
                                .flex_shrink_0()
                                .px_1()
                                .h(px(16.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(crate::ui::paint::BORDER)
                                .bg(crate::ui::paint::MUTED)
                                .child(
                                    mono(host.clone(), Type::Micro)
                                        .number_of_lines(1)
                                        .text_color(crate::ui::paint::MUTED_FG),
                                )
                        }));
                    let body = match &entry.quota {
                        Some(quota) => quota_rows(quota, now, false, None),
                        None => view().child(
                            label(crate::i18n::l(UNKNOWN_NOTE), Type::Micro).text_color(crate::ui::paint::MUTED_FG),
                        ),
                    };
                    view()
                        .gap_1p5()
                        .style_when(
                            move || idx > 0,
                            move |s| {
                                let top = if spacious { s.pt_3() } else { s.pt_2p5() };
                                top.border_t(px(1.0)).border_color(crate::ui::paint::BORDER)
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
    let of = move || updated_phrase(&entries(), now_ms());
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
            dialog_frame_with(crate::i18n::tr("widgets.quota.title"), of, on_close, refresh, body)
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
        let multi_gauges = move || entries().len() >= 3;
        let head = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2p5()
            .py(px(7.0))
            .min_h(px(if room::fingers() { room::touch_target() } else { 38.0 }))
            .style_when(multi_gauges, |s| s.px_2().py(px(7.0)))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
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
                            let cells: Vec<View> = indices
                                .into_iter()
                                .map(|i| {
                                    if single { glance_cell(&list[i], true) } else { ring_cell(&list[i], pair_layout) }
                                })
                                .collect();
                            view().w_full().flex_row().items_center().gap_0p5().child(cells)
                        })
                        .collect();
                    view().w_full().gap_2().child(rows)
                })
            })))
            .child(
                view()
                    .size(px(18.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon_of(chevron, 13.0)),
            );

        let body = when(
            move || open.get(),
            move || {
                let sections = quota_sections(entries, now_ms, false);
                let updated_text = move || updated_phrase(&entries(), now_ms());
                let refresh = refresh_button(crate::keybindings::NavZone::Sidebar, checking, on_refresh);
                let exp_head = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_1()
                    .border_b(px(1.0))
                    .border_color(|| theme().border.opacity(0.75))
                    .child(
                        view()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .items_center()
                            .gap_1p5()
                            .child(
                                label(Tr("widgets.quota.title"), Type::Micro)
                                    .font_weight(STRONG)
                                    .flex_shrink_0()
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(when(
                                move || !updated_text().is_empty(),
                                move || {
                                    label(updated_text, Type::Micro)
                                        .flex_shrink_1()
                                        .min_w(px(0.0))
                                        .number_of_lines(1)
                                        .text_color(crate::ui::paint::MUTED_FG)
                                },
                            )),
                    )
                    .child(refresh);
                view()
                    .when(upward, |v| v.border_b(px(1.0)).border_color(crate::ui::paint::BORDER))
                    .when(!upward, |v| v.border_t(px(1.0)).border_color(crate::ui::paint::BORDER))
                    .child(exp_head)
                    .child(
                        scroll()
                            .max_h(px(if upward { EXPANDED_MAX_H_DESKTOP } else { EXPANDED_MAX_H_COMPACT }))
                            .label(Tr("app.widgets_quota.agent_quota_details"))
                            .child(view().px_2p5().py_2p5().child(sections)),
                    )
            },
        );

        let card = view()
            .rounded(px(12.0))
            .border_1()
            .border_color(|| theme().foreground.opacity(0.095))
            .bg(|| theme().card.opacity(0.92))
            .shadow_sm()
            .overflow_hidden()
            .test_id("quota-strip");
        if upward { card.child(body).child(head) } else { card.child(head).child(body) }
    })
}

#[cfg(test)]
mod tests;
