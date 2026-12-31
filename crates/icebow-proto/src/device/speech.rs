//! Speech that the recognizer of a plugin (`"inject": ["speech"]`) turns into text for an app, which
//! sends it as mono samples of 16 bits, low byte first, [`SPEECH_RATE`] of them a second.

use serde::{Deserialize, Serialize};

/// How many samples of speech make one second.
pub const SPEECH_RATE: u32 = 16_000;

/// Something in a plugin that turns speech into text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRecognizer {
    pub id: String,
    pub name: String,
    /// The languages it knows, for the person to read. Empty when it takes any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// Whether its plugin can use the internet, and so could send there what it hears.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub online: bool,
    #[serde(default, skip_serializing_if = "RecognizerState::is_ready")]
    pub state: RecognizerState,
}

/// Whether a recognizer can be used now, as its plugin says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum RecognizerState {
    #[default]
    Ready,
    /// It gets ready by itself, as while it downloads its model.
    Preparing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        percent: Option<u8>,
    },
    Unavailable {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
    },
    #[serde(other)]
    Unknown,
}

impl RecognizerState {
    pub fn is_ready(&self) -> bool {
        *self == Self::Ready
    }
}

/// What the host tells the app of its dictation. Nothing comes after `Final` or `Failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "news", rename_all = "snake_case")]
pub enum SpeechNews {
    /// All that was heard so far, in place of what was told before.
    Partial {
        text: String,
    },
    Final {
        text: String,
    },
    Failed {
        why: String,
    },
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_recognizer_is_ready_unless_it_says_otherwise() {
        let plain: PluginRecognizer = serde_json::from_value(json!({ "id": "large", "name": "Whisper" })).unwrap();
        assert!(plain.state.is_ready() && !plain.online && plain.languages.is_empty());
        assert_eq!(serde_json::to_value(&plain).unwrap(), json!({ "id": "large", "name": "Whisper" }));
        let preparing = PluginRecognizer { state: RecognizerState::Preparing { percent: Some(40) }, ..plain };
        let told = serde_json::to_value(&preparing).unwrap();
        assert_eq!(told["state"], json!({ "is": "preparing", "percent": 40 }));
        assert_eq!(serde_json::from_value::<PluginRecognizer>(told).unwrap(), preparing);
        let newer = serde_json::from_value::<RecognizerState>(json!({ "is": "asleep", "until": 5 })).unwrap();
        assert_eq!(newer, RecognizerState::Unknown);
    }

    #[test]
    fn news_of_a_dictation_names_it() {
        let told = crate::Frame::Speech { dictation: "4".into(), news: SpeechNews::Partial { text: "Hello".into() } };
        let written = serde_json::to_value(&told).unwrap();
        assert_eq!(written, json!({ "frame": "speech", "dictation": "4", "news": "partial", "text": "Hello" }));
        assert_eq!(serde_json::from_value::<crate::Frame>(written).unwrap(), told);
    }
}
