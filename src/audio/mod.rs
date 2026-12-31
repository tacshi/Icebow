//! What this device hears and plays: the person's voice by its microphone, and sounds by its speaker,
//! one of which goes silent for the other.

mod air;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple;
mod microphone;
pub(crate) mod sound;
mod trouble;
pub(crate) mod voice;

#[cfg(test)]
pub(crate) use self::air::ONE_TEST_AT_A_TIME;
pub(crate) use self::trouble::Trouble;

/// How many samples a second all sound that is listened to has, whichever microphone it is from.
pub(crate) const SAMPLE_RATE: u32 = 16_000;

/// Sound as it is heard: mono samples at [`SAMPLE_RATE`], a few at a time.
pub(crate) type Sound = tokio::sync::mpsc::UnboundedReceiver<Vec<f32>>;
