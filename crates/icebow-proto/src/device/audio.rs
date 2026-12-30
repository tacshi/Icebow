//! Sound that a plugin plays (`"inject": ["audio"]`) on the one app the person uses.

use serde::{Deserialize, Serialize};

/// The most the file of one sound may hold.
pub const MAX_AUDIO_BYTES: usize = 16 * 1024 * 1024;

/// What a file of sound is, as its first bytes tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioKind {
    Aac,
    Flac,
    M4a,
    Mp3,
    Ogg,
    Wav,
}

impl AudioKind {
    pub fn of(bytes: &[u8]) -> Option<Self> {
        let at = |offset: usize, magic: &[u8]| bytes.get(offset..offset + magic.len()) == Some(magic);
        if at(0, b"RIFF") && at(8, b"WAVE") {
            return Some(Self::Wav);
        }
        if at(0, b"fLaC") {
            return Some(Self::Flac);
        }
        if at(0, b"OggS") {
            return Some(Self::Ogg);
        }
        if at(4, b"ftyp") {
            return Some(Self::M4a);
        }
        if at(0, b"ID3") {
            return Some(Self::Mp3);
        }
        // The first two bytes of an MPEG frame, whose layer is 0 in AAC alone.
        match bytes {
            [0xFF, second, ..] if second & 0xF6 == 0xF0 => Some(Self::Aac),
            [0xFF, second, ..] if second & 0xE0 == 0xE0 && second & 0x06 != 0 => Some(Self::Mp3),
            _ => None,
        }
    }

    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Aac => "audio/aac",
            Self::Flac => "audio/flac",
            Self::M4a => "audio/mp4",
            Self::Mp3 => "audio/mpeg",
            Self::Ogg => "audio/ogg",
            Self::Wav => "audio/wav",
        }
    }

    /// What the name of such a file ends in, dot and all.
    pub const fn ending(self) -> &'static str {
        match self {
            Self::Aac => ".aac",
            Self::Flac => ".flac",
            Self::M4a => ".m4a",
            Self::Mp3 => ".mp3",
            Self::Ogg => ".ogg",
            Self::Wav => ".wav",
        }
    }
}

fn whole() -> f32 {
    1.0
}

/// How loud and how fast a sound plays.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioPace {
    /// From 0 to 1.
    #[serde(default = "whole")]
    pub volume: f32,
    /// From half to twice as fast.
    #[serde(default = "whole")]
    pub rate: f32,
}

/// Neither is ever a NaN: JSON writes none.
impl Eq for AudioPace {}

impl Default for AudioPace {
    fn default() -> Self {
        Self { volume: whole(), rate: whole() }
    }
}

impl AudioPace {
    pub fn sanitized(self) -> Self {
        let within = |given: f32, least: f32, most: f32| if given.is_finite() { given.clamp(least, most) } else { 1.0 };
        Self { volume: within(self.volume, 0.0, 1.0), rate: within(self.rate, 0.5, 2.0) }
    }
}

/// What the host tells the app that plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PluginAudioCommand {
    Play {
        /// What the app calls it in `Call::AudioHeard`.
        play: String,
        /// What the plugin is called.
        by: String,
        /// What the person is told is playing, when the plugin says.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// Where the app gets it. Empty when it cannot be reached from the app's device.
        from: String,
        #[serde(flatten)]
        pace: AudioPace,
        /// After what plays and waits there already, in place of instead of it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queue: bool,
    },
    Stop {
        plays: Vec<String>,
    },
    #[serde(other)]
    Unknown,
}

/// How far a sound has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioState {
    /// On its way to the app, or behind another one there.
    #[default]
    Waiting,
    Playing,
    /// Played to its end.
    Ended,
    /// By the person, by the plugin, or for another sound.
    Stopped,
    Failed,
    #[serde(other)]
    Unknown,
}

impl AudioState {
    /// Whether nothing more is heard of it.
    pub const fn is_over(self) -> bool {
        matches!(self, Self::Ended | Self::Stopped | Self::Failed)
    }
}

/// One sound a plugin plays, as `audio.play` and `audio.status` tell the plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPlay {
    pub play_id: String,
    /// What the device it plays on is called.
    pub device: String,
    pub state: AudioState,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_is_known_by_its_first_bytes() {
        let wav = [b"RIFF".as_slice(), &[0; 4], b"WAVEfmt "].concat();
        assert_eq!(AudioKind::of(&wav), Some(AudioKind::Wav));
        assert_eq!(AudioKind::of(b"ID3\x04\0\0"), Some(AudioKind::Mp3));
        assert_eq!(AudioKind::of(&[0xFF, 0xFB, 0x90, 0]), Some(AudioKind::Mp3));
        assert_eq!(AudioKind::of(&[0xFF, 0xF1, 0x50, 0x80]), Some(AudioKind::Aac));
        assert_eq!(AudioKind::of(b"\0\0\0\x20ftypM4A "), Some(AudioKind::M4a));
        assert_eq!(AudioKind::of(b"OggS\0"), Some(AudioKind::Ogg));
        assert_eq!(AudioKind::of(b"fLaC\0"), Some(AudioKind::Flac));
        for other in [b"".as_slice(), b"RIFF", b"-----BEGIN OPENSSH PRIVATE KEY-----", &[0xFF], &[0xFF, 0xD8, 0xFF]] {
            assert_eq!(AudioKind::of(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_play_says_only_what_is_out_of_the_ordinary_and_keeps_within_bounds() {
        let play = PluginAudioCommand::Play {
            play: "play-1".into(),
            by: "Reader".into(),
            title: String::new(),
            from: "http://127.0.0.1:4000/get/key/play-1".into(),
            pace: AudioPace::default(),
            queue: false,
        };
        let told = serde_json::to_value(&play).unwrap();
        assert_eq!((told["action"].as_str(), told["volume"].as_f64()), (Some("play"), Some(1.0)));
        assert!(told.get("title").is_none() && told.get("queue").is_none());
        assert_eq!(serde_json::from_value::<PluginAudioCommand>(told).unwrap(), play);
        let newer = serde_json::from_str::<PluginAudioCommand>(r#"{ "action": "duck", "by": 0.5 }"#).unwrap();
        assert_eq!(newer, PluginAudioCommand::Unknown);

        let wild = AudioPace { volume: 7.0, rate: f32::NAN }.sanitized();
        assert_eq!(wild, AudioPace { volume: 1.0, rate: 1.0 });
        assert_eq!(AudioPace { volume: -1.0, rate: 0.1 }.sanitized(), AudioPace { volume: 0.0, rate: 0.5 });
    }
}
