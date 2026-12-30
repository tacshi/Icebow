//! Plays from memory with Windows' own `MediaPlayer`, which it loads only once there is a sound: some
//! editions of Windows come without media playback.

use std::path::Path;

use icebow_ground::off_thread;
use icebow_proto::{AudioKind, AudioPace};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlayer, MediaPlayerFailedEventArgs},
    },
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    core::{HSTRING, Ref, Result as Done},
};

use super::Heard;

pub(super) struct Clip {
    stream: InMemoryRandomAccessStream,
    media_type: &'static str,
}

impl Clip {
    pub(super) fn keep(bytes: Vec<u8>, _: &Path) -> Result<Self, String> {
        let kind = AudioKind::of(&bytes).ok_or("That is no sound.")?;
        let stream = held(&bytes).map_err(|why| format!("Windows could not take the sound: {}", why.message()))?;
        Ok(Self { stream, media_type: kind.media_type() })
    }
}

fn held(bytes: &[u8]) -> Done<InMemoryRandomAccessStream> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    Ok(stream)
}

/// Plays one clip, until it is dropped.
pub(super) struct Speaker {
    player: MediaPlayer,
    heard: UnboundedReceiver<Heard>,
}

impl Speaker {
    pub(super) async fn play(clip: Clip, pace: AudioPace) -> Result<Self, String> {
        let started = off_thread(move || start(&clip, pace)).await;
        started
            .ok_or("Starting the sound was cut short.")?
            .map_err(|why| format!("Windows could not play the sound: {}", why.message()))
    }

    pub(super) async fn next(&mut self) -> Heard {
        self.heard.recv().await.unwrap_or_else(|| Heard::Failed("Windows stopped playing the sound.".to_owned()))
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.player.Close();
    }
}

fn start(clip: &Clip, pace: AudioPace) -> Done<Speaker> {
    let (tell, heard) = unbounded_channel();
    let speaker = Speaker { player: MediaPlayer::new()?, heard };
    let player = &speaker.player;
    // The keyboard's media keys stay with the person's music.
    player.CommandManager()?.SetIsEnabled(false)?;
    player.SetVolume(pace.volume.into())?;
    let session = player.PlaybackSession()?;
    let opened = tell.clone();
    player.MediaOpened(&TypedEventHandler::new(move |_, _| {
        // Before it is open, a rate is forgotten.
        session.SetPlaybackRate(pace.rate.into())?;
        let _ = opened.send(Heard::Playing);
        Ok(())
    }))?;
    let ended = tell.clone();
    player.MediaEnded(&TypedEventHandler::new(move |_, _| {
        let _ = ended.send(Heard::Ended);
        Ok(())
    }))?;
    player.MediaFailed(&TypedEventHandler::new(move |_, failed: Ref<MediaPlayerFailedEventArgs>| {
        let why = failed.ok()?.ExtendedErrorCode()?;
        let _ = tell.send(Heard::Failed(format!("Windows could not play the sound: {} ({why})", why.message())));
        Ok(())
    }))?;
    player.SetSource(&MediaSource::CreateFromStream(&clip.stream, &HSTRING::from(clip.media_type))?)?;
    player.Play()?;
    Ok(speaker)
}
