//! A plugin's sound, fetched from its host and played on this device.

#[cfg(not(target_os = "windows"))]
mod elsewhere;
#[cfg(target_os = "windows")]
mod windows;

use std::path::PathBuf;

use tokio::sync::{Notify, futures::Notified};

#[cfg(not(target_os = "windows"))]
use self::elsewhere as system;
#[cfg(target_os = "windows")]
use self::windows as system;

pub(crate) use system::{Clip, Speaker};

/// How far a [`Speaker`] has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Playing,
    Ended,
    /// The device stopped it by itself, as phones do when the headphones are unplugged or a call
    /// comes in: nothing should go on to the speaker then.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    Silenced,
    Failed(String),
}

static HUSH: Notify = Notify::const_new();

/// Has all that plays or waits to play here stop.
pub(crate) fn hush() {
    HUSH.notify_waiters();
}

/// Waits for the next [`hush`], counted from this call.
pub(crate) fn hushed() -> Notified<'static> {
    HUSH.notified()
}

/// Gets the sound served at `from`. What is played from a file is kept in `folder` until its
/// [`Clip`] is dropped.
pub(crate) async fn fetch(from: String, folder: PathBuf) -> Result<Clip, String> {
    if from.is_empty() {
        return Err("The device cannot reach the computer the plugin runs on for its sound.".to_owned());
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = folder;
        Ok(Clip::at(from))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let fetched = icebow_ground::off_thread(move || {
            let bytes = icebow_client::fetch_bytes(&from, icebow_proto::MAX_AUDIO_BYTES)
                .map_err(|_| "The sound could not be fetched from the computer the plugin runs on.".to_owned())?;
            Clip::keep(bytes, &folder)
        });
        fetched.await.unwrap_or_else(|| Err("Fetching the sound was cut short.".to_owned()))
    }
}
