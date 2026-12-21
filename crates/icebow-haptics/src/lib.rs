//! Lazy native game controller haptics & DualSense adaptive triggers for Icebow plugins.
//!
//! Spawns zero background polling threads: hardware handles are queried/opened on demand only when
//! a plugin declaring `"inject": ["haptics"]` calls `haptics.play`, `haptics.set_trigger`,
//! `haptics.stop`, or `haptics.status`.

pub mod dualsense;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use icebow_proto::{
    HapticEvent, HapticEventKind, HapticPlayRequest, HapticStatus, HapticTarget, HapticTriggerMode,
    HapticTriggerRequest, HapticTriggerSide, MAX_HAPTIC_DURATION_MS, MAX_HAPTIC_TIMELINE_MS,
};

/// Owns per-plugin controller actuator tracking and dispatches haptics / adaptive triggers
/// against local hardware so stopping or disabling one plugin never wipes another plugin's
/// active rumble or trigger profile.
#[derive(Debug, Default)]
pub struct ControllerDispatcher {
    ownership: std::sync::Mutex<ControllerOwnership>,
}

impl ControllerDispatcher {
    /// Plays a controller haptic pattern on behalf of `owner` and claims rumble ownership if any
    /// local controller handled it.
    pub fn play(&self, owner: &str, req: &HapticPlayRequest) -> bool {
        if !req.target.includes_controller() {
            return false;
        }
        let handled = play_controller(req);
        if handled {
            self.ownership.lock().unwrap_or_else(|p| p.into_inner()).record_play(owner);
        }
        handled
    }

    /// Sets an adaptive trigger profile on behalf of `owner` and updates trigger ownership if any
    /// local controller handled it.
    pub fn set_trigger(&self, owner: &str, req: &HapticTriggerRequest) -> bool {
        let handled = set_trigger(req);
        if handled {
            self.ownership.lock().unwrap_or_else(|p| p.into_inner()).record_trigger(owner, req.side, req.mode);
        }
        handled
    }

    /// Stops only the actuators currently owned by `owner`.
    pub fn stop(&self, owner: &str, target: HapticTarget) -> bool {
        let plan = self.ownership.lock().unwrap_or_else(|p| p.into_inner()).plan_stop(owner, target);
        execute_stop_plan(plan)
    }

    /// Stops every actuator currently owned by any of `owners` (e.g. when a host disconnects).
    pub fn stop_owners(&self, owners: &[String]) -> bool {
        let plan = {
            let mut own = self.ownership.lock().unwrap_or_else(|p| p.into_inner());
            let mut combined = StopPlan::default();
            for owner in owners {
                let p = own.plan_stop(owner, HapticTarget::All);
                combined.stop_rumble |= p.stop_rumble;
                combined.reset_left_trigger |= p.reset_left_trigger;
                combined.reset_right_trigger |= p.reset_right_trigger;
            }
            combined
        };
        execute_stop_plan(plan)
    }

    /// Inspects currently connected local controllers and their haptic/trigger capabilities.
    pub fn status(&self) -> HapticStatus {
        controller_status()
    }
}

/// Action plan computed by [`ControllerOwnership`] when one plugin stops or unwinds, so disabling
/// or stopping plugin A never wipes controller rumble or triggers currently owned by plugin B.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StopPlan {
    stop_rumble: bool,
    reset_left_trigger: bool,
    reset_right_trigger: bool,
}

impl StopPlan {
    fn is_empty(self) -> bool {
        !self.stop_rumble && !self.reset_left_trigger && !self.reset_right_trigger
    }
}

const ACTUATOR_RUMBLE: usize = 0;
const ACTUATOR_LEFT_TRIGGER: usize = 1;
const ACTUATOR_RIGHT_TRIGGER: usize = 2;

/// Tracks which plugin last wrote each physical controller actuator (rumble motors, left trigger,
/// right trigger) so `haptics.stop` and plugin disable/crash unwinds only reset actuators owned by
/// that plugin.
#[derive(Debug, Default)]
struct ControllerOwnership {
    owners: [Option<String>; 3],
}

impl ControllerOwnership {
    fn record_play(&mut self, plugin: &str) {
        self.owners[ACTUATOR_RUMBLE] = Some(plugin.to_owned());
    }

    fn record_trigger(&mut self, plugin: &str, side: HapticTriggerSide, mode: HapticTriggerMode) {
        let next = (!matches!(mode, HapticTriggerMode::Off | HapticTriggerMode::Unknown)).then(|| plugin.to_owned());
        if matches!(side, HapticTriggerSide::Left | HapticTriggerSide::Both) {
            self.owners[ACTUATOR_LEFT_TRIGGER] = next.clone();
        }
        if matches!(side, HapticTriggerSide::Right | HapticTriggerSide::Both) {
            self.owners[ACTUATOR_RIGHT_TRIGGER] = next;
        }
    }

    /// Computes which actuators belong to `plugin` and clears their ownership.
    fn plan_stop(&mut self, plugin: &str, target: HapticTarget) -> StopPlan {
        if !target.includes_controller() {
            return StopPlan::default();
        }
        let mut take = |slot: usize| {
            if self.owners[slot].as_deref() == Some(plugin) {
                self.owners[slot] = None;
                true
            } else {
                false
            }
        };
        StopPlan {
            stop_rumble: take(ACTUATOR_RUMBLE),
            reset_left_trigger: take(ACTUATOR_LEFT_TRIGGER),
            reset_right_trigger: take(ACTUATOR_RIGHT_TRIGGER),
        }
    }
}

/// Executes a [`StopPlan`] against connected local game controllers without touching unowned
/// actuators.
fn execute_stop_plan(plan: StopPlan) -> bool {
    if plan.is_empty() {
        return false;
    }
    if plan.stop_rumble && plan.reset_left_trigger && plan.reset_right_trigger {
        return stop_controller();
    }
    let mut handled = false;
    if plan.stop_rumble && stop_rumble() {
        handled = true;
    }
    let side = match (plan.reset_left_trigger, plan.reset_right_trigger) {
        (true, true) => Some(HapticTriggerSide::Both),
        (true, false) => Some(HapticTriggerSide::Left),
        (false, true) => Some(HapticTriggerSide::Right),
        (false, false) => None,
    };
    if let Some(side) = side {
        let off = HapticTriggerRequest {
            side,
            mode: HapticTriggerMode::Off,
            ..HapticTriggerRequest::default()
        };
        if set_trigger(&off) {
            handled = true;
        }
    }
    handled
}

/// One timed motor level transition in a dual-motor rumble timeline (always terminates with `0, 0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RumbleKeyframe {
    pub at_ms: u32,
    /// Low-frequency (left) motor intensity in `0.0..=1.0`.
    pub left: f32,
    /// High-frequency (right) motor intensity in `0.0..=1.0`.
    pub right: f32,
}

/// Resolved CoreHaptics event descriptor (used on macOS `CHHapticEngine`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HapticEventSpec {
    pub continuous: bool,
    pub intensity: f32,
    pub sharpness: f32,
    pub time_secs: f64,
    pub duration_secs: f64,
}

/// Resolves a controller family slug (`"dualsense"`, `"switch_pro"`, `"xbox"`, `"generic"`)
/// matching BridgeSense's `BridgeControllerProfileType.resolve`.
pub fn resolve_controller_family(
    vendor_name: Option<&str>,
    product_category: Option<&str>,
    is_dualsense_gamepad: bool,
) -> &'static str {
    if is_dualsense_gamepad {
        return "dualsense";
    }
    let mut normalized = String::new();
    for part in [vendor_name, product_category].into_iter().flatten() {
        for ch in part.chars() {
            if ch.is_ascii_alphanumeric() {
                normalized.push(ch.to_ascii_lowercase());
            }
        }
    }
    if normalized.contains("dualsense") || normalized.contains("dualshock") {
        "dualsense"
    } else if normalized.contains("nintendo")
        || normalized.contains("switch")
        || normalized.contains("procontroller")
        || normalized.contains("joycon")
    {
        "switch_pro"
    } else if normalized.contains("xbox") || normalized.contains("microsoft") || normalized.contains("xinput") {
        "xbox"
    } else {
        "generic"
    }
}

/// Converts a [`HapticPlayRequest`] (either shorthand `style` or arbitrary multi-event `events`)
/// into CoreHaptics events.
pub fn resolve_haptic_events(req: &HapticPlayRequest) -> Vec<HapticEventSpec> {
    req.resolved_events()
        .into_iter()
        .map(|ev| {
            let intensity = ev
                .intensity
                .or_else(|| match (ev.low_frequency, ev.high_frequency) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (Some(l), None) => Some(l),
                    (None, Some(r)) => Some(r),
                    (None, None) => None,
                })
                .unwrap_or_else(|| default_intensity_for(ev.kind))
                .clamp(0.0, 1.0);
            let sharpness = ev
                .sharpness
                .or_else(|| match (ev.low_frequency, ev.high_frequency) {
                    (Some(l), Some(r)) if l + r > 0.0 => Some((r / (l + r)).clamp(0.0, 1.0)),
                    _ => None,
                })
                .unwrap_or_else(|| default_sharpness_for(ev.kind))
                .clamp(0.0, 1.0);
            let continuous = ev.kind == HapticEventKind::Continuous || ev.duration_ms > 0;
            let dur_ms = if continuous {
                ev.duration_ms.clamp(20, MAX_HAPTIC_DURATION_MS)
            } else {
                0
            };
            HapticEventSpec {
                continuous,
                intensity,
                sharpness,
                time_secs: f64::from(ev.at_ms) / 1000.0,
                duration_secs: f64::from(dur_ms) / 1000.0,
            }
        })
        .collect()
}

/// Converts a [`HapticPlayRequest`] into a time-ordered sequence of dual-motor rumble keyframes
/// (supporting overlapping/sequential events and explicit `low_frequency`/`high_frequency` motor
/// overrides), always ending with a `(end_ms, 0.0, 0.0)` stop keyframe.
pub fn resolve_rumble_timeline(req: &HapticPlayRequest) -> Vec<RumbleKeyframe> {
    let events = req.resolved_events();
    if events.is_empty() {
        return Vec::new();
    }

    struct Span {
        start: u32,
        end: u32,
        left: f32,
        right: f32,
    }

    let mut spans: Vec<Span> = Vec::with_capacity(events.len());
    let mut times: Vec<u32> = Vec::with_capacity(events.len() * 2);

    for ev in events {
        let (left, right, dur_ms) = event_to_motors(&ev);
        let start = ev.at_ms.min(MAX_HAPTIC_TIMELINE_MS);
        let end = start.saturating_add(dur_ms).min(MAX_HAPTIC_TIMELINE_MS);
        if end <= start {
            continue;
        }
        spans.push(Span { start, end, left, right });
        times.push(start);
        times.push(end);
    }

    if spans.is_empty() {
        return Vec::new();
    }

    times.sort_unstable();
    times.dedup();

    let mut frames: Vec<RumbleKeyframe> = Vec::with_capacity(times.len());
    for t in times {
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        for s in &spans {
            if s.start <= t && t < s.end {
                left = left.max(s.left);
                right = right.max(s.right);
            }
        }
        let same_as_prev = frames
            .last()
            .is_some_and(|prev| (prev.left - left).abs() < 1e-4 && (prev.right - right).abs() < 1e-4);
        if !same_as_prev {
            frames.push(RumbleKeyframe { at_ms: t, left, right });
        }
    }
    if frames.last().is_some_and(|f| f.left > 0.0 || f.right > 0.0) {
        let end_ms = spans.iter().map(|s| s.end).max().unwrap_or(0);
        frames.push(RumbleKeyframe { at_ms: end_ms, left: 0.0, right: 0.0 });
    }
    frames
}

fn default_intensity_for(kind: HapticEventKind) -> f32 {
    match kind {
        HapticEventKind::Selection => 0.30,
        HapticEventKind::Success => 0.65,
        HapticEventKind::Warning => 0.75,
        HapticEventKind::Error => 0.90,
        HapticEventKind::Transient | HapticEventKind::Continuous | HapticEventKind::Unknown => 0.68,
    }
}

fn default_sharpness_for(kind: HapticEventKind) -> f32 {
    match kind {
        HapticEventKind::Selection => 0.80,
        HapticEventKind::Success => 0.70,
        HapticEventKind::Warning => 0.50,
        HapticEventKind::Error => 0.75,
        HapticEventKind::Transient | HapticEventKind::Continuous | HapticEventKind::Unknown => 0.50,
    }
}

fn event_to_motors(ev: &HapticEvent) -> (f32, f32, u32) {
    let intensity = ev.intensity.unwrap_or_else(|| default_intensity_for(ev.kind)).clamp(0.0, 1.0);
    let sharpness = ev.sharpness.unwrap_or_else(|| default_sharpness_for(ev.kind)).clamp(0.0, 1.0);
    let default_dur = match ev.kind {
        HapticEventKind::Selection => 45,
        HapticEventKind::Success | HapticEventKind::Warning => 80,
        HapticEventKind::Error => 110,
        HapticEventKind::Continuous => 300,
        HapticEventKind::Transient | HapticEventKind::Unknown => {
            if intensity >= 0.85 {
                130
            } else if intensity >= 0.5 {
                90
            } else {
                60
            }
        }
    };
    let dur_ms = if ev.duration_ms > 0 { ev.duration_ms } else { default_dur }.clamp(20, MAX_HAPTIC_DURATION_MS);
    let left = ev.low_frequency.unwrap_or_else(|| intensity * (1.0 - sharpness * 0.5)).clamp(0.0, 1.0);
    let right = ev.high_frequency.unwrap_or_else(|| intensity * (0.4 + sharpness * 0.6)).clamp(0.0, 1.0);
    (left, right, dur_ms)
}

/// Plays a haptic pattern on connected local game controllers.
/// Returns `true` if at least one controller handled the request.
pub fn play_controller(req: &HapticPlayRequest) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::play_controller(req)
    }
    #[cfg(target_os = "windows")]
    {
        windows::play_controller(req)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = req;
        false
    }
}

/// Applies an adaptive trigger effect to connected DualSense controllers.
/// Returns `true` if at least one controller handled the request.
pub fn set_trigger(req: &HapticTriggerRequest) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::set_trigger(req)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = req;
        false
    }
}

/// Stops active controller rumble / CoreHaptics patterns without altering DualSense adaptive
/// triggers. Returns `true` if at least one controller was stopped.
pub fn stop_rumble() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::stop_rumble()
    }
    #[cfg(target_os = "windows")]
    {
        windows::stop_controller()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Stops all active controller haptics and resets DualSense adaptive triggers to `off`.
/// Returns `true` if at least one controller was stopped/reset.
pub fn stop_controller() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::stop_controller()
    }
    #[cfg(target_os = "windows")]
    {
        windows::stop_controller()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Queries connected local game controllers and their haptic / adaptive trigger capabilities.
pub fn controller_status() -> HapticStatus {
    #[cfg(target_os = "macos")]
    {
        macos::controller_status()
    }
    #[cfg(target_os = "windows")]
    {
        windows::controller_status()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        HapticStatus::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_controller_families_matching_bridgesense() {
        assert_eq!(resolve_controller_family(Some("DualSense Wireless Controller"), None, false), "dualsense");
        assert_eq!(resolve_controller_family(Some("Unknown"), None, true), "dualsense");
        assert_eq!(resolve_controller_family(Some("Xbox Wireless Controller"), None, false), "xbox");
        assert_eq!(resolve_controller_family(Some("Nintendo Switch Pro Controller"), None, false), "switch_pro");
        assert_eq!(resolve_controller_family(Some("Joy-Con (L/R)"), None, false), "switch_pro");
        assert_eq!(resolve_controller_family(Some("8BitDo"), None, false), "generic");
    }

    #[test]
    fn resolves_shorthand_and_custom_multi_event_timelines() {
        let drive = resolve_haptic_events(&HapticPlayRequest {
            style: Some("drive".into()),
            ..HapticPlayRequest::default()
        });
        assert_eq!(drive.len(), 5);
        assert!(drive[0].continuous);
        assert!((drive[0].duration_secs - 1.4).abs() < 1e-6);

        let shoot = resolve_haptic_events(&HapticPlayRequest {
            style: Some("shoot".into()),
            ..HapticPlayRequest::default()
        });
        assert_eq!(shoot.len(), 2);
        assert!(!shoot[0].continuous);
        assert!((shoot[0].intensity - 1.0).abs() < 1e-6);

        // Arbitrary multi-step timeline with explicit asymmetric dual-motor overrides.
        let custom_timeline = HapticPlayRequest {
            events: vec![
                HapticEvent {
                    kind: HapticEventKind::Continuous,
                    at_ms: 0,
                    duration_ms: 100,
                    low_frequency: Some(0.9),
                    high_frequency: Some(0.1),
                    ..HapticEvent::default()
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 200,
                    duration_ms: 50,
                    low_frequency: Some(0.0),
                    high_frequency: Some(1.0),
                    ..HapticEvent::default()
                },
            ],
            ..HapticPlayRequest::default()
        };
        let frames = resolve_rumble_timeline(&custom_timeline);
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0], RumbleKeyframe { at_ms: 0, left: 0.9, right: 0.1 });
        assert_eq!(frames[1], RumbleKeyframe { at_ms: 100, left: 0.0, right: 0.0 });
        assert_eq!(frames[2], RumbleKeyframe { at_ms: 200, left: 0.0, right: 1.0 });
        assert_eq!(frames[3], RumbleKeyframe { at_ms: 250, left: 0.0, right: 0.0 });
    }

    #[test]
    fn ownership_isolates_per_plugin_stops_across_rumble_and_triggers() {
        let mut own = ControllerOwnership::default();
        own.record_play("alpha");
        own.record_trigger("alpha", HapticTriggerSide::Left, HapticTriggerMode::Slope);
        own.record_trigger("beta", HapticTriggerSide::Right, HapticTriggerMode::Weapon);

        // Stopping `alpha` only stops rumble + left trigger; `beta`'s right trigger stays intact.
        let plan_a = own.plan_stop("alpha", HapticTarget::All);
        assert_eq!(plan_a, StopPlan { stop_rumble: true, reset_left_trigger: true, reset_right_trigger: false });

        // Device-only stop never clears controller triggers.
        let dev_only = own.plan_stop("beta", HapticTarget::Device);
        assert!(dev_only.is_empty());

        // Later stop of `beta` still resets its right trigger.
        let plan_b = own.plan_stop("beta", HapticTarget::Controller);
        assert_eq!(plan_b, StopPlan { stop_rumble: false, reset_left_trigger: false, reset_right_trigger: true });
    }
}
