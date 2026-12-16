//! Prevents idle system sleep while Icebow has active sessions or is set to stay awake.
//! The display is still allowed to dim and sleep; only idle system sleep is inhibited so CPU,
//! network, and running agents stay reachable.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Holds an OS idle-sleep assertion while active, releasing it automatically on drop.
pub(crate) struct WakeLock {
    held: Mutex<Option<system::Guard>>,
    active: AtomicBool,
}

impl WakeLock {
    pub(crate) fn new() -> Self {
        Self { held: Mutex::new(None), active: AtomicBool::new(false) }
    }

    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Acquires or releases the OS wake assertion. Returns `true` if the active state changed.
    pub(crate) fn set(&self, want: bool) -> bool {
        let mut guard = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let was = guard.is_some();
        if want == was {
            return false;
        }
        if want {
            match system::acquire() {
                Some(new_guard) => {
                    *guard = Some(new_guard);
                    self.active.store(true, Ordering::Release);
                    true
                }
                None => {
                    self.active.store(false, Ordering::Release);
                    false
                }
            }
        } else {
            *guard = None;
            self.active.store(false, Ordering::Release);
            true
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::{
        ffi::{CString, c_char, c_void},
        ptr::NonNull,
    };

    type Ref = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const ASSERTION_LEVEL_ON: u32 = 255;
    const PREVENT_IDLE_SYSTEM_SLEEP: &str = "PreventUserIdleSystemSleep";
    const REASON: &str = "Icebow is keeping this computer awake";

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: Ref,
            assertion_level: u32,
            assertion_name: Ref,
            assertion_id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(assertion_id: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
        fn CFRelease(object: Ref);
    }

    pub(super) struct CfString(NonNull<c_void>);

    impl CfString {
        pub(super) fn from_raw(raw: Ref) -> Option<Self> {
            NonNull::new(raw.cast_mut()).map(Self)
        }

        fn new(text: &str) -> Option<Self> {
            let cstr = CString::new(text).ok()?;
            let raw = unsafe { CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), UTF8) };
            Self::from_raw(raw)
        }

        fn as_ptr(&self) -> Ref {
            self.0.as_ptr().cast_const()
        }
    }

    impl Drop for CfString {
        fn drop(&mut self) {
            unsafe { CFRelease(self.as_ptr()) };
        }
    }

    pub(super) struct Guard(u32);

    pub(super) fn acquire() -> Option<Guard> {
        let kind = CfString::new(PREVENT_IDLE_SYSTEM_SLEEP)?;
        let reason = CfString::new(REASON)?;
        let mut id: u32 = 0;
        let status =
            unsafe { IOPMAssertionCreateWithName(kind.as_ptr(), ASSERTION_LEVEL_ON, reason.as_ptr(), &mut id) };
        if status == 0 { Some(Guard(id)) } else { None }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                let _ = IOPMAssertionRelease(self.0);
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use std::{
        sync::mpsc,
        thread::{self, JoinHandle},
    };

    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

    /// `SetThreadExecutionState` is per-thread, so a dedicated thread acquires and clears it cleanly.
    pub(super) struct Guard {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    pub(super) fn acquire() -> Option<Guard> {
        let (stop, stopped) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("icebow-wake".to_owned())
            .spawn(move || {
                let prev = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                let ok = prev != 0;
                let _ = ready_tx.send(ok);
                if !ok {
                    return;
                }
                let _ = stopped.recv();
                unsafe {
                    let _ = SetThreadExecutionState(ES_CONTINUOUS);
                }
            })
            .ok()?;
        if ready_rx.recv().ok() == Some(true) {
            Some(Guard { stop: Some(stop), thread: Some(thread) })
        } else {
            let _ = thread.join();
            None
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::process::{Child, Command, Stdio};

    pub(super) struct Guard(Child);

    pub(super) fn acquire() -> Option<Guard> {
        let child = Command::new("systemd-inhibit")
            .args(["--what=idle", "--who=Icebow", "--why=Icebow is keeping this computer awake", "--mode=block", "cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Guard(child))
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod system {
    pub(super) struct Guard;

    pub(super) fn acquire() -> Option<Guard> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_lock_toggles_and_releases_cleanly() {
        let lock = WakeLock::new();
        assert!(!lock.active());
        assert!(!lock.set(false), "releasing an inactive lock is a no-op");
        let changed = lock.set(true);
        if changed {
            assert!(lock.active());
            assert!(!lock.set(true), "re-acquiring an active lock is a no-op");
            assert!(lock.set(false));
            assert!(!lock.active());
        } else {
            // In restricted sandboxes/containers without power management, acquiring returns false cleanly.
            assert!(!lock.active());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cf_string_null_does_not_release_null() {
        assert!(system::CfString::from_raw(std::ptr::null()).is_none());
    }
}
