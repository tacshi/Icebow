//! Native iOS speech-to-text dictation using `AVAudioSession`, `AVAudioEngine`, and
//! `SFSpeechRecognizer` (`Speech.framework` + `AVFAudio.framework`).

use std::{
    cell::RefCell,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSError, NSString};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::Event;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioSessionCategoryRecord: *const AnyObject;
    static AVAudioSessionModeMeasurement: *const AnyObject;
}

#[link(name = "Speech", kind = "framework")]
unsafe extern "C" {}

// SFSpeechRecognizerAuthorizationStatus
const SPEECH_NOT_DETERMINED: isize = 0;
const SPEECH_AUTHORIZED: isize = 3;

// AVAudioApplicationRecordPermission / AVAudioSessionRecordPermission FourCC values
const RECORD_UNDETERMINED: usize = u32::from_be_bytes(*b"undt") as usize;
const RECORD_GRANTED: usize = u32::from_be_bytes(*b"grnt") as usize;

// AVAudioSessionCategoryOptions (valid with AVAudioSessionCategoryRecord)
const OPTION_ALLOW_BLUETOOTH_HFP: usize = 0x4;

// AVAudioSessionSetActiveOptions
const NOTIFY_OTHERS_ON_DEACTIVATION: usize = 1;

const LEVEL_INTERVAL_MS: u64 = 50;

static GENERATION: AtomicU64 = AtomicU64::new(0);

struct Active {
    generation: u64,
    _recognizer: Retained<AnyObject>,
    engine: Retained<AnyObject>,
    request: Retained<AnyObject>,
    task: Retained<AnyObject>,
    tx: UnboundedSender<Event>,
    finishing: Arc<AtomicBool>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

pub(super) fn start() -> Result<UnboundedReceiver<Event>, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    DispatchQueue::main().exec_async(move || {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        stop_on_main(false);
        check_speech_permission(generation, tx);
    });
    Ok(rx)
}

pub(super) fn stop() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    DispatchQueue::main().exec_async(|| {
        stop_on_main(true);
    });
}

fn check_speech_permission(generation: u64, tx: UnboundedSender<Event>) {
    let Some(recognizer_cls) = AnyClass::get(c"SFSpeechRecognizer") else {
        let _ = tx.send(Event::Error("Speech recognition is not available on this device.".to_owned()));
        return;
    };
    let status: isize = unsafe { msg_send![recognizer_cls, authorizationStatus] };
    match status {
        SPEECH_AUTHORIZED => check_mic_permission(generation, tx),
        SPEECH_NOT_DETERMINED => {
            let tx_cb = Arc::new(tx);
            let block = RcBlock::new(move |next: isize| {
                let tx_cb = Arc::clone(&tx_cb);
                DispatchQueue::main().exec_async(move || {
                    if GENERATION.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    if next == SPEECH_AUTHORIZED {
                        check_mic_permission(generation, (*tx_cb).clone());
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Speech Recognition in iOS Settings to dictate into the Line.".to_owned(),
                        ));
                    }
                });
            });
            unsafe {
                let _: () = msg_send![recognizer_cls, requestAuthorization: &*block];
            }
        }
        _ => {
            let _ =
                tx.send(Event::Error("Allow Speech Recognition in iOS Settings to dictate into the Line.".to_owned()));
        }
    }
}

fn check_mic_permission(generation: u64, tx: UnboundedSender<Event>) {
    let Some(session_cls) = AnyClass::get(c"AVAudioSession") else {
        let _ = tx.send(Event::Error("Audio input is not available on this device.".to_owned()));
        return;
    };
    let session: Option<Retained<AnyObject>> = unsafe { msg_send![session_cls, sharedInstance] };
    let Some(session) = session else {
        let _ = tx.send(Event::Error("Audio session could not be opened.".to_owned()));
        return;
    };
    let permission = current_record_permission(&session);
    match permission {
        RECORD_GRANTED => {
            if let Err(why) = begin_recording(generation, &session, tx.clone()) {
                let _ = tx.send(Event::Error(why));
            }
        }
        RECORD_UNDETERMINED => {
            let tx_cb = Arc::new(tx);
            let block = RcBlock::new(move |granted: Bool| {
                let tx_cb = Arc::clone(&tx_cb);
                DispatchQueue::main().exec_async(move || {
                    if GENERATION.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    if granted.as_bool() {
                        let Some(session_cls) = AnyClass::get(c"AVAudioSession") else {
                            let _ = tx_cb.send(Event::Error("Audio input is not available.".to_owned()));
                            return;
                        };
                        let session: Option<Retained<AnyObject>> = unsafe { msg_send![session_cls, sharedInstance] };
                        if let Some(session) = session {
                            if let Err(why) = begin_recording(generation, &session, (*tx_cb).clone()) {
                                let _ = tx_cb.send(Event::Error(why));
                            }
                        } else {
                            let _ = tx_cb.send(Event::Error("Audio session could not be opened.".to_owned()));
                        }
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Microphone access in iOS Settings to dictate into the Line.".to_owned(),
                        ));
                    }
                });
            });
            request_record_permission(&session, &block);
        }
        _ => {
            let _ =
                tx.send(Event::Error("Allow Microphone access in iOS Settings to dictate into the Line.".to_owned()));
        }
    }
}

fn current_record_permission(session: &AnyObject) -> usize {
    if let Some(app_cls) = AnyClass::get(c"AVAudioApplication") {
        let app: Option<Retained<AnyObject>> = unsafe { msg_send![app_cls, sharedInstance] };
        if let Some(app) = app {
            let raw: isize = unsafe { msg_send![&*app, recordPermission] };
            return raw as usize;
        }
    }
    unsafe { msg_send![session, recordPermission] }
}

fn request_record_permission(session: &AnyObject, block: &block2::Block<dyn Fn(Bool)>) {
    if let Some(app_cls) = AnyClass::get(c"AVAudioApplication") {
        unsafe {
            let _: () = msg_send![app_cls, requestRecordPermissionWithCompletionHandler: block];
        }
    } else {
        unsafe {
            let _: () = msg_send![session, requestRecordPermission: block];
        }
    }
}

fn begin_recording(generation: u64, session: &AnyObject, tx: UnboundedSender<Event>) -> Result<(), String> {
    let mut err: *mut NSError = std::ptr::null_mut();
    let category = unsafe { AVAudioSessionCategoryRecord };
    let mode = unsafe { AVAudioSessionModeMeasurement };
    let configured: Bool = unsafe {
        msg_send![
            session,
            setCategory: category,
            mode: mode,
            options: OPTION_ALLOW_BLUETOOTH_HFP,
            error: &mut err
        ]
    };
    if !configured.as_bool() {
        return Err(error_message(err, "Could not configure the microphone."));
    }
    err = std::ptr::null_mut();
    let active: Bool = unsafe { msg_send![session, setActive: Bool::YES, withOptions: 0_usize, error: &mut err] };
    if !active.as_bool() {
        return Err(error_message(err, "Could not activate the microphone."));
    }
    struct SessionGuard<'a>(&'a AnyObject, bool);
    impl Drop for SessionGuard<'_> {
        fn drop(&mut self) {
            if self.1 {
                deactivate_session(self.0);
            }
        }
    }
    let mut session_guard = SessionGuard(session, true);

    let recognizer_cls = AnyClass::get(c"SFSpeechRecognizer").ok_or("Speech recognition is unavailable.")?;
    let recognizer: Option<Retained<AnyObject>> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![recognizer_cls, alloc];
        msg_send![alloc, init]
    };
    let recognizer = recognizer.ok_or("Speech recognition is not available for your current language.")?;
    let available: Bool = unsafe { msg_send![&*recognizer, isAvailable] };
    if !available.as_bool() {
        return Err("Speech recognition is currently unavailable.".to_owned());
    }

    let request_cls =
        AnyClass::get(c"SFSpeechAudioBufferRecognitionRequest").ok_or("Speech recognition request is unavailable.")?;
    let request: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![request_cls, alloc];
        let init: Option<Retained<AnyObject>> = msg_send![alloc, init];
        init.ok_or("Could not create a speech recognition request.")?
    };
    unsafe {
        let _: () = msg_send![&*request, setShouldReportPartialResults: Bool::YES];
    }

    let engine_cls = AnyClass::get(c"AVAudioEngine").ok_or("AVAudioEngine is unavailable.")?;
    let engine: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![engine_cls, alloc];
        let init: Option<Retained<AnyObject>> = msg_send![alloc, init];
        init.ok_or("Could not start the audio engine.")?
    };

    let input_node: Option<Retained<AnyObject>> = unsafe { msg_send![&*engine, inputNode] };
    let Some(input_node) = input_node else {
        return Err("No microphone input is available on this device.".to_owned());
    };
    let input_format: Option<Retained<AnyObject>> = unsafe { msg_send![&*input_node, inputFormatForBus: 0_usize] };
    let output_format: Option<Retained<AnyObject>> = unsafe { msg_send![&*input_node, outputFormatForBus: 0_usize] };
    let (Some(input_format), Some(output_format)) = (input_format, output_format) else {
        return Err("No microphone audio format is available.".to_owned());
    };
    let in_rate: f64 = unsafe { msg_send![&*input_format, sampleRate] };
    let in_channels: u32 = unsafe { msg_send![&*input_format, channelCount] };
    let out_rate: f64 = unsafe { msg_send![&*output_format, sampleRate] };
    let out_channels: u32 = unsafe { msg_send![&*output_format, channelCount] };
    if in_rate <= 0.0 || in_channels == 0 || out_rate <= 0.0 || out_channels == 0 {
        return Err("No microphone is available on this device.".to_owned());
    }
    if (in_rate - out_rate).abs() > 0.5 {
        return Err("Microphone audio route is switching sample rates; try again.".to_owned());
    }

    // Install audio tap forwarding PCM buffers to the speech request and emitting live mic levels.
    let tap_request = request.clone();
    let tx_level = tx.clone();
    let last_level_ms = Arc::new(AtomicU64::new(0));
    let tap_block = RcBlock::new(move |buffer: *mut AnyObject, _when: *mut AnyObject| {
        if !buffer.is_null() {
            unsafe {
                let _: () = msg_send![&*tap_request, appendAudioPCMBuffer: buffer];
            }
            let now_ms = monotonic_millis();
            let prev_ms = last_level_ms.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev_ms) >= LEVEL_INTERVAL_MS
                && last_level_ms.compare_exchange(prev_ms, now_ms, Ordering::Relaxed, Ordering::Relaxed).is_ok()
            {
                let level = buffer_level(buffer);
                let _ = tx_level.send(Event::Level(level));
            }
        }
    });
    unsafe {
        let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
        let _: () = msg_send![
            &*input_node,
            installTapOnBus: 0_usize,
            bufferSize: 1024_u32,
            format: Some(&*output_format),
            block: &*tap_block
        ];
    }

    // Start recognition task.
    let tx_task = tx.clone();
    let result_block = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        let result_null = result.is_null();
        let error_null = error.is_null();
        let (is_final, text) = if !result_null {
            unsafe {
                let is_final: Bool = msg_send![result, isFinal];
                let best: Option<Retained<AnyObject>> = msg_send![result, bestTranscription];
                let text = best.and_then(|t| {
                    let s: Option<Retained<NSString>> = msg_send![&*t, formattedString];
                    s.map(|ns| ns.to_string())
                });
                (is_final.as_bool(), text)
            }
        } else {
            (false, None)
        };
        let err_msg = (!error_null).then(|| error_message(error, "Speech recognition stopped."));
        let tx_main = tx_task.clone();
        DispatchQueue::main().exec_async(move || {
            let (is_current, is_finishing) = ACTIVE.with_borrow(|active| {
                active
                    .as_ref()
                    .filter(|a| a.generation == generation)
                    .map_or((false, false), |a| (true, a.finishing.load(Ordering::Acquire)))
            });
            if is_final {
                if let Some(text) = text {
                    let _ = tx_main.send(Event::Final(text));
                }
                if is_current {
                    stop_on_main(false);
                }
                let _ = tx_main.send(Event::Stopped);
                return;
            }
            if let Some(text) = text
                && is_current
            {
                let _ = tx_main.send(Event::Partial(text));
            }
            if let Some(msg) = err_msg
                && is_current
            {
                let _ = tx_main.send(Event::Error(msg));
                stop_on_main(false);
                return;
            }
            if result_null && error_null && is_current && is_finishing {
                stop_on_main(false);
                let _ = tx_main.send(Event::Stopped);
            }
        });
    });

    let task: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*recognizer,
            recognitionTaskWithRequest: &*request,
            resultHandler: &*result_block
        ]
    };
    let Some(task) = task else {
        unsafe {
            let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
        }
        return Err("Could not start speech recognition.".to_owned());
    };

    unsafe {
        let _: () = msg_send![&*engine, prepare];
    }
    err = std::ptr::null_mut();
    let started: Bool = unsafe { msg_send![&*engine, startAndReturnError: &mut err] };
    if !started.as_bool() {
        unsafe {
            let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
            let _: () = msg_send![&*task, cancel];
        }
        return Err(error_message(err, "Could not start listening from the microphone."));
    }

    session_guard.1 = false;
    let _ = tx.send(Event::Started);
    ACTIVE.with_borrow_mut(|slot| {
        *slot = Some(Active {
            generation,
            _recognizer: recognizer,
            engine,
            request,
            task,
            tx,
            finishing: Arc::new(AtomicBool::new(false)),
        });
    });
    Ok(())
}

fn monotonic_millis() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Normalized 0.0..=1.0 speech level from an `AVAudioPCMBuffer`'s first float channel.
fn buffer_level(buffer: *mut AnyObject) -> f32 {
    let frame_len: u32 = unsafe { msg_send![buffer, frameLength] };
    if frame_len == 0 {
        return 0.0;
    }
    let channel_data: *const *const f32 = unsafe { msg_send![buffer, floatChannelData] };
    if channel_data.is_null() {
        return 0.0;
    }
    let samples_ptr = unsafe { *channel_data };
    if samples_ptr.is_null() {
        return 0.0;
    }
    let samples = unsafe { std::slice::from_raw_parts(samples_ptr, frame_len as usize) };
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    let rms = (sum_sq / samples.len() as f32).sqrt();
    let db = 20.0 * rms.max(1e-5).log10();
    ((db + 50.0) / 40.0).clamp(0.0, 1.0)
}

fn stop_on_main(notify: bool) {
    let active = ACTIVE.with_borrow_mut(Option::take);
    let Some(active) = active else { return };
    active.finishing.store(true, Ordering::Release);
    unsafe {
        let input_node: Option<Retained<AnyObject>> = msg_send![&*active.engine, inputNode];
        if let Some(node) = input_node {
            let _: () = msg_send![&*node, removeTapOnBus: 0_usize];
        }
        let _: () = msg_send![&*active.engine, stop];
        let _: () = msg_send![&*active.request, endAudio];
        let _: () = msg_send![&*active.task, finish];
    }
    if let Some(session_cls) = AnyClass::get(c"AVAudioSession") {
        let session: Option<Retained<AnyObject>> = unsafe { msg_send![session_cls, sharedInstance] };
        if let Some(session) = session {
            deactivate_session(&session);
        }
    }
    if notify {
        let _ = active.tx.send(Event::Stopped);
    }
}

fn deactivate_session(session: &AnyObject) {
    let mut err: *mut NSError = std::ptr::null_mut();
    unsafe {
        let _: Bool = msg_send![
            session,
            setActive: Bool::NO,
            withOptions: NOTIFY_OTHERS_ON_DEACTIVATION,
            error: &mut err
        ];
    }
}

fn error_message(error: *mut NSError, fallback: &str) -> String {
    if error.is_null() {
        return fallback.to_owned();
    }
    unsafe {
        let desc: Retained<NSString> = msg_send![error, localizedDescription];
        let text = desc.to_string();
        if text.trim().is_empty() { fallback.to_owned() } else { text }
    }
}
