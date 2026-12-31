//! Speech-to-text with Apple's `Speech` framework, on this device where it can be.

use std::cell::RefCell;

use block2::RcBlock;
use objc2::{
    msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
    sel,
};
use objc2_foundation::{NSError, NSString};
use tokio::sync::{
    mpsc::{UnboundedSender, unbounded_channel},
    oneshot,
};

use super::{
    Event, NOT_HERE, NOT_STARTED, Trouble,
    hearing::{Hearing, TimeLeft},
};
use crate::audio::{
    Sound,
    apple::{buffer_of, said_by},
};

#[link(name = "Speech", kind = "framework")]
unsafe extern "C" {}

// `SFSpeechRecognizerAuthorizationStatus`
const NOT_DETERMINED: isize = 0;
const AUTHORIZED: isize = 3;
// `SFSpeechRecognitionTaskHint`
const DICTATION: isize = 1;

const NOT_ALLOWED: Trouble = Trouble::Known(if cfg!(target_os = "ios") {
    "app.dictation.allow_recognition_ios"
} else {
    "app.dictation.allow_recognition_mac"
});

pub(super) async fn dictate(hearing: Hearing) -> Result<Event, Trouble> {
    allowed().await?;
    let recognition = Recognition::new()?;
    hearing.by(|sound, tell| recognition.recognize(sound, tell)).await
}

/// Asks the person for speech recognition, unless they have answered before.
async fn allowed() -> Result<(), Trouble> {
    let (answer, answered) = oneshot::channel();
    ask(answer);
    match answered.await {
        Ok(true) => Ok(()),
        Ok(false) => Err(NOT_ALLOWED),
        Err(_) => Err(NOT_HERE),
    }
}

fn ask(answer: oneshot::Sender<bool>) {
    let Some(recognizer) = AnyClass::get(c"SFSpeechRecognizer") else { return };
    let status: isize = unsafe { msg_send![recognizer, authorizationStatus] };
    if status != NOT_DETERMINED {
        let _ = answer.send(status == AUTHORIZED);
        return;
    }
    let answer = RefCell::new(Some(answer));
    let answered = RcBlock::new(move |status: isize| {
        if let Some(answer) = answer.take() {
            let _ = answer.send(status == AUTHORIZED);
        }
    });
    let _: () = unsafe { msg_send![recognizer, requestAuthorization: &*answered] };
}

/// What `Speech` says as it goes: what it has made out, whether that is all, and what went wrong.
struct Said {
    text: Option<String>,
    is_final: bool,
    error: Option<Trouble>,
}

/// One recognition, called off when this is dropped before it has ended.
struct Recognition {
    recognizer: Retained<AnyObject>,
    request: Retained<AnyObject>,
    task: Option<Retained<AnyObject>>,
}

impl Recognition {
    fn new() -> Result<Self, Trouble> {
        autoreleasepool(|_| {
            let recognizer =
                new(c"SFSpeechRecognizer").ok_or(Trouble::Known("app.dictation.recognition_not_in_language"))?;
            let available: Bool = unsafe { msg_send![&*recognizer, isAvailable] };
            if !available.as_bool() {
                return Err(Trouble::Known("app.dictation.recognition_not_now"));
            }
            let request = new(c"SFSpeechAudioBufferRecognitionRequest").ok_or(NOT_HERE)?;
            unsafe {
                let _: () = msg_send![&*request, setShouldReportPartialResults: Bool::YES];
                if cfg!(target_os = "ios") {
                    let _: () = msg_send![&*request, setTaskHint: DICTATION];
                    let punctuates: Bool = msg_send![&*request, respondsToSelector: sel!(setAddsPunctuation:)];
                    if punctuates.as_bool() {
                        let _: () = msg_send![&*request, setAddsPunctuation: Bool::YES];
                    }
                } else {
                    let on_device: Bool = msg_send![&*recognizer, supportsOnDeviceRecognition];
                    let _: () = msg_send![&*request, setRequiresOnDeviceRecognition: on_device];
                }
            }
            Ok(Self { recognizer, request, task: None })
        })
    }

    async fn recognize(mut self, mut sound: Sound, tell: UnboundedSender<Event>) -> Event {
        let (say, mut said) = unbounded_channel();
        if !autoreleasepool(|_| self.start(say)) {
            return Event::Error(NOT_STARTED);
        }
        let mut made_out = false;
        let mut time_left = TimeLeft::default();
        loop {
            tokio::select! {
                samples = sound.recv(), if !time_left.finishing() => match samples {
                    Some(samples) => autoreleasepool(|_| self.hear(&samples)),
                    None => {
                        self.end();
                        time_left.finish();
                    }
                },
                Some(Said { text, is_final, error }) = said.recv() => {
                    let text = text.filter(|text| !text.trim().is_empty());
                    if is_final {
                        return Event::Final(text.unwrap_or_default());
                    }
                    let over = text.is_none() && error.is_none();
                    if let Some(text) = text {
                        made_out = true;
                        let _ = tell.send(Event::Partial(text));
                    }
                    let finishing = time_left.finishing();
                    match error {
                        Some(why) if !(finishing && made_out) => return Event::Error(why),
                        Some(_) => return Event::Stopped,
                        None if finishing && over => return Event::Stopped,
                        None => {}
                    }
                }
                () = time_left.over() => return Event::Stopped,
            }
        }
    }

    /// Whether it could be started. What it makes out goes to `say`.
    fn start(&mut self, say: UnboundedSender<Said>) -> bool {
        let heard = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            let (text, is_final) = unsafe { result.as_ref() }.map_or((None, false), |result| unsafe {
                let is_final: Bool = msg_send![result, isFinal];
                let best: Option<Retained<AnyObject>> = msg_send![result, bestTranscription];
                let text: Option<Retained<NSString>> = best.and_then(|best| msg_send![&*best, formattedString]);
                (text.map(|text| text.to_string()), is_final.as_bool())
            });
            let error =
                (!error.is_null()).then(|| Trouble::said_or(said_by(error), "app.dictation.recognition_stopped"));
            let _ = say.send(Said { text, is_final, error });
        });
        self.task =
            unsafe { msg_send![&*self.recognizer, recognitionTaskWithRequest: &*self.request, resultHandler: &*heard] };
        self.task.is_some()
    }

    fn hear(&self, samples: &[f32]) {
        if let Some(sound) = buffer_of(samples) {
            let _: () = unsafe { msg_send![&*self.request, appendAudioPCMBuffer: &*sound] };
        }
    }

    /// Has it make out what it has heard, as there is no more.
    fn end(&self) {
        unsafe {
            let _: () = msg_send![&*self.request, endAudio];
            if let Some(task) = &self.task {
                let _: () = msg_send![&**task, finish];
            }
        }
    }
}

impl Drop for Recognition {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            let _: () = unsafe { msg_send![&**task, cancel] };
        }
    }
}

fn new(class: &std::ffi::CStr) -> Option<Retained<AnyObject>> {
    AnyClass::get(class).and_then(|class| unsafe {
        let new: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![new, init]
    })
}
