#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::{
    backtrace::{Backtrace, BacktraceStatus},
    cell::Cell,
    panic::PanicHookInfo,
    path::PathBuf,
};
use std::{
    fs::OpenOptions,
    io::Write as _,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

static ABORT_ON_ENGINE_UNWIND: AtomicBool = AtomicBool::new(false);

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

/// Arms the desktop fatal-unwind guard so an uncaught panic unwinding the
/// `nsh-engine` thread aborts the UI process instead of leaving an unresponsive
/// zombie window while `icebowd` and active sessions keep running.
///
/// Only called by the desktop binary (skipped in headless tests so test runners
/// observe panics normally).
pub fn enable_fatal_engine_unwind_guard() {
    ABORT_ON_ENGINE_UNWIND.store(true, Ordering::Release);
}

/// Configures desktop logging (`app.log` rolling file + platform log output) and
/// chains a panic hook that always records a forced backtrace even when
/// `RUST_BACKTRACE` is unset (e.g. a `.app` launched from Finder or the Dock).
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn install_desktop_logging(app_id: &str) {
    let mut options = nsh_engine::logging::LogOptions::default();
    options.development = cfg!(debug_assertions);
    options.directory = nsh_engine::logging::log_dir(app_id);
    options.output = Some(desktop_log_output());
    if !nsh_engine::logging::install(options) {
        return;
    }
    install_forced_backtrace_hook(nsh_core::log_file::path().map(Path::to_path_buf));
}

#[cfg(target_os = "macos")]
fn desktop_log_output() -> nsh_engine::logging::LogOutput {
    let mut unified = nsh_platform_apple::unified_log::Options::default();
    unified.development = cfg!(debug_assertions);
    unified.filtered = true;
    let logger = nsh_platform_apple::unified_log::logger(unified);
    Box::new(move |record| logger.log(record))
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn desktop_log_output() -> nsh_engine::logging::LogOutput {
    Box::new(|record| {
        let _ = writeln!(std::io::stderr(), "{} {}: {}", record.level(), record.target(), record.args());
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn install_forced_backtrace_hook(log_file: Option<PathBuf>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if IN_PANIC_HOOK.replace(true) {
            return;
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                IN_PANIC_HOOK.set(false);
            }
        }
        let _reset = Reset;

        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let summary = format_panic_summary(thread_name, info);
        log::error!(target: "panic", "{summary}");

        // `nsh_engine::logging` already includes a backtrace when RUST_BACKTRACE is enabled.
        // When unset (standard for packaged macOS/Windows GUI apps), force-capture one so
        // `app.log` still identifies the full call chain.
        if Backtrace::capture().status() != BacktraceStatus::Captured
            && let Some(path) = log_file.as_deref()
        {
            let backtrace = Backtrace::force_capture();
            append_forced_backtrace_to_file(path, thread_name, info.location(), &backtrace);
        }
    }));
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn format_panic_summary(thread_name: &str, info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("Box<dyn Any>");
    match info.location() {
        Some(loc) => {
            format!("thread '{thread_name}' panicked at {}:{}:{}: {message}", loc.file(), loc.line(), loc.column())
        }
        None => format!("thread '{thread_name}' panicked: {message}"),
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn append_forced_backtrace_to_file(
    path: &Path,
    thread_name: &str,
    location: Option<&std::panic::Location<'_>>,
    backtrace: &Backtrace,
) {
    let Some(parent) = path.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(parent);
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let header = match location {
        Some(loc) => format!(
            "forced stack backtrace for thread '{thread_name}' at {}:{}:{}:\n",
            loc.file(),
            loc.line(),
            loc.column()
        ),
        None => format!("forced stack backtrace for thread '{thread_name}':\n"),
    };
    let _ = file.write_all(header.as_bytes());
    let _ = writeln!(file, "{backtrace}");
    let _ = file.flush();
}

fn append_fatal_unwind_marker(path: &Path, thread_name: &str) {
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(
        file,
        "FATAL: uncaught panic unwound thread '{thread_name}'; aborting UI process to avoid leaving an unresponsive window."
    );
    let _ = file.flush();
}

/// Mounted on the root `App` component on the `nsh-engine` thread.
///
/// Recoverable panics inside components, effects, memos, event listeners, and
/// tasks are caught by `nsh-core` and never drop this guard. Clean app shutdown
/// drops it with `std::thread::panicking() == false`. Only an uncaught panic
/// that unwinds the `nsh-engine` thread itself triggers `on_fatal`.
pub(crate) struct EngineUnwindGuard {
    armed: fn() -> bool,
    on_fatal: Box<dyn FnMut()>,
}

impl EngineUnwindGuard {
    pub(crate) fn desktop() -> Self {
        Self {
            armed: || ABORT_ON_ENGINE_UNWIND.load(Ordering::Acquire),
            on_fatal: Box::new(|| {
                let thread = std::thread::current();
                let thread_name = thread.name().unwrap_or("<unnamed>");
                log::error!(
                    target: "panic",
                    "fatal uncaught panic unwound thread '{thread_name}'; aborting UI process to avoid an unresponsive window"
                );
                if let Some(path) = nsh_core::log_file::path() {
                    append_fatal_unwind_marker(path, thread_name);
                }
                std::process::abort();
            }),
        }
    }

    #[cfg(test)]
    fn with_handler(armed: fn() -> bool, on_fatal: impl FnMut() + 'static) -> Self {
        Self { armed, on_fatal: Box::new(on_fatal) }
    }
}

impl Drop for EngineUnwindGuard {
    fn drop(&mut self) {
        if std::thread::panicking() && (self.armed)() {
            (self.on_fatal)();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    #[test]
    fn clean_drop_does_not_trigger_fatal_handler() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        {
            let _guard = EngineUnwindGuard::with_handler(
                || true,
                move || {
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                },
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn uncaught_unwind_triggers_fatal_handler_only_when_armed() {
        let armed_hits = Arc::new(AtomicUsize::new(0));
        let armed_clone = Arc::clone(&armed_hits);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = EngineUnwindGuard::with_handler(
                || true,
                move || {
                    armed_clone.fetch_add(1, Ordering::SeqCst);
                },
            );
            panic!("simulated uncaught engine panic");
        }));
        assert!(res.is_err());
        assert_eq!(armed_hits.load(Ordering::SeqCst), 1);

        let unarmed_hits = Arc::new(AtomicUsize::new(0));
        let unarmed_clone = Arc::clone(&unarmed_hits);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = EngineUnwindGuard::with_handler(
                || false,
                move || {
                    unarmed_clone.fetch_add(1, Ordering::SeqCst);
                },
            );
            panic!("simulated test panic");
        }));
        assert!(res.is_err());
        assert_eq!(unarmed_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn caught_inner_panic_does_not_drop_outer_guard() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let _guard = EngineUnwindGuard::with_handler(
            || true,
            move || {
                hits_clone.fetch_add(1, Ordering::SeqCst);
            },
        );
        let caught = std::panic::catch_unwind(|| panic!("recoverable component panic"));
        assert!(caught.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn forced_backtrace_and_fatal_marker_write_to_log_file() {
        let dir = std::env::temp_dir().join(format!(
            "icebow-diagnostics-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("app.log");
        let bt = Backtrace::force_capture();
        append_forced_backtrace_to_file(&path, "nsh-engine", Some(std::panic::Location::caller()), &bt);
        append_fatal_unwind_marker(&path, "nsh-engine");

        let content = std::fs::read_to_string(&path).expect("app.log written");
        assert!(content.contains("forced stack backtrace for thread 'nsh-engine'"), "{content}");
        assert!(content.contains("diagnostics.rs:"), "{content}");
        assert!(content.contains("FATAL: uncaught panic unwound thread 'nsh-engine'"), "{content}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
