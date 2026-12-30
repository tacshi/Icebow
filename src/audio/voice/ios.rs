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
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool},
    sel,
};
use objc2_foundation::{NSError, NSString};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::Event;

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioSessionCategoryRecord: *const AnyObject;
    static AVAudioSessionModeDefault: *const AnyObject;
    static AVAudioEngineConfigurationChangeNotification: *const AnyObject;
    static AVAudioSessionRouteChangeNotification: *const AnyObject;
    static AVAudioSessionInterruptionNotification: *const AnyObject;
}

#[link(name = "Speech", kind = "framework")]
unsafe extern "C" {}

// SFSpeechRecognizerAuthorizationStatus
const SPEECH_NOT_DETERMINED: isize = 0;
const SPEECH_AUTHORIZED: isize = 3;

// SFSpeechRecognitionTaskHint
const TASK_HINT_DICTATION: isize = 1;

// AVAudioApplicationRecordPermission / AVAudioSessionRecordPermission FourCC values
const RECORD_UNDETERMINED: usize = u32::from_be_bytes(*b"undt") as usize;
const RECORD_GRANTED: usize = u32::from_be_bytes(*b"grnt") as usize;

// AVAudioSessionCategoryOptions (valid with AVAudioSessionCategoryRecord)
const OPTION_ALLOW_BLUETOOTH_HFP: usize = 0x4;

// AVAudioSessionSetActiveOptions
const NOTIFY_OTHERS_ON_DEACTIVATION: usize = 1;

const LEVEL_INTERVAL_MS: u64 = 50;
const TAP_BUFFER_FRAMES: u32 = 4096;
const WATCHDOG_NS: i64 = 1_500_000_000;
const FINISH_TIMEOUT_NS: i64 = 1_500_000_000;

static GENERATION: AtomicU64 = AtomicU64::new(0);
static FINISHING_GEN: AtomicU64 = AtomicU64::new(0);

struct Active {
    generation: u64,
    _recognizer: Retained<AnyObject>,
    engine: Retained<AnyObject>,
    request: Retained<AnyObject>,
    task: Retained<AnyObject>,
    tx: UnboundedSender<Event>,
    finishing: Arc<AtomicBool>,
    got_transcript: Arc<AtomicBool>,
    tap_buffers: Arc<AtomicU64>,
    last_level_ms: Arc<AtomicU64>,
    observers: Vec<Retained<AnyObject>>,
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

/// Signals end-of-audio on an active recognition session so `SFSpeechRecognizer` can deliver
/// its final transcript cleanly before closing. A second call while already finishing stops
/// immediately.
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
        let generation = active.generation;
        log::info!("voice(ios): finishing gen={generation} tap_buffers={}", active.tap_buffers.load(Ordering::Relaxed));
        unsafe {
            let input_node: Option<Retained<AnyObject>> = msg_send![&*active.engine, inputNode];
            if let Some(node) = input_node {
                let _: () = msg_send![&*node, removeTapOnBus: 0_usize];
            }
            let _: () = msg_send![&*active.engine, stop];
            let _: () = msg_send![&*active.request, endAudio];
            let _: () = msg_send![&*active.task, finish];
        }
        let when = DispatchTime::NOW.time(FINISH_TIMEOUT_NS);
        let _ = DispatchQueue::main().after(when, move || {
            let still_finishing = ACTIVE.with_borrow(|cur| {
                cur.as_ref().is_some_and(|a| a.generation == generation && a.finishing.load(Ordering::Acquire))
            });
            if still_finishing {
                log::info!("voice(ios): finish timeout reached for gen={generation}; stopping");
                stop_on_main(true);
            }
        });
        false
    });
    if should_stop_now {
        stop_on_main(true);
    }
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
    log::info!("voice(ios): speech authorization status={status}");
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
                    log::info!("voice(ios): speech authorization prompt result={next}");
                    if next == SPEECH_AUTHORIZED {
                        check_mic_permission(generation, (*tx_cb).clone());
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Speech Recognition in iOS Settings to dictate into the message box.".to_owned(),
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
                "Allow Speech Recognition in iOS Settings to dictate into the message box.".to_owned(),
            ));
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
    log::info!("voice(ios): mic recordPermission=0x{permission:x}");
    match permission {
        RECORD_GRANTED => {
            if let Err(why) = begin_recording(generation, &session, tx.clone()) {
                log::warn!("voice(ios): begin_recording failed: {why}");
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
                    log::info!("voice(ios): mic permission prompt granted={}", granted.as_bool());
                    if granted.as_bool() {
                        let Some(session_cls) = AnyClass::get(c"AVAudioSession") else {
                            let _ = tx_cb.send(Event::Error("Audio input is not available.".to_owned()));
                            return;
                        };
                        let session: Option<Retained<AnyObject>> = unsafe { msg_send![session_cls, sharedInstance] };
                        if let Some(session) = session {
                            if let Err(why) = begin_recording(generation, &session, (*tx_cb).clone()) {
                                log::warn!("voice(ios): begin_recording failed: {why}");
                                let _ = tx_cb.send(Event::Error(why));
                            }
                        } else {
                            let _ = tx_cb.send(Event::Error("Audio session could not be opened.".to_owned()));
                        }
                    } else {
                        let _ = tx_cb.send(Event::Error(
                            "Allow Microphone access in iOS Settings to dictate into the message box.".to_owned(),
                        ));
                    }
                });
            });
            request_record_permission(&session, &block);
        }
        _ => {
            let _ = tx.send(Event::Error(
                "Allow Microphone access in iOS Settings to dictate into the message box.".to_owned(),
            ));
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
    let mode = unsafe { AVAudioSessionModeDefault };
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

    log_session_state("activated", session);
    let input_available: Bool = unsafe { msg_send![session, isInputAvailable] };
    if !input_available.as_bool() {
        return Err("No microphone input is available on this device.".to_owned());
    }

    let recognizer_cls = AnyClass::get(c"SFSpeechRecognizer").ok_or("Speech recognition is unavailable.")?;
    let recognizer: Option<Retained<AnyObject>> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![recognizer_cls, alloc];
        msg_send![alloc, init]
    };
    let recognizer = recognizer.ok_or("Speech recognition is not available for your current language.")?;
    let available: Bool = unsafe { msg_send![&*recognizer, isAvailable] };
    let on_device: Bool = unsafe { msg_send![&*recognizer, supportsOnDeviceRecognition] };
    let locale_id = recognizer_locale_id(&recognizer);
    log::info!(
        "voice(ios): recognizer locale={locale_id} isAvailable={} supportsOnDevice={}",
        available.as_bool(),
        on_device.as_bool()
    );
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
        let _: () = msg_send![&*request, setTaskHint: TASK_HINT_DICTATION];
        let has_punct: Bool = msg_send![&*request, respondsToSelector: sel!(setAddsPunctuation:)];
        if has_punct.as_bool() {
            let _: () = msg_send![&*request, setAddsPunctuation: Bool::YES];
        }
    }

    let engine_cls = AnyClass::get(c"AVAudioEngine").ok_or("AVAudioEngine is unavailable.")?;
    let engine: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![engine_cls, alloc];
        let init: Option<Retained<AnyObject>> = msg_send![alloc, init];
        init.ok_or("Could not start the audio engine.")?
    };

    let tap_buffers = Arc::new(AtomicU64::new(0));
    let last_level_ms = Arc::new(AtomicU64::new(0));
    install_input_tap(&engine, &request, &tx, &tap_buffers, &last_level_ms)?;

    let finishing = Arc::new(AtomicBool::new(false));
    let got_transcript = Arc::new(AtomicBool::new(false));

    // Start recognition task.
    let tx_task = tx.clone();
    let got_transcript_cb = Arc::clone(&got_transcript);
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
        let err_detail = (!error_null).then(|| error_detail(error));
        let err_msg = (!error_null).then(|| error_message(error, "Speech recognition stopped."));
        if let Some(detail) = err_detail.as_deref() {
            log::warn!("voice(ios): result error gen={generation} is_final={is_final} err={detail}");
        } else {
            log::debug!(
                "voice(ios): result gen={generation} is_final={is_final} text_len={}",
                text.as_ref().map_or(0, String::len)
            );
        }
        let tx_main = tx_task.clone();
        let got_transcript_main = Arc::clone(&got_transcript_cb);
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
            let non_empty_text = text.filter(|t| !t.trim().is_empty());
            if is_final {
                if let Some(text) = non_empty_text {
                    got_transcript_main.store(true, Ordering::Release);
                    let _ = tx_main.send(Event::Final(text));
                }
                stop_on_main(false);
                let _ = tx_main.send(Event::Stopped);
                return;
            }
            if let Some(text) = non_empty_text {
                got_transcript_main.store(true, Ordering::Release);
                let _ = tx_main.send(Event::Partial(text));
            }
            if let Some(msg) = err_msg {
                if is_finishing && got_transcript_main.load(Ordering::Acquire) {
                    stop_on_main(false);
                    let _ = tx_main.send(Event::Stopped);
                } else {
                    let _ = tx_main.send(Event::Error(msg));
                    stop_on_main(false);
                }
                return;
            }
            if result_null && error_null && is_finishing {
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
        remove_input_tap(&engine);
        return Err("Could not start speech recognition.".to_owned());
    };

    if let Err(why) = start_engine(&engine) {
        remove_input_tap(&engine);
        unsafe {
            let _: () = msg_send![&*task, cancel];
        }
        return Err(why);
    }

    let observers = install_audio_observers(generation, &engine, session);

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
            finishing,
            got_transcript,
            tap_buffers: Arc::clone(&tap_buffers),
            last_level_ms,
            observers,
        });
    });

    schedule_audio_watchdog(generation, tap_buffers);
    if FINISHING_GEN.load(Ordering::SeqCst) == generation {
        finish_active_on_main();
    }
    Ok(())
}

fn install_input_tap(
    engine: &AnyObject,
    request: &Retained<AnyObject>,
    tx: &UnboundedSender<Event>,
    tap_buffers: &Arc<AtomicU64>,
    last_level_ms: &Arc<AtomicU64>,
) -> Result<(), String> {
    let input_node: Option<Retained<AnyObject>> = unsafe { msg_send![engine, inputNode] };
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
    let out_common: usize = unsafe { msg_send![&*output_format, commonFormat] };
    let out_interleaved: Bool = unsafe { msg_send![&*output_format, isInterleaved] };
    log::info!(
        "voice(ios): input_format={in_rate}Hz/{in_channels}ch output_format={out_rate}Hz/{out_channels}ch common={out_common} interleaved={}",
        out_interleaved.as_bool()
    );
    if in_rate <= 0.0 || in_channels == 0 || out_rate <= 0.0 || out_channels == 0 {
        return Err("No microphone is available on this device.".to_owned());
    }

    let tap_request = request.clone();
    let tx_level = tx.clone();
    let tap_buffers_cb = Arc::clone(tap_buffers);
    let last_level_ms_cb = Arc::clone(last_level_ms);
    let tap_block = RcBlock::new(move |buffer: *mut AnyObject, _when: *mut AnyObject| {
        if !buffer.is_null() {
            let count = tap_buffers_cb.fetch_add(1, Ordering::Relaxed) + 1;
            unsafe {
                let _: () = msg_send![&*tap_request, appendAudioPCMBuffer: buffer];
            }
            if count == 1 {
                let frame_len: u32 = unsafe { msg_send![buffer, frameLength] };
                let stride: usize = unsafe { msg_send![buffer, stride] };
                let float_ptr: *const *const f32 = unsafe { msg_send![buffer, floatChannelData] };
                let int16_ptr: *const *const i16 = unsafe { msg_send![buffer, int16ChannelData] };
                let level = buffer_level(buffer);
                log::info!(
                    "voice(ios): first tap buffer frames={frame_len} stride={stride} float={} int16={} level={level:.3}",
                    !float_ptr.is_null(),
                    !int16_ptr.is_null()
                );
            }
            let now_ms = monotonic_millis();
            let prev_ms = last_level_ms_cb.load(Ordering::Relaxed);
            if now_ms.saturating_sub(prev_ms) >= LEVEL_INTERVAL_MS
                && last_level_ms_cb.compare_exchange(prev_ms, now_ms, Ordering::Relaxed, Ordering::Relaxed).is_ok()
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
            bufferSize: TAP_BUFFER_FRAMES,
            format: None::<&AnyObject>,
            block: &*tap_block
        ];
    }
    Ok(())
}

fn remove_input_tap(engine: &AnyObject) {
    unsafe {
        let input_node: Option<Retained<AnyObject>> = msg_send![engine, inputNode];
        if let Some(node) = input_node {
            let _: () = msg_send![&*node, removeTapOnBus: 0_usize];
        }
    }
}

fn start_engine(engine: &AnyObject) -> Result<(), String> {
    unsafe {
        let _: () = msg_send![engine, prepare];
    }
    let mut err: *mut NSError = std::ptr::null_mut();
    let started: Bool = unsafe { msg_send![engine, startAndReturnError: &mut err] };
    let running: Bool = unsafe { msg_send![engine, isRunning] };
    log::info!("voice(ios): engine start started={} isRunning={}", started.as_bool(), running.as_bool());
    if !started.as_bool() {
        return Err(error_message(err, "Could not start listening from the microphone."));
    }
    Ok(())
}

fn install_audio_observers(generation: u64, engine: &AnyObject, session: &AnyObject) -> Vec<Retained<AnyObject>> {
    let mut observers = Vec::new();
    let Some(center_cls) = AnyClass::get(c"NSNotificationCenter") else { return observers };
    let Some(queue_cls) = AnyClass::get(c"NSOperationQueue") else { return observers };
    let center: Option<Retained<AnyObject>> = unsafe { msg_send![center_cls, defaultCenter] };
    let main_queue: Option<Retained<AnyObject>> = unsafe { msg_send![queue_cls, mainQueue] };
    let (Some(center), Some(main_queue)) = (center, main_queue) else { return observers };

    // AVAudioEngine automatically stops itself whenever the audio route or hardware configuration
    // changes (for example when Bluetooth HFP activates right after setActive:YES). Re-attach the
    // tap and restart the engine on the main queue so capture resumes seamlessly.
    let cfg_block = RcBlock::new(move |_note: *mut AnyObject| {
        log::info!("voice(ios): AVAudioEngineConfigurationChangeNotification gen={generation}");
        recover_engine_on_main(generation, "config-change");
    });
    let cfg_obs: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*center,
            addObserverForName: AVAudioEngineConfigurationChangeNotification,
            object: engine,
            queue: &*main_queue,
            usingBlock: &*cfg_block
        ]
    };
    if let Some(obs) = cfg_obs {
        observers.push(obs);
    }

    let route_block = RcBlock::new(move |_note: *mut AnyObject| {
        log::info!("voice(ios): AVAudioSessionRouteChangeNotification gen={generation}");
        recover_engine_on_main(generation, "route-change");
    });
    let route_obs: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*center,
            addObserverForName: AVAudioSessionRouteChangeNotification,
            object: session,
            queue: &*main_queue,
            usingBlock: &*route_block
        ]
    };
    if let Some(obs) = route_obs {
        observers.push(obs);
    }

    let intr_block = RcBlock::new(move |_note: *mut AnyObject| {
        log::warn!("voice(ios): AVAudioSessionInterruptionNotification gen={generation}");
    });
    let intr_obs: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*center,
            addObserverForName: AVAudioSessionInterruptionNotification,
            object: session,
            queue: &*main_queue,
            usingBlock: &*intr_block
        ]
    };
    if let Some(obs) = intr_obs {
        observers.push(obs);
    }

    observers
}

fn recover_engine_on_main(generation: u64, reason: &str) {
    ACTIVE.with_borrow(|slot| {
        let Some(active) = slot.as_ref() else { return };
        if active.generation != generation || active.finishing.load(Ordering::Acquire) {
            return;
        }
        let running: Bool = unsafe { msg_send![&*active.engine, isRunning] };
        if let Some(session_cls) = AnyClass::get(c"AVAudioSession") {
            let session: Option<Retained<AnyObject>> = unsafe { msg_send![session_cls, sharedInstance] };
            if let Some(session) = session {
                log_session_state(reason, &session);
                let mut err: *mut NSError = std::ptr::null_mut();
                let _: Bool =
                    unsafe { msg_send![&*session, setActive: Bool::YES, withOptions: 0_usize, error: &mut err] };
            }
        }
        if running.as_bool() && active.tap_buffers.load(Ordering::Relaxed) > 0 && reason == "route-change" {
            return;
        }
        log::info!("voice(ios): restarting audio engine ({reason}) running={}", running.as_bool());
        unsafe {
            let _: () = msg_send![&*active.engine, stop];
        }
        if let Err(why) =
            install_input_tap(&active.engine, &active.request, &active.tx, &active.tap_buffers, &active.last_level_ms)
        {
            log::warn!("voice(ios): reinstall tap failed ({reason}): {why}");
            return;
        }
        if let Err(why) = start_engine(&active.engine) {
            log::warn!("voice(ios): restart engine failed ({reason}): {why}");
        }
    });
}

fn schedule_audio_watchdog(generation: u64, tap_buffers: Arc<AtomicU64>) {
    let when = DispatchTime::NOW.time(WATCHDOG_NS);
    let _ = DispatchQueue::main().after(when, move || {
        let should_recover = ACTIVE.with_borrow(|slot| {
            let Some(active) = slot.as_ref() else { return false };
            if active.generation != generation || active.finishing.load(Ordering::Acquire) {
                return false;
            }
            let count = tap_buffers.load(Ordering::Relaxed);
            let running: Bool = unsafe { msg_send![&*active.engine, isRunning] };
            if count == 0 {
                log::warn!(
                    "voice(ios): watchdog gen={generation} received 0 audio buffers after 1.5s (isRunning={})",
                    running.as_bool()
                );
                true
            } else {
                log::info!("voice(ios): watchdog gen={generation} healthy (tap_buffers={count})");
                false
            }
        });
        if should_recover {
            recover_engine_on_main(generation, "watchdog-zero-buffers");
        }
    });
}

fn log_session_state(stage: &str, session: &AnyObject) {
    unsafe {
        let cat: Option<Retained<NSString>> = msg_send![session, category];
        let mode: Option<Retained<NSString>> = msg_send![session, mode];
        let rate: f64 = msg_send![session, sampleRate];
        let gain: f32 = msg_send![session, inputGain];
        let avail: Bool = msg_send![session, isInputAvailable];
        let route: Option<Retained<AnyObject>> = msg_send![session, currentRoute];
        let inputs_desc = route
            .and_then(|r| {
                let inputs: Option<Retained<AnyObject>> = msg_send![&*r, inputs];
                inputs.map(|arr| {
                    let count: usize = msg_send![&*arr, count];
                    let mut parts = Vec::with_capacity(count);
                    for i in 0..count {
                        let port: Option<Retained<AnyObject>> = msg_send![&*arr, objectAtIndex: i];
                        if let Some(port) = port {
                            let ptype: Option<Retained<NSString>> = msg_send![&*port, portType];
                            let pname: Option<Retained<NSString>> = msg_send![&*port, portName];
                            parts.push(format!(
                                "{}:{}",
                                ptype.map_or_else(|| "?".to_owned(), |s| s.to_string()),
                                pname.map_or_else(|| "?".to_owned(), |s| s.to_string())
                            ));
                        }
                    }
                    parts.join(", ")
                })
            })
            .unwrap_or_default();
        log::info!(
            "voice(ios): session[{stage}] cat={} mode={} rate={rate}Hz gain={gain:.2} inputAvail={} inputs=[{inputs_desc}]",
            cat.map_or_else(|| "?".to_owned(), |s| s.to_string()),
            mode.map_or_else(|| "?".to_owned(), |s| s.to_string()),
            avail.as_bool()
        );
    }
}

fn recognizer_locale_id(recognizer: &AnyObject) -> String {
    unsafe {
        let locale: Option<Retained<AnyObject>> = msg_send![recognizer, locale];
        locale
            .and_then(|loc| {
                let id: Option<Retained<NSString>> = msg_send![&*loc, localeIdentifier];
                id.map(|s| s.to_string())
            })
            .unwrap_or_else(|| "unknown".to_owned())
    }
}

fn monotonic_millis() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Normalized 0.0..=1.0 speech level from an `AVAudioPCMBuffer`'s first channel
/// (supports float32, int16, and int32, interleaved or non-interleaved).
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
    let was_finishing = active.finishing.swap(true, Ordering::AcqRel);
    log::info!(
        "voice(ios): stop_on_main gen={} notify={notify} was_finishing={} tap_buffers={} got_transcript={}",
        active.generation,
        was_finishing,
        active.tap_buffers.load(Ordering::Relaxed),
        active.got_transcript.load(Ordering::Acquire)
    );
    if !active.observers.is_empty()
        && let Some(center_cls) = AnyClass::get(c"NSNotificationCenter")
    {
        let center: Option<Retained<AnyObject>> = unsafe { msg_send![center_cls, defaultCenter] };
        if let Some(center) = center {
            for obs in &active.observers {
                unsafe {
                    let _: () = msg_send![&*center, removeObserver: &**obs];
                }
            }
        }
    }
    unsafe {
        remove_input_tap(&active.engine);
        let _: () = msg_send![&*active.engine, stop];
        let _: () = msg_send![&*active.request, endAudio];
        if was_finishing {
            let _: () = msg_send![&*active.task, finish];
        } else {
            let _: () = msg_send![&*active.task, cancel];
        }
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

fn error_detail(error: *mut NSError) -> String {
    if error.is_null() {
        return "null".to_owned();
    }
    unsafe {
        let domain: Option<Retained<NSString>> = msg_send![error, domain];
        let code: isize = msg_send![error, code];
        let desc: Option<Retained<NSString>> = msg_send![error, localizedDescription];
        format!(
            "{}({}) {}",
            domain.map_or_else(|| "?".to_owned(), |s| s.to_string()),
            code,
            desc.map_or_default(|s| s.to_string())
        )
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
