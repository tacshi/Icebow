//! Whose the air is on this device: a dictation takes it, and what plays goes silent for it, as the
//! microphone would take that for the person's words.

use std::sync::LazyLock;

use tokio::sync::watch;

/// How many dictations go on.
static DICTATIONS: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::Sender::new(0));

/// Monotonic generation bumped by every [`hush`] call so [`hushed`] captures the current generation
/// synchronously when constructed (never missing a `hush()` fired before the future is first polled).
static HUSH: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::Sender::new(0));

/// The air as a dictation has it, until this is dropped.
pub(super) struct Taken(());

impl Drop for Taken {
    fn drop(&mut self) {
        DICTATIONS.send_modify(|dictations| *dictations -= 1);
    }
}

/// Takes the air for a dictation, which [`hush`]es what plays.
pub(super) fn take() -> Taken {
    DICTATIONS.send_modify(|dictations| *dictations += 1);
    hush();
    Taken(())
}

/// Waits until no dictation has the air.
pub(super) async fn free() {
    let _ = DICTATIONS.subscribe().wait_for(|dictations| *dictations == 0).await;
}

/// Has all that plays or waits to play here stop.
pub(crate) fn hush() {
    HUSH.send_modify(|g| *g = g.wrapping_add(1));
}

/// Waits for the next [`hush`], counted from this call (even if `hush()` happens before the
/// returned future is polled).
pub(super) fn hushed() -> impl std::future::Future<Output = ()> + 'static {
    let mut rx = HUSH.subscribe();
    let seen = *rx.borrow_and_update();
    async move {
        let _ = rx.wait_for(|g| *g != seen).await;
    }
}

/// Held by each test that dictates or plays: all of them share the air.
#[cfg(test)]
pub(crate) static ONE_TEST_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
