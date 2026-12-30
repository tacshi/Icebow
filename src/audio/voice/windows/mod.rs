//! Dictation on Windows, for a TV remote's mic button. It all happens on this computer: X-ASR makes
//! out English and Chinese, and SAPI, which comes with Windows, the other languages. SAPI also
//! stands in while X-ASR's model is being downloaded, the first time the mic is used.

mod model;
mod sapi;
mod sound;
mod x_asr;

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use self::{
    model::Model,
    sound::{Session, Sound},
};
use super::Event;

/// The dictation in progress. A new one takes over from it.
static CURRENT: Mutex<Option<Arc<Session>>> = Mutex::new(None);

enum Source {
    DefaultMic,
    Pcm { sample_rate: u32, heard: UnboundedReceiver<Vec<f32>> },
}

pub(super) fn start() -> Result<UnboundedReceiver<Event>, String> {
    begin(Source::DefaultMic)
}

pub(super) fn start_pcm_stream(
    sample_rate: f64,
    heard: UnboundedReceiver<Vec<f32>>,
) -> Result<UnboundedReceiver<Event>, String> {
    begin(Source::Pcm { sample_rate: sample_rate as u32, heard })
}

pub(super) fn finish() {
    if let Some(session) = &*CURRENT.lock().unwrap_or_else(PoisonError::into_inner) {
        session.finish();
    }
}

pub(super) fn stop() {
    if let Some(session) = CURRENT.lock().unwrap_or_else(PoisonError::into_inner).take() {
        session.cancel();
    }
}

fn begin(source: Source) -> Result<UnboundedReceiver<Event>, String> {
    let (tx, rx) = unbounded_channel();
    let session = Arc::new(Session::default());
    if let Some(before) = CURRENT.lock().unwrap_or_else(PoisonError::into_inner).replace(Arc::clone(&session)) {
        before.cancel();
    }
    std::thread::Builder::new()
        .name("icebow-dictation".to_owned())
        .spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let _ = tx.send(dictate(source, &session, &tx));
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
        })
        .map_err(|why| format!("Couldn't start dictation: {why}"))?;
    Ok(rx)
}

/// Listens until told to finish or stop, and returns the event that ends the dictation.
fn dictate(source: Source, session: &Arc<Session>, tx: &UnboundedSender<Event>) -> Event {
    let (sample_rate, heard) = match source {
        Source::Pcm { sample_rate, heard } => (sample_rate, heard),
        Source::DefaultMic => match sound::from_default_mic(session) {
            Ok(heard) => (sound::MIC_SAMPLE_RATE, heard),
            Err(why) => {
                log::warn!("the microphone could not be opened: {why}");
                return Event::Error(
                    "Windows couldn't open the microphone. Check Settings \u{2192} Privacy & security \u{2192} \
                     Microphone."
                        .to_owned(),
                );
            }
        },
    };
    let sound = Sound::new(sample_rate, heard, Arc::clone(session), tx.clone());
    if x_asr::speaks(sapi::language()) {
        match model::find() {
            Model::Here(folder) => return x_asr::dictate(sound, &folder, session, tx),
            Model::Coming { percent } => {
                let _ = tx.send(Event::Downloading { percent });
            }
        }
    }
    sapi::dictate(sound, session, tx).unwrap_or_else(|why| {
        log::warn!("dictation failed: {why}");
        Event::Error(
            "Windows couldn't start speech recognition. Check that a speech language is installed in \
             Settings \u{2192} Time & language \u{2192} Speech."
                .to_owned(),
        )
    })
}
