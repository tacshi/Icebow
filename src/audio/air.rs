//! Whose the air is on this device: a dictation takes it, and what plays goes silent for it, as the
//! microphone would take that for the person's words.

use std::sync::LazyLock;

use tokio::sync::{Notify, futures::Notified, watch};

/// How many dictations go on.
static DICTATIONS: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::Sender::new(0));

static HUSH: Notify = Notify::const_new();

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
    HUSH.notify_waiters();
}

/// Waits for the next [`hush`], counted from this call.
pub(super) fn hushed() -> Notified<'static> {
    HUSH.notified()
}

/// Held by each test that dictates or plays: all of them share the air.
#[cfg(test)]
pub(crate) static ONE_TEST_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
