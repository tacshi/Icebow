//! The microphone chosen in Windows, by way of SAPI, which gives it at any rate asked for.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
};

use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Media::{
            Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX, waveInGetNumDevs},
            Speech::{ISpAudio, SPAS_CLOSED, SPAS_RUN, SpMMAudioIn},
        },
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
    },
    core::{GUID, Result as WinResult},
};

use crate::audio::{SAMPLE_RATE, Trouble};

/// `SPDFID_WaveFormatEx`, which the bindings leave out.
pub(in crate::audio) const FORMAT_IS_WAVEFORMATEX: GUID = GUID::from_u128(0xC31ADBAE_527F_4FF5_A230_F62BB61FF70C);

/// Mono 16-bit samples at [`SAMPLE_RATE`], as Windows describes them.
pub(in crate::audio) fn pcm_format() -> WAVEFORMATEX {
    const BYTES: u16 = size_of::<i16>() as u16;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(BYTES),
        nBlockAlign: BYTES,
        wBitsPerSample: BYTES * 8,
        cbSize: 0,
    }
}

/// Whether anything that records is plugged in, which a desktop computer may lack.
pub(super) fn present() -> bool {
    unsafe { waveInGetNumDevs() > 0 }
}

/// Windows asks nobody: it is for the person to turn off in its settings, and then it can't be opened.
pub(super) async fn allowed() -> Result<(), Trouble> {
    Ok(())
}

/// The microphone while it is listened to, on one thread.
pub(super) struct Listener {
    microphone: ISpAudio,
    to: UnboundedSender<Vec<f32>>,
    /// Ends once the microphone is let go of.
    _com: Com,
}

impl Listener {
    pub(super) fn open(to: UnboundedSender<Vec<f32>>) -> Result<Self, Trouble> {
        let com = Com::begin();
        let microphone = open_default().map_err(|why| {
            log::warn!("the microphone could not be opened: {why}");
            Trouble::Known("app.dictation.allow_microphone_windows")
        })?;
        Ok(Self { microphone, to, _com: com })
    }

    /// Passes on what it hears, a twentieth of a second at a time, which each read waits for.
    pub(super) fn listen(self, closing: &AtomicBool) {
        let mut bytes = vec![0_u8; SAMPLE_RATE as usize / 20 * size_of::<i16>()];
        while !closing.load(Ordering::Acquire) {
            let mut read = 0;
            let got = unsafe {
                self.microphone.Read(bytes.as_mut_ptr().cast::<c_void>(), bytes.len() as u32, Some(&mut read))
            };
            if got.is_err() || read == 0 {
                log::warn!("the microphone stopped: {got:?}");
                return;
            }
            let (pairs, _) = bytes[..read as usize].as_chunks::<2>();
            let samples = pairs.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX)).collect();
            if self.to.send(samples).is_err() {
                return;
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = unsafe { self.microphone.SetState(SPAS_CLOSED, 0) };
    }
}

fn open_default() -> WinResult<ISpAudio> {
    unsafe {
        let microphone: ISpAudio = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER)?;
        microphone.SetFormat(&FORMAT_IS_WAVEFORMATEX, &pcm_format())?;
        microphone.SetState(SPAS_RUN, 0)?;
        Ok(microphone)
    }
}

/// COM on this thread, until this is dropped.
pub(in crate::audio) struct Com(bool);

impl Com {
    pub(in crate::audio) fn begin() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
