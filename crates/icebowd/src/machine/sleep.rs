//! Prevents idle system sleep (and optionally display sleep) while Icebow has active sessions or
//! is set to stay awake.
//!
//! System sleep and display sleep are held as separate, additive OS assertions: keeping the display
//! awake never replaces the system idle-sleep assertion, so turning off the screen manually (e.g.
//! via a hot corner on macOS) cannot let the computer idle-sleep while Keep awake is active.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How often to recheck/retry the display wake helper on platforms where desktop sessions come and
/// go independently of the daemon (Linux).
const DISPLAY_RECHECK: Duration = Duration::from_secs(30);

struct Held {
    system: Option<system::SystemGuard>,
    display: Option<system::DisplayGuard>,
    wanted_display: bool,
    last_display_check: Option<Instant>,
}

/// Holds OS idle-sleep assertions while active, releasing them automatically on drop.
pub(crate) struct WakeLock {
    held: Mutex<Held>,
    active: AtomicBool,
    display_active: AtomicBool,
}

impl WakeLock {
    pub(crate) fn new() -> Self {
        Self {
            held: Mutex::new(Held { system: None, display: None, wanted_display: false, last_display_check: None }),
            active: AtomicBool::new(false),
            display_active: AtomicBool::new(false),
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn display_active(&self) -> bool {
        self.display_active.load(Ordering::Acquire)
    }

    /// Acquires or releases the OS system and (additive) display wake assertions.
    /// `want_display` is only honored while `want_system` is `true` and the system assertion is
    /// held. Returns `true` if either `active()` or `display_active()` changed.
    pub(crate) fn set(&self, want_system: bool, want_display: bool) -> bool {
        let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_active = self.active.load(Ordering::Relaxed);
        let prev_display = self.display_active.load(Ordering::Relaxed);
        let now = Instant::now();

        // 1. System idle-sleep assertion.
        if held.system.as_mut().is_some_and(|guard| !guard.is_alive()) {
            held.system = None;
        }
        if !want_system {
            held.display = None;
            held.system = None;
            held.wanted_display = false;
            held.last_display_check = None;
        } else if held.system.is_none() {
            held.system = system::acquire_system();
        }

        // 2. Additive display-sleep assertion (only while system wake is held).
        let want_display = want_system && want_display && held.system.is_some();
        let display_newly_wanted = want_display && !held.wanted_display;
        held.wanted_display = want_display;

        if !want_display {
            held.display = None;
            held.last_display_check = None;
        } else {
            let due = held.last_display_check.is_none_or(|at| now.saturating_duration_since(at) >= DISPLAY_RECHECK);
            let mut just_died = false;
            if let Some(guard) = held.display.as_mut() {
                if !guard.is_alive(due) {
                    held.display = None;
                    just_died = true;
                } else if due {
                    held.last_display_check = Some(now);
                }
            }
            if held.display.is_none() && (display_newly_wanted || due || just_died) {
                held.last_display_check = Some(now);
                held.display = system::acquire_display();
            }
        }

        let now_active = held.system.is_some();
        let now_display = held.display.is_some();
        self.active.store(now_active, Ordering::Release);
        self.display_active.store(now_display, Ordering::Release);
        now_active != prev_active || now_display != prev_display
    }

    /// On Linux, desktop display inhibitors talk to the user session bus and may become available
    /// after boot or exit on sign-out, so `watch_wake` rechecks periodically while display wake is
    /// wanted. No periodic timer is needed on macOS or Windows.
    #[cfg(target_os = "linux")]
    pub(crate) fn display_recheck(&self) -> Option<Duration> {
        let held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !held.wanted_display || held.system.is_none() {
            return None;
        }
        let wait = match held.last_display_check {
            Some(at) => DISPLAY_RECHECK.saturating_sub(at.elapsed()).max(Duration::from_secs(1)),
            None => DISPLAY_RECHECK,
        };
        Some(wait)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn display_recheck(&self) -> Option<Duration> {
        None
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
    const PREVENT_IDLE_DISPLAY_SLEEP: &str = "PreventUserIdleDisplaySleep";
    const REASON_SYSTEM: &str = "Icebow is keeping this computer awake";
    const REASON_DISPLAY: &str = "Icebow is keeping this display awake";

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

    struct Assertion(u32);

    pub(super) struct SystemGuard {
        _assertion: Assertion,
    }

    pub(super) struct DisplayGuard {
        _assertion: Assertion,
    }

    fn create_assertion(assertion: &str, reason_text: &str) -> Option<Assertion> {
        let kind = CfString::new(assertion)?;
        let reason = CfString::new(reason_text)?;
        let mut id: u32 = 0;
        let status =
            unsafe { IOPMAssertionCreateWithName(kind.as_ptr(), ASSERTION_LEVEL_ON, reason.as_ptr(), &mut id) };
        if status == 0 { Some(Assertion(id)) } else { None }
    }

    pub(super) fn acquire_system() -> Option<SystemGuard> {
        create_assertion(PREVENT_IDLE_SYSTEM_SLEEP, REASON_SYSTEM).map(|_assertion| SystemGuard { _assertion })
    }

    pub(super) fn acquire_display() -> Option<DisplayGuard> {
        create_assertion(PREVENT_IDLE_DISPLAY_SLEEP, REASON_DISPLAY).map(|_assertion| DisplayGuard { _assertion })
    }

    impl SystemGuard {
        pub(super) fn is_alive(&mut self) -> bool {
            true
        }
    }

    impl DisplayGuard {
        pub(super) fn is_alive(&mut self, _check_bus: bool) -> bool {
            true
        }
    }

    impl Drop for Assertion {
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

    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    /// `SetThreadExecutionState` is per-thread, so each assertion runs on its own thread and clears
    /// its flags cleanly on drop without disturbing the other assertion.
    struct StateGuard {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    pub(super) struct SystemGuard {
        _guard: StateGuard,
    }

    pub(super) struct DisplayGuard {
        _guard: StateGuard,
    }

    fn acquire_state(name: &str, flags: u32) -> Option<StateGuard> {
        let (stop, stopped) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let prev = unsafe { SetThreadExecutionState(flags) };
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
            Some(StateGuard { stop: Some(stop), thread: Some(thread) })
        } else {
            let _ = thread.join();
            None
        }
    }

    pub(super) fn acquire_system() -> Option<SystemGuard> {
        acquire_state("icebow-wake", ES_CONTINUOUS | ES_SYSTEM_REQUIRED).map(|_guard| SystemGuard { _guard })
    }

    pub(super) fn acquire_display() -> Option<DisplayGuard> {
        acquire_state("icebow-display-wake", ES_CONTINUOUS | ES_DISPLAY_REQUIRED).map(|_guard| DisplayGuard { _guard })
    }

    impl SystemGuard {
        pub(super) fn is_alive(&mut self) -> bool {
            true
        }
    }

    impl DisplayGuard {
        pub(super) fn is_alive(&mut self, _check_bus: bool) -> bool {
            true
        }
    }

    impl Drop for StateGuard {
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
    use std::{
        io::Read,
        os::fd::AsRawFd,
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    const READY_SENTINEL: [u8; 2] = *b"ok";
    const CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);

    pub(super) struct SystemGuard(Child);

    pub(super) struct DisplayGuard {
        child: Child,
        service: &'static str,
    }

    fn stop_child(child: &mut Child) {
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
    }

    fn wait_readable(fd: i32, deadline: Instant) -> bool {
        let mut pollfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let timeout_ms = i32::try_from(remaining.as_millis()).unwrap_or(i32::MAX);
            let ret = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
            if ret > 0 {
                return true;
            }
            if ret == 0 {
                return false;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return false;
            }
        }
    }

    /// Spawns a wrapper that signals `READY_SENTINEL` on stdout only after its inhibition is
    /// acquired, then blocks on stdin. Returns `None` if it exits early or times out.
    fn spawn_confirmed(program: &str, args: &[&str]) -> Option<Child> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let fd = stdout.as_raw_fd();
        let deadline = Instant::now() + CONFIRM_TIMEOUT;
        let mut buf = [0u8; 2];
        let mut got = 0;
        while got < READY_SENTINEL.len() {
            if !wait_readable(fd, deadline) {
                stop_child(&mut child);
                return None;
            }
            match stdout.read(&mut buf[got..]) {
                Ok(0) | Err(_) => {
                    stop_child(&mut child);
                    return None;
                }
                Ok(n) => got += n,
            }
        }
        if buf == READY_SENTINEL {
            Some(child)
        } else {
            stop_child(&mut child);
            None
        }
    }

    fn user_bus_has_owner(service: &str) -> bool {
        Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                "s",
                service,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "b true")
    }

    fn spawn_helper(program: &str, args: &[&str], pipe_stdin: bool) -> Option<Child> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(if pipe_stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if matches!(child.try_wait(), Ok(None)) {
            Some(child)
        } else {
            stop_child(&mut child);
            None
        }
    }

    pub(super) fn acquire_system() -> Option<SystemGuard> {
        let child = spawn_confirmed(
            "systemd-inhibit",
            &[
                "--what=idle",
                "--who=Icebow",
                "--why=Icebow is keeping this computer awake",
                "--mode=block",
                "/bin/sh",
                "-c",
                "printf ok; exec cat",
            ],
        )?;
        Some(SystemGuard(child))
    }

    /// Acquires a desktop-session display-sleep inhibition over the user D-Bus session bus
    /// (without requiring `DISPLAY` or `WAYLAND_DISPLAY`, which systemd user services typically
    /// lack when started before desktop login).
    pub(super) fn acquire_display() -> Option<DisplayGuard> {
        let gnome: (&str, &str, &[&str], bool) = (
            "org.gnome.SessionManager",
            "gnome-session-inhibit",
            &[
                "--inhibit",
                "idle",
                "--app-id",
                "Icebow",
                "--reason",
                "Icebow is keeping this display awake",
                "--inhibit-only",
            ],
            false,
        );
        let kde: (&str, &str, &[&str], bool) =
            ("org.freedesktop.ScreenSaver", "kde-inhibit", &["--screenSaver", "cat"], true);
        let prefer_kde =
            std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.to_ascii_lowercase().contains("kde"));
        let order = if prefer_kde { [kde, gnome] } else { [gnome, kde] };
        for (service, program, args, pipe_stdin) in order {
            if !user_bus_has_owner(service) {
                continue;
            }
            if let Some(child) = spawn_helper(program, args, pipe_stdin) {
                return Some(DisplayGuard { child, service });
            }
        }
        None
    }

    impl SystemGuard {
        pub(super) fn is_alive(&mut self) -> bool {
            matches!(self.0.try_wait(), Ok(None))
        }
    }

    impl DisplayGuard {
        pub(super) fn is_alive(&mut self, check_bus: bool) -> bool {
            matches!(self.child.try_wait(), Ok(None)) && (!check_bus || user_bus_has_owner(self.service))
        }
    }

    impl Drop for SystemGuard {
        fn drop(&mut self) {
            stop_child(&mut self.0);
        }
    }

    impl Drop for DisplayGuard {
        fn drop(&mut self) {
            stop_child(&mut self.child);
        }
    }

    #[cfg(test)]
    pub(super) fn test_exited_system_guard() -> SystemGuard {
        let mut child = Command::new("/bin/sh").args(["-c", "exit 0"]).spawn().unwrap();
        let _ = child.wait();
        SystemGuard(child)
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod system {
    pub(super) struct SystemGuard;
    pub(super) struct DisplayGuard;

    pub(super) fn acquire_system() -> Option<SystemGuard> {
        None
    }

    pub(super) fn acquire_display() -> Option<DisplayGuard> {
        None
    }

    impl SystemGuard {
        pub(super) fn is_alive(&mut self) -> bool {
            true
        }
    }

    impl DisplayGuard {
        pub(super) fn is_alive(&mut self, _check_bus: bool) -> bool {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_lock_toggles_system_and_display_and_releases_cleanly() {
        let lock = WakeLock::new();
        assert!(!lock.active());
        assert!(!lock.display_active());
        assert!(!lock.set(false, false), "releasing an inactive lock is a no-op");
        assert!(!lock.set(false, true), "display wake alone is not held while system wake is off");

        let changed = lock.set(true, false);
        if changed {
            assert!(lock.active());
            assert!(!lock.display_active());
            assert!(!lock.set(true, false), "re-acquiring system lock is a no-op");

            let display_changed = lock.set(true, true);
            assert!(lock.active(), "adding display wake never drops system wake");
            if !cfg!(target_os = "linux") {
                assert!(display_changed);
                assert!(lock.display_active());
            } else {
                assert_eq!(display_changed, lock.display_active());
            }
            assert!(!lock.set(true, true), "re-acquiring active display lock is a no-op");

            assert_eq!(lock.set(true, false), display_changed);
            assert!(lock.active());
            assert!(!lock.display_active());

            assert!(lock.set(false, true), "turning system wake off releases everything");
            assert!(!lock.active());
            assert!(!lock.display_active());

            assert!(lock.set(true, true));
            assert!(lock.active());
            if !cfg!(target_os = "linux") {
                assert!(lock.display_active());
            }
            assert!(lock.set(false, false));
            assert!(!lock.active());
            assert!(!lock.display_active());
        } else {
            // In restricted sandboxes/containers without power management, acquiring returns false cleanly.
            assert!(!lock.active());
            assert!(!lock.display_active());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exited_linux_guard_reports_not_alive() {
        let mut guard = system::test_exited_system_guard();
        assert!(!guard.is_alive());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cf_string_null_does_not_release_null() {
        assert!(system::CfString::from_raw(std::ptr::null()).is_none());
    }
}
