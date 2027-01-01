//! The microphone of a Mac, an iPhone or an iPad, by `AVAudioEngine`. The engine stops by itself when
//! what it listens to changes, as when headphones are unplugged, and is started again on what is there
//! then.

#[cfg(target_os = "ios")]
mod session;

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use block2::{RcBlock, StackBlock};
use objc2::{
    msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::NSError;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use super::{NONE_HERE, NOT_OPENED};
use crate::audio::{
    SAMPLE_RATE, Trouble,
    apple::{buffer, format, said_by, samples_in},
};

#[link(name = "AVFAudio", kind = "framework")]
unsafe extern "C" {
    static AVAudioEngineConfigurationChangeNotification: *const AnyObject;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *const AnyObject;
}

// `AVAuthorizationStatus`
const NOT_DETERMINED: isize = 0;
const AUTHORIZED: isize = 3;

const NOT_ALLOWED: Trouble = Trouble::Known(if cfg!(target_os = "ios") {
    "app.dictation.allow_microphone_ios"
} else {
    "app.dictation.allow_microphone_mac"
});

const TAP_FRAMES: u32 = if cfg!(target_os = "ios") { 4096 } else { 1024 };
/// A microphone that has given nothing by then is opened once more.
const HEARS_WITHIN: Duration = Duration::from_millis(1_500);
const OPENS_AGAIN_AFTER: Duration = Duration::from_millis(300);

/// Asks the person for the microphone, unless they have answered before.
pub(super) async fn allowed() -> Result<(), Trouble> {
    let (answer, answered) = oneshot::channel();
    ask(answer);
    match answered.await {
        Ok(true) => Ok(()),
        _ => Err(NOT_ALLOWED),
    }
}

fn ask(answer: oneshot::Sender<bool>) {
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else { return };
    let status: isize = unsafe { msg_send![device, authorizationStatusForMediaType: AVMediaTypeAudio] };
    if status != NOT_DETERMINED {
        let _ = answer.send(status == AUTHORIZED);
        return;
    }
    let answer = RefCell::new(Some(answer));
    let answered = RcBlock::new(move |granted: Bool| {
        if let Some(answer) = answer.take() {
            let _ = answer.send(granted.as_bool());
        }
    });
    unsafe {
        let _: () = msg_send![device, requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*answered];
    }
}

/// The microphone while it is listened to, on one thread.
pub(super) struct Listener {
    changes: Changes,
    engine: Engine,
    /// Given back after the engine has stopped.
    #[cfg(target_os = "ios")]
    session: session::Session,
}

impl Listener {
    pub(super) fn open(to: UnboundedSender<Vec<f32>>) -> Result<Self, Trouble> {
        autoreleasepool(|_| {
            let mut changes = Changes::default();
            #[cfg(target_os = "ios")]
            let session = session::Session::begin(&mut changes)?;
            let engine = Engine::new(to, &mut changes)?;
            engine.start()?;
            Ok(Self {
                changes,
                engine,
                #[cfg(target_os = "ios")]
                session,
            })
        })
    }

    pub(super) fn listen(self, closing: &AtomicBool) {
        let mut hears_by = Some(Instant::now() + HEARS_WITHIN);
        while self.changes.wait(hears_by, closing) {
            let now = Instant::now();
            hears_by = match next(self.state(), hears_by, now) {
                Next::Wait { hears_by } => hears_by,
                Next::OpenAgain => {
                    if !autoreleasepool(|_| self.open_again()) {
                        // What was tried may count as a change itself, and must not be tried on and on.
                        rest(OPENS_AGAIN_AFTER, closing);
                    }
                    Some(now + HEARS_WITHIN)
                }
            };
        }
    }

    fn state(&self) -> State {
        #[cfg(target_os = "ios")]
        if self.session.is_interrupted() {
            return State::Taken;
        }
        match (self.engine.runs(), self.engine.heard.load(Ordering::Relaxed)) {
            (false, _) => State::Stopped,
            (true, false) => State::Silent,
            (true, true) => State::Heard,
        }
    }

    /// Says whether it could be.
    fn open_again(&self) -> bool {
        log::info!("the microphone changed, or gives nothing: opening it again");
        #[cfg(target_os = "ios")]
        self.session.activate_again();
        let opened = self.engine.start();
        if let Err(why) = &opened {
            log::warn!("the microphone could not be opened again: {why:?}");
        }
        opened.is_ok()
    }
}

/// How the microphone is once something about it has changed, or it was to be heard by now.
#[derive(Clone, Copy)]
enum State {
    /// By a call or another app, which tells once it is given back.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Taken,
    Stopped,
    /// It runs, and has given nothing since it was opened.
    Silent,
    Heard,
}

#[derive(Debug, PartialEq)]
enum Next {
    /// For the next change, and at most until it is to be heard.
    Wait {
        hears_by: Option<Instant>,
    },
    OpenAgain,
}

/// Opening it changes something too. One that was just opened gets its time, so that this does not go
/// on for ever.
fn next(state: State, hears_by: Option<Instant>, now: Instant) -> Next {
    match state {
        State::Taken | State::Heard => Next::Wait { hears_by: None },
        State::Silent if hears_by.is_some_and(|by| now < by) => Next::Wait { hears_by },
        State::Stopped | State::Silent => Next::OpenAgain,
    }
}

struct Engine {
    engine: Retained<AnyObject>,
    to: UnboundedSender<Vec<f32>>,
    /// Whether it has given anything since it was last started.
    heard: Arc<AtomicBool>,
}

impl Engine {
    /// One that tells `changes` when it has stopped, as another microphone took over.
    fn new(to: UnboundedSender<Vec<f32>>, changes: &mut Changes) -> Result<Self, Trouble> {
        let engine: Option<Retained<AnyObject>> = AnyClass::get(c"AVAudioEngine").and_then(|engine| unsafe {
            let new: Allocated<AnyObject> = msg_send![engine, alloc];
            msg_send![new, init]
        });
        let engine = engine.ok_or(NOT_OPENED)?;
        changes.watch(unsafe { AVAudioEngineConfigurationChangeNotification }, &engine, |_| {});
        Ok(Self { engine, to, heard: Arc::default() })
    }

    /// Starts it on the microphone there is now, again if it was started before.
    fn start(&self) -> Result<(), Trouble> {
        self.stop();
        self.heard.store(false, Ordering::Relaxed);
        self.tap()?;
        let mut error: *mut NSError = std::ptr::null_mut();
        let started: Bool = unsafe {
            let _: () = msg_send![&*self.engine, prepare];
            msg_send![&*self.engine, startAndReturnError: &mut error]
        };
        if !started.as_bool() {
            return Err(Trouble::said_or(said_by(error), "app.dictation.microphone_not_opened"));
        }
        Ok(())
    }

    fn stop(&self) {
        unsafe {
            if let Some(input) = self.input() {
                let _: () = msg_send![&*input, removeTapOnBus: 0_usize];
            }
            let _: () = msg_send![&*self.engine, stop];
        }
    }

    fn runs(&self) -> bool {
        let running: Bool = unsafe { msg_send![&*self.engine, isRunning] };
        running.as_bool()
    }

    fn input(&self) -> Option<Retained<AnyObject>> {
        unsafe { msg_send![&*self.engine, inputNode] }
    }

    fn tap(&self) -> Result<(), Trouble> {
        let input = self.input().ok_or(NONE_HERE)?;
        let (from, given): (Option<Retained<AnyObject>>, Option<Retained<AnyObject>>) = unsafe {
            (msg_send![&*input, inputFormatForBus: 0_usize], msg_send![&*input, outputFormatForBus: 0_usize])
        };
        let (from, given) = from.zip(given).ok_or(NONE_HERE)?;
        let ([from_rate, given_rate], [from_channels, given_channels]) =
            ([&from, &given].map(rate), [&from, &given].map(channels));
        log::debug!("microphone: {from_rate} Hz, {from_channels} channels, given at {given_rate} Hz, {given_channels}");
        if from_rate <= 0.0 || given_rate <= 0.0 || from_channels == 0 || given_channels == 0 {
            return Err(NONE_HERE);
        }
        if cfg!(target_os = "macos") && (from_rate - given_rate).abs() > 0.5 {
            return Err(Trouble::Known("app.dictation.microphone_changing"));
        }

        let to = self.to.clone();
        let heard = Arc::clone(&self.heard);
        // Made of the first valid buffer, retrying on subsequent buffers if initialization failed.
        let converter: std::sync::Mutex<Option<Converter>> = std::sync::Mutex::new(None);
        let tap = RcBlock::new(move |sound: *mut AnyObject, _when: *mut AnyObject| {
            autoreleasepool(|_| {
                let Some(sound) = (unsafe { sound.as_ref() }) else { return };
                let Ok(mut slot) = converter.lock() else { return };
                if slot.is_none() {
                    *slot = Converter::from(sound);
                }
                let Some(conv) = slot.as_ref() else { return };
                let samples = conv.convert(sound);
                if !samples.is_empty() {
                    heard.store(true, Ordering::Relaxed);
                    let _ = to.send(samples);
                }
            });
        });
        unsafe {
            let _: () = msg_send![
                &*input,
                installTapOnBus: 0_usize,
                bufferSize: TAP_FRAMES,
                format: None::<&AnyObject>,
                block: &*tap
            ];
        }
        Ok(())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        autoreleasepool(|_| self.stop());
    }
}

fn rate(format: &Retained<AnyObject>) -> f64 {
    unsafe { msg_send![&**format, sampleRate] }
}

fn channels(format: &Retained<AnyObject>) -> u32 {
    unsafe { msg_send![&**format, channelCount] }
}

/// Turns what a microphone gives, at its own rate, into mono samples at [`SAMPLE_RATE`]. It remembers
/// the end of one buffer for the start of the next.
struct Converter {
    converter: Retained<AnyObject>,
    /// How many samples it gives for each it takes.
    per_frame: f64,
}

impl Converter {
    /// One for `sound` and all that is like it.
    fn from(sound: &AnyObject) -> Option<Self> {
        let given: Option<Retained<AnyObject>> = unsafe { msg_send![sound, format] };
        let given = given?;
        let given_rate = rate(&given);
        if !given_rate.is_finite() || given_rate <= 0.0 {
            log::warn!("the microphone reported an invalid sample rate: {given_rate}");
            return None;
        }
        let converter: Option<Retained<AnyObject>> = AnyClass::get(c"AVAudioConverter").and_then(|converter| unsafe {
            let new: Allocated<AnyObject> = msg_send![converter, alloc];
            msg_send![new, initFromFormat: &*given, toFormat: &*format()?]
        });
        if converter.is_none() {
            log::warn!("the microphone's sound can't be converted from {given_rate} Hz");
        }
        Some(Self { converter: converter?, per_frame: f64::from(SAMPLE_RATE) / given_rate })
    }

    fn convert(&self, sound: &AnyObject) -> Vec<f32> {
        // `AVAudioConverterInputStatus` and `AVAudioConverterOutputStatus`
        const HAVE_DATA: isize = 0;
        const NO_DATA_NOW: isize = 1;
        const ERROR: isize = 3;
        /// More than a converter holds back of one buffer and gives with the next.
        const SPARE: u32 = 256;

        let frames: u32 = unsafe { msg_send![sound, frameLength] };
        let scaled = (f64::from(frames) * self.per_frame).ceil();
        if !scaled.is_finite() || scaled < 0.0 || scaled > f64::from(u32::MAX - SPARE) {
            return Vec::new();
        }
        let Some(converted) = buffer((scaled as u32).saturating_add(SPARE)) else {
            return Vec::new();
        };
        let taken = Cell::new(false);
        let sound = std::ptr::from_ref(sound).cast_mut();
        let more = StackBlock::new(|_frames: u32, status: *mut isize| -> *mut AnyObject {
            let taken = taken.replace(true);
            unsafe { status.write(if taken { NO_DATA_NOW } else { HAVE_DATA }) };
            if taken { std::ptr::null_mut() } else { sound }
        });
        let mut error: *mut NSError = std::ptr::null_mut();
        let status: isize = unsafe {
            msg_send![&*self.converter, convertToBuffer: &*converted, error: &mut error, withInputFromBlock: &*more]
        };
        if status == ERROR {
            log::warn!("the microphone's sound was not converted: {:?}", said_by(error));
            return Vec::new();
        }
        samples_in(&converted)
    }
}

/// Whether what is listened to has changed. A change wakes the thread this was made on.
#[derive(Default)]
struct Changes {
    happened: Arc<AtomicBool>,
    observers: Vec<Retained<AnyObject>>,
}

impl Changes {
    /// Takes each `notification` from `about` as a change, once `note` has read it.
    fn watch(&mut self, notification: *const AnyObject, about: &AnyObject, note: impl Fn(&AnyObject) + 'static) {
        let Some(center) = notification_center() else { return };
        let happened = Arc::clone(&self.happened);
        let listener = thread::current();
        let noticed = RcBlock::new(move |notification: *mut AnyObject| {
            if let Some(notification) = unsafe { notification.as_ref() } {
                note(notification);
            }
            happened.store(true, Ordering::Release);
            listener.unpark();
        });
        let observer: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                &*center,
                addObserverForName: notification,
                object: about,
                queue: None::<&AnyObject>,
                usingBlock: &*noticed
            ]
        };
        self.observers.extend(observer);
    }

    /// Waits for the next change, or until `at`, and gives whether to go on: not once `closing`, which
    /// is set by who then wakes this thread.
    fn wait(&self, at: Option<Instant>, closing: &AtomicBool) -> bool {
        while !closing.load(Ordering::Acquire) {
            if self.happened.swap(false, Ordering::AcqRel) || at.is_some_and(|at| at <= Instant::now()) {
                return true;
            }
            match at {
                Some(at) => thread::park_timeout(at.saturating_duration_since(Instant::now())),
                None => thread::park(),
            }
        }
        false
    }
}

/// Waits for `time`, or until `closing`.
fn rest(time: Duration, closing: &AtomicBool) {
    let until = Instant::now() + time;
    while !closing.load(Ordering::Acquire) && Instant::now() < until {
        thread::park_timeout(until.saturating_duration_since(Instant::now()));
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        let Some(center) = notification_center() else { return };
        for observer in &self.observers {
            let _: () = unsafe { msg_send![&*center, removeObserver: &**observer] };
        }
    }
}

fn notification_center() -> Option<Retained<AnyObject>> {
    AnyClass::get(c"NSNotificationCenter").and_then(|center| unsafe { msg_send![center, defaultCenter] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_opened_again_once_it_stops_or_is_not_heard_in_time() {
        let now = Instant::now();
        let (soon, past) = (Some(now + HEARS_WITHIN), Some(now));
        let wait = |hears_by| Next::Wait { hears_by };
        assert_eq!(next(State::Heard, soon, now), wait(None));
        assert_eq!(next(State::Stopped, None, now), Next::OpenAgain, "headphones were unplugged");
        assert_eq!(next(State::Silent, soon, now), wait(soon), "opening it changed something");
        assert_eq!(next(State::Silent, past, now), Next::OpenAgain);
        assert_eq!(next(State::Taken, past, now), wait(None), "a call has it");
        assert_eq!(next(State::Stopped, None, now), Next::OpenAgain, "the call is over");
    }

    /// A second of a 440 Hz tone at 48 kHz in stereo, in pieces as a microphone gives them.
    #[test]
    fn sound_at_another_rate_is_heard_at_sixteen_kilohertz() {
        const RATE: usize = 48_000;
        const PIECE: usize = 1024;
        let format: Retained<AnyObject> = unsafe {
            let new: Allocated<AnyObject> = msg_send![AnyClass::get(c"AVAudioFormat").unwrap(), alloc];
            msg_send![new, initStandardFormatWithSampleRate: RATE as f64, channels: 2_u32]
        };
        let tone = |at: usize| (at as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.5;
        let piece = |start: usize| -> Retained<AnyObject> {
            unsafe {
                let new: Allocated<AnyObject> = msg_send![AnyClass::get(c"AVAudioPCMBuffer").unwrap(), alloc];
                let piece: Retained<AnyObject> =
                    msg_send![new, initWithPCMFormat: &*format, frameCapacity: PIECE as u32];
                let _: () = msg_send![&*piece, setFrameLength: PIECE as u32];
                let channels: *const *mut f32 = msg_send![&*piece, floatChannelData];
                for channel in 0..2 {
                    let into = std::slice::from_raw_parts_mut(*channels.add(channel), PIECE);
                    into.iter_mut().enumerate().for_each(|(at, sample)| *sample = tone(start + at));
                }
                piece
            }
        };
        let converter = Converter::from(&piece(0)).expect("AVFAudio converts it");
        let heard: Vec<f32> = (0..RATE).step_by(PIECE).flat_map(|start| converter.convert(&piece(start))).collect();

        let expected = RATE.div_ceil(PIECE) * PIECE / 3;
        assert!(heard.len().abs_diff(expected) < 200, "{} samples of {expected}", heard.len());
        let loudest = heard.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!((loudest - 0.5).abs() < 0.05, "as loud as it was: {loudest}");
        let rises = heard.windows(2).filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count();
        assert!(rises.abs_diff(440 * expected / 16_000) <= 4, "the same tone, with no gaps between pieces: {rises}");
    }
}
