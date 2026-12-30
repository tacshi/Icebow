//! What a dictation hears: live audio from a remote or this computer's microphone, until the
//! person is done.

use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, error::TryRecvError, unbounded_channel};
use windows::{
    Win32::{
        Media::{
            Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX},
            Speech::{ISpAudio, SPAS_CLOSED, SPAS_RUN, SpMMAudioIn},
        },
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
    },
    core::{GUID, Result},
};

use crate::voice::Event;

const LEVEL_EVERY: Duration = Duration::from_millis(50);
/// How long audio still on its way is waited for once the button is let go.
const DRAIN_WITHIN: Duration = Duration::from_millis(250);

/// A remote's mic is quiet: speech from an RC003 peaks at a twelfth of full scale. This is the most
/// it is turned up.
const MAX_GAIN: f32 = 4.0;

pub(super) const MIC_SAMPLE_RATE: u32 = 16_000;

/// `SPDFID_WaveFormatEx`, which the bindings leave out.
pub(super) const FORMAT_IS_WAVEFORMATEX: GUID = GUID::from_u128(0xC31ADBAE_527F_4FF5_A230_F62BB61FF70C);

/// What the person has asked of a dictation since it began.
#[derive(Default)]
pub(super) struct Session {
    finishing: AtomicBool,
    cancelled: AtomicBool,
}

impl Session {
    pub(super) fn finish(&self) {
        self.finishing.store(true, Ordering::SeqCst);
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub(super) fn finishing(&self) -> bool {
        self.finishing.load(Ordering::SeqCst)
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// The audio of one dictation, which shows its level as it is taken.
pub(super) struct Sound {
    pub(super) sample_rate: u32,
    session: Arc<Session>,
    heard: UnboundedReceiver<Vec<f32>>,
    tx: UnboundedSender<Event>,
    level_at: Option<Instant>,
    volume: Volume,
}

impl Sound {
    pub(super) fn new(
        sample_rate: u32,
        heard: UnboundedReceiver<Vec<f32>>,
        session: Arc<Session>,
        tx: UnboundedSender<Event>,
    ) -> Self {
        Self { sample_rate, session, heard, tx, level_at: None, volume: Volume::default() }
    }

    /// Waits for the next of it. `None` once the person is done, or has called the dictation off.
    pub(super) fn next(&mut self) -> Option<Vec<f32>> {
        let mut drain_by = None;
        while !self.session.cancelled() && !self.tx.is_closed() {
            match self.heard.try_recv() {
                Ok(samples) => {
                    self.show_level(&samples);
                    return Some(samples);
                }
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => {
                    if self.session.finishing()
                        && Instant::now() >= *drain_by.get_or_insert_with(|| Instant::now() + DRAIN_WITHIN)
                    {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        None
    }

    fn show_level(&mut self, samples: &[f32]) {
        let gain = self.volume.gain(samples);
        if samples.is_empty() || self.level_at.is_some_and(|at| at.elapsed() < LEVEL_EVERY) {
            return;
        }
        self.level_at = Some(Instant::now());
        let _ = self.tx.send(Event::Level((level(samples) * gain).clamp(0.0, 1.0)));
    }
}

/// How far quiet speech is to be turned up: less so the louder it already is, as clipped speech
/// can't be made out.
#[derive(Default)]
pub(super) struct Volume {
    /// The loudest sample lately, fading so that one click doesn't keep the rest quiet.
    peak: f32,
}

impl Volume {
    pub(super) fn gain(&mut self, samples: &[f32]) -> f32 {
        const FADE_PER_SAMPLE: f32 = 0.999_95;
        const CEILING: f32 = 0.9;
        let loudest = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        self.peak = loudest.max(self.peak * FADE_PER_SAMPLE.powi(samples.len() as i32));
        (CEILING / self.peak.max(f32::EPSILON)).clamp(1.0, MAX_GAIN)
    }
}

/// How loud the samples are, with loud enough speech spread over most of 0 to 1.
fn level(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    mean.sqrt() * 6.0
}

/// Mono 16-bit samples, as Windows describes them.
pub(super) fn pcm_format(sample_rate: u32) -> WAVEFORMATEX {
    const BYTES: u16 = size_of::<i16>() as u16;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * u32::from(BYTES),
        nBlockAlign: BYTES,
        wBitsPerSample: BYTES * 8,
        cbSize: 0,
    }
}

/// Listens to the microphone chosen in Windows, at [`MIC_SAMPLE_RATE`], until the dictation is over.
pub(super) fn from_default_mic(session: &Arc<Session>) -> Result<UnboundedReceiver<Vec<f32>>> {
    let (tx, rx) = unbounded_channel();
    let (opened_tx, opened) = std::sync::mpsc::channel();
    let session = Arc::clone(session);
    std::thread::Builder::new().name("icebow-microphone".to_owned()).spawn(move || {
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        match open_default_mic() {
            Ok(mic) => {
                let _ = opened_tx.send(Ok(()));
                pump(&mic, &session, &tx);
                let _ = unsafe { mic.SetState(SPAS_CLOSED, 0) };
            }
            Err(why) => {
                let _ = opened_tx.send(Err(why));
            }
        }
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
    })?;
    // The thread always says one or the other.
    opened.recv().unwrap_or(Ok(()))?;
    Ok(rx)
}

fn open_default_mic() -> Result<ISpAudio> {
    unsafe {
        let mic: ISpAudio = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER)?;
        mic.SetFormat(&FORMAT_IS_WAVEFORMATEX, &pcm_format(MIC_SAMPLE_RATE))?;
        mic.SetState(SPAS_RUN, 0)?;
        Ok(mic)
    }
}

/// Passes on what `mic` hears, a twentieth of a second at a time, which each read waits for.
fn pump(mic: &ISpAudio, session: &Session, tx: &UnboundedSender<Vec<f32>>) {
    let mut bytes = vec![0_u8; MIC_SAMPLE_RATE as usize / 20 * size_of::<i16>()];
    while !session.finishing() && !session.cancelled() {
        let mut read = 0;
        let got = unsafe { mic.Read(bytes.as_mut_ptr().cast::<c_void>(), bytes.len() as u32, Some(&mut read)) };
        if got.is_err() || read == 0 {
            log::warn!("the microphone stopped: {got:?}");
            return;
        }
        let (pairs, _) = bytes[..read as usize].as_chunks::<2>();
        let samples = pairs.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX)).collect();
        if tx.send(samples).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
