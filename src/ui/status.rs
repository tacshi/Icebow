use crate::i18n::tr;
use crate::i18n::tr_args;
use std::collections::HashMap;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::{
    ResizeMode,
    element::{ImageSrc, IntoChild},
    prelude::*,
};

use super::{
    button::NavFocusable,
    icons::{Emblem, Icon, character, icon, icon_of, svg_layer},
    motion,
    text::{Type, label},
    tokens::{self, Ink, tile_radius},
};

const GLYPH_SLOT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Live,
    Attention,
}

impl Tone {
    pub(super) fn ink(self) -> AdaptiveColor {
        match self {
            Tone::Neutral => theme().muted_foreground,
            Tone::Live => tokens::ink(Ink::Live),
            Tone::Attention => tokens::ink(Ink::AttentionText),
        }
    }
}

const RADAR_RING_SVG: &str = r#"<circle cx="12" cy="12" r="9" stroke-width="1.6"/>"#;
const BROADCAST_CORE_SVG: &str = r#"<circle cx="12" cy="12" r="2.2" fill="currentColor" stroke="none"/>"#;
const BROADCAST_INNER_SVG: &str = r#"<path d="M8.5 8.5a5 5 0 0 0 0 7"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/>"#;
const BROADCAST_OUTER_SVG: &str = r#"<path d="M5.6 5.6a9 9 0 0 0 0 12.8"/><path d="M18.4 5.6a9 9 0 0 1 0 12.8"/>"#;
const COMMAND_CHEVRON_SVG: &str = r#"<polyline points="4 17 10 11 4 5"/>"#;
const COMMAND_CURSOR_SVG: &str = r#"<line x1="12" x2="20" y1="19" y2="19"/>"#;

/// Plays `spec` on `handle` only while its enclosing pane is active and the app is not
/// backgrounded, stopping immediately when hidden so infinite glyphs never tick offscreen.
fn play_while_visible(handle: Motion, spec: impl Fn() -> MotionSpec + 'static) {
    let pane_active = crate::keybindings::PaneActive::current();
    let should_play = computed(move || {
        pane_active.is_none_or(|gate| gate.get()) && lifecycle() != nsh_core::platform::Lifecycle::Background
    });
    effect(move || {
        if should_play.get() {
            let _ = handle.play(spec());
        } else {
            handle.stop();
        }
    });
}

/// Crisp solid live core with an outward-expanding hairline radar ring (C2 dev server chip).
/// Settles to a steady core with a quiet static outer ring under reduced motion.
pub fn radar_beacon(ink: Ink, size: f32) -> View {
    let core = (size * 0.42).clamp(4.5, 6.0);
    let slot = view()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true);
    let dot = view().size(px(core)).rounded_full().bg(move || tokens::ink(ink));
    if reduce_motion() {
        return slot
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .text_color(move || tokens::ink(ink).opacity(0.32))
                    .child(svg_layer(RADAR_RING_SVG, size)),
            )
            .child(dot);
    }
    let ping = motion();
    play_while_visible(ping, motion::radar_ring);
    slot.child(
        view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .text_color(move || tokens::ink(ink))
            .bind_motion(&ping)
            .child(svg_layer(RADAR_RING_SVG, size)),
    )
    .child(dot)
}

/// Pure `1.75px`-stroke broadcast emitter (center dot + staggered inner/outer signal arcs), used
/// for live network tunnel headers (T3). Settles to graduated static arcs under reduced motion.
pub fn broadcast_arcs(ink: Ink, size: f32) -> View {
    let slot = view()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .text_color(move || tokens::ink(ink))
        .accessibility_elements_hidden(true);
    if reduce_motion() {
        return slot
            .child(svg_layer(BROADCAST_CORE_SVG, size))
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .opacity(0.85)
                    .child(svg_layer(BROADCAST_INNER_SVG, size)),
            )
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .opacity(0.45)
                    .child(svg_layer(BROADCAST_OUTER_SVG, size)),
            );
    }
    let inner = motion();
    let outer = motion();
    play_while_visible(inner, || motion::broadcast_arc(false));
    play_while_visible(outer, || motion::broadcast_arc(true));
    slot.child(svg_layer(BROADCAST_CORE_SVG, size))
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bind_motion(&inner)
                .child(svg_layer(BROADCAST_INNER_SVG, size)),
        )
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bind_motion(&outer)
                .child(svg_layer(BROADCAST_OUTER_SVG, size)),
        )
}

/// Crisp `Icon::Terminal` whose `_` prompt cursor blinks smoothly, shared by running Command steps
/// and the background-task header chip (C2). Settles to a static terminal glyph under reduced motion.
pub fn blinking_terminal(ink: Ink, size: f32) -> View {
    let slot = view()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .text_color(move || tokens::ink(ink))
        .accessibility_elements_hidden(true);
    if reduce_motion() {
        return slot.child(icon(Icon::Terminal, size));
    }
    let cursor = motion();
    play_while_visible(cursor, motion::step_command_cursor);
    slot.child(svg_layer(COMMAND_CHEVRON_SVG, size)).child(
        view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bind_motion(&cursor)
            .child(svg_layer(COMMAND_CURSOR_SVG, size)),
    )
}

/// Single animated `Icon::Globe` with an expanding hairline ring, used by the top Browser live
/// presence pill (P2). Settles to a globe with a subtle static ring under reduced motion.
pub fn live_globe(ink: Ink, size: f32) -> View {
    let slot_size = (size + 3.0).max(15.0);
    let slot = view()
        .relative()
        .size(px(slot_size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .text_color(move || tokens::ink(ink))
        .accessibility_elements_hidden(true);
    if reduce_motion() {
        return slot
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .opacity(0.24)
                    .child(svg_layer(RADAR_RING_SVG, slot_size)),
            )
            .child(icon(Icon::Globe, size));
    }
    let ping = motion();
    play_while_visible(ping, motion::globe_ping);
    slot.child(
        view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bind_motion(&ping)
            .child(svg_layer(RADAR_RING_SVG, slot_size)),
    )
    .child(icon(Icon::Globe, size))
}

/// Single animated `Icon::Computer` with a pulsing live center dot and expanding ping halo inside
/// the monitor screen, used by the top Screen live presence pill (P2). Settles to a static lit
/// monitor dot under reduced motion.
pub fn live_screen(ink: Ink, size: f32) -> View {
    let slot_size = (size + 2.0).max(16.0);
    let pad = (slot_size - size) / 2.0;
    let cx = pad + size * 0.5;
    let cy = pad + size * SCREEN_MIDDLE;
    let dot_d = (size * 0.21).clamp(2.4, 3.2);
    let halo_d = (size * 0.26).clamp(3.0, 4.0);
    let slot = view()
        .relative()
        .size(px(slot_size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .text_color(move || tokens::ink(ink))
        .accessibility_elements_hidden(true);
    if reduce_motion() {
        return slot
            .child(icon(Icon::Computer, size))
            .child(
                view()
                    .absolute()
                    .left(px(cx - halo_d / 2.0))
                    .top(px(cy - halo_d / 2.0))
                    .size(px(halo_d))
                    .rounded_full()
                    .bg(move || tokens::ink(ink).opacity(0.22)),
            )
            .child(
                view()
                    .absolute()
                    .left(px(cx - dot_d / 2.0))
                    .top(px(cy - dot_d / 2.0))
                    .size(px(dot_d))
                    .rounded_full()
                    .bg(move || tokens::ink(ink)),
            );
    }
    let dot = motion();
    let halo = motion();
    play_while_visible(dot, motion::step_remote_dot);
    play_while_visible(halo, motion::step_remote_halo);
    slot.child(icon(Icon::Computer, size))
        .child(
            view()
                .absolute()
                .left(px(cx - halo_d / 2.0))
                .top(px(cy - halo_d / 2.0))
                .size(px(halo_d))
                .rounded_full()
                .bg(move || tokens::ink(ink))
                .bind_motion(&halo),
        )
        .child(
            view()
                .absolute()
                .left(px(cx - dot_d / 2.0))
                .top(px(cy - dot_d / 2.0))
                .size(px(dot_d))
                .rounded_full()
                .bg(move || tokens::ink(ink))
                .bind_motion(&dot),
        )
}

const CRISP_RING_TRACK_SVG: &str = r#"<circle cx="12" cy="12" r="9"/>"#;

fn ring_slot(color: impl Fn() -> AdaptiveColor + Copy + 'static, size: f32) -> View {
    let track = view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .text_color(move || color().opacity(0.22))
        .child(svg_layer(CRISP_RING_TRACK_SVG, size));
    view()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true)
        .child(track)
}

pub(super) fn ring_with(color: impl Fn() -> AdaptiveColor + Copy + 'static, size: f32) -> View {
    let pane_active = crate::keybindings::PaneActive::current();
    ring_when(color, size, move || pane_active.is_none_or(|gate| gate.get()))
}

/// Like [`ring_with`], starting and stopping the spin with `active` (and app foreground lifecycle)
/// so rings mounted inside a hidden tab or backgrounded app neither tick offscreen nor miss
/// starting when shown.
pub(super) fn ring_when(
    color: impl Fn() -> AdaptiveColor + Copy + 'static,
    size: f32,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    let slot = ring_slot(color, size);
    if motion::is_reduced() {
        return slot.child(view().size(px(size)).text_color(color).child(icon(Icon::Arc, size)));
    }
    let spin = motion();
    let spin_hz = computed(move || if active() { motion::ambient_spin_hz() } else { None });
    effect(move || match spin_hz.get() {
        Some(hz) => {
            let _ = spin.play(motion::spin_ambient_hz(hz));
        }
        None => spin.stop(),
    });
    slot.child(view().bind_motion(&spin).size(px(size)).text_color(color).child(icon(Icon::Arc, size)))
}

/// Crisp `1.75px`-stroke rotating ring indicator (faint track + spinning `Icon::Arc`), used for
/// active todo rows and live subagent rows so they match the timeline's geometric stroke icons.
/// Settles to a static arc in `ink` under reduced motion.
pub fn crisp_ring(ink: Ink, size: f32) -> View {
    ring_with(move || tokens::ink(ink), size)
}

/// Calm neutral rotating ring in `muted_foreground`, used for connecting/reconnecting states
/// across navigation bars, offline peer strips, and cold-launch views.
pub fn muted_ring(size: f32) -> View {
    ring_with(|| theme().muted_foreground, size)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Here,
    Away,
}

pub fn computer_glyph(reach: impl Fn() -> Reach + Copy + 'static, size: f32) -> View {
    let light = (size * 0.3).round();
    let screen = view().transition_all().duration(motion::BASE).child(icon(Icon::Computer, size)).style_with(
        move |s| match reach() {
            Reach::Here => s.text_color(crate::ui::paint::FOREGROUND),
            Reach::Away => s.text_color(crate::ui::paint::MUTED_FG).opacity(0.55),
        },
    );
    let lit = view()
        .absolute()
        .left(px((size - light) / 2.0))
        .top(px(size * SCREEN_MIDDLE - light / 2.0))
        .size(px(light))
        .rounded_full()
        .bg(crate::ui::paint::LIVE)
        .transition_all()
        .duration(motion::BASE)
        .style_when(move || reach() == Reach::Away, |s| s.opacity(0.0));
    view().relative().child(screen).child(lit)
}

const SCREEN_MIDDLE: f32 = 10.0 / 24.0;

pub fn away_mark(
    says: impl Fn() -> SharedString + Copy + 'static,
    loading: impl Fn() -> bool + Copy + 'static,
) -> View {
    let is_loading = computed(loading);
    let glyph = dynamic(move || {
        if is_loading.get() {
            untracked(|| muted_ring(13.0))
        } else {
            untracked(|| computer_glyph(|| Reach::Away, 16.0))
        }
    });
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .px_1()
        .accessible(true)
        .role(AccessibilityRole::Status)
        .label(says)
        .child(view().flex_shrink_0().child(glyph))
        .child(
            label(says, Type::Step)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
}

/// Quiet tappable strip naming offline paired computer(s) while at least one other computer is
/// connected. Shows a calm spinner during initial reconnect, then settles to a static dimmed
/// computer glyph once past the grace period.
pub fn offline_peers_strip(
    says: impl Fn() -> SharedString + Copy + 'static,
    settled: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let is_settled = computed(settled);
    let leading = dynamic(move || {
        if is_settled.get() {
            untracked(|| computer_glyph(|| Reach::Away, 14.0))
        } else {
            untracked(|| muted_ring(12.0))
        }
    });
    foot_strip(leading, says, crate::ui::paint::MUTED_FG, on_press)
        .test_id("offline-peers-strip")
        .accessibility_label(move || Some(tr_args("app.ui_status.what_open_computers_settings", &[("what", &says())])))
}

/// Tappable strip with news of Icebow itself: an update, or what one changed.
pub fn news_strip(
    glyph: impl Fn() -> Icon + Copy + 'static,
    says: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let leading = icon_of(glyph, 14.0);
    foot_strip(leading, says, crate::ui::paint::FOREGROUND, on_press)
        .test_id("app-update-strip")
        .accessibility_label(move || Some(says()))
}

/// One line at the foot of the sidebar that opens the part of Settings it speaks of.
fn foot_strip<M>(
    leading: impl IntoChild<M>,
    says: impl Fn() -> SharedString + Copy + 'static,
    tone: fn() -> AdaptiveColor,
    on_press: impl Fn() + Copy + 'static,
) -> nsh_base::ButtonElement {
    nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(|| tokens::corner(tokens::Corner::Medium))
        .bg(crate::ui::paint::MUTED)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().accent))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(super::button::focus_ring)
        .on_press(on_press)
        .nav_focus_in_scope(2, 10, false, move || {
            on_press();
            true
        })
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .child(view().flex_shrink_0().child(leading))
                .child(label(says, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).text_color(tone)),
        )
        .child(
            view()
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
                .opacity(0.65)
                .child(icon(Icon::ChevronRight, 12.0)),
        )
}

/// A session's state in words, as its badge says it.
pub(super) fn spoken(state: SessionState) -> SharedString {
    match state {
        SessionState::Running => tr("common.running"),
        SessionState::Waiting => tr("app.glance_tile.waiting_for_you"),
        SessionState::Done => tr("common.done"),
        SessionState::Stopped => tr("common.stopped"),
    }
}

const HUES: [u16; 9] = [4, 24, 42, 145, 172, 205, 235, 275, 325];

pub(crate) fn initials(name: &str) -> String {
    let words: Vec<&str> =
        name.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let first = |word: &str| word.chars().next().map(|letter| letter.to_uppercase().collect::<String>());
    match words.as_slice() {
        [] => "?".to_owned(),
        [only] => {
            let mut letters = only.chars();
            let head = letters.next().map(|letter| letter.to_uppercase().collect::<String>()).unwrap_or_default();
            let next = letters.next().map(|letter| letter.to_lowercase().collect::<String>()).unwrap_or_default();
            head + &next
        }
        [one, two, ..] => first(one).unwrap_or_default() + &first(two).unwrap_or_default(),
    }
}

/// The hue a project's name gives it, whatever the case of its letters: its place in `HUES`.
fn own_hue(name: &str) -> usize {
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    hash as usize % HUES.len()
}

/// How far apart two of `HUES` are round the colour wheel, in degrees.
fn apart(one: usize, other: usize) -> u16 {
    let gap = HUES[one].abs_diff(HUES[other]);
    gap.min(360 - gap)
}

/// The hue each project of `names` wears, by its name in lower case. Each wears its own, unless a
/// name before it in the alphabet has the same hue: then it wears the hue left that stands furthest
/// from all those worn, or its own once none is left. Nothing but the names decides it, so every
/// device that knows the same projects shows them in the same colours.
fn worn(names: &[String]) -> HashMap<String, usize> {
    let mut names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    names.sort();
    names.dedup();
    let mut worn = HashMap::new();
    let mut taken = [false; HUES.len()];
    let mut moved = Vec::new();
    for name in names {
        let own = own_hue(&name);
        if taken[own] {
            moved.push(name);
        } else {
            taken[own] = true;
            worn.insert(name, own);
        }
    }
    for name in moved {
        let nearest = |hue: usize| (0..HUES.len()).filter(|&other| taken[other]).map(|other| apart(hue, other)).min();
        let furthest = (0..HUES.len()).filter(|&hue| !taken[hue]).max_by_key(|&hue| nearest(hue));
        let hue = furthest.unwrap_or_else(|| own_hue(&name));
        taken[hue] = true;
        worn.insert(name, hue);
    }
    worn
}

/// The hues the person's projects wear, told apart.
#[derive(Clone, Copy)]
struct Worn(Memo<HashMap<String, usize>>);

/// Tells apart the projects `names` lists in the marks made from now on: no two of them wear the
/// same hue while there are hues enough. A mark of a project not listed wears its own.
pub fn tell_projects_apart(names: impl Fn() -> Vec<String> + 'static) {
    provide_context(Worn(computed(move || worn(&names()))));
}

/// The logos the person's projects' folders give them, by their names in lower case.
#[derive(Clone, Copy)]
struct Logos(Memo<HashMap<String, SharedString>>);

/// Shows the logo `logos` gives a project, as `(name, data URL)`, on its tile in the marks made from
/// now on, in place of its initials. A project with none keeps its initials.
pub fn show_project_logos(logos: impl Fn() -> Vec<(String, String)> + 'static) {
    provide_context(Logos(computed(move || {
        logos().into_iter().map(|(name, logo)| (name.to_lowercase(), SharedString::from(logo))).collect()
    })));
}

fn hue_degrees(told: Option<Worn>, name: &str) -> f32 {
    let lower = name.to_lowercase();
    let hue =
        told.and_then(|Worn(worn)| worn.with(|worn| worn.get(&lower).copied())).unwrap_or_else(|| own_hue(&lower));
    f32::from(HUES[hue]) / 360.0
}

fn project_ink_at(degrees: f32) -> AdaptiveColor {
    AdaptiveColor { light: hsla(degrees, 0.62, 0.36, 1.0), dark: hsla(degrees, 0.7, 0.74, 1.0) }
}

/// Looks up the letter colour a project wears in this scope, following changes to the projects told
/// apart.
pub(super) fn project_ink() -> impl Fn(&str) -> AdaptiveColor + Copy {
    let told = use_context::<Worn>();
    move |name: &str| project_ink_at(hue_degrees(told, name))
}

/// A project's colours, its letters' and its tile's, in the hue it wears.
fn tint(name: &str) -> (impl Fn() -> AdaptiveColor + Copy + use<>, impl Fn() -> AdaptiveColor + Copy + use<>) {
    let name = name.to_lowercase();
    let told = use_context::<Worn>();
    let degrees = computed(move || hue_degrees(told, &name));
    let ink = move || project_ink_at(degrees.get());
    let wash = move || {
        let degrees = degrees.get();
        AdaptiveColor { light: hsla(degrees, 0.75, 0.55, 0.16), dark: hsla(degrees, 0.65, 0.6, 0.22) }
    };
    (ink, wash)
}

/// A project's tile: its logo, or else a picture of its initials, painted over it rather than set in
/// its flow, so that a tile in a line of words (a session's chip) leaves the line's baseline to the
/// words. A session in no project wears Icebow's character, as the `No project` rows do.
fn tile(name: Option<&SharedString>, side: f32) -> View {
    let radius = tile_radius(side);
    let tile = view().size(px(side)).flex_shrink_0().items_center().justify_center().rounded(radius);
    match name {
        Some(name) => {
            let (ink, wash) = tint(name);
            let lower = name.to_lowercase();
            let logos = use_context::<Logos>();
            let logo = computed(move || logos.and_then(|Logos(all)| all.with(|all| all.get(&lower).cloned())));
            let initials = label(initials(name), Type::Micro)
                .absolute()
                .inset_0()
                .text_center()
                .text_size(px(side * 0.5))
                .line_height(px(side))
                // Drawn to the tile, which keeps its size: larger text would lose a letter.
                .allow_font_scaling(false)
                .font_weight(FontWeight::BOLD)
                .text_color(ink);
            let pictured = move || logo.with(Option::is_some);
            tile.bg(move || if pictured() { theme().muted } else { wash() })
                .child(initials.style_when(pictured, |initials| initials.opacity(0.0)))
                .child(when(pictured, move || {
                    view().absolute().inset_0().rounded(radius).overflow_hidden().child(
                        image(move || ImageSrc::from(logo.get().unwrap_or_default()))
                            .size_full()
                            .object_fit(ResizeMode::Cover),
                    )
                }))
        }
        None => tile.bg(crate::ui::paint::MUTED).child(character(side)),
    }
}

pub fn project_mark(name: &SharedString, side: f32) -> View {
    tile(Some(name), side)
}

fn badge(folders: &[SharedString], surface: impl Fn() -> AdaptiveColor + Copy + 'static) -> View {
    match folders {
        [first, second, ..] => {
            let (_, behind) = tint(second);
            view()
                .size(px(BADGE))
                .relative()
                .child(view().absolute().top_0().right_0().size(px(BADGE - 3.0)).rounded(px(5.0)).bg(behind))
                .child(
                    view()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .rounded(px(6.0))
                        .border_2()
                        .border_color(surface)
                        .child(tile(Some(first), BADGE - 5.0)),
                )
        }
        folders => tile(folders.first(), BADGE),
    }
}

/// A session's state on the corner of its mark, in a ring `ring` across, cut out against `surface`.
fn corner(state: SessionState, ring: f32, surface: impl Fn() -> AdaptiveColor + Copy + 'static) -> Option<View> {
    let spin = ring * 0.75;
    let mark =
        match state {
            SessionState::Running => {
                let turn = motion();
                if !reduce_motion() {
                    let pane_active = crate::keybindings::PaneActive::current();
                    let spin_hz = computed(move || {
                        if pane_active.is_none_or(|gate| gate.get()) { motion::ambient_spin_hz() } else { None }
                    });
                    effect(move || match spin_hz.get() {
                        Some(hz) => {
                            let _ = turn.play(motion::spin_ambient_hz(hz));
                        }
                        None => turn.stop(),
                    });
                }
                view().bind_motion(&turn).size(px(spin)).text_color(crate::ui::paint::LIVE).child(icon(Icon::Arc, spin))
            }
            SessionState::Waiting => view().size(px(ring * 2.0 / 3.0)).rounded_full().bg(crate::ui::paint::ATTENTION),
            SessionState::Stopped => view().size(px(ring / 2.0)).rounded(px(ring / 8.0)).bg(crate::ui::paint::MUTED_FG),
            SessionState::Done => return None,
        };
    Some(
        view()
            .absolute()
            .right(px(-ring / 4.0))
            .bottom(px(-ring / 4.0))
            .size(px(ring))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(surface)
            .child(mark),
    )
}

/// A session's mark in a line of text: its first project's tile, `side` across, its state on the
/// corner as its row's badge has it.
pub fn session_mark(
    folders: impl Fn() -> Vec<SharedString> + Copy + 'static,
    state: impl Fn() -> SessionState + Copy + 'static,
    side: f32,
) -> View {
    let (marks, shown) = (computed(folders), computed(state));
    view().flex_shrink_0().child(dynamic(move || {
        let (all, now) = (marks.get(), shown.get());
        untracked(|| tile(all.first(), side).child(corner(now, (side * 0.65).round(), || theme().background)))
    }))
}

const BADGE: f32 = 18.0;
const RING: f32 = 12.0;

/// Leading 18pt session badge with its state ring on the corner: wears `plugin`'s emblem tile
/// when the session runs with no project folder (Row 3 · Service Badge), while project-bound
/// sessions keep their project tile.
pub fn session_badge_with_plugin(
    folders: impl Fn() -> Vec<SharedString> + Copy + 'static,
    plugin: impl Fn() -> Option<Emblem> + Copy + 'static,
    state: impl Fn() -> SessionState + Copy + 'static,
    surface: impl Fn() -> AdaptiveColor + Copy + 'static,
) -> View {
    let (marks, service, shown) = (computed(folders), computed(plugin), computed(state));
    view().w(px(GLYPH_SLOT)).flex_shrink_0().items_center().label(move || spoken(state())).child(dynamic(move || {
        let (all, service, now) = (marks.get(), service.get(), shown.get());
        untracked(|| {
            let lead = match (all.is_empty(), service) {
                (true, Some(emblem)) => emblem.tile(BADGE),
                _ => badge(&all, surface),
            };
            lead.child(corner(now, RING, surface))
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_marked_by_two_letters_of_its_name() {
        assert_eq!(initials("Icebow"), "Ic");
        assert_eq!(initials("storefront-web"), "SW");
        assert_eq!(initials("tide tables"), "TT");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("--"), "?");
    }

    fn names(all: &[&str]) -> Vec<String> {
        all.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_project_keeps_its_color_however_its_name_is_written() {
        assert_eq!(own_hue("Icebow"), own_hue("icebow"));
        let worn = worn(&names(&["Icebow", "icebow", "ICEBOW"]));
        assert_eq!(worn.len(), 1);
        assert_eq!(worn["icebow"], own_hue("Icebow"));
    }

    #[test]
    fn two_projects_whose_names_give_the_same_hue_wear_different_ones() {
        assert_eq!(own_hue("Icebow"), own_hue("Lantern"));
        let worn = worn(&names(&["Lantern", "Icebow"]));
        assert_eq!(worn["icebow"], own_hue("Icebow"), "the first in the alphabet keeps its own");
        assert_ne!(worn["lantern"], worn["icebow"]);
    }

    #[test]
    fn a_project_moved_off_its_hue_takes_the_one_furthest_from_those_worn() {
        let worn = worn(&names(&["Icebow", "Lantern", "MyGo"]));
        let (icebow, mygo) = (worn["icebow"], worn["mygo"]);
        assert_eq!(mygo, own_hue("MyGo"));
        let nearest = |hue: usize| apart(hue, icebow).min(apart(hue, mygo));
        let furthest = (0..HUES.len()).filter(|&hue| hue != icebow && hue != mygo).map(nearest).max();
        assert_eq!(Some(nearest(worn["lantern"])), furthest);
    }

    #[test]
    fn as_many_projects_as_there_are_hues_all_wear_different_ones() {
        let all: Vec<String> = (0..HUES.len()).map(|n| format!("project {n}")).collect();
        let mut hues: Vec<usize> = worn(&all).into_values().collect();
        hues.sort_unstable();
        hues.dedup();
        assert_eq!(hues.len(), HUES.len());
    }

    #[test]
    fn with_more_projects_than_hues_every_hue_is_worn_and_each_project_wears_one() {
        let all: Vec<String> = (0..=HUES.len()).map(|n| format!("project {n}")).collect();
        let worn = worn(&all);
        assert_eq!(worn.len(), all.len());
        let mut hues: Vec<usize> = worn.values().copied().collect();
        hues.sort_unstable();
        hues.dedup();
        assert_eq!(hues.len(), HUES.len());
    }
}
