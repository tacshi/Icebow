//! Signals in a program that Go runs in as well.

/// Ensures Tokio's `SIGCHLD` handler is installed with `SA_ONSTACK`.
///
/// Mobile builds link Go's `tsnet` runtime (`libicebow_tsnet.{so,a}`) in-process. Go goroutines
/// execute on small 2–8 KiB stacks and require every non-Go signal handler to set `SA_ONSTACK` so
/// the kernel delivers signals onto Go's 32 KiB `gsignal` alternate stack.
///
/// `iroh` (`netwatch`) spawns `/system/bin/ip` via `tokio::process::Command` on Android, which
/// lazily installs a `SIGCHLD` handler through `signal-hook-registry` without `SA_ONSTACK`
/// (`SA_RESTART | SA_SIGINFO`). Whenever a child process exits (such as `netwatch` or Tailscale's
/// `netmon` running `/system/bin/ip`), delivering `SIGCHLD` onto a Go goroutine stack pushes an
/// arm64 `rt_sigframe` (~4.6 KiB) plus Tokio's signal-pipe write (`sendto` -> Bionic
/// `libnetd_client` -> `SystemProperties::Get`), overflowing into the adjacent goroutine's stack.
///
/// `signal-hook-registry` calls `sigaction(SIGCHLD, ...)` once on first registration and never
/// overwrites it thereafter. Pre-registering `SignalKind::child()` here and OR'ing `SA_ONSTACK`
/// into the installed `sigaction` permanently routes `SIGCHLD` to `sigaltstack`.
pub(crate) fn ensure_sigchld_on_altstack(handle: &tokio::runtime::Handle) {
    use std::sync::Once;

    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _guard = handle.enter();
        let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child());
        add_sa_onstack(libc::SIGCHLD);
    });
}

fn add_sa_onstack(sig: libc::c_int) {
    // Match `sigaction::sa_flags` across platforms (it is `c_ulong` on some Android ABIs and
    // `c_int` elsewhere) without hardcoding its integer width.
    fn as_flags<T>(_: T, flag: T) -> T {
        flag
    }

    // SAFETY: `sigaction` with a zeroed struct and valid signal number only queries and updates
    // `sa_flags` on an already-installed handler without altering its target function.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(sig, std::ptr::null(), &mut sa) != 0 {
            return;
        }
        let siginfo = as_flags(sa.sa_flags, libc::SA_SIGINFO as _);
        let onstack = as_flags(sa.sa_flags, libc::SA_ONSTACK as _);
        let has_handler = if (sa.sa_flags & siginfo) != 0 {
            sa.sa_sigaction != 0 && sa.sa_sigaction != libc::SIG_DFL && sa.sa_sigaction != libc::SIG_IGN
        } else {
            sa.sa_sigaction != libc::SIG_DFL && sa.sa_sigaction != libc::SIG_IGN
        };
        if has_handler && (sa.sa_flags & onstack) == 0 {
            sa.sa_flags |= onstack;
            let _ = libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carrier::runtime;

    #[test]
    fn ensure_sigchld_on_altstack_sets_and_preserves_sa_onstack() {
        let rt = runtime();
        ensure_sigchld_on_altstack(rt.handle());

        let has_onstack = || unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            assert_eq!(libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut sa), 0);
            fn as_flags<T>(_: T, flag: T) -> T {
                flag
            }
            (sa.sa_flags & as_flags(sa.sa_flags, libc::SA_ONSTACK as _)) != 0
        };
        assert!(has_onstack(), "SIGCHLD handler must have SA_ONSTACK set");

        // Subsequent Tokio SIGCHLD registrations must reuse signal-hook-registry's slot without
        // clearing SA_ONSTACK.
        rt.block_on(async {
            let _sig = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).unwrap();
        });
        assert!(has_onstack(), "re-registering SignalKind::child must preserve SA_ONSTACK");
    }
}
