//! What the app stands on where it runs: threads, files and a process of its own, or a page in a
//! browser, which has none of these. Nothing here knows of the rest of the app.

pub mod files;
pub mod fonts;

/// Whether this is a page in a browser: it can reach nothing of the computer it is shown on but what
/// the person hands it, and leaves nothing there but downloads.
pub const IN_BROWSER: bool = cfg!(target_arch = "wasm32");

/// Runs `session` on a thread where it may wait; none if it was cut short.
#[cfg(not(target_arch = "wasm32"))]
pub async fn off_thread<T: Send + 'static>(session: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    nsh_core::prelude::blocking(session).await.ok()
}

/// Runs `session` at once: a browser gives a page one thread, and nothing given here waits there.
#[cfg(target_arch = "wasm32")]
pub async fn off_thread<T: Send + 'static>(session: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    Some(session())
}
