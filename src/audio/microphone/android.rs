//! The microphone of an Android device, by `AudioRecord`.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use nsh::{
    jni::{
        JNIEnv,
        errors::Result as JniResult,
        objects::{GlobalRef, JShortArray, JValue},
    },
    permissions::{self, Permission},
};
use tokio::sync::mpsc::UnboundedSender;

use super::NOT_OPENED;
use crate::audio::{SAMPLE_RATE, Trouble};

const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";

// `MediaRecorder.AudioSource`, `AudioFormat` and `AudioRecord`
const VOICE_RECOGNITION: i32 = 6;
const CHANNEL_IN_MONO: i32 = 16;
const ENCODING_PCM_16BIT: i32 = 2;
const RECORDING: i32 = 3;

/// A twentieth of a second, which each read waits for.
const PIECE: usize = SAMPLE_RATE as usize / 20;

/// How long it may give nothing, as it does for a moment while Android goes over to another microphone.
const MAY_BE_SILENT: Duration = Duration::from_secs(2);
const READS_AGAIN_AFTER: Duration = Duration::from_millis(20);

pub(in crate::audio) const NOT_ALLOWED: Trouble = Trouble::Known("app.dictation.allow_microphone_android");

/// Asks the person for the microphone, unless they have answered before.
pub(super) async fn allowed() -> Result<(), Trouble> {
    let allowed = match permissions::state(RECORD_AUDIO) {
        Ok(Permission::Default) => {
            matches!(permissions::request(&[RECORD_AUDIO]).await.as_deref(), Ok([Permission::Granted]))
        }
        state => matches!(state, Ok(Permission::Granted)),
    };
    if !allowed {
        return Err(NOT_ALLOWED);
    }
    Ok(())
}

/// The microphone while it is listened to, on one thread.
pub(super) struct Listener {
    record: GlobalRef,
    /// What Java writes each piece into.
    piece: GlobalRef,
    to: UnboundedSender<Vec<f32>>,
}

impl Listener {
    pub(super) fn open(to: UnboundedSender<Vec<f32>>) -> Result<Self, Trouble> {
        let opened = with_env(|env| {
            let format = [SAMPLE_RATE as i32, CHANNEL_IN_MONO, ENCODING_PCM_16BIT].map(JValue::Int);
            let least =
                env.call_static_method("android/media/AudioRecord", "getMinBufferSize", "(III)I", &format)?.i()?;
            // Bytes, with room for some pieces that are read late.
            let room = least.max((PIECE * size_of::<i16>() * 8) as i32);
            let [rate, channel, encoding] = format;
            let record = env.new_object(
                "android/media/AudioRecord",
                "(IIIII)V",
                &[JValue::Int(VOICE_RECOGNITION), rate, channel, encoding, JValue::Int(room)],
            )?;
            let piece = env.new_short_array(PIECE as i32)?;
            Ok((env.new_global_ref(&record)?, env.new_global_ref(&piece)?))
        });
        let (record, piece) = opened.map_err(|why| could_not_open(&why.to_string()))?;
        // Closes it again if it does not start.
        let listener = Self { record, piece, to };
        let state = with_env(|env| {
            env.call_method(&listener.record, "startRecording", "()V", &[])?;
            env.call_method(&listener.record, "getRecordingState", "()I", &[])?.i()
        });
        match state {
            Ok(RECORDING) => Ok(listener),
            Ok(state) => Err(could_not_open(&format!("its state is {state}"))),
            Err(why) => Err(could_not_open(&why.to_string())),
        }
    }

    pub(super) fn listen(self, closing: &AtomicBool) {
        let mut heard = Instant::now();
        while !closing.load(Ordering::Acquire) {
            match self.read() {
                Ok(Ok(samples)) if !samples.is_empty() => {
                    heard = Instant::now();
                    if self.to.send(samples).is_err() {
                        return;
                    }
                }
                Ok(Ok(_)) if heard.elapsed() < MAY_BE_SILENT => thread::sleep(READS_AGAIN_AFTER),
                stopped => {
                    log::warn!("the microphone stopped: {:?}", stopped.map(|read| read.map(drop)));
                    return;
                }
            }
        }
    }

    /// The next piece, or the error code that Android gives in its place.
    fn read(&self) -> JniResult<Result<Vec<f32>, i32>> {
        with_env(|env| {
            let piece = env.new_local_ref(&self.piece)?;
            let piece = env.auto_local(JShortArray::from(piece));
            let whole = [JValue::Object(&piece), JValue::Int(0), JValue::Int(PIECE as i32)];
            let read = env.call_method(&self.record, "read", "([SII)I", &whole)?.i()?;
            let Ok(length) = usize::try_from(read) else { return Ok(Err(read)) };
            let mut samples = vec![0_i16; length];
            env.get_short_array_region(&piece, 0, &mut samples)?;
            Ok(Ok(samples.into_iter().map(|sample| f32::from(sample) / f32::from(i16::MAX)).collect()))
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // One that never started can't be stopped, and is let go of all the same.
        for last in ["stop", "release"] {
            let _ = with_env(|env| env.call_method(&self.record, last, "()V", &[]).map(drop));
        }
    }
}

/// Calls Java, and leaves no exception behind.
fn with_env<T>(call: impl FnOnce(&mut JNIEnv<'_>) -> JniResult<T>) -> JniResult<T> {
    nsh::with_env(|env| {
        let called = call(env);
        if called.is_err() {
            let _ = env.exception_clear();
        }
        called
    })
}

fn could_not_open(why: &str) -> Trouble {
    log::warn!("the microphone could not be opened: {why}");
    NOT_OPENED
}
