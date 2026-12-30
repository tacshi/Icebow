//! Native macOS speech-to-text dictation using `Speech.framework` (`SFSpeechRecognizer`) and
//! `AVFAudio.framework`, supporting both:
//! - External PCM streams (such as 16 kHz mono float32 audio decoded from a BLE ATVV TV remote
//!   microphone), and
//! - The Mac's built-in / default microphone via `AVAudioEngine`.

use std::{
    cell::RefCell,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSError, NSString};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::Event;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *const AnyObject;
}

#[link(name = "Speech", kind = "framework")]
unsafe extern "C" {}

// SFSpeechRecognizerAuthorizationStatus
const SPEECH_NOT_DETERMINED: isize = 0;
const SPEECH_AUTHORIZED: isize = 3;

// AVAuthorizationStatus
const AV_NOT_DETERMINED: isize = 0;
const AV_AUTHORIZED: isize = 3;

const LEVEL_INTERVAL_MS: u64 = 50;
const FINISH_TIMEOUT_NS: i64 = 1_500_000_000;

static GENERATION: AtomicU64 = AtomicU64::new(0);
static FINISHING_GEN: AtomicU64 = AtomicU64::new(0);

/// Wrapper allowing a retained ObjC `SFSpeechAudioBufferRecognitionRequest` (whose
/// `appendAudioPCMBuffer:` / `endAudio` methods are documented thread-safe by Apple) to be driven
/// from the BLE PCM feeder thread.
struct SendRequest(Retained<AnyObject>);
// SAFETY: Apple documents `SFSpeechAudioBufferRecognitionRequest::appendAudioPCMBuffer:` and
// `endAudio` as safe to invoke from an audio background thread.
unsafe impl Send for SendRequest {}

impl SendRequest {
    unsafe fn append_buffer(&self, buffer: &AnyObject) {
        unsafe {
            let _: () = msg_send![&*self.0, appendAudioPCMBuffer: buffer];
        }
    }

    unsafe fn end_audio(&self) {
        unsafe {
            let _: () = msg_send![&*self.0, endAudio];
        }
    }
}

struct Active {
    generation: u64,
    _recognizer: Retained<AnyObject>,
    engine: Option<Retained<AnyObject>>,
    request: Retained<AnyObject>,
    task: Retained<AnyObject>,
    tx: UnboundedSender<Event>,
    cancelled: Arc<AtomicBool>,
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
        check_speech_permission(generation, InputSource::SystemMic, tx);
    });
    Ok(rx)
}

pub(super) fn start_pcm_stream(
    sample_rate: f64,
    pcm_rx: UnboundedReceiver<Vec<f32>>,
) -> Result<UnboundedReceiver<Event>, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let source = InputSource::ExternalPcm { sample_rate, pcm_rx };
    DispatchQueue::main().exec_async(move || {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        stop_on_main(false);
        check_speech_permission(generation, source, tx);
    });
    Ok(rx)
}

pub(super) fn stop() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    DispatchQueue::main().exec_async(|| {
        stop_on_main(true);
    });
}

/// Signals end-of-audio on an active recognition session so `SFSpeechRecognizer` emits its final
/// transcript without abruptly cancelling.
pub(super) fn finish() {
    let target_gen = GENERATION.load(Ordering::SeqCst);
    FINISHING_GEN.store(target_gen, Ordering::SeqCst);
    DispatchQueue::main().exec_async(|| {
        finish_active_on_main();
    });
}

fn finish_active_on_main() {
    let should_stop_now = ACTIVE.with_borrow(|slot| {
        let Some(active) = slot.as_ref() else {
            return false;
        };
        if active.finishing.swap(true, Ordering::AcqRel) {
            return true;
        }
        active.cancelled.store(true, Ordering::SeqCst);
        let generation = active.generation;
        unsafe {
            if let Some(engine) = active.engine.as_ref() {
                let input_node: Option<Retained<AnyObject>> = msg_send![&**engine, inputNode];
                if let Some(node) = input_node {
                    let _: () = msg_send![&*node, removeTapOnBus: 0_usize];
                }
                let _: () = msg_send![&**engine, stop];
            }
            let _: () = msg_send![&*active.request, endAudio];
            let _: () = msg_send![&*active.task, finish];
        }
        let when = DispatchTime::NOW.time(FINISH_TIMEOUT_NS);
        let _ = DispatchQueue::main().after(when, move || {
            let still_finishing = ACTIVE.with_borrow(|cur| {
                cur.as_ref().is_some_and(|a| a.generation == generation && a.finishing.load(Ordering::Acquire))
            });
            if still_finishing {
                stop_on_main(true);
            }
        });
        false
    });
    if should_stop_now {
        stop_on_main(true);
    }
}

enum InputSource {
    SystemMic,
    ExternalPcm { sample_rate: f64, pcm_rx: UnboundedReceiver<Vec<f32>> },
}

fn check_speech_permission(generation: u64, source: InputSource, tx: UnboundedSender<Event>) {
    let Some(recognizer_cls) = AnyClass::get(c"SFSpeechRecognizer") else {
        let _ = tx.send(Event::Error("Speech recognition is not available on this Mac.".to_owned()));
        return;
    };
    let status: isize = unsafe { msg_send![recognizer_cls, authorizationStatus] };
    match status {
        SPEECH_AUTHORIZED => proceed_after_speech_auth(generation, source, tx),
        SPEECH_NOT_DETERMINED => {
            let tx_cb = Arc::new(tx);
            let source_slot = Arc::new(std::sync::Mutex::new(Some(source)));
            let block = RcBlock::new(move |next: isize| {
                let tx_cb = Arc::clone(&tx_cb);
                let source_slot = Arc::clone(&source_slot);
                DispatchQueue::main().exec_async(move || {
                    if GENERATION.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let Some(source) = source_slot.lock().ok().and_then(|mut s| s.take()) else {
                        return;
                    };
                    if next == SPEECH_AUTHORIZED {
                        proceed_after_speech_auth(generation, source, (*tx_cb).clone());
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Speech Recognition in System Settings \u{2192} Privacy & Security to dictate."
                                .to_owned(),
                        ));
                    }
                });
            });
            unsafe {
                let _: () = msg_send![recognizer_cls, requestAuthorization: &*block];
            }
        }
        _ => {
            let _ = tx.send(Event::Error(
                "Allow Speech Recognition in System Settings \u{2192} Privacy & Security to dictate.".to_owned(),
            ));
        }
    }
}

fn proceed_after_speech_auth(generation: u64, source: InputSource, tx: UnboundedSender<Event>) {
    match source {
        InputSource::ExternalPcm { sample_rate, pcm_rx } => {
            if let Err(why) = begin_external_pcm(generation, sample_rate, pcm_rx, tx.clone()) {
                let _ = tx.send(Event::Error(why));
            }
        }
        InputSource::SystemMic => check_mic_permission(generation, tx),
    }
}

fn check_mic_permission(generation: u64, tx: UnboundedSender<Event>) {
    let Some(device_cls) = AnyClass::get(c"AVCaptureDevice") else {
        if let Err(why) = begin_system_mic(generation, tx.clone()) {
            let _ = tx.send(Event::Error(why));
        }
        return;
    };
    let media_type = unsafe { AVMediaTypeAudio };
    let status: isize = unsafe { msg_send![device_cls, authorizationStatusForMediaType: media_type] };
    match status {
        AV_AUTHORIZED => {
            if let Err(why) = begin_system_mic(generation, tx.clone()) {
                let _ = tx.send(Event::Error(why));
            }
        }
        AV_NOT_DETERMINED => {
            let tx_cb = Arc::new(tx);
            let block = RcBlock::new(move |granted: Bool| {
                let tx_cb = Arc::clone(&tx_cb);
                DispatchQueue::main().exec_async(move || {
                    if GENERATION.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    if granted.as_bool() {
                        if let Err(why) = begin_system_mic(generation, (*tx_cb).clone()) {
                            let _ = tx_cb.send(Event::Error(why));
                        }
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Microphone access in System Settings \u{2192} Privacy & Security to dictate."
                                .to_owned(),
                        ));
                    }
                });
            });
            unsafe {
                let _: () = msg_send![device_cls, requestAccessForMediaType: media_type, completionHandler: &*block];
            }
        }
        _ => {
            let _ = tx.send(Event::Error(
                "Allow Microphone access in System Settings \u{2192} Privacy & Security to dictate.".to_owned(),
            ));
        }
    }
}

fn create_recognizer_and_request() -> Result<(Retained<AnyObject>, Retained<AnyObject>), String> {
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
        let on_device: Bool = msg_send![&*recognizer, supportsOnDeviceRecognition];
        if on_device.as_bool() {
            let _: () = msg_send![&*request, setRequiresOnDeviceRecognition: Bool::YES];
        }
    }
    Ok((recognizer, request))
}

fn start_recognition_task(
    generation: u64,
    recognizer: &AnyObject,
    request: &AnyObject,
    tx: UnboundedSender<Event>,
) -> Result<Retained<AnyObject>, String> {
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
        let tx_main = tx.clone();
        DispatchQueue::main().exec_async(move || {
            let (is_current, is_finishing) = ACTIVE.with_borrow(|active| {
                active
                    .as_ref()
                    .filter(|a| a.generation == generation)
                    .map_or((false, false), |a| (true, a.finishing.load(Ordering::Acquire)))
            });
            if !is_current {
                return;
            }
            if is_final {
                if let Some(text) = text {
                    let _ = tx_main.send(Event::Final(text));
                }
                stop_on_main(false);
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
            recognizer,
            recognitionTaskWithRequest: request,
            resultHandler: &*result_block
        ]
    };
    task.ok_or_else(|| "Could not start speech recognition.".to_owned())
}

fn begin_external_pcm(
    generation: u64,
    sample_rate: f64,
    mut pcm_rx: UnboundedReceiver<Vec<f32>>,
    tx: UnboundedSender<Event>,
) -> Result<(), String> {
    let (recognizer, request) = create_recognizer_and_request()?;
    let task = start_recognition_task(generation, &recognizer, &request, tx.clone())?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancelled_thread = Arc::clone(&cancelled);
    let finishing = Arc::new(AtomicBool::new(false));
    let finishing_thread = Arc::clone(&finishing);
    let send_req = SendRequest(request.clone());
    let tx_level = tx.clone();

    let _ = std::thread::Builder::new().name("icebow-voice-pcm".to_owned()).spawn(move || {
        let Some(fmt_cls) = AnyClass::get(c"AVAudioFormat") else { return };
        let Some(buf_cls) = AnyClass::get(c"AVAudioPCMBuffer") else { return };
        let format: Option<Retained<AnyObject>> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![fmt_cls, alloc];
            msg_send![alloc, initStandardFormatWithSampleRate: sample_rate, channels: 1_u32]
        };
        let Some(format) = format else { return };
        let mut last_level_ms = 0_u64;

        while let Some(chunk) = pcm_rx.blocking_recv() {
            if cancelled_thread.load(Ordering::Relaxed) {
                break;
            }
            if chunk.is_empty() {
                continue;
            }
            objc2::rc::autoreleasepool(|_| {
                let frames = chunk.len().min(u32::MAX as usize) as u32;
                let buffer: Option<Retained<AnyObject>> = unsafe {
                    let alloc: Allocated<AnyObject> = msg_send![buf_cls, alloc];
                    msg_send![alloc, initWithPCMFormat: &*format, frameCapacity: frames]
                };
                let Some(buffer) = buffer else { return };
                unsafe {
                    let _: () = msg_send![&*buffer, setFrameLength: frames];
                    let channel_data: *const *mut f32 = msg_send![&*buffer, floatChannelData];
                    if !channel_data.is_null() {
                        let dst = *channel_data;
                        if !dst.is_null() {
                            std::ptr::copy_nonoverlapping(chunk.as_ptr(), dst, frames as usize);
                        }
                    }
                    send_req.append_buffer(&buffer);
                }
                let now_ms = monotonic_millis();
                if now_ms.saturating_sub(last_level_ms) >= LEVEL_INTERVAL_MS {
                    last_level_ms = now_ms;
                    let _ = tx_level.send(Event::Level(samples_level(&chunk)));
                }
            });
        }
        finishing_thread.store(true, Ordering::Release);
        objc2::rc::autoreleasepool(|_| unsafe {
            send_req.end_audio();
        });
    });

    let _ = tx.send(Event::Started);
    ACTIVE.with_borrow_mut(|slot| {
        *slot =
            Some(Active { generation, _recognizer: recognizer, engine: None, request, task, tx, cancelled, finishing });
    });
    if FINISHING_GEN.load(Ordering::SeqCst) == generation {
        finish_active_on_main();
    }
    Ok(())
}

fn begin_system_mic(generation: u64, tx: UnboundedSender<Event>) -> Result<(), String> {
    let (recognizer, request) = create_recognizer_and_request()?;
    let engine_cls = AnyClass::get(c"AVAudioEngine").ok_or("AVAudioEngine is unavailable.")?;
    let engine: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![engine_cls, alloc];
        let init: Option<Retained<AnyObject>> = msg_send![alloc, init];
        init.ok_or("Could not start the audio engine.")?
    };

    let input_node: Option<Retained<AnyObject>> = unsafe { msg_send![&*engine, inputNode] };
    let Some(input_node) = input_node else {
        return Err("No microphone input is available on this Mac.".to_owned());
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
        return Err("No microphone is available on this Mac.".to_owned());
    }
    if (in_rate - out_rate).abs() > 0.5 {
        return Err("Microphone audio device is switching sample rates; try again.".to_owned());
    }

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
                let _ = tx_level.send(Event::Level(buffer_level(buffer)));
            }
        }
    });
    unsafe {
        let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
        let _: () = msg_send![
            &*input_node,
            installTapOnBus: 0_usize,
            bufferSize: 1024_u32,
            format: None::<&AnyObject>,
            block: &*tap_block
        ];
    }

    let task = match start_recognition_task(generation, &recognizer, &request, tx.clone()) {
        Ok(task) => task,
        Err(why) => {
            unsafe {
                let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
            }
            return Err(why);
        }
    };

    unsafe {
        let _: () = msg_send![&*engine, prepare];
    }
    let mut err: *mut NSError = std::ptr::null_mut();
    let started: Bool = unsafe { msg_send![&*engine, startAndReturnError: &mut err] };
    if !started.as_bool() {
        unsafe {
            let _: () = msg_send![&*input_node, removeTapOnBus: 0_usize];
            let _: () = msg_send![&*task, cancel];
        }
        return Err(error_message(err, "Could not start listening from the microphone."));
    }

    let _ = tx.send(Event::Started);
    ACTIVE.with_borrow_mut(|slot| {
        *slot = Some(Active {
            generation,
            _recognizer: recognizer,
            engine: Some(engine),
            request,
            task,
            tx,
            cancelled: Arc::new(AtomicBool::new(false)),
            finishing: Arc::new(AtomicBool::new(false)),
        });
    });
    if FINISHING_GEN.load(Ordering::SeqCst) == generation {
        finish_active_on_main();
    }
    Ok(())
}

fn monotonic_millis() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn samples_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    let rms = (sum_sq / samples.len() as f32).sqrt();
    let db = 20.0 * rms.max(1e-5).log10();
    ((db + 50.0) / 40.0).clamp(0.0, 1.0)
}

fn buffer_level(buffer: *mut AnyObject) -> f32 {
    let frame_len: u32 = unsafe { msg_send![buffer, frameLength] };
    if frame_len == 0 {
        return 0.0;
    }
    let stride: usize = unsafe { msg_send![buffer, stride] };
    let step = stride.max(1);
    let frames = frame_len as usize;

    let float_data: *const *const f32 = unsafe { msg_send![buffer, floatChannelData] };
    let rms = if !float_data.is_null() {
        let ptr = unsafe { *float_data };
        if ptr.is_null() {
            return 0.0;
        }
        let mut sum_sq = 0.0_f32;
        for i in 0..frames {
            let s = unsafe { *ptr.add(i * step) };
            sum_sq += s * s;
        }
        (sum_sq / frames as f32).sqrt()
    } else {
        let int16_data: *const *const i16 = unsafe { msg_send![buffer, int16ChannelData] };
        if !int16_data.is_null() {
            let ptr = unsafe { *int16_data };
            if ptr.is_null() {
                return 0.0;
            }
            let mut sum_sq = 0.0_f32;
            for i in 0..frames {
                let s = unsafe { *ptr.add(i * step) } as f32 / i16::MAX as f32;
                sum_sq += s * s;
            }
            (sum_sq / frames as f32).sqrt()
        } else {
            let int32_data: *const *const i32 = unsafe { msg_send![buffer, int32ChannelData] };
            if int32_data.is_null() {
                return 0.0;
            }
            let ptr = unsafe { *int32_data };
            if ptr.is_null() {
                return 0.0;
            }
            let mut sum_sq = 0.0_f32;
            for i in 0..frames {
                let s = unsafe { *ptr.add(i * step) } as f32 / i32::MAX as f32;
                sum_sq += s * s;
            }
            (sum_sq / frames as f32).sqrt()
        }
    };

    let db = 20.0 * rms.max(1e-5).log10();
    ((db + 50.0) / 40.0).clamp(0.0, 1.0)
}

fn stop_on_main(notify: bool) {
    let active = ACTIVE.with_borrow_mut(Option::take);
    let Some(active) = active else { return };
    active.cancelled.store(true, Ordering::SeqCst);
    let was_finishing = active.finishing.swap(true, Ordering::AcqRel);
    unsafe {
        if let Some(engine) = active.engine.as_ref() {
            let input_node: Option<Retained<AnyObject>> = msg_send![&**engine, inputNode];
            if let Some(node) = input_node {
                let _: () = msg_send![&*node, removeTapOnBus: 0_usize];
            }
            let _: () = msg_send![&**engine, stop];
        }
        let _: () = msg_send![&*active.request, endAudio];
        if was_finishing {
            let _: () = msg_send![&*active.task, finish];
        } else {
            let _: () = msg_send![&*active.task, cancel];
        }
    }
    if notify {
        let _ = active.tx.send(Event::Stopped);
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
