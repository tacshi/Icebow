//! A plugin's sound, fetched from its host and played on this device.

#[cfg(not(target_os = "windows"))]
mod elsewhere;
#[cfg(target_os = "windows")]
mod windows;

use std::path::PathBuf;

use icebow_proto::{AudioPace, AudioState};

#[cfg(not(target_os = "windows"))]
use self::elsewhere as system;
#[cfg(target_os = "windows")]
use self::windows as system;
use super::air;
pub(crate) use super::air::hush;

use system::{Clip, Speaker};

/// How far a [`Speaker`] has come.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Playing,
    Ended,
    /// The device stopped it by itself, as phones do when the headphones are unplugged or a call
    /// comes in: nothing should go on to the speaker then.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    Silenced,
    Failed(String),
}

/// Plays the sound served at `from`, and gives how it ended. It is fetched at once, and starts when
/// `floor` is there and nobody dictates here. `meanwhile` goes on from its start to its end at most.
/// It stops at the next [`hush`] counted from this call, and when dropped. What it is played from may
/// be kept in `folder` until then.
pub(crate) fn play(
    from: String,
    folder: PathBuf,
    pace: AudioPace,
    floor: impl Future<Output = ()>,
    meanwhile: impl Future<Output = ()>,
) -> impl Future<Output = Result<AudioState, String>> {
    let hushed = air::hushed();
    let played = async move {
        let clip = fetch(from, folder).await?;
        floor.await;
        air::free().await;
        follow(Speaker::play(clip, pace).await?, meanwhile).await
    };
    async move {
        tokio::select! {
            biased;
            () = hushed => Ok(AudioState::Stopped),
            played = played => played,
        }
    }
}

async fn follow(mut speaker: Speaker, meanwhile: impl Future<Output = ()>) -> Result<AudioState, String> {
    let mut meanwhile = std::pin::pin!(meanwhile);
    let (mut started, mut done) = (false, false);
    loop {
        let heard = tokio::select! {
            biased;
            () = &mut meanwhile, if started && !done => {
                done = true;
                continue;
            }
            heard = speaker.next() => heard,
        };
        match heard {
            Heard::Playing => started = true,
            Heard::Ended => return Ok(AudioState::Ended),
            Heard::Silenced => {
                hush();
                return Ok(AudioState::Stopped);
            }
            Heard::Failed(why) => return Err(why),
        }
    }
}

/// Gets the sound served at `from`. What is played from a file is kept in `folder` until its
/// [`Clip`] is dropped.
async fn fetch(from: String, folder: PathBuf) -> Result<Clip, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn play_observes_hush_called_before_first_poll() {
        let _guard = air::ONE_TEST_AT_A_TIME.lock().await;
        let folder = std::env::temp_dir().join(format!("icebow-sound-hush-{}", std::process::id()));
        let fut = play(
            String::new(),
            folder,
            AudioPace::default(),
            std::future::pending::<()>(),
            std::future::pending::<()>(),
        );
        // Call `hush()` BEFORE the returned future is ever polled.
        air::hush();
        let outcome = tokio::time::timeout(std::time::Duration::from_millis(200), fut)
            .await
            .expect("play must resolve immediately when hushed before first poll");
        assert_eq!(outcome, Ok(AudioState::Stopped));
    }
}
