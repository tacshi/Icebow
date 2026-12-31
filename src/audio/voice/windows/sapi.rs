//! Speech-to-text with SAPI, which comes with Windows. Unlike the newer Windows speech API, it takes
//! audio from anywhere, so it can listen to a remote's own microphone. It works offline, in the
//! language chosen for speech recognition in Windows.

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

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, E_POINTER, S_FALSE, S_OK},
        Globalization::GetUserDefaultUILanguage,
        Media::{
            Audio::WAVEFORMATEX,
            Speech::{
                ISpRecoContext, ISpRecoResult, ISpRecognizer, ISpStreamFormat, ISpStreamFormat_Impl,
                SPEI_END_SR_STREAM, SPEI_HYPOTHESIS, SPEI_RECOGNITION, SPET_LPARAM_IS_OBJECT, SPET_LPARAM_IS_POINTER,
                SPET_LPARAM_IS_STRING, SPET_LPARAM_IS_TOKEN, SPEVENT, SPEVENTLPARAMTYPE, SPLO_STATIC,
                SPRECOGNIZERSTATUS, SPRS_ACTIVE, SpInprocRecognizer,
            },
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree, ISequentialStream_Impl, IStream,
            IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STREAM_SEEK,
        },
    },
    core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement},
};

use crate::{
    audio::{
        Sound,
        microphone::windows::{FORMAT_IS_WAVEFORMATEX, pcm_format},
    },
    voice::Event,
};

const POLL: Duration = Duration::from_millis(40);
/// How long the last words get to be made out once the button is let go.
const FINISH_WITHIN: Duration = Duration::from_millis(2_500);

/// A remote's mic is quiet: speech from an RC003 peaks at a twelfth of full scale. This is the most
/// it is turned up.
const MAX_GAIN: f32 = 4.0;

/// The language chosen for speech recognition in Windows, or that of Windows if there is none.
pub(super) fn language() -> u16 {
    let chosen = || unsafe {
        let recognizer: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)?;
        let mut status = SPRECOGNIZERSTATUS::default();
        recognizer.GetStatus(&mut status)?;
        Result::Ok(status.aLangID[0])
    };
    chosen().ok().filter(|language| *language != 0).unwrap_or_else(|| unsafe { GetUserDefaultUILanguage() })
}

/// Makes out `sound` to its end, and returns the event that ends the dictation.
pub(super) fn make_out(sound: Sound, tell: &UnboundedSender<Event>, called_off: &dyn Fn() -> bool) -> Result<Event> {
    let over = Arc::new(AtomicBool::new(false));
    unsafe {
        let recognizer: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)?;
        let stream: ISpStreamFormat = PcmStream::new(sound, Arc::clone(&over)).into();
        recognizer.SetInput(&stream, true)?;
        let context = recognizer.CreateRecoContext()?;
        context.SetNotifyWin32Event()?;
        let interest = interest_in(&[SPEI_HYPOTHESIS.0, SPEI_RECOGNITION.0, SPEI_END_SR_STREAM.0]);
        context.SetInterest(interest, interest)?;
        let grammar = context.CreateGrammar(0)?;
        grammar.LoadDictation(PCWSTR::null(), SPLO_STATIC)?;
        grammar.SetDictationState(SPRS_ACTIVE)?;

        let mut transcript = Transcript::default();
        let mut finish_by = None;
        loop {
            // Times out with `S_FALSE`, which is as good a moment as any to look around.
            let _ = context.WaitForNotifyEvent(POLL.as_millis() as u32);
            if called_off() {
                return Ok(Event::Stopped);
            }
            let ended = take_events(&context, &mut transcript, tell);
            if over.load(Ordering::Acquire) && finish_by.is_none() {
                finish_by = Some(Instant::now() + FINISH_WITHIN);
            }
            if ended || finish_by.is_some_and(|by| Instant::now() >= by) {
                return Ok(Event::Final(transcript.text()));
            }
        }
    }
}

/// Reads everything the recognizer has said. Returns whether its input ended.
fn take_events(context: &ISpRecoContext, transcript: &mut Transcript, tell: &UnboundedSender<Event>) -> bool {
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
            let _ = tell.send(Event::Partial(transcript.text()));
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
struct PcmStream(Mutex<PcmState>);

struct PcmState {
    sound: Sound,
    /// Set once all of the sound has been read.
    over: Arc<AtomicBool>,
    /// SAPI makes speech out better when it is louder.
    volume: Volume,
    waiting: VecDeque<u8>,
    read: u64,
}

impl PcmStream {
    fn new(sound: Sound, over: Arc<AtomicBool>) -> Self {
        Self(Mutex::new(PcmState { sound, over, volume: Volume::default(), waiting: VecDeque::new(), read: 0 }))
    }
}

impl PcmState {
    /// Waits for `wanted` bytes, or for the audio to end.
    fn fill(&mut self, wanted: usize) {
        while self.waiting.len() < wanted {
            let Some(samples) = self.sound.blocking_recv() else {
                self.over.store(true, Ordering::Release);
                return;
            };
            let gain = self.volume.gain(&samples);
            self.waiting.extend(samples.iter().flat_map(|s| to_i16(s * gain).to_le_bytes()));
        }
    }
}

/// How far quiet speech is to be turned up: less so the louder it already is, as clipped speech
/// can't be made out.
#[derive(Default)]
struct Volume {
    /// The loudest sample lately, fading so that one click doesn't keep the rest quiet.
    peak: f32,
}

impl Volume {
    fn gain(&mut self, samples: &[f32]) -> f32 {
        const FADE_PER_SAMPLE: f32 = 0.999_95;
        const CEILING: f32 = 0.9;
        let loudest = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        self.peak = loudest.max(self.peak * FADE_PER_SAMPLE.powi(samples.len() as i32));
        (CEILING / self.peak.max(f32::EPSILON)).clamp(1.0, MAX_GAIN)
    }
}

fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
}

impl ISpStreamFormat_Impl for PcmStream_Impl {
    fn GetFormat(&self, format_id: *const GUID) -> Result<*mut WAVEFORMATEX> {
        unsafe {
            let format = CoTaskMemAlloc(size_of::<WAVEFORMATEX>()).cast::<WAVEFORMATEX>();
            if format.is_null() || format_id.is_null() {
                return Err(E_POINTER.into());
            }
            format.write(pcm_format());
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
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.fill(wanted as usize);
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
            let read = self.0.lock().unwrap_or_else(PoisonError::into_inner).read;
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
        let heard = |volume: &mut Volume, level: f32| level * volume.gain(&[level, -level]);
        assert!((heard(&mut Volume::default(), 0.08) - 0.32).abs() < 0.001);
        assert!((heard(&mut Volume::default(), 0.5) - 0.9).abs() < 0.001);
        assert!((heard(&mut Volume::default(), 1.0) - 1.0).abs() < 0.001);

        // A click holds the volume down for a moment, not for the rest of the dictation.
        let mut volume = Volume::default();
        heard(&mut volume, 0.9);
        assert!(heard(&mut volume, 0.08) < 0.1);
        volume.gain(&[0.0; 48_000]);
        assert!((heard(&mut volume, 0.08) - 0.32).abs() < 0.001);
    }
}
