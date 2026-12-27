//! Windows XInput rumble backend for connected Xbox / XInput controllers.

use std::{
    ffi::c_void,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_proto::{HapticControllerInfo, HapticPlayRequest, HapticStatus};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

use crate::resolve_rumble_timeline;

const ERROR_SUCCESS: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputVibration {
    w_left_motor_speed: u16,
    w_right_motor_speed: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputState {
    dw_packet_number: u32,
    _gamepad: [u8; 12],
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type XInputSetStateFn = unsafe extern "system" fn(u32, *const XInputVibration) -> u32;

struct XInputApi {
    get_state: Option<XInputGetStateFn>,
    set_state: Option<XInputSetStateFn>,
}

fn load_proc(sym: &[u8]) -> Option<*const c_void> {
    for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
        let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if handle.is_null() {
            continue;
        }
        if let Some(proc) = unsafe { GetProcAddress(handle, sym.as_ptr()) } {
            return Some(proc as *const c_void);
        }
    }
    None
}

fn api() -> &'static XInputApi {
    static API: OnceLock<XInputApi> = OnceLock::new();
    API.get_or_init(|| XInputApi {
        get_state: load_proc(b"XInputGetState\0")
            .map(|ptr| unsafe { std::mem::transmute::<*const c_void, XInputGetStateFn>(ptr) }),
        set_state: load_proc(b"XInputSetState\0")
            .map(|ptr| unsafe { std::mem::transmute::<*const c_void, XInputSetStateFn>(ptr) }),
    })
}

static RUMBLE_GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn controller_status() -> HapticStatus {
    let mut controllers = Vec::new();
    if let Some(get_state) = api().get_state {
        let can_vibrate = api().set_state.is_some();
        for user in 0..4_u32 {
            let mut state = XInputState::default();
            if unsafe { get_state(user, &mut state) } == ERROR_SUCCESS {
                controllers.push(HapticControllerInfo {
                    name: format!("Xbox Controller {}", user + 1),
                    family: "xbox".to_owned(),
                    haptics_available: can_vibrate,
                    adaptive_triggers_available: false,
                });
            }
        }
    }
    HapticStatus {
        device_haptics_available: false,
        controller_haptics_available: controllers.iter().any(|c| c.haptics_available),
        adaptive_triggers_available: false,
        controllers,
    }
}

pub(crate) fn play_controller(req: &HapticPlayRequest) -> bool {
    let Some(set_state) = api().set_state else { return false };
    let frames = resolve_rumble_timeline(req);
    if frames.is_empty() {
        return false;
    }
    let to_u16 = |v: f32| (v * f32::from(u16::MAX)).round().clamp(0.0, f32::from(u16::MAX)) as u16;
    let first = frames[0];
    let mut any = false;
    let first_vib = if first.at_ms == 0 {
        XInputVibration { w_left_motor_speed: to_u16(first.left), w_right_motor_speed: to_u16(first.right) }
    } else {
        XInputVibration::default()
    };
    for user in 0..4_u32 {
        if unsafe { set_state(user, &first_vib) } == ERROR_SUCCESS {
            any = true;
        }
    }
    if any {
        let generation = RUMBLE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let start_idx = usize::from(first.at_ms == 0);
        if start_idx < frames.len() {
            let _ = std::thread::Builder::new().name("icebow-haptics-timeline".into()).spawn(move || {
                let mut elapsed_ms = if start_idx > 0 { first.at_ms } else { 0 };
                for frame in frames.into_iter().skip(start_idx) {
                    let wait_ms = frame.at_ms.saturating_sub(elapsed_ms);
                    if wait_ms > 0 {
                        std::thread::sleep(Duration::from_millis(u64::from(wait_ms)));
                    }
                    if RUMBLE_GENERATION.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    elapsed_ms = frame.at_ms;
                    let vib = XInputVibration {
                        w_left_motor_speed: to_u16(frame.left),
                        w_right_motor_speed: to_u16(frame.right),
                    };
                    for user in 0..4_u32 {
                        let _ = unsafe { set_state(user, &vib) };
                    }
                }
            });
        }
    }
    any
}

pub(crate) fn stop_controller() -> bool {
    RUMBLE_GENERATION.fetch_add(1, Ordering::SeqCst);
    let Some(set_state) = api().set_state else { return false };
    let zero = XInputVibration::default();
    let mut any = false;
    for user in 0..4_u32 {
        if unsafe { set_state(user, &zero) } == ERROR_SUCCESS {
            any = true;
        }
    }
    any
}
