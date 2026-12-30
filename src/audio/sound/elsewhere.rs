//! Plays with the system's own player: from a file or, in a browser, from where the host serves it.

use icebow_proto::AudioPace;
use nsh_core::{
    audio::{AudioEvent, PlayerSettings},
    prelude::*,
};

use super::Heard;

/// Where the sound is. A file goes when this is dropped.
pub(crate) struct Clip(String);

#[cfg(target_arch = "wasm32")]
impl Clip {
    pub(super) fn at(address: String) -> Self {
        Self(address)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Clip {
    pub(super) fn keep(bytes: Vec<u8>, folder: &std::path::Path) -> Result<Self, String> {
        use std::sync::{
            Once,
            atomic::{AtomicU64, Ordering},
        };

        static LEFT_OVER: Once = Once::new();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // What was playing when the app was last closed.
        LEFT_OVER.call_once(|| drop(std::fs::remove_dir_all(folder)));
        let kind = icebow_proto::AudioKind::of(&bytes).ok_or("That is no sound.")?;
        let name = format!("{}-{}{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed), kind.ending());
        let file = folder.join(name);
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(&file, bytes))
            .map_err(|why| format!("The device could not keep the sound: {why}"))?;
        Ok(Self(file.to_string_lossy().into_owned()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Plays one clip, until it is dropped.
pub(crate) struct Speaker {
    player: AudioPlayer,
    /// Kept for as long as it is played from.
    _clip: Clip,
}

impl Speaker {
    pub(crate) async fn play(clip: Clip, pace: AudioPace) -> Result<Self, String> {
        let mut settings = PlayerSettings::default();
        settings.volume = pace.volume;
        settings.rate = pace.rate;
        #[cfg(target_os = "ios")]
        be_heard();
        let player = audio_player(&clip.0, settings);
        player.play();
        Ok(Self { player, _clip: clip })
    }

    pub(crate) async fn next(&mut self) -> Heard {
        loop {
            match self.player.next().await {
                Some(AudioEvent::Playing) => return Heard::Playing,
                Some(AudioEvent::Ended) => return Heard::Ended,
                Some(AudioEvent::Paused) => return Heard::Silenced,
                Some(AudioEvent::Failed { message, .. }) => return Heard::Failed(message),
                Some(_) => {}
                None => return Heard::Failed("The device stopped playing the sound.".to_owned()),
            }
        }
    }
}

/// Has what plays be heard with the phone set to silent, along with the music of other apps.
/// Dictation leaves behind the microphone's category, in which nothing is heard.
#[cfg(target_os = "ios")]
fn be_heard() {
    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool},
    };
    use objc2_foundation::{NSError, NSString};

    /// `AVAudioSessionCategoryOptionMixWithOthers`.
    const MIX_WITH_OTHERS: usize = 1;

    let Some(sessions) = AnyClass::get(c"AVAudioSession") else { return };
    // The value of `AVAudioSessionCategoryPlayback`.
    let category = NSString::from_str("AVAudioSessionCategoryPlayback");
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: AVAudioSession's documented API.
    let set: Bool = unsafe {
        let session: Retained<AnyObject> = msg_send![sessions, sharedInstance];
        msg_send![&*session, setCategory: &*category, withOptions: MIX_WITH_OTHERS, error: &mut error]
    };
    if !set.as_bool() {
        log::warn!("the audio session could not be set for playback");
    }
}
