//! Sound as `AVFAudio` holds it, for the microphone and for `Speech`: mono samples at
//! [`SAMPLE_RATE`] in an `AVAudioPCMBuffer`.

use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSError, NSString};

use super::SAMPLE_RATE;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {}

/// The `AVAudioFormat` of all buffers made here.
pub(super) fn format() -> Option<Retained<AnyObject>> {
    let format = AnyClass::get(c"AVAudioFormat")?;
    unsafe {
        let new: Allocated<AnyObject> = msg_send![format, alloc];
        msg_send![new, initStandardFormatWithSampleRate: f64::from(SAMPLE_RATE), channels: 1_u32]
    }
}

/// An empty buffer with room for `frames` samples.
pub(super) fn buffer(frames: u32) -> Option<Retained<AnyObject>> {
    let buffer = AnyClass::get(c"AVAudioPCMBuffer")?;
    let format = format()?;
    unsafe {
        let new: Allocated<AnyObject> = msg_send![buffer, alloc];
        msg_send![new, initWithPCMFormat: &*format, frameCapacity: frames]
    }
}

/// A buffer of `samples`.
pub(super) fn buffer_of(samples: &[f32]) -> Option<Retained<AnyObject>> {
    let frames = u32::try_from(samples.len()).ok()?;
    let buffer = buffer(frames)?;
    unsafe {
        let _: () = msg_send![&*buffer, setFrameLength: frames];
        let into = channel(&buffer)?;
        std::ptr::copy_nonoverlapping(samples.as_ptr(), into, samples.len());
    }
    Some(buffer)
}

/// The samples in a buffer made here.
pub(super) fn samples_in(buffer: &AnyObject) -> Vec<f32> {
    let frames: u32 = unsafe { msg_send![buffer, frameLength] };
    channel(buffer).map_or_else(Vec::new, |from| unsafe { std::slice::from_raw_parts(from, frames as usize) }.to_vec())
}

fn channel(buffer: &AnyObject) -> Option<*mut f32> {
    let channels: *const *mut f32 = unsafe { msg_send![buffer, floatChannelData] };
    if channels.is_null() {
        return None;
    }
    let first = unsafe { *channels };
    (!first.is_null()).then_some(first)
}

/// What `error` says, if anything.
pub(super) fn said_by(error: *mut NSError) -> Option<String> {
    if error.is_null() {
        return None;
    }
    let said: Retained<NSString> = unsafe { msg_send![error, localizedDescription] };
    let said = said.to_string();
    (!said.trim().is_empty()).then_some(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_gives_back_the_samples_it_was_made_of() {
        let samples = [0.0, 0.25, -0.5, 1.0];
        let buffer = buffer_of(&samples).expect("AVFAudio makes a buffer");
        assert_eq!(samples_in(&buffer), samples);
    }
}
