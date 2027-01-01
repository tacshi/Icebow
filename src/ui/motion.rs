use std::{cell::Cell, f32::consts::TAU};

use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, prelude::*, time::unix_ms};

pub const INSTANT: f32 = 120.0;
pub const BASE: f32 = 260.0;
pub const ARRIVE: f32 = 520.0;
const WAIT: f32 = 400.0;
const BREATH: f32 = 1100.0;
const FLOW: f32 = 1400.0;
pub const SINK: f32 = 170.0;
const PANEL_TRAVEL: f32 = 14.0;

const OUT: Easing = Easing::Bezier(0.2, 0.8, 0.2, 1.0);
const IN: Easing = Easing::Bezier(0.4, 0.0, 1.0, 1.0);
const SPRING: Easing = Easing::Bezier(0.3, 1.45, 0.5, 1.0);

fn reduced() -> bool {
    try_os().is_some() && nsh_core::prelude::reduce_motion()
}

/// Whether the user enabled Reduce Motion (safe in headless tests where `os()` is unset).
pub fn is_reduced() -> bool {
    reduced()
}

/// Returns `0.0` when Reduce Motion is active, otherwise `ms`.
pub fn duration_ms(ms: f32) -> f32 {
    if reduced() { 0.0 } else { ms }
}

pub fn press_scale(icon: bool) -> f32 {
    if reduced() {
        1.0
    } else if icon {
        0.94
    } else {
        0.97
    }
}

fn instant_enter() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(0.0)).values(MotionChannel::Opacity, [1.0, 1.0])
}

fn instant_exit() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(0.0)).values(MotionChannel::Opacity, [0.0, 0.0])
}

fn instant_idle(opacity: f32) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(0.0)).values(MotionChannel::Opacity, [opacity, opacity])
}

pub fn request_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.96, 1.0])
}

pub fn result_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
        .values(MotionChannel::TranslateY, [10.0, 0.0])
}

/// What lies behind something over the window, dimming as it comes.
pub fn dims() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

/// What lies behind something over the window, clearing as it goes.
pub fn undims() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN)).values(MotionChannel::Opacity, [1.0, 0.0])
}

pub fn result_opens() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
        .values(MotionChannel::TranslateY, [18.0, 0.0])
}

pub fn result_closes() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.985])
        .values(MotionChannel::TranslateY, [0.0, 12.0])
}

/// The Command Palette dropping gently into view.
pub fn palette_opens() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.97, 1.0])
        .values(MotionChannel::TranslateY, [-8.0, 0.0])
}

/// The Command Palette receding smoothly on close.
pub fn palette_closes() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.97])
        .values(MotionChannel::TranslateY, [0.0, -6.0])
}

/// The transient top-right terminal minimap HUD arriving during tab switching or swiping.
pub fn minimap_enters() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
}

/// The transient top-right terminal minimap HUD melting away after settling.
pub fn minimap_leaves() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.96])
}

/// How long the lines beside a conversation take to come one after another, all of them.
const MARKS_WAVE: f32 = 240.0;
const MARK_AFTER: f32 = 26.0;
/// How long a message stays lit once it is gone to.
pub const LANDS: f32 = 1100.0;

/// The line of a message growing in from the edge as its conversation opens, `index` of `count`.
pub fn mark_opens(index: usize, count: usize) -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    let after = index as f32 * MARK_AFTER.min(MARKS_WAVE / count.max(1) as f32);
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT).delay(after)).values(MotionChannel::ScaleX, [0.0, 1.0])
}

/// The line of a message just sent springing out.
pub fn mark_sent() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING)).values(MotionChannel::ScaleX, [0.0, 1.0])
}

/// The line of the message the agent works on, while it does.
pub fn mark_breathes() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(BREATH)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [1.0, 0.35])
}

/// A message gone to lighting up once. It stays lit for as long, unmoving, for those who asked for
/// less motion.
pub fn mark_lands() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    MotionSpec::new(KeyframeTiming::new(LANDS).easing(OUT)).values(MotionChannel::Opacity, [1.0, 1.0, 0.0])
}

/// What a message was about growing out of its line.
pub fn mark_peeks() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.96, 1.0])
        .values(MotionChannel::TranslateX, [-6.0, 0.0])
}

/// What a message was about going back into its line.
pub fn mark_hides() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.96])
        .values(MotionChannel::TranslateX, [0.0, -6.0])
}

/// Applies enter and exit transitions to a [`nsh_base::PopoverElement`], anchored to the
/// side of its trigger so it grows and settles smoothly instead of snapping in a single frame.
pub fn animate_popover(pop: nsh_base::PopoverElement, placement: Placement, align: Align) -> nsh_base::PopoverElement {
    let (enter_dy, exit_dy) = match placement {
        Placement::Top => (6.0, 4.0),
        Placement::Bottom => (-6.0, -4.0),
        _ => (0.0, 0.0),
    };
    pop.popup_style(move |s| {
        if reduced() {
            s
        } else {
            let s = match (placement, align) {
                (Placement::Top, Align::Start) => s.origin_bottom_left(),
                (Placement::Top, Align::End) => s.origin_bottom_right(),
                (Placement::Top, Align::Center) => s.origin_bottom(),
                (Placement::Bottom, Align::Start) => s.origin_top_left(),
                (Placement::Bottom, Align::End) => s.origin_top_right(),
                (Placement::Bottom, Align::Center) => s.origin_top(),
                (Placement::Left, _) => s.origin_right(),
                (Placement::Right, _) => s.origin_left(),
            };
            s.transition_all().duration(BASE).ease_out()
        }
    })
    .popup_starting_style(move |s| if reduced() { s } else { s.opacity(0.0).scale(0.96).translate_y(px(enter_dy)) })
    .popup_ending_style(move |s| {
        if reduced() {
            s
        } else {
            s.transition_all().duration(SINK).ease_in().opacity(0.0).scale(0.97).translate_y(px(exit_dy))
        }
    })
}

/// A panel coming from the bar, dropping gently into place.
pub fn panel_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
        .values(MotionChannel::TranslateY, [-PANEL_TRAVEL, 0.0])
}

/// A panel going back up to the bar.
pub fn panel_leaves() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.94])
        .values(MotionChannel::TranslateY, [0.0, -PANEL_TRAVEL])
}

pub fn along_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.9, 1.0])
}

pub fn line_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

/// Newly sent user message bubble and attachment placeholders rising smoothly into the timeline.
pub fn message_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(220.0).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [10.0, 0.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
}

/// Optimistic `@provider` role card rising calmly into the timeline the instant Send is pressed.
pub fn role_card_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [10.0, 0.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
}

/// Calm opacity breath for a role card's left accent rail while its consult is still in flight.
pub fn sending_rail_breath() -> MotionSpec {
    if reduced() {
        return instant_idle(0.45);
    }
    let timing = KeyframeTiming::new(1750.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.24, 0.72])
}

/// Staggered wave pulse for one of the three micro-dots in an in-flight `Sending` badge.
pub fn sending_dot(delay_ms: f32) -> MotionSpec {
    if reduced() {
        return instant_idle(0.65);
    }
    let timing = KeyframeTiming::new(1200.0).easing(STEP_SMOOTH).delay(delay_ms).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateY, [0.0, -1.5, 0.0, 0.0])
        .values(MotionChannel::Opacity, [0.25, 1.0, 0.25, 0.25])
}

/// Smooth 30 Hz ambient rotation for small progress/activity rings so idle ProMotion displays
/// step down from 120 Hz while agents work.
/// Smooth continuous rotation at `hz` frames per second for tiny working rings (`Arc`).
pub fn spin_ambient_hz(hz: f32) -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(900.0).easing(Easing::Linear).infinite().frame_rate(hz);
    MotionSpec::new(timing).values(MotionChannel::Rotate, [0.0, 360.0])
}

/// Target frame rate for ambient spinners given current app lifecycle: full rate while focused,
/// reduced rate while visible behind other windows (keeping unfocused desktop windows live without
/// waking CoreAnimation 30×/s), and stopped in background.
pub fn ambient_spin_hz() -> Option<f32> {
    match lifecycle() {
        nsh_core::platform::Lifecycle::Active => Some(SPIN_ACTIVE_HZ),
        nsh_core::platform::Lifecycle::Inactive => Some(SPIN_INACTIVE_HZ),
        nsh_core::platform::Lifecycle::Background => None,
    }
}

/// Refresh icon spin timings (clockwise 360°): lead-in accelerates smoothly from rest to
/// `0.60°/ms`, steady infinite UI-thread loops keep `0.60°/ms` while loading, and settle
/// decelerates cleanly from `0.60°/ms` back to upright `0°` with C1 velocity continuity across
/// every boundary.
pub const REFRESH_SPIN_LEAD_MS: f32 = 340.0;
pub const REFRESH_SPIN_LOOP_MS: f32 = 600.0;
pub const REFRESH_SPIN_SETTLE_MS: f32 = 360.0;
pub const REFRESH_SPIN_IN: Easing = Easing::Bezier(0.42, 0.0, 0.85, 0.83);
pub const REFRESH_SPIN_OUT: Easing = Easing::Bezier(0.20, 0.24, 0.35, 1.0);

/// Computes `(target_deg, duration_ms)` to decelerate clockwise from `current` degrees back to an
/// upright multiple of `360°` while matching the steady `0.60°/ms` loop speed at entry.
pub(crate) fn refresh_spin_settle_target(current: f32) -> (f32, f32) {
    let rem = 360.0 - current.rem_euclid(360.0);
    let arc = if rem < 90.0 { rem + 360.0 } else { rem };
    let target = current + arc;
    let loop_vel = 360.0 / REFRESH_SPIN_LOOP_MS;
    let ms = (arc * (1.20 / loop_vel)).clamp(180.0, 720.0);
    (target, ms)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshSpinPhase {
    Idle,
    LeadIn,
    Looping,
    Settling,
}

/// Drives a clockwise refresh-icon spin: clicking always plays at least one smooth 360°
/// revolution, keeps spinning natively on the UI thread while `loading()` stays true, and settles
/// cleanly back to upright `0°` once loading finishes. Honors Reduce Motion and app lifecycle.
#[derive(Clone, Copy)]
pub struct RefreshSpin {
    angle: AnimatedValue,
    phase: Signal<RefreshSpinPhase>,
    again: Stored<bool>,
    loading: Stored<std::rc::Rc<dyn Fn() -> bool>>,
}

pub fn refresh_spin(loading: impl Fn() -> bool + 'static) -> RefreshSpin {
    RefreshSpin::new(loading)
}

impl RefreshSpin {
    pub fn new(loading: impl Fn() -> bool + 'static) -> Self {
        let spin = Self {
            angle: animated_value(0.0_f32),
            phase: signal(RefreshSpinPhase::Idle),
            again: stored(false),
            loading: stored(std::rc::Rc::new(loading)),
        };
        effect(move || {
            let busy = spin.is_busy_tracked();
            if !busy && spin.phase.get_untracked() == RefreshSpinPhase::Looping {
                spin.settle_from_loop();
            }
        });
        spin
    }

    /// Binds this spin's clockwise rotation directly onto `element`.
    pub fn bind_to(self, element: View) -> View {
        element.bind_rotate(&self.angle)
    }

    pub fn is_spinning(&self) -> bool {
        self.phase.get() != RefreshSpinPhase::Idle
    }

    pub fn is_loading(&self) -> bool {
        let Some(f) = self.loading.try_with(|f| std::rc::Rc::clone(f)) else { return false };
        f()
    }

    fn is_busy_tracked(self) -> bool {
        self.is_loading() && !reduced() && lifecycle() != nsh_core::platform::Lifecycle::Background
    }

    fn is_busy_untracked(self) -> bool {
        let Some(f) = self.loading.try_with(|f| std::rc::Rc::clone(f)) else { return false };
        untracked(|| f()) && !reduced() && untracked(lifecycle) != nsh_core::platform::Lifecycle::Background
    }

    /// Starts a clockwise refresh spin (or queues one more turn if already spinning).
    pub fn trigger(self) {
        if reduced() {
            return;
        }
        if self.phase.get_untracked() != RefreshSpinPhase::Idle {
            let _ = self.again.try_with(|a| *a = true);
            return;
        }
        self.start_turn();
    }

    fn start_turn(self) {
        self.phase.set(RefreshSpinPhase::LeadIn);
        let _ = self.again.try_with(|a| *a = false);
        drop(spawn(async move {
            self.angle.set(0.0);
            if !self.angle.timing(180.0, REFRESH_SPIN_LEAD_MS, REFRESH_SPIN_IN).await {
                let _ = self.phase.try_set(RefreshSpinPhase::Idle);
                return;
            }
            if self.is_busy_untracked() {
                let _ = self.again.try_with(|a| *a = false);
                if !self.phase.try_set(RefreshSpinPhase::Looping) {
                    return;
                }
                let _ = self.angle.keyframes(
                    [Keyframe::new(180.0), Keyframe::new(540.0)],
                    KeyframeTiming::new(REFRESH_SPIN_LOOP_MS)
                        .easing(Easing::Linear)
                        .infinite()
                        .frame_rate(SPIN_ACTIVE_HZ),
                );
                return;
            }
            if !self.phase.try_set(RefreshSpinPhase::Settling) {
                return;
            }
            if !self.angle.timing(360.0, REFRESH_SPIN_SETTLE_MS, REFRESH_SPIN_OUT).await {
                let _ = self.phase.try_set(RefreshSpinPhase::Idle);
                return;
            }
            self.angle.set(0.0);
            self.finish_settle();
        }));
    }

    fn settle_from_loop(self) {
        if !self.phase.try_set(RefreshSpinPhase::Settling) {
            return;
        }
        if reduced() || untracked(lifecycle) == nsh_core::platform::Lifecycle::Background {
            self.angle.set(0.0);
            let _ = self.phase.try_set(RefreshSpinPhase::Idle);
            return;
        }
        drop(spawn(async move {
            self.angle.stop();
            let current = self.angle.value().await;
            let (target, ms) = refresh_spin_settle_target(current);
            if !self.angle.timing(target, ms, REFRESH_SPIN_OUT).await {
                let _ = self.phase.try_set(RefreshSpinPhase::Idle);
                return;
            }
            self.angle.set(0.0);
            self.finish_settle();
        }));
    }

    fn finish_settle(self) {
        let repeat = self.again.try_with(|a| std::mem::replace(a, false)).unwrap_or(false) || self.is_busy_untracked();
        if repeat && !reduced() && untracked(lifecycle) != nsh_core::platform::Lifecycle::Background {
            self.start_turn();
        } else {
            let _ = self.phase.try_set(RefreshSpinPhase::Idle);
        }
    }
}

/// Header action button (`Open >`) gliding gently into place once the host confirms a role card.
pub fn card_action_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateX, [4.0, 0.0])
}

pub fn wait_shows() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(2.0 * WAIT).easing(OUT)).values(MotionChannel::Opacity, [0.0, 0.0, 1.0])
}

/// Expanding hairline radar ring for [`super::status::radar_beacon`].
pub fn radar_ring() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(2100.0).easing(OUT).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::Scale, [0.46, 0.92, 1.04, 1.04])
        .values(MotionChannel::Opacity, [0.65, 0.14, 0.0, 0.0])
}

/// Expanding hairline ping around the browser globe in the top live presence pill.
pub fn globe_ping() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(1900.0).easing(OUT).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::Scale, [0.76, 1.02, 1.08, 1.08])
        .values(MotionChannel::Opacity, [0.46, 0.12, 0.0, 0.0])
}

/// Staggered opacity wave for the inner or outer arc pair of [`super::status::broadcast_arcs`].
pub fn broadcast_arc(outer: bool) -> MotionSpec {
    if reduced() {
        return instant_idle(if outer { 0.7 } else { 0.9 });
    }
    let timing = KeyframeTiming::new(1900.0).easing(STEP_SMOOTH).infinite().frame_rate(AMBIENT_HZ);
    let opacities = if outer { [0.16, 0.20, 0.95, 0.16] } else { [0.25, 1.0, 0.85, 0.25] };
    MotionSpec::new(timing).values(MotionChannel::Opacity, opacities)
}

/// Target frame rate for gentle ambient breaths/pulses (1.2s–2.1s cycles) so ProMotion displays
/// step down from 120 Hz instead of waking the CPU/GPU every 8.3 ms.
const AMBIENT_HZ: f32 = 20.0;
const SPIN_ACTIVE_HZ: f32 = 30.0;
const SPIN_INACTIVE_HZ: f32 = 12.0;
const BLINK_HZ: f32 = 10.0;
const STEP_ORBIT_STEPS: usize = 24;
const STEP_ORBIT_MS: f32 = 1920.0;
const STEP_SMOOTH: Easing = Easing::Bezier(0.37, 0.0, 0.63, 1.0);

fn orbit_samples(sample: impl Fn(f32) -> f32) -> [f32; STEP_ORBIT_STEPS + 1] {
    let mut out = [0.0; STEP_ORBIT_STEPS + 1];
    for (i, slot) in out.iter_mut().enumerate() {
        let angle = if i == STEP_ORBIT_STEPS { 0.0 } else { TAU * i as f32 / STEP_ORBIT_STEPS as f32 };
        *slot = sample(angle);
    }
    out
}

/// Soft inner filament glow breathing behind a working Think lightbulb.
pub fn step_think_glow() -> MotionSpec {
    if reduced() {
        return instant_idle(0.28);
    }
    let timing = KeyframeTiming::new(1800.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.14, 0.44]).values(MotionChannel::Scale, [0.76, 1.12])
}

/// Calm luminosity breath for a working Think lightbulb stroke.
pub fn step_think_bulb() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1800.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.78, 1.0]).values(MotionChannel::Scale, [0.97, 1.03])
}

/// Crisp terminal cursor blink for the `_` bar of a running Command step.
pub fn step_command_cursor() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1100.0).easing(Easing::EaseInOut).infinite().frame_rate(BLINK_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [1.0, 1.0, 0.12, 0.12, 1.0])
}

/// Smooth oval scanning sweep for a running Search loupe.
pub fn step_search_scan() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(STEP_ORBIT_MS).easing(Easing::Linear).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateX, orbit_samples(|a| 1.15 * a.cos()))
        .values(MotionChannel::TranslateY, orbit_samples(|a| 0.85 * a.sin()))
        .values(MotionChannel::Scale, orbit_samples(|a| 0.98 + 0.03 * a.sin()))
}

/// Gentle left-to-right glance for the pupil inside a running Read eye.
pub fn step_read_pupil() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1650.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::TranslateX, [-1.2, 1.2])
}

/// Subtle writing stroke motion for a running Edit/Write pencil.
pub fn step_edit_write() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1200.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateX, [-0.85, 0.85])
        .values(MotionChannel::TranslateY, [0.45, -0.45])
        .values(MotionChannel::Scale, [0.97, 1.03])
}

/// Expanding soft halo pulse behind a running Web or Tool (MCP/plugin) glyph.
pub fn step_halo_pulse() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(1800.0).easing(OUT).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Scale, [0.68, 1.14]).values(MotionChannel::Opacity, [0.28, 0.0])
}

/// Gentle vertical engagement pulse for a running Tool (MCP/plugin) plug icon.
pub fn step_tool_pulse() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1400.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::TranslateY, [0.65, -0.65]).values(MotionChannel::Opacity, [0.76, 1.0])
}

/// Calm opacity + scale breath for running Subagent, Plan, and Web glyphs.
pub fn step_gentle_breath(duration_ms: f32) -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(duration_ms)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.66, 1.0]).values(MotionChannel::Scale, [0.95, 1.04])
}

/// Calm protective breath for the outer outline of a reviewing Guardian shield (S1).
pub fn step_shield_shell() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1450.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.78, 1.0]).values(MotionChannel::Scale, [0.98, 1.02])
}

/// Vertical scan bar sweeping top-to-bottom inside a reviewing Guardian shield (S1).
pub fn step_shield_scan() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(1450.0).easing(STEP_SMOOTH).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateY, [-3.6, -1.2, 1.2, 3.6])
        .values(MotionChannel::Opacity, [0.0, 0.95, 0.95, 0.0])
}

/// Staggered wave pulse for one dot of the three-dot Working cadence (W3).
pub fn step_working_dot(delay_ms: f32) -> MotionSpec {
    if reduced() {
        return instant_idle(0.75);
    }
    let timing = KeyframeTiming::new(1250.0).easing(STEP_SMOOTH).delay(delay_ms).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateY, [0.0, -1.6, 0.0, 0.0])
        .values(MotionChannel::Scale, [0.82, 1.12, 0.82, 0.82])
        .values(MotionChannel::Opacity, [0.32, 1.0, 0.32, 0.32])
}

/// Opposing inward compression glide for one arrow of a running Compaction glyph (A1).
pub fn step_compact_arrow(dx: f32, dy: f32) -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateX, [dx, -dx * 0.65])
        .values(MotionChannel::TranslateY, [dy, -dy * 0.65])
        .values(MotionChannel::Opacity, [0.72, 1.0])
}

/// Live screen center dot pulse for a connecting/syncing Remote Host glyph (A2).
pub fn step_remote_dot() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1400.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Scale, [0.74, 1.14]).values(MotionChannel::Opacity, [0.38, 1.0])
}

/// Expanding screen ping halo for a connecting/syncing Remote Host glyph (A2).
pub fn step_remote_halo() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(1400.0).easing(OUT).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Scale, [0.6, 1.8]).values(MotionChannel::Opacity, [0.45, 0.0])
}

/// Gentle shackle lift-and-seat motion for a claiming/waiting Lock glyph (A3).
pub fn step_lock_shackle() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0).easing(STEP_SMOOTH).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateY, [0.0, -1.5, -1.5, 0.0])
        .values(MotionChannel::Opacity, [0.85, 1.0, 1.0, 0.85])
}

/// Quiet opacity breath for the padlock body of a claiming/waiting Lock glyph (A3).
pub fn step_lock_body() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.78, 1.0])
}

/// Incoming branch node pulse for a running GitHub/PR glyph (A4).
pub fn step_github_node() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.42, 1.0])
}

/// Expanding ripple ring on the incoming branch node of a running GitHub/PR glyph (A4).
pub fn step_github_ring() -> MotionSpec {
    if reduced() {
        return instant_idle(0.0);
    }
    let timing = KeyframeTiming::new(1500.0).easing(OUT).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Scale, [0.7, 1.75]).values(MotionChannel::Opacity, [0.45, 0.0])
}

/// Subtle viewport content bar pulse inside a running Stage Canvas glyph (A8).
pub fn step_canvas_inner() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1600.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.35, 1.0]).values(MotionChannel::Scale, [0.88, 1.04])
}

/// Alternating opacity signal between the two agents of a running Subagent/Swarm glyph (A5).
pub fn step_subagent_turn(inverted: bool) -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    let opacities = if inverted { [1.0, 0.28] } else { [0.28, 1.0] };
    MotionSpec::new(timing).values(MotionChannel::Opacity, opacities)
}

/// Sequential checklist row cascade for a running Plan clipboard glyph (A6).
pub fn step_plan_row(second: bool) -> MotionSpec {
    if reduced() {
        return instant_idle(0.8);
    }
    let timing = KeyframeTiming::new(1600.0).easing(STEP_SMOOTH).infinite().frame_rate(AMBIENT_HZ);
    let (opacities, shifts) = if second {
        ([0.30, 0.30, 1.0, 0.30], [-0.45, -0.45, 0.45, -0.45])
    } else {
        ([0.30, 1.0, 0.35, 0.30], [-0.45, 0.45, -0.45, -0.45])
    };
    MotionSpec::new(timing).values(MotionChannel::Opacity, opacities).values(MotionChannel::TranslateX, shifts)
}

/// Calm anchor breath for the speech bubble of a running inter-session Relay glyph.
pub fn step_relay_bubble() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0)
        .easing(STEP_SMOOTH)
        .infinite()
        .direction(PlaybackDirection::Alternate)
        .frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.78, 1.0])
}

/// Diagonal outward handoff stream for the outgoing arrow of a running inter-session Relay glyph.
pub fn step_relay_arrow() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing = KeyframeTiming::new(1500.0).easing(STEP_SMOOTH).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::TranslateX, [-1.3, 0.0, 0.9, 1.6])
        .values(MotionChannel::TranslateY, [1.3, 0.0, -0.9, -1.6])
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0, 0.0])
}

/// A breath of light with no change of size: a bar's while how far it has come is not known.
pub fn glows() -> MotionSpec {
    if reduced() {
        return instant_idle(0.75);
    }
    let timing =
        KeyframeTiming::new(BREATH).easing(Easing::Bezier(0.37, 0.0, 0.63, 1.0)).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing.direction(PlaybackDirection::Alternate)).values(MotionChannel::Opacity, [0.3, 1.0])
}

pub fn arrives_below() -> MotionSpec {
    if reduced() {
        return instant_idle(1.0);
    }
    let timing =
        KeyframeTiming::new(FLOW).easing(Easing::Bezier(0.45, 0.0, 0.55, 1.0)).infinite().frame_rate(AMBIENT_HZ);
    MotionSpec::new(timing)
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0, 0.0])
        .values(MotionChannel::TranslateY, [-4.0, -1.0, 1.0, 3.0])
}

/// Where a view lies, in points from the top left of what holds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// How a view is moved and scaled to lie over another: its middle on the other's, scaled by
/// their widths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Onto {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

/// What lays a view filling `from` over `to`, as the open session goes into its tile of Glance.
pub fn onto(from: Frame, to: Frame) -> Onto {
    let middle = |frame: Frame| (frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
    let ((from_x, from_y), (to_x, to_y)) = (middle(from), middle(to));
    let scale = if from.width > 0.0 { to.width / from.width } else { 1.0 };
    Onto { x: to_x - from_x, y: to_y - from_y, scale }
}

const DIVE: f32 = 300.0;
const WAVE: f32 = 30.0;
const WAVE_FROM: f32 = 60.0;
const WAVE_ENDS: usize = 8;
const ASIDE: f32 = 16.0;

/// The open session shrinking into its tile as Glance opens, gone as it lands.
pub fn shrinks_into(to: Onto) -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::TranslateX, [0.0, to.x])
        .values(MotionChannel::TranslateY, [0.0, to.y])
        .values(MotionChannel::Scale, [1.0, to.scale])
        .values(MotionChannel::Opacity, [1.0, 1.0, 0.0])
}

/// A session growing out of its tile to fill the pane as Glance closes on it.
pub fn grows_from(from: Onto) -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(DIVE).easing(OUT))
        .values(MotionChannel::TranslateX, [from.x, 0.0])
        .values(MotionChannel::TranslateY, [from.y, 0.0])
        .values(MotionChannel::Scale, [from.scale, 1.0])
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0])
}

/// The pane going under Glance with no tile to go into.
pub fn sinks_away() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.98])
}

/// The pane coming back from under Glance with no tile to grow from.
pub fn comes_up() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.98, 1.0])
}

/// A tile of Glance rising as it opens, `after` places from where the wave starts: the nearest
/// first, the far ones together.
pub fn tile_rises(after: usize) -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    let delay = WAVE_FROM + WAVE * after.min(WAVE_ENDS) as f32;
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT).delay(delay))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
        .values(MotionChannel::TranslateY, [8.0, 0.0])
}

/// The tile the open session shrinks into, showing as it lands there.
pub fn tile_lands() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(OUT).delay(BASE * 0.6))
        .values(MotionChannel::Opacity, [0.0, 1.0])
}

/// Glance's tiles going as it closes.
pub fn tiles_sink() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.97])
}

/// New words taking the place of others: fading in, rising a few points.
pub fn words_rise() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [4.0, 0.0])
}

const GLIDE: LayoutTransition = LayoutTransition::new(LayoutCurve::EaseInEaseOut, BASE);
/// A part of the page opening or closing while what is beside it makes room or takes it back.
const MAKES_ROOM: LayoutTransition = LayoutTransition::new(LayoutCurve::Bezier([0.32, 0.72, 0.0, 1.0]), BASE);
const REMOTE_STRIP_OPEN: LayoutTransition = LayoutTransition::new(LayoutCurve::Bezier([0.32, 0.72, 0.0, 1.0]), SINK);
const REMOTE_STRIP_CLOSE: LayoutTransition = LayoutTransition::new(LayoutCurve::EaseIn, INSTANT);

thread_local! {
    /// Wall-clock deadline (`unix_ms`) while a docked side pane (sessions sidebar or Right Stage)
    /// is mid-slide, so pinned conversation feeds glide their scroll offset along with the resize
    /// instead of jumping ahead of animated row frames.
    #[cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]
    static PANE_ANIMATING_UNTIL: Cell<f64> = const { Cell::new(0.0) };
}

fn mark_pane_animating() {
    let until = unix_ms() + f64::from(BASE) + 60.0;
    PANE_ANIMATING_UNTIL.with(|deadline| {
        if until > deadline.get() {
            deadline.set(until);
        }
    });
}

/// Whether a docked side pane (sessions sidebar or Right Stage) is currently running its layout
/// slide animation.
pub(super) fn pane_animating() -> bool {
    !reduced() && PANE_ANIMATING_UNTIL.with(|deadline| unix_ms() < deadline.get())
}

/// The frames the next change of layout moves glide there, easing in and out: for a change the
/// person made, like the list of sessions coming or going.
pub fn glides() {
    if !reduced() {
        animate_layout(LayoutAnimation { update: Some(GLIDE), ..LayoutAnimation::default() });
    }
}

/// The sessions sidebar sliding open or shut while its top-left controls stay put.
pub fn sidebar_moves(slot: ElementRef) {
    if !reduced() {
        mark_pane_animating();
        slot.animate_layout(MAKES_ROOM);
    }
}

/// The docked Right Stage sliding open or shut in lockstep with the conversation beside it.
pub fn stage_moves(slot: ElementRef) {
    if !reduced() {
        mark_pane_animating();
        slot.animate_layout(MAKES_ROOM);
    }
}

/// The foot of a page growing or shrinking to what it shows next, while the page above it makes room
/// or takes it back.
pub fn foot_moves(foot: ElementRef) {
    if !reduced() {
        foot.animate_layout(MAKES_ROOM);
    }
}

/// The docked TV remote hint strip sliding out from or tucking back up under the top bar.
pub fn remote_strip_moves(slot: ElementRef, opening: bool) {
    if !reduced() {
        slot.animate_layout(if opening { REMOTE_STRIP_OPEN } else { REMOTE_STRIP_CLOSE });
    }
}

/// Content fading gently in as the docked TV remote hint strip slides open.
pub fn remote_strip_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

/// The tiles of Glance that stay gliding into the places of those that go in the next change of
/// layout, while what else it changes in the window changes at once.
pub fn tiles_close_up(tiles: ElementRef) {
    if !reduced() {
        tiles.animate_layout(GLIDE);
    }
}

/// The Line gliding in the next change of layout—between the bottom of the pane and the middle
/// of a home page, or as what runs under it on a phone opens, closes, or changes height—while
/// what else that change moves moves at once.
pub fn line_moves(line: ElementRef) {
    if !reduced() {
        line.animate_layout(GLIDE);
    }
}

/// The Line stepping down out of the way while Glance shows.
pub fn line_steps_aside() -> MotionSpec {
    if reduced() {
        return instant_exit();
    }
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::TranslateY, [0.0, ASIDE])
}

/// The Line coming back up as Glance closes.
pub fn line_comes_back() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [ASIDE, 0.0])
}

/// Parallel agent sub-step or outcome arriving smoothly into the run card.
pub fn tree_row_arrives() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [4.0, 0.0])
}

/// Crisp status mark settle when a live agent transitions from running to done or failed.
pub fn tree_mark_settles() -> MotionSpec {
    if reduced() {
        return instant_enter();
    }
    MotionSpec::new(KeyframeTiming::new(200.0).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.76, 1.0])
}

/// Damping ratio for structural swipe snap-back / settle springs (critically damped feel).
pub const SWIPE_SPRING_DAMPING: f32 = 0.92;

/// Distance and velocity thresholds governing when a directional touch swipe commits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwipeRule {
    pub share: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub flick_velocity: f32,
    pub cancel_velocity: f32,
    pub min_flick_distance: f32,
}

impl SwipeRule {
    /// Downward swipe-to-dismiss for full-screen viewers and sheets.
    pub const VERTICAL_DISMISS: Self = Self {
        share: 0.18,
        min_distance: 80.0,
        max_distance: 140.0,
        flick_velocity: 700.0,
        cancel_velocity: -500.0,
        min_flick_distance: 0.0,
    };

    /// Horizontal swipe to collapse or reveal a split pane (sidebar, docked Stage, GitHub list).
    pub const HORIZONTAL_PANE: Self = Self {
        share: 0.25,
        min_distance: 64.0,
        max_distance: 110.0,
        flick_velocity: 650.0,
        cancel_velocity: -500.0,
        min_flick_distance: 20.0,
    };

    /// Horizontal swipe to step between sibling detail tabs.
    pub const HORIZONTAL_TAB: Self = Self {
        share: 0.20,
        min_distance: 48.0,
        max_distance: 96.0,
        flick_velocity: 550.0,
        cancel_velocity: -450.0,
        min_flick_distance: 20.0,
    };

    /// Compact horizontal swipe for inbox row actions and message bubble quick-quote.
    pub const HORIZONTAL_ROW: Self = Self {
        share: 0.25,
        min_distance: 44.0,
        max_distance: 72.0,
        flick_velocity: 500.0,
        cancel_velocity: -400.0,
        min_flick_distance: 18.0,
    };
}

/// Whether releasing a swipe (`distance` points in the commit direction at `velocity` pt/s across a
/// surface `span` points wide/tall) should commit according to `rule`.
pub fn swipe_committed(cancelled: bool, distance: f32, velocity: f32, span: f32, rule: SwipeRule) -> bool {
    if cancelled || distance <= 0.0 || velocity <= rule.cancel_velocity {
        return false;
    }
    let threshold = (span * rule.share).clamp(rule.min_distance, rule.max_distance);
    distance >= threshold || (distance >= rule.min_flick_distance && velocity >= rule.flick_velocity)
}

/// Duration (ms) and easing for sliding a dismissed surface the rest of the way off screen.
pub fn swipe_exit(distance: f32, velocity: f32, span: f32, flick_velocity: f32) -> (f32, Easing) {
    let remaining = (span - distance).max(0.0);
    if velocity >= flick_velocity {
        let ms = (remaining / velocity * 1000.0).clamp(90.0, SINK);
        (ms, Easing::EaseOut)
    } else {
        (SINK, Easing::EaseIn)
    }
}

/// Critically damped spring seeded with the user's release `velocity` (pt/s) for snapping a dragged
/// surface back to rest.
pub fn swipe_spring(velocity: f32) -> Spring {
    let mut spring = Spring::new(BASE).damping_ratio(SWIPE_SPRING_DAMPING);
    spring.velocity = Some(velocity);
    spring
}

/// Critically damped spring (`damping_ratio = 1.0`) seeded with the user's release `velocity`
/// (pt/s) for settling a side-by-side horizontal pager onto the target page with continuous throw
/// momentum and zero edge overshoot.
pub fn pager_spring(velocity: f32) -> Spring {
    let mut spring = Spring::new(BASE).damping_ratio(1.0);
    spring.velocity = Some(velocity);
    spring
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_filling_the_pane_lies_over_a_tile_moved_middle_to_middle_and_scaled_by_their_widths() {
        let pane = Frame { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let tile = Frame { x: 500.0, y: 40.0, width: 200.0, height: 180.0 };
        assert_eq!(onto(pane, tile), Onto { x: 200.0, y: -170.0, scale: 0.25 });
        assert_eq!(onto(pane, pane), Onto { x: 0.0, y: 0.0, scale: 1.0 });
        assert_eq!(onto(Frame { width: 0.0, ..pane }, tile).scale, 1.0, "nothing laid out yet is not scaled");
    }

    fn track_values(spec: &MotionSpec, channel: MotionChannel) -> Vec<f32> {
        spec.tracks.iter().find(|(ch, _)| *ch == channel).expect("channel present").1.iter().map(|k| k.value).collect()
    }

    #[test]
    fn step_search_scan_loops_seamlessly_within_icon_slot() {
        let scan = step_search_scan();
        assert_eq!(scan.timing.easing, Easing::Linear);
        for (channel, frames) in &scan.tracks {
            assert_eq!(frames.len(), STEP_ORBIT_STEPS + 1);
            assert_eq!(frames.first().unwrap().value, frames.last().unwrap().value, "{channel:?} must wrap cleanly");
        }
        for v in track_values(&scan, MotionChannel::TranslateX) {
            assert!(v.abs() <= 1.2, "search scan X stays inside gutter: {v}");
        }
        for v in track_values(&scan, MotionChannel::TranslateY) {
            assert!(v.abs() <= 0.9, "search scan Y stays inside gutter: {v}");
        }
        let cursor = step_command_cursor();
        let opacities = track_values(&cursor, MotionChannel::Opacity);
        assert_eq!(opacities.first(), opacities.last(), "cursor blink wraps seamlessly");

        // Verify new timeline icon motions wrap cleanly and stay bounded inside the 16px slot.
        let dot = step_working_dot(180.0);
        for (ch, frames) in &dot.tracks {
            assert_eq!(frames.first().unwrap().value, frames.last().unwrap().value, "working dot {ch:?} wraps cleanly");
        }
        assert!(track_values(&dot, MotionChannel::TranslateY).into_iter().all(|v| v.abs() <= 2.0));

        let scan = step_shield_scan();
        let scan_op = track_values(&scan, MotionChannel::Opacity);
        assert_eq!(scan_op.first(), scan_op.last(), "shield scan opacity fades cleanly at loop ends");
        assert!(track_values(&scan, MotionChannel::TranslateY).into_iter().all(|v| v.abs() <= 4.0));

        let shackle = step_lock_shackle();
        let shackle_y = track_values(&shackle, MotionChannel::TranslateY);
        assert_eq!(shackle_y.first(), shackle_y.last(), "lock shackle returns to seated position");
        assert!(shackle_y.into_iter().all(|v| v.abs() <= 2.0));

        for second in [false, true] {
            let row = step_plan_row(second);
            for (ch, frames) in &row.tracks {
                assert_eq!(frames.first().unwrap().value, frames.last().unwrap().value, "plan row {ch:?} wraps");
            }
        }

        let relay_arrow = step_relay_arrow();
        let relay_op = track_values(&relay_arrow, MotionChannel::Opacity);
        assert_eq!(relay_op.first(), relay_op.last(), "relay arrow opacity fades cleanly at loop ends");
        assert!(track_values(&relay_arrow, MotionChannel::TranslateX).into_iter().all(|v| v.abs() <= 2.0));
        assert!(track_values(&relay_arrow, MotionChannel::TranslateY).into_iter().all(|v| v.abs() <= 2.0));
        let relay_bubble = step_relay_bubble();
        assert_eq!(relay_bubble.timing.direction, PlaybackDirection::Alternate);

        let rail = sending_rail_breath();
        assert_eq!(rail.timing.direction, PlaybackDirection::Alternate);
        let sdot = sending_dot(160.0);
        for (ch, frames) in &sdot.tracks {
            assert_eq!(frames.first().unwrap().value, frames.last().unwrap().value, "sending dot {ch:?} wraps cleanly");
        }
        assert!(track_values(&sdot, MotionChannel::TranslateY).into_iter().all(|v| v.abs() <= 2.0));
    }

    #[test]
    fn swipe_rule_thresholds_cover_pane_and_tab_swipes() {
        // Horizontal pane (340pt list): threshold is 340 * 0.25 = 85pt.
        assert!(!swipe_committed(false, 84.0, 0.0, 340.0, SwipeRule::HORIZONTAL_PANE));
        assert!(swipe_committed(false, 85.0, 0.0, 340.0, SwipeRule::HORIZONTAL_PANE));
        // Flick commits once past minimum flick travel (20pt), not on a micro-twitch.
        assert!(!swipe_committed(false, 12.0, 800.0, 340.0, SwipeRule::HORIZONTAL_PANE));
        assert!(swipe_committed(false, 22.0, 700.0, 340.0, SwipeRule::HORIZONTAL_PANE));
        // Cancelled gesture or strong opposite reversal never commits.
        assert!(!swipe_committed(true, 150.0, 900.0, 340.0, SwipeRule::HORIZONTAL_PANE));
        assert!(!swipe_committed(false, 150.0, -550.0, 340.0, SwipeRule::HORIZONTAL_PANE));

        // Horizontal tab (390pt viewport): threshold is 390 * 0.20 = 78pt.
        assert!(!swipe_committed(false, 77.0, 0.0, 390.0, SwipeRule::HORIZONTAL_TAB));
        assert!(swipe_committed(false, 78.0, 0.0, 390.0, SwipeRule::HORIZONTAL_TAB));
        assert!(swipe_committed(false, 24.0, 600.0, 390.0, SwipeRule::HORIZONTAL_TAB));

        // Horizontal row action / quick-quote (220pt span): threshold is 220 * 0.25 = 55pt.
        assert!(!swipe_committed(false, 54.0, 0.0, 220.0, SwipeRule::HORIZONTAL_ROW));
        assert!(swipe_committed(false, 55.0, 0.0, 220.0, SwipeRule::HORIZONTAL_ROW));
        assert!(swipe_committed(false, 20.0, 520.0, 220.0, SwipeRule::HORIZONTAL_ROW));
        assert!(!swipe_committed(false, 80.0, -450.0, 220.0, SwipeRule::HORIZONTAL_ROW));
    }

    #[test]
    fn refresh_spin_curves_match_velocity_at_every_segment_boundary() {
        let Easing::Bezier(in_x1, in_y1, in_x2, in_y2) = REFRESH_SPIN_IN else {
            panic!("REFRESH_SPIN_IN must be a cubic bezier");
        };
        let Easing::Bezier(out_x1, out_y1, out_x2, out_y2) = REFRESH_SPIN_OUT else {
            panic!("REFRESH_SPIN_OUT must be a cubic bezier");
        };
        // Control points stay strictly inside [0, 1] (no overshoot or reversal).
        for p in [in_x1, in_y1, in_x2, in_y2, out_x1, out_y1, out_x2, out_y2] {
            assert!((0.0..=1.0).contains(&p), "control point out of bounds: {p}");
        }
        // Starts smoothly from rest and ends smoothly at upright 360° / 0°.
        assert_eq!(in_y1, 0.0);
        assert_eq!(out_y2, 1.0);

        let loop_vel = 360.0 / REFRESH_SPIN_LOOP_MS;
        let lead_end_vel = ((1.0 - in_y2) / (1.0 - in_x2)) * (180.0 / REFRESH_SPIN_LEAD_MS);
        let settle_start_vel = (out_y1 / out_x1) * (180.0 / REFRESH_SPIN_SETTLE_MS);
        assert!(
            (lead_end_vel - loop_vel).abs() < 0.005,
            "lead-in exit velocity {lead_end_vel:.4} must match steady loop {loop_vel:.4}"
        );
        assert!(
            (settle_start_vel - loop_vel).abs() < 0.005,
            "settle entry velocity {settle_start_vel:.4} must match steady loop {loop_vel:.4}"
        );

        // Settle target always finishes clockwise at an exact upright multiple of 360°.
        for deg in [0.0_f32, 45.0, 180.0, 270.0, 350.0, 535.0] {
            let (target, ms) = refresh_spin_settle_target(deg);
            assert!(target >= deg + 90.0, "settle arc from {deg}° must be >= 90°, got {target}°");
            assert!((target.rem_euclid(360.0)).abs() < 1e-4, "target {target}° must land upright at 0°");
            assert!((180.0..=720.0).contains(&ms), "settle duration {ms}ms out of bounds");
        }
    }
}
