//! Native cross-platform desktop gamepad input backend (XInput + WinMM on Windows,
//! GameController.framework on macOS, Linux joystick API on Linux) with chord detection,
//! D-pad auto-repeat, and analog stick scrolling — zero external crate dependencies.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedReceiver;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tokio::sync::mpsc::unbounded_channel;

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
use super::binding::PadButton;
use super::binding::{GlyphStyle, PadChord};

/// Metadata about the currently active connected game controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GamepadInfo {
    pub(crate) name: String,
    pub(crate) style: GlyphStyle,
}

/// High-level events emitted by the native gamepad poller into the UI loop.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)), allow(dead_code))]
pub(crate) enum GamepadEvent {
    Connected(GamepadInfo),
    Disconnected,
    /// A button or shoulder/trigger chord triggered (initial press or hold-repeat).
    Trigger {
        chord: PadChord,
        repeat: bool,
    },
    /// Smooth vertical scroll delta in points from an analog stick deflection.
    AnalogScroll(f32),
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const POLL_CONNECTED: Duration = Duration::from_millis(16);
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
const POLL_IDLE: Duration = Duration::from_millis(350);

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
use tracker::{PadSnapshot, PadTracker, bit};

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
mod tracker {
    use std::time::{Duration, Instant};

    use super::{GamepadEvent, GamepadInfo, PadButton, PadChord};

    const REPEAT_INITIAL: Duration = Duration::from_millis(380);
    const REPEAT_INTERVAL: Duration = Duration::from_millis(110);
    const STICK_DEADZONE: f32 = 0.30;
    const STICK_MAX_SCROLL_PX: f32 = 22.0;

    #[derive(Debug, Clone, Default)]
    pub(super) struct PadSnapshot {
        pub(super) info: Option<GamepadInfo>,
        /// Bitmask indexed by `PadButton` position in `PadButton::ALL`.
        pub(super) buttons: u16,
        /// Vertical scroll stick deflection in `-1.0..=1.0` (positive = scroll down, negative = up).
        pub(super) scroll_y: f32,
    }

    pub(super) fn bit(button: PadButton) -> u16 {
        let idx = match button {
            PadButton::South => 0,
            PadButton::East => 1,
            PadButton::West => 2,
            PadButton::North => 3,
            PadButton::Lb => 4,
            PadButton::Rb => 5,
            PadButton::Lt => 6,
            PadButton::Rt => 7,
            PadButton::Select => 8,
            PadButton::Start => 9,
            PadButton::L3 => 10,
            PadButton::R3 => 11,
            PadButton::DpadUp => 12,
            PadButton::DpadDown => 13,
            PadButton::DpadLeft => 14,
            PadButton::DpadRight => 15,
        };
        1_u16 << idx
    }

    fn is_repeatable(button: PadButton) -> bool {
        matches!(button, PadButton::DpadUp | PadButton::DpadDown | PadButton::DpadLeft | PadButton::DpadRight)
    }

    /// Stateful edge, chord, repeat, and analog-stick tracker over raw [`PadSnapshot`] frames.
    #[derive(Debug, Default)]
    pub(super) struct PadTracker {
        connected: Option<GamepadInfo>,
        held: u16,
        /// Modifier buttons (`LB`/`RB`/`LT`/`RT`) that already participated in a chord during their
        /// current hold and therefore must not fire a standalone tap on release.
        chord_used: u16,
        /// Active repeating chord (if a D-pad button is held) and next fire timestamp.
        repeating: Option<(PadChord, Instant)>,
    }

    impl PadTracker {
        pub(super) fn step(&mut self, snap: PadSnapshot, now: Instant, out: &mut Vec<GamepadEvent>) {
            if self.connected != snap.info {
                self.connected = snap.info.clone();
                self.held = 0;
                self.chord_used = 0;
                self.repeating = None;
                match snap.info {
                    Some(info) => out.push(GamepadEvent::Connected(info)),
                    None => out.push(GamepadEvent::Disconnected),
                }
            }
            if self.connected.is_none() {
                return;
            }

            let prev = self.held;
            let curr = snap.buttons;
            let pressed = curr & !prev;
            let released = prev & !curr;
            self.held = curr;

            // First, check any currently held chord modifier (prefer LB, LT, RB, RT in deterministic order).
            let active_modifier = [PadButton::Lb, PadButton::Lt, PadButton::Rb, PadButton::Rt]
                .into_iter()
                .find(|&m| (curr & bit(m)) != 0);

            // Process non-modifier presses first so chords claim the held modifier before release.
            for button in PadButton::ALL {
                if button.is_chord_modifier() {
                    continue;
                }
                if (pressed & bit(button)) != 0 {
                    let chord = match active_modifier {
                        Some(modifier) => {
                            self.chord_used |= bit(modifier);
                            PadChord::chord(modifier, button)
                        }
                        None => PadChord::single(button),
                    };
                    out.push(GamepadEvent::Trigger { chord, repeat: false });
                    if is_repeatable(button) {
                        self.repeating = Some((chord, now + REPEAT_INITIAL));
                    }
                }
            }

            // Process modifier button releases: if a modifier was tapped without chording another key,
            // emit it as a standalone button trigger.
            for modifier in [PadButton::Lb, PadButton::Rb, PadButton::Lt, PadButton::Rt] {
                let mask = bit(modifier);
                if (released & mask) != 0 {
                    let used_for_chord = (self.chord_used & mask) != 0;
                    self.chord_used &= !mask;
                    if !used_for_chord {
                        out.push(GamepadEvent::Trigger { chord: PadChord::single(modifier), repeat: false });
                    }
                }
            }

            // Clear or fire held D-pad auto-repeat.
            if let Some((chord, next_at)) = self.repeating {
                let still_held = (curr & bit(chord.button)) != 0 && chord.modifier.is_none_or(|m| (curr & bit(m)) != 0);
                if !still_held {
                    self.repeating = None;
                } else if now >= next_at {
                    out.push(GamepadEvent::Trigger { chord, repeat: true });
                    self.repeating = Some((chord, now + REPEAT_INTERVAL));
                }
            }

            // Smooth analog stick scroll curve outside deadzone.
            let mag = snap.scroll_y.abs();
            if mag > STICK_DEADZONE {
                let norm = ((mag - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).clamp(0.0, 1.0);
                let delta = snap.scroll_y.signum() * norm * norm * STICK_MAX_SCROLL_PX;
                if delta.abs() >= 0.5 {
                    out.push(GamepadEvent::AnalogScroll(delta));
                }
            }
        }
    }
}

/// Starts the background gamepad polling thread on supported desktop platforms.
/// Returns `None` when gamepad polling is unavailable or disabled (e.g. tests or mobile).
pub(crate) fn start() -> Option<UnboundedReceiver<GamepadEvent>> {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        let (tx, rx) = unbounded_channel();
        let builder = std::thread::Builder::new().name("icebow-gamepad".to_owned());
        let spawned = builder.spawn(move || {
            let mut backend = platform::Backend::new();
            let mut tracker = PadTracker::default();
            let mut events = Vec::with_capacity(8);
            while !tx.is_closed() {
                let snap = backend.poll();
                let is_connected = snap.info.is_some();
                events.clear();
                tracker.step(snap, Instant::now(), &mut events);
                for event in events.drain(..) {
                    if tx.send(event).is_err() {
                        return;
                    }
                }
                std::thread::sleep(if is_connected { POLL_CONNECTED } else { POLL_IDLE });
            }
        });
        spawned.ok().map(|_| rx)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::ffi::c_void;

    use windows::{
        Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW},
        core::{PCSTR, PCWSTR},
    };

    use super::{GamepadInfo, PadSnapshot, bit};
    use crate::keybindings::binding::{GlyphStyle, PadButton};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct XInputGamepad {
        w_buttons: u16,
        b_left_trigger: u8,
        b_right_trigger: u8,
        s_thumb_lx: i16,
        s_thumb_ly: i16,
        s_thumb_rx: i16,
        s_thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct XInputState {
        dw_packet_number: u32,
        gamepad: XInputGamepad,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct JoyInfoEx {
        dw_size: u32,
        dw_flags: u32,
        dw_xpos: u32,
        dw_ypos: u32,
        dw_zpos: u32,
        dw_rpos: u32,
        dw_upos: u32,
        dw_vpos: u32,
        dw_buttons: u32,
        dw_button_number: u32,
        dw_pov: u32,
        dw_reserved1: u32,
        dw_reserved2: u32,
    }

    #[repr(C)]
    struct JoyCapsW {
        w_mid: u16,
        w_pid: u16,
        sz_pname: [u16; 32],
        _rest: [u8; 660],
    }

    type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
    type JoyGetPosExFn = unsafe extern "system" fn(u32, *mut JoyInfoEx) -> u32;
    type JoyGetDevCapsWFn = unsafe extern "system" fn(usize, *mut JoyCapsW, u32) -> u32;

    const ERROR_SUCCESS: u32 = 0;
    const JOY_RETURNALL: u32 = 0x0000_00FF;
    const TRIGGER_THRESHOLD: u8 = 90;

    fn load_proc(dlls: &[&str], sym: &[u8]) -> Option<*const c_void> {
        for dll in dlls {
            let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }.ok()?;
            if let Some(proc) = unsafe { GetProcAddress(handle, PCSTR(sym.as_ptr())) } {
                return Some(proc as *const c_void);
            }
        }
        None
    }

    pub(super) struct Backend {
        xinput_get_state: Option<XInputGetStateFn>,
        joy_get_pos_ex: Option<JoyGetPosExFn>,
        joy_get_dev_caps: Option<JoyGetDevCapsWFn>,
        cached_name: Option<String>,
    }

    impl Backend {
        pub(super) fn new() -> Self {
            let xinput_get_state =
                load_proc(&["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"], b"XInputGetState\0")
                    .map(|ptr| unsafe { std::mem::transmute::<*const c_void, XInputGetStateFn>(ptr) });
            let joy_get_pos_ex = load_proc(&["winmm.dll"], b"joyGetPosEx\0")
                .map(|ptr| unsafe { std::mem::transmute::<*const c_void, JoyGetPosExFn>(ptr) });
            let joy_get_dev_caps = load_proc(&["winmm.dll"], b"joyGetDevCapsW\0")
                .map(|ptr| unsafe { std::mem::transmute::<*const c_void, JoyGetDevCapsWFn>(ptr) });
            Self { xinput_get_state, joy_get_pos_ex, joy_get_dev_caps, cached_name: None }
        }

        fn joystick_name(&self, id: usize) -> Option<String> {
            let get_caps = self.joy_get_dev_caps?;
            let mut caps = JoyCapsW { w_mid: 0, w_pid: 0, sz_pname: [0; 32], _rest: [0; 660] };
            let rc = unsafe { get_caps(id, &mut caps, std::mem::size_of::<JoyCapsW>() as u32) };
            if rc != ERROR_SUCCESS {
                return None;
            }
            let len = caps.sz_pname.iter().position(|&c| c == 0).unwrap_or(caps.sz_pname.len());
            let name = String::from_utf16_lossy(&caps.sz_pname[..len]).trim().to_owned();
            (!name.is_empty()).then_some(name)
        }

        pub(super) fn poll(&mut self) -> PadSnapshot {
            if let Some(get_state) = self.xinput_get_state {
                for user in 0..4_u32 {
                    let mut state = XInputState::default();
                    let rc = unsafe { get_state(user, &mut state) };
                    if rc == ERROR_SUCCESS {
                        let name = self.cached_name.clone().unwrap_or_else(|| {
                            let found =
                                self.joystick_name(user as usize).unwrap_or_else(|| format!("Controller {}", user + 1));
                            self.cached_name = Some(found.clone());
                            found
                        });
                        let style = GlyphStyle::detect(&name);
                        let gp = state.gamepad;
                        let mut mask = 0_u16;
                        for (xbit, pb) in [
                            (0x0001_u16, PadButton::DpadUp),
                            (0x0002, PadButton::DpadDown),
                            (0x0004, PadButton::DpadLeft),
                            (0x0008, PadButton::DpadRight),
                            (0x0010, PadButton::Start),
                            (0x0020, PadButton::Select),
                            (0x0040, PadButton::L3),
                            (0x0080, PadButton::R3),
                            (0x0100, PadButton::Lb),
                            (0x0200, PadButton::Rb),
                            (0x1000, PadButton::South),
                            (0x2000, PadButton::East),
                            (0x4000, PadButton::West),
                            (0x8000, PadButton::North),
                        ] {
                            if (gp.w_buttons & xbit) != 0 {
                                mask |= bit(pb);
                            }
                        }
                        if gp.b_left_trigger >= TRIGGER_THRESHOLD {
                            mask |= bit(PadButton::Lt);
                        }
                        if gp.b_right_trigger >= TRIGGER_THRESHOLD {
                            mask |= bit(PadButton::Rt);
                        }
                        // Right stick Y (or left stick Y) for smooth feed scrolling.
                        // XInput Y is positive UP, so negate for scroll_y (positive = scroll down).
                        let ry = -(gp.s_thumb_ry as f32 / 32768.0);
                        let ly = -(gp.s_thumb_ly as f32 / 32768.0);
                        let scroll_y = if ry.abs() > ly.abs() { ry } else { ly };
                        return PadSnapshot { info: Some(GamepadInfo { name, style }), buttons: mask, scroll_y };
                    }
                }
            }

            // Fallback to WinMM multimedia joystick API for DirectInput/HID pads.
            if let Some(get_pos) = self.joy_get_pos_ex {
                for id in 0..4_u32 {
                    let mut info = JoyInfoEx {
                        dw_size: std::mem::size_of::<JoyInfoEx>() as u32,
                        dw_flags: JOY_RETURNALL,
                        dw_xpos: 32768,
                        dw_ypos: 32768,
                        dw_zpos: 32768,
                        dw_rpos: 32768,
                        dw_upos: 32768,
                        dw_vpos: 32768,
                        dw_buttons: 0,
                        dw_button_number: 0,
                        dw_pov: 65535,
                        dw_reserved1: 0,
                        dw_reserved2: 0,
                    };
                    if unsafe { get_pos(id, &mut info) } == ERROR_SUCCESS {
                        let name = self.joystick_name(id as usize).unwrap_or_else(|| format!("Gamepad {}", id + 1));
                        let style = GlyphStyle::detect(&name);
                        let mut mask = 0_u16;
                        for (jbit, pb) in [
                            (0x0001_u32, PadButton::South),
                            (0x0002, PadButton::East),
                            (0x0004, PadButton::West),
                            (0x0008, PadButton::North),
                            (0x0010, PadButton::Lb),
                            (0x0020, PadButton::Rb),
                            (0x0040, PadButton::Select),
                            (0x0080, PadButton::Start),
                            (0x0100, PadButton::L3),
                            (0x0200, PadButton::R3),
                        ] {
                            if (info.dw_buttons & jbit) != 0 {
                                mask |= bit(pb);
                            }
                        }
                        if info.dw_pov < 36000 {
                            let deg = info.dw_pov / 100;
                            if !(90..=270).contains(&deg) {
                                mask |= bit(PadButton::DpadUp);
                            }
                            if (45..=135).contains(&deg) {
                                mask |= bit(PadButton::DpadRight);
                            }
                            if (135..=225).contains(&deg) {
                                mask |= bit(PadButton::DpadDown);
                            }
                            if (225..=315).contains(&deg) {
                                mask |= bit(PadButton::DpadLeft);
                            }
                        }
                        let scroll_y = (info.dw_ypos as f32 - 32768.0) / 32768.0;
                        return PadSnapshot { info: Some(GamepadInfo { name, style }), buttons: mask, scroll_y };
                    }
                }
            }

            self.cached_name = None;
            PadSnapshot::default()
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{CStr, c_char, c_int, c_void};

    use objc2::{
        msg_send,
        rc::{Retained, autoreleasepool},
        runtime::AnyObject,
    };

    use super::{GamepadInfo, PadSnapshot, bit};
    use crate::keybindings::binding::{GlyphStyle, PadButton};

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    }

    const RTLD_LAZY: c_int = 1;

    pub(super) struct Backend {
        loaded: bool,
    }

    impl Backend {
        pub(super) fn new() -> Self {
            let path = c"/System/Library/Frameworks/GameController.framework/GameController";
            let handle = unsafe { dlopen(path.as_ptr(), RTLD_LAZY) };
            Self { loaded: !handle.is_null() }
        }

        pub(super) fn poll(&mut self) -> PadSnapshot {
            if !self.loaded {
                return PadSnapshot::default();
            }
            autoreleasepool(|_| {
                let Some(cls) = objc2::runtime::AnyClass::get(c"GCController") else {
                    return PadSnapshot::default();
                };
                unsafe {
                    let controllers: Option<Retained<AnyObject>> = msg_send![cls, controllers];
                    let Some(controllers) = controllers else {
                        return PadSnapshot::default();
                    };
                    let count: usize = msg_send![&*controllers, count];
                    if count == 0 {
                        return PadSnapshot::default();
                    }
                    let pad: Option<Retained<AnyObject>> = msg_send![&*controllers, objectAtIndex: 0_usize];
                    let Some(pad) = pad else {
                        return PadSnapshot::default();
                    };
                    let name = ns_string(msg_send![&*pad, vendorName])
                        .or_else(|| ns_string(msg_send![&*pad, productCategory]))
                        .unwrap_or_else(|| "Controller".to_owned());
                    let style = GlyphStyle::detect(&name);
                    let mut mask = 0_u16;
                    let mut scroll_y = 0.0_f32;
                    let ext: Option<Retained<AnyObject>> = msg_send![&*pad, extendedGamepad];
                    if let Some(ext) = ext {
                        if is_pressed(msg_send![&*ext, buttonA]) {
                            mask |= bit(PadButton::South);
                        }
                        if is_pressed(msg_send![&*ext, buttonB]) {
                            mask |= bit(PadButton::East);
                        }
                        if is_pressed(msg_send![&*ext, buttonX]) {
                            mask |= bit(PadButton::West);
                        }
                        if is_pressed(msg_send![&*ext, buttonY]) {
                            mask |= bit(PadButton::North);
                        }
                        if is_pressed(msg_send![&*ext, leftShoulder]) {
                            mask |= bit(PadButton::Lb);
                        }
                        if is_pressed(msg_send![&*ext, rightShoulder]) {
                            mask |= bit(PadButton::Rb);
                        }
                        if is_pressed(msg_send![&*ext, leftTrigger]) {
                            mask |= bit(PadButton::Lt);
                        }
                        if is_pressed(msg_send![&*ext, rightTrigger]) {
                            mask |= bit(PadButton::Rt);
                        }
                        if is_pressed(msg_send![&*ext, buttonMenu]) {
                            mask |= bit(PadButton::Start);
                        }
                        if is_pressed(msg_send![&*ext, buttonOptions]) {
                            mask |= bit(PadButton::Select);
                        }
                        if is_pressed(msg_send![&*ext, leftThumbstickButton]) {
                            mask |= bit(PadButton::L3);
                        }
                        if is_pressed(msg_send![&*ext, rightThumbstickButton]) {
                            mask |= bit(PadButton::R3);
                        }
                        let dpad: *mut AnyObject = msg_send![&*ext, dpad];
                        if !dpad.is_null() {
                            if is_pressed(msg_send![dpad, up]) {
                                mask |= bit(PadButton::DpadUp);
                            }
                            if is_pressed(msg_send![dpad, down]) {
                                mask |= bit(PadButton::DpadDown);
                            }
                            if is_pressed(msg_send![dpad, left]) {
                                mask |= bit(PadButton::DpadLeft);
                            }
                            if is_pressed(msg_send![dpad, right]) {
                                mask |= bit(PadButton::DpadRight);
                            }
                        }
                        let rstick: *mut AnyObject = msg_send![&*ext, rightThumbstick];
                        let lstick: *mut AnyObject = msg_send![&*ext, leftThumbstick];
                        let ry = -axis_value(rstick, false);
                        let ly = -axis_value(lstick, false);
                        scroll_y = if ry.abs() > ly.abs() { ry } else { ly };
                    } else {
                        // Apple TV Siri Remote / microGamepad fallback
                        let micro: Option<Retained<AnyObject>> = msg_send![&*pad, microGamepad];
                        if let Some(micro) = micro {
                            if is_pressed(msg_send![&*micro, buttonA]) {
                                mask |= bit(PadButton::South);
                            }
                            if is_pressed(msg_send![&*micro, buttonX]) {
                                mask |= bit(PadButton::West);
                            }
                            if is_pressed(msg_send![&*micro, buttonMenu]) {
                                mask |= bit(PadButton::East);
                            }
                            let dpad: *mut AnyObject = msg_send![&*micro, dpad];
                            if !dpad.is_null() {
                                if is_pressed(msg_send![dpad, up]) {
                                    mask |= bit(PadButton::DpadUp);
                                }
                                if is_pressed(msg_send![dpad, down]) {
                                    mask |= bit(PadButton::DpadDown);
                                }
                                if is_pressed(msg_send![dpad, left]) {
                                    mask |= bit(PadButton::DpadLeft);
                                }
                                if is_pressed(msg_send![dpad, right]) {
                                    mask |= bit(PadButton::DpadRight);
                                }
                            }
                        }
                    }
                    PadSnapshot { info: Some(GamepadInfo { name, style }), buttons: mask, scroll_y }
                }
            })
        }
    }

    unsafe fn is_pressed(input: *mut AnyObject) -> bool {
        if input.is_null() {
            return false;
        }
        unsafe { msg_send![input, isPressed] }
    }

    unsafe fn axis_value(stick: *mut AnyObject, x: bool) -> f32 {
        if stick.is_null() {
            return 0.0;
        }
        let axis: *mut AnyObject = unsafe { if x { msg_send![stick, xAxis] } else { msg_send![stick, yAxis] } };
        if axis.is_null() {
            return 0.0;
        }
        unsafe { msg_send![axis, value] }
    }

    unsafe fn ns_string(obj: *mut AnyObject) -> Option<String> {
        if obj.is_null() {
            return None;
        }
        let ptr: *const c_char = unsafe { msg_send![obj, UTF8String] };
        if ptr.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        fs::{File, OpenOptions},
        io::{ErrorKind, Read},
        os::unix::fs::OpenOptionsExt,
    };

    use super::{GamepadInfo, PadSnapshot, bit};
    use crate::keybindings::binding::{GlyphStyle, PadButton};

    const O_NONBLOCK: i32 = 0o4000;
    const JS_EVENT_BUTTON: u8 = 0x01;
    const JS_EVENT_AXIS: u8 = 0x02;

    pub(super) struct Backend {
        file: Option<(usize, File)>,
        info: Option<GamepadInfo>,
        buttons: u16,
        scroll_y: f32,
    }

    impl Backend {
        pub(super) fn new() -> Self {
            Self { file: None, info: None, buttons: 0, scroll_y: 0.0 }
        }

        fn try_open(&mut self) {
            for idx in 0..4_usize {
                let path = format!("/dev/input/js{idx}");
                if let Ok(file) = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&path) {
                    let name = std::fs::read_to_string(format!("/sys/class/input/js{idx}/device/name"))
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("Controller {}", idx + 1));
                    let style = GlyphStyle::detect(&name);
                    self.info = Some(GamepadInfo { name, style });
                    self.file = Some((idx, file));
                    self.buttons = 0;
                    self.scroll_y = 0.0;
                    return;
                }
            }
        }

        pub(super) fn poll(&mut self) -> PadSnapshot {
            if self.file.is_none() {
                self.try_open();
            }
            let Some((_, file)) = &mut self.file else {
                return PadSnapshot::default();
            };
            let mut buf = [0_u8; 8];
            loop {
                match file.read_exact(&mut buf) {
                    Ok(()) => {
                        let value = i16::from_le_bytes([buf[4], buf[5]]);
                        let kind = buf[6] & !0x80;
                        let number = buf[7];
                        if kind == JS_EVENT_BUTTON {
                            let mapped = match number {
                                0 => Some(PadButton::South),
                                1 => Some(PadButton::East),
                                2 => Some(PadButton::West),
                                3 => Some(PadButton::North),
                                4 => Some(PadButton::Lb),
                                5 => Some(PadButton::Rb),
                                6 => Some(PadButton::Select),
                                7 => Some(PadButton::Start),
                                9 => Some(PadButton::L3),
                                10 => Some(PadButton::R3),
                                _ => None,
                            };
                            if let Some(pb) = mapped {
                                if value != 0 {
                                    self.buttons |= bit(pb);
                                } else {
                                    self.buttons &= !bit(pb);
                                }
                            }
                        } else if kind == JS_EVENT_AXIS {
                            match number {
                                1 | 4 => self.scroll_y = value as f32 / 32767.0,
                                2 => {
                                    if value > 8000 {
                                        self.buttons |= bit(PadButton::Lt);
                                    } else {
                                        self.buttons &= !bit(PadButton::Lt);
                                    }
                                }
                                5 => {
                                    if value > 8000 {
                                        self.buttons |= bit(PadButton::Rt);
                                    } else {
                                        self.buttons &= !bit(PadButton::Rt);
                                    }
                                }
                                6 => {
                                    self.buttons &= !(bit(PadButton::DpadLeft) | bit(PadButton::DpadRight));
                                    if value < -16000 {
                                        self.buttons |= bit(PadButton::DpadLeft);
                                    } else if value > 16000 {
                                        self.buttons |= bit(PadButton::DpadRight);
                                    }
                                }
                                7 => {
                                    self.buttons &= !(bit(PadButton::DpadUp) | bit(PadButton::DpadDown));
                                    if value < -16000 {
                                        self.buttons |= bit(PadButton::DpadUp);
                                    } else if value > 16000 {
                                        self.buttons |= bit(PadButton::DpadDown);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        self.file = None;
                        self.info = None;
                        self.buttons = 0;
                        self.scroll_y = 0.0;
                        break;
                    }
                }
            }
            PadSnapshot { info: self.info.clone(), buttons: self.buttons, scroll_y: self.scroll_y }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> GamepadInfo {
        GamepadInfo { name: "Xbox Wireless Controller".into(), style: GlyphStyle::Xbox }
    }

    #[test]
    fn resolves_single_press_chord_and_modifier_tap_cleanly() {
        let mut tracker = PadTracker::default();
        let t0 = Instant::now();
        let mut events = Vec::new();

        // Connect controller.
        tracker.step(PadSnapshot { info: Some(info()), buttons: 0, scroll_y: 0.0 }, t0, &mut events);
        assert!(matches!(events.as_slice(), [GamepadEvent::Connected(_)]));
        events.clear();

        // Hold LB, then press South -> emits LB+South chord; releasing LB does NOT fire standalone LB.
        tracker.step(
            PadSnapshot { info: Some(info()), buttons: bit(PadButton::Lb), scroll_y: 0.0 },
            t0 + Duration::from_millis(16),
            &mut events,
        );
        assert!(events.is_empty(), "holding modifier alone waits to see if it chords");

        tracker.step(
            PadSnapshot { info: Some(info()), buttons: bit(PadButton::Lb) | bit(PadButton::South), scroll_y: 0.0 },
            t0 + Duration::from_millis(32),
            &mut events,
        );
        assert_eq!(
            events,
            vec![GamepadEvent::Trigger { chord: PadChord::chord(PadButton::Lb, PadButton::South), repeat: false }]
        );
        events.clear();

        tracker.step(
            PadSnapshot { info: Some(info()), buttons: 0, scroll_y: 0.0 },
            t0 + Duration::from_millis(64),
            &mut events,
        );
        assert!(events.is_empty(), "modifier used in chord must not fire standalone tap on release");

        // Now tap LB alone -> fires standalone LB on release.
        tracker.step(
            PadSnapshot { info: Some(info()), buttons: bit(PadButton::Lb), scroll_y: 0.0 },
            t0 + Duration::from_millis(100),
            &mut events,
        );
        tracker.step(
            PadSnapshot { info: Some(info()), buttons: 0, scroll_y: 0.0 },
            t0 + Duration::from_millis(130),
            &mut events,
        );
        assert_eq!(events, vec![GamepadEvent::Trigger { chord: PadChord::single(PadButton::Lb), repeat: false }]);
    }

    #[test]
    fn repeats_dpad_and_applies_stick_deadzone() {
        let mut tracker = PadTracker::default();
        let t0 = Instant::now();
        let mut events = Vec::new();
        tracker.step(PadSnapshot { info: Some(info()), buttons: 0, scroll_y: 0.0 }, t0, &mut events);
        events.clear();

        tracker.step(
            PadSnapshot { info: Some(info()), buttons: bit(PadButton::DpadDown), scroll_y: 0.1 },
            t0 + Duration::from_millis(10),
            &mut events,
        );
        assert_eq!(events, vec![GamepadEvent::Trigger { chord: PadChord::single(PadButton::DpadDown), repeat: false }]);
        events.clear();

        tracker.step(
            PadSnapshot { info: Some(info()), buttons: bit(PadButton::DpadDown), scroll_y: 0.8 },
            t0 + Duration::from_millis(420),
            &mut events,
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], GamepadEvent::Trigger { chord: PadChord::single(PadButton::DpadDown), repeat: true });
        assert!(matches!(events[1], GamepadEvent::AnalogScroll(delta) if delta > 0.0));
    }
}
