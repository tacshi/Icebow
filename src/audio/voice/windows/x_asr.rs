//! Speech-to-text with X-ASR, a model for English and Chinese that makes words out as they are
//! said, even mixed, and punctuates them. sherpa-onnx runs it.

use std::{path::Path, sync::OnceLock};

use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};
use tokio::sync::mpsc::UnboundedSender;

use super::sound::{Session, Sound};
use crate::voice::Event;

/// Kept once loaded, which takes some seconds. Holds `None` if it can't be.
static RECOGNIZER: OnceLock<Option<OnlineRecognizer>> = OnceLock::new();

/// Whether it makes out the language Windows calls `language`. It writes Chinese in simplified
/// characters, so traditional Chinese is left to SAPI.
pub(super) fn speaks(language: u16) -> bool {
    const ENGLISH: u16 = 0x09;
    const CHINESE_IN_CHINA: u16 = 0x0804;
    const CHINESE_IN_SINGAPORE: u16 = 0x1004;
    let primary = language & 0x3FF;
    let failed = RECOGNIZER.get().is_some_and(Option::is_none);
    !failed && (primary == ENGLISH || matches!(language, CHINESE_IN_CHINA | CHINESE_IN_SINGAPORE))
}

/// Listens until told to finish or stop, and returns the event that ends the dictation.
pub(super) fn dictate(mut sound: Sound, model: &Path, session: &Session, tx: &UnboundedSender<Event>) -> Event {
    let _ = tx.send(Event::Started);
    std::thread::scope(|threads| {
        // What is said while it loads is kept, and made out as soon as it has.
        let loading = threads.spawn(|| RECOGNIZER.get_or_init(|| load(model)).as_ref());
        let mut waiting = Vec::new();
        let mut speech = None;
        let mut said = String::new();
        while let Some(samples) = sound.next() {
            waiting.extend(samples);
            if speech.is_none() {
                speech = RECOGNIZER.get().and_then(Option::as_ref).map(Speech::new);
            }
            if let Some(speech) = &speech {
                let now = speech.hear(sound.sample_rate, &std::mem::take(&mut waiting));
                if now != said {
                    said.clone_from(&now);
                    let _ = tx.send(Event::Partial(now));
                }
            }
        }
        if session.cancelled() || tx.is_closed() {
            return Event::Stopped;
        }
        let Some(recognizer) = loading.join().ok().flatten() else {
            return Event::Error(
                "Icebow couldn't load its speech recognition. Windows' own is used from now on.".to_owned(),
            );
        };
        Event::Final(speech.unwrap_or_else(|| Speech::new(recognizer)).end(sound.sample_rate, &waiting))
    })
}

fn load(model: &Path) -> Option<OnlineRecognizer> {
    let file = |name: &str| Some(model.join(name).to_string_lossy().into_owned());
    let mut config = OnlineRecognizerConfig::default();
    config.model_config.transducer.encoder = file("encoder.int8.onnx");
    config.model_config.transducer.decoder = file("decoder.onnx");
    config.model_config.transducer.joiner = file("joiner.int8.onnx");
    config.model_config.tokens = file("tokens.txt");
    config.model_config.num_threads = 2;
    let loaded = OnlineRecognizer::create(&config);
    if loaded.is_none() {
        log::warn!("the speech model in {} could not be loaded", model.display());
    }
    loaded
}

/// What is said in one dictation, made out as it comes.
struct Speech<'a> {
    recognizer: &'a OnlineRecognizer,
    stream: OnlineStream,
}

impl<'a> Speech<'a> {
    fn new(recognizer: &'a OnlineRecognizer) -> Self {
        Self { recognizer, stream: recognizer.create_stream() }
    }

    /// Takes more of it, and returns all that has been made out so far.
    fn hear(&self, sample_rate: u32, samples: &[f32]) -> String {
        self.stream.accept_waveform(sample_rate as i32, samples);
        self.text()
    }

    /// Takes the last of it. The model needs to hear some quiet after the last word.
    fn end(self, sample_rate: u32, samples: &[f32]) -> String {
        self.stream.accept_waveform(sample_rate as i32, samples);
        self.stream.accept_waveform(sample_rate as i32, &vec![0.0; sample_rate as usize]);
        self.stream.input_finished();
        self.text()
    }

    fn text(&self) -> String {
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
        }
        self.recognizer.get_result(&self.stream).map(|result| tidy(&result.text)).unwrap_or_default()
    }
}

/// Without the spaces the model puts after Chinese punctuation, which is wide enough already.
fn tidy(text: &str) -> String {
    let wide = |c: char| matches!(c, '\u{3001}' | '\u{3002}' | '\u{FF01}'..='\u{FF1F}');
    let mut tidied = String::with_capacity(text.len());
    for c in text.trim().chars() {
        if c != ' ' || !tidied.ends_with(wide) {
            tidied.push(c);
        }
    }
    tidied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_and_simplified_chinese_are_its_languages() {
        let [american, british, china, taiwan, japanese] = [0x0409, 0x0809, 0x0804, 0x0404, 0x0411];
        assert!(speaks(american) && speaks(british) && speaks(china));
        assert!(!speaks(taiwan) && !speaks(japanese));
    }

    #[test]
    fn chinese_punctuation_is_followed_by_no_space() {
        assert_eq!(tidy(" 运行测试， 然后提交。 OK, go on "), "运行测试，然后提交。OK, go on");
    }
}
