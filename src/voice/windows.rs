//! Speech-to-text on Windows with SAPI, for a TV remote's mic button. Unlike the newer Windows
//! speech API, SAPI takes audio from anywhere, so it can listen to the remote's own microphone. It
//! works offline, in the language chosen for speech recognition in Windows.

use std::{
    collections::VecDeque,
    ffi::c_void,
    mem::size_of,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, error::TryRecvError, unbounded_channel};
use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, E_POINTER, S_FALSE, S_OK},
        Media::{
            Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX},
            Speech::{
                ISpRecoContext, ISpRecoResult, ISpRecognizer, ISpStreamFormat, ISpStreamFormat_Impl,
                SPEI_END_SR_STREAM, SPEI_HYPOTHESIS, SPEI_RECOGNITION, SPET_LPARAM_IS_OBJECT, SPET_LPARAM_IS_POINTER,
                SPET_LPARAM_IS_STRING, SPET_LPARAM_IS_TOKEN, SPEVENT, SPEVENTLPARAMTYPE, SPLO_STATIC, SPRS_ACTIVE,
                SPRST_INACTIVE, SpInprocRecognizer, SpMMAudioIn,
            },
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc,
            CoTaskMemFree, CoUninitialize, ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG,
            STGC, STREAM_SEEK,
        },
    },
    core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement},
};

use super::Event;

const POLL: Duration = Duration::from_millis(40);
const LEVEL_EVERY: Duration = Duration::from_millis(50);
/// How long the last words get to be made out once the button is let go.
const FINISH_WITHIN: Duration = Duration::from_millis(2_500);
/// How long audio still on its way is waited for once the button is let go.
const DRAIN_WITHIN: Duration = Duration::from_millis(250);

/// A remote's mic is quiet: speech from an RC003 peaks at a twelfth of full scale, and is made out
/// better when it is louder. This is the most it is turned up.
const MAX_GAIN: f32 = 4.0;

/// `SPDFID_WaveFormatEx`, which the bindings leave out.
const FORMAT_IS_WAVEFORMATEX: GUID = GUID::from_u128(0xC31ADBAE_527F_4FF5_A230_F62BB61FF70C);

/// The dictation in progress. A new one takes over from it.
static CURRENT: Mutex<Option<Arc<Session>>> = Mutex::new(None);

#[derive(Default)]
struct Session {
    finishing: AtomicBool,
    cancelled: AtomicBool,
}

impl Session {
    fn finishing(&self) -> bool {
        self.finishing.load(Ordering::SeqCst)
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

enum Source {
    DefaultMic,
    Pcm { sample_rate: u32, heard: UnboundedReceiver<Vec<f32>> },
}

pub(super) fn start() -> std::result::Result<UnboundedReceiver<Event>, String> {
    begin(Source::DefaultMic)
}

pub(super) fn start_pcm_stream(
    sample_rate: f64,
    heard: UnboundedReceiver<Vec<f32>>,
) -> std::result::Result<UnboundedReceiver<Event>, String> {
    begin(Source::Pcm { sample_rate: sample_rate as u32, heard })
}

pub(super) fn finish() {
    if let Some(session) = &*CURRENT.lock().unwrap_or_else(PoisonError::into_inner) {
        session.finishing.store(true, Ordering::SeqCst);
    }
}

pub(super) fn stop() {
    if let Some(session) = CURRENT.lock().unwrap_or_else(PoisonError::into_inner).take() {
        session.cancelled.store(true, Ordering::SeqCst);
    }
}

fn begin(source: Source) -> std::result::Result<UnboundedReceiver<Event>, String> {
    let (tx, rx) = unbounded_channel();
    let session = Arc::new(Session::default());
    if let Some(before) = CURRENT.lock().unwrap_or_else(PoisonError::into_inner).replace(Arc::clone(&session)) {
        before.cancelled.store(true, Ordering::SeqCst);
    }
    std::thread::Builder::new()
        .name("icebow-dictation".to_owned())
        .spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let ended = dictate(source, &session, &tx).unwrap_or_else(|why| {
                log::warn!("dictation failed: {why}");
                Event::Error(
                    "Windows couldn't start speech recognition. Check that a speech language is installed in \
                     Settings \u{2192} Time & language \u{2192} Speech."
                        .to_owned(),
                )
            });
            let _ = tx.send(ended);
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
        })
        .map_err(|why| format!("Couldn't start dictation: {why}"))?;
    Ok(rx)
}

/// Listens until told to finish or stop, and returns the event that ends the dictation.
fn dictate(source: Source, session: &Arc<Session>, tx: &UnboundedSender<Event>) -> Result<Event> {
    unsafe {
        let recognizer: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)?;
        let from_mic = matches!(source, Source::DefaultMic);
        let input: IUnknown = match source {
            Source::DefaultMic => CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER)?,
            Source::Pcm { sample_rate, heard } => {
                let stream: ISpStreamFormat =
                    PcmStream::new(sample_rate, heard, Arc::clone(session), tx.clone()).into();
                stream.cast()?
            }
        };
        recognizer.SetInput(&input, true)?;
        let context = recognizer.CreateRecoContext()?;
        context.SetNotifyWin32Event()?;
        let interest = interest_in(&[SPEI_HYPOTHESIS.0, SPEI_RECOGNITION.0, SPEI_END_SR_STREAM.0]);
        context.SetInterest(interest, interest)?;
        let grammar = context.CreateGrammar(0)?;
        grammar.LoadDictation(PCWSTR::null(), SPLO_STATIC)?;
        grammar.SetDictationState(SPRS_ACTIVE)?;
        let _ = tx.send(Event::Started);

        let mut transcript = Transcript::default();
        let mut finish_by = None;
        loop {
            // Times out with `S_FALSE`, which is as good a moment as any to look around.
            let _ = context.WaitForNotifyEvent(POLL.as_millis() as u32);
            if session.cancelled() || tx.is_closed() {
                return Ok(Event::Stopped);
            }
            let ended = take_events(&context, &mut transcript, tx);
            if session.finishing() && finish_by.is_none() {
                finish_by = Some(Instant::now() + FINISH_WITHIN);
                // The remote's stream ends by itself. The computer's mic has to be told.
                if from_mic {
                    recognizer.SetRecoState(SPRST_INACTIVE)?;
                }
            }
            if ended || finish_by.is_some_and(|by| Instant::now() >= by) {
                return Ok(Event::Final(transcript.text()));
            }
        }
    }
}

/// Reads everything the recognizer has said. Returns whether its input ended.
fn take_events(context: &ISpRecoContext, transcript: &mut Transcript, tx: &UnboundedSender<Event>) -> bool {
    let mut ended = false;
    loop {
        let mut event = SPEVENT::default();
        let mut fetched = 0_u32;
        if unsafe { context.GetEvents(1, &mut event, &mut fetched) }.is_err() || fetched == 0 {
            return ended;
        }
        let id = event._bitfield & 0xFFFF;
        let result = take_result(&event);
        if id == SPEI_END_SR_STREAM.0 {
            ended = true;
        } else if let Some(words) = result.and_then(|result| spoken(&result)) {
            transcript.hear(&words, id == SPEI_RECOGNITION.0);
            let _ = tx.send(Event::Partial(transcript.text()));
        }
    }
}

/// Takes over what an event carries, which is the receiver's to free.
fn take_result(event: &SPEVENT) -> Option<ISpRecoResult> {
    let carried = event.lParam.0 as *mut c_void;
    if carried.is_null() {
        return None;
    }
    match SPEVENTLPARAMTYPE(event._bitfield >> 16) {
        SPET_LPARAM_IS_OBJECT | SPET_LPARAM_IS_TOKEN => unsafe { IUnknown::from_raw(carried) }.cast().ok(),
        SPET_LPARAM_IS_POINTER | SPET_LPARAM_IS_STRING => {
            unsafe { CoTaskMemFree(Some(carried)) };
            None
        }
        _ => None,
    }
}

fn spoken(result: &ISpRecoResult) -> Option<String> {
    const WHOLE_PHRASE: u32 = u32::MAX;
    let mut text = PWSTR::null();
    unsafe {
        result.GetText(WHOLE_PHRASE, WHOLE_PHRASE, true, &mut text, None).ok()?;
        if text.is_null() {
            return None;
        }
        let words = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        words.filter(|words| !words.trim().is_empty())
    }
}

/// SAPI's `SPFEI` macro: the events asked for, and two bits that say the mask is one.
fn interest_in(events: &[i32]) -> u64 {
    events.iter().fold((1 << 30) | (1 << 33), |mask, event| mask | (1 << event))
}

/// Phrases that are settled, and the guess at the one being said.
#[derive(Default)]
struct Transcript {
    settled: String,
    guess: String,
}

impl Transcript {
    /// Takes the phrase being said as it is understood so far, or for good once `settled`.
    fn hear(&mut self, words: &str, settled: bool) {
        self.guess.clear();
        if settled {
            self.settled = joined(&self.settled, words);
        } else {
            self.guess.push_str(words);
        }
    }

    fn text(&self) -> String {
        joined(&self.settled, &self.guess)
    }
}

/// Puts two phrases together, with a space unless they are in a script written without.
fn joined(before: &str, after: &str) -> String {
    let (before, after) = (before.trim(), after.trim());
    let unspaced = |c: char| matches!(c, '\u{3000}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}');
    let tight = before.chars().next_back().is_none_or(unspaced) || after.chars().next().is_none_or(unspaced);
    if tight { format!("{before}{after}") } else { format!("{before} {after}") }
}

/// Live audio as the stream SAPI reads its input from. A read waits for sound to come, and a short
/// one says that the audio is over.
#[implement(ISpStreamFormat)]
struct PcmStream {
    sample_rate: u32,
    session: Arc<Session>,
    tx: UnboundedSender<Event>,
    state: Mutex<PcmState>,
}

struct PcmState {
    heard: UnboundedReceiver<Vec<f32>>,
    waiting: VecDeque<u8>,
    read: u64,
    level_at: Option<Instant>,
    volume: Volume,
}

/// Turns quiet speech up, and less so the louder it already is: clipped speech can't be made out.
#[derive(Default)]
struct Volume {
    /// The loudest sample lately, fading so that one click doesn't keep the rest quiet.
    peak: f32,
}

impl Volume {
    fn turn_up(&mut self, samples: &mut [f32]) {
        const FADE_PER_SAMPLE: f32 = 0.999_95;
        const CEILING: f32 = 0.9;
        let loudest = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        self.peak = loudest.max(self.peak * FADE_PER_SAMPLE.powi(samples.len() as i32));
        let gain = (CEILING / self.peak.max(f32::EPSILON)).clamp(1.0, MAX_GAIN);
        samples.iter_mut().for_each(|s| *s = (*s * gain).clamp(-1.0, 1.0));
    }
}

impl PcmStream {
    fn new(
        sample_rate: u32,
        heard: UnboundedReceiver<Vec<f32>>,
        session: Arc<Session>,
        tx: UnboundedSender<Event>,
    ) -> Self {
        let state = PcmState { heard, waiting: VecDeque::new(), read: 0, level_at: None, volume: Volume::default() };
        Self { sample_rate, session, tx, state: Mutex::new(state) }
    }

    /// Waits for `wanted` bytes, or for the audio to end.
    fn fill(&self, state: &mut PcmState, wanted: usize) {
        let mut drain_by = None;
        while state.waiting.len() < wanted && !self.session.cancelled() {
            match state.heard.try_recv() {
                Ok(mut samples) => {
                    state.volume.turn_up(&mut samples);
                    self.show_level(state, &samples);
                    state.waiting.extend(samples.iter().flat_map(|s| to_i16(*s).to_le_bytes()));
                }
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => {
                    if self.session.finishing()
                        && Instant::now() >= *drain_by.get_or_insert_with(|| Instant::now() + DRAIN_WITHIN)
                    {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn show_level(&self, state: &mut PcmState, samples: &[f32]) {
        if samples.is_empty() || state.level_at.is_some_and(|at| at.elapsed() < LEVEL_EVERY) {
            return;
        }
        state.level_at = Some(Instant::now());
        let _ = self.tx.send(Event::Level(level(samples)));
    }
}

fn to_i16(sample: f32) -> i16 {
    (sample * f32::from(i16::MAX)) as i16
}

/// How loud the samples are, from 0 to 1, with speech spread over most of that.
fn level(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    (mean.sqrt() * 6.0).clamp(0.0, 1.0)
}

impl ISpStreamFormat_Impl for PcmStream_Impl {
    fn GetFormat(&self, format_id: *const GUID) -> Result<*mut WAVEFORMATEX> {
        const BYTES: u16 = size_of::<i16>() as u16;
        unsafe {
            let format = CoTaskMemAlloc(size_of::<WAVEFORMATEX>()).cast::<WAVEFORMATEX>();
            if format.is_null() || format_id.is_null() {
                return Err(E_POINTER.into());
            }
            format.write(WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: self.sample_rate,
                nAvgBytesPerSec: self.sample_rate * u32::from(BYTES),
                nBlockAlign: BYTES,
                wBitsPerSample: BYTES * 8,
                cbSize: 0,
            });
            // An out parameter, whatever the binding says.
            format_id.cast_mut().write(FORMAT_IS_WAVEFORMATEX);
            Ok(format)
        }
    }
}

impl ISequentialStream_Impl for PcmStream_Impl {
    fn Read(&self, into: *mut c_void, wanted: u32, read: *mut u32) -> HRESULT {
        if into.is_null() {
            return E_POINTER;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.fill(&mut state, wanted as usize);
        let count = state.waiting.len().min(wanted as usize);
        for (at, byte) in state.waiting.drain(..count).enumerate() {
            unsafe { into.cast::<u8>().add(at).write(byte) };
        }
        state.read += count as u64;
        if !read.is_null() {
            unsafe { read.write(count as u32) };
        }
        if count == wanted as usize { S_OK } else { S_FALSE }
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

impl IStream_Impl for PcmStream_Impl {
    /// SAPI only seeks to ask where it is.
    fn Seek(&self, _: i64, _: STREAM_SEEK, position: *mut u64) -> Result<()> {
        if !position.is_null() {
            let read = self.state.lock().unwrap_or_else(PoisonError::into_inner).read;
            unsafe { position.write(read) };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, _: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_keeps_settled_phrases_and_replaces_the_guess() {
        let mut transcript = Transcript::default();
        transcript.hear("fix", false);
        transcript.hear("fix the bill", false);
        assert_eq!(transcript.text(), "fix the bill");
        transcript.hear("fix the build", true);
        transcript.hear("and run", false);
        assert_eq!(transcript.text(), "fix the build and run");
        assert_eq!(joined("修复构建", "然后运行"), "修复构建然后运行");
        assert_eq!(joined("", "hello"), "hello");
    }

    #[test]
    fn quiet_speech_is_turned_up_and_loud_speech_is_not_clipped() {
        let heard = |volume: &mut Volume, level: f32| {
            let mut samples = [level, -level];
            volume.turn_up(&mut samples);
            samples[0]
        };
        assert!((heard(&mut Volume::default(), 0.08) - 0.32).abs() < 0.001);
        assert!((heard(&mut Volume::default(), 0.5) - 0.9).abs() < 0.001);
        assert!((heard(&mut Volume::default(), 1.0) - 1.0).abs() < 0.001);

        // A click holds the volume down for a moment, not for the rest of the dictation.
        let mut volume = Volume::default();
        heard(&mut volume, 0.9);
        assert!(heard(&mut volume, 0.08) < 0.1);
        volume.turn_up(&mut [0.0; 48_000]);
        assert!((heard(&mut volume, 0.08) - 0.32).abs() < 0.001);
    }
}
