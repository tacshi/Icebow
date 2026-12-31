//! This device's microphone: what it hears, and nothing of what is said there.

#[cfg(target_os = "android")]
pub(super) mod android;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple;
#[cfg(target_os = "windows")]
pub(super) mod windows;

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
};

use tokio::sync::{mpsc::unbounded_channel, oneshot};

#[cfg(target_os = "android")]
use self::android as system;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use self::apple as system;
#[cfg(target_os = "windows")]
use self::windows as system;
use super::{Sound, Trouble};

/// Held by the thread that listens: the next opens the microphone once the one before has let go of it.
static LISTENING: Mutex<()> = Mutex::new(());

/// It is there, and could not be listened to.
const NOT_OPENED: Trouble = Trouble::Known("app.dictation.microphone_not_opened");
#[cfg_attr(any(target_os = "android", target_os = "windows"), allow(dead_code))]
const NONE_HERE: Trouble = Trouble::Known("app.dictation.no_microphone");

/// Whether this device has a microphone to listen to now.
pub(super) fn present() -> bool {
    #[cfg(target_os = "windows")]
    return windows::present();
    #[cfg(not(target_os = "windows"))]
    true
}

/// Asks the person for this device's microphone, unless they have answered before.
pub(super) async fn allowed() -> Result<(), Trouble> {
    system::allowed().await
}

/// A microphone that listens until it is closed or dropped.
pub(super) struct Microphone {
    heard: Sound,
    open: Option<Open>,
}

impl Microphone {
    /// Opens this device's own, once it is [`allowed`].
    pub(super) async fn open() -> Result<Self, Trouble> {
        allowed().await?;
        let (to, heard) = unbounded_channel();
        let (opened, opening) = oneshot::channel();
        let closing = Arc::new(AtomicBool::new(false));
        let closed = Arc::clone(&closing);
        // Opening one can take a while, as with a headset, and reading from one waits for sound.
        let listening = thread::Builder::new()
            .name("icebow-microphone".to_owned())
            .spawn(move || {
                let _one_at_a_time = LISTENING.lock().unwrap_or_else(PoisonError::into_inner);
                if closed.load(Ordering::Acquire) {
                    return;
                }
                match system::Listener::open(to) {
                    Ok(listener) => {
                        let _ = opened.send(Ok(()));
                        listener.listen(&closed);
                    }
                    Err(why) => {
                        let _ = opened.send(Err(why));
                    }
                }
            })
            .map_err(|why| {
                log::warn!("nothing can listen to the microphone: {why}");
                NOT_OPENED
            })?;
        // From here on, so that giving up on it while it opens closes it too.
        let open = Open { closing, thread: listening.thread().clone() };
        opening.await.unwrap_or(Err(NOT_OPENED))?;
        Ok(Self { heard, open: Some(open) })
    }

    /// Another device's, which is opened and closed there.
    pub(super) fn elsewhere(heard: Sound) -> Self {
        Self { heard, open: None }
    }

    /// Waits for the next it hears. `None` once it is closed, or has stopped by itself, and all it
    /// heard has been taken.
    pub(super) async fn next(&mut self) -> Option<Vec<f32>> {
        self.heard.recv().await
    }

    /// Has it hear no more. What it has heard can still be taken.
    pub(super) fn close(&mut self) {
        self.open = None;
    }
}

/// This device's microphone while it listens on a thread of its own.
struct Open {
    closing: Arc<AtomicBool>,
    thread: Thread,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_os = "macos", target_os = "windows")))]
mod system {
    use std::sync::atomic::AtomicBool;

    use tokio::sync::mpsc::UnboundedSender;

    use super::{NONE_HERE, Trouble};

    /// There is none to open.
    pub(super) enum Listener {}

    pub(super) async fn allowed() -> Result<(), Trouble> {
        Err(NONE_HERE)
    }

    impl Listener {
        pub(super) fn open(_: UnboundedSender<Vec<f32>>) -> Result<Self, Trouble> {
            Err(NONE_HERE)
        }

        pub(super) fn listen(self, _: &AtomicBool) {
            match self {}
        }
    }
}
