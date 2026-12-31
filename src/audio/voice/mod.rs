//! Voice dictation into the Line. What the microphone hears, this device's or a TV remote's, is made
//! out by the device's own speech recognition: Apple's `Speech`, Android's `SpeechRecognizer`, or
//! X-ASR and SAPI on Windows. Or by another recognizer, where the person chose one ([`choose_by`]).

use std::{
    cell::RefCell,
    pin::Pin,
    rc::Rc,
    sync::{Mutex, PoisonError},
};

use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    watch,
};

use self::hearing::Hearing;
pub(crate) use self::hearing::Source;
pub(crate) use super::{SAMPLE_RATE, Sound, Trouble};
use super::{air, microphone};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as system;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod apple;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use self::apple as system;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows as system;
mod hearing;

/// Nothing on this device makes out speech.
#[cfg_attr(target_os = "windows", allow(dead_code))]
const NOT_HERE: Trouble = Trouble::Known("app.dictation.recognition_not_here");
#[cfg_attr(not(any(target_os = "android", target_os = "ios", target_os = "macos")), allow(dead_code))]
const NOT_STARTED: Trouble = Trouble::Known("app.dictation.recognition_not_started");

/// Live events emitted while dictation is active. The last is `Final`, `Stopped`, `Error` or
/// `ChosenFailed`.
#[cfg_attr(
    not(any(target_os = "ios", target_os = "android", target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Started,
    /// Better speech recognition is on its way, and a lesser one is used until it is here.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Downloading {
        percent: u8,
    },
    Level(f32),
    /// All that has been made out so far.
    Partial(String),
    Final(String),
    Stopped,
    Error(Trouble),
    /// The recognizer the person chose in place of the device's own, called `by`, could not make it
    /// out. Another is only used once they say so.
    ChosenFailed {
        by: String,
        why: String,
    },
}

/// Makes out a sound as it comes, telling what it has so far, and gives the last event.
pub(crate) type Recognize = Box<dyn FnOnce(Sound, UnboundedSender<Event>) -> Pin<Box<dyn Future<Output = Event>>>>;

/// The recognizer the person chose, or the event that says why it can't be used now.
pub(crate) type Chosen = Result<Recognize, Event>;

type Choice = Rc<dyn Fn() -> Option<Chosen>>;

thread_local! {
    static CHOICE: RefCell<Option<Choice>> = const { RefCell::new(None) };
}

/// Has `choice` say what makes out each dictation on this thread: none for the device's own speech
/// recognition.
pub(crate) fn choose_by(choice: impl Fn() -> Option<Chosen> + 'static) {
    CHOICE.replace(Some(Rc::new(choice)));
}

/// The dictation that goes on. It is told `true` once the person is done, and is called off when this
/// is dropped, as another takes its place.
static CURRENT: Mutex<Option<watch::Sender<bool>>> = Mutex::new(None);

/// One dictation, which goes on while it is listened to with [`recv`](Self::recv) and ends when this
/// is dropped.
pub(crate) struct Dictation {
    events: UnboundedReceiver<Event>,
    going_on: Option<Pin<Box<dyn Future<Output = ()>>>>,
}

impl Dictation {
    pub(crate) async fn recv(&mut self) -> Option<Event> {
        while let Some(going_on) = &mut self.going_on {
            tokio::select! {
                biased;
                event = self.events.recv() => return event,
                () = going_on => self.going_on = None,
            }
        }
        self.events.try_recv().ok()
    }
}

/// Whether what is said to a microphone can be made out on this device.
pub(crate) fn available() -> bool {
    #[cfg(test)]
    if tests::HEARS.get() {
        return true;
    }
    (cfg!(target_os = "android") || crate::keybindings::hardware_input_enabled())
        && cfg!(any(target_os = "ios", target_os = "android", target_os = "macos", target_os = "windows"))
}

/// Whether the person can dictate to this device itself, which has a microphone.
pub(crate) fn available_here() -> bool {
    available() && microphone::present()
}

/// Starts a dictation in place of the one that goes on, if any, made out by the recognizer the person
/// chose. What plugins play stops for it.
pub(crate) fn start(source: Source) -> Dictation {
    match CHOICE.with_borrow(Clone::clone).and_then(|choice| choice()) {
        None => start_own(source),
        Some(Ok(recognize)) => start_by(source, |hearing| hearing.by(recognize)),
        Some(Err(why_not)) => start_by(source, |_| async { Ok(why_not) }),
    }
}

/// As [`start`], made out by the device's own speech recognition whatever the person chose.
pub(crate) fn start_own(source: Source) -> Dictation {
    start_by(source, system::dictate)
}

fn start_by<F>(source: Source, dictate: impl FnOnce(Hearing) -> F + 'static) -> Dictation
where
    F: Future<Output = Result<Event, Trouble>>,
{
    let air = air::take();
    begin(source, |hearing| async move {
        let _until_it_ends = air;
        dictate(hearing).await
    })
}

/// Starts a dictation that `dictate` makes the text of.
fn begin<F>(source: Source, dictate: impl FnOnce(Hearing) -> F + 'static) -> Dictation
where
    F: Future<Output = Result<Event, Trouble>>,
{
    let (done, finish) = watch::channel(false);
    let mut called_off = finish.clone();
    // Dropping the one before calls that off.
    drop(CURRENT.lock().unwrap_or_else(PoisonError::into_inner).replace(done));
    let (tell, events) = unbounded_channel();
    let going_on = async move {
        let last = tokio::select! {
            biased;
            _ = async { while called_off.changed().await.is_ok() {} } => Event::Stopped,
            last = dictate(Hearing { source, finish, tell: tell.clone() }) => last.unwrap_or_else(Event::Error),
        };
        let _ = tell.send(last);
    };
    Dictation { events, going_on: Some(Box::pin(going_on)) }
}

/// Tells the dictation that the person is done, so that it ends with what they said.
pub(crate) fn finish() {
    if let Some(done) = &*CURRENT.lock().unwrap_or_else(PoisonError::into_inner) {
        done.send_replace(true);
    }
}

/// Calls the dictation off and lets go of the microphone.
pub(crate) fn stop() {
    drop(CURRENT.lock().unwrap_or_else(PoisonError::into_inner).take());
}

#[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos", target_os = "windows")))]
mod system {
    use super::{Event, NOT_HERE, Trouble, hearing::Hearing};

    pub(super) async fn dictate(_: Hearing) -> Result<Event, Trouble> {
        Err(NOT_HERE)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use tokio::time::timeout;

    use super::*;
    use crate::audio::ONE_TEST_AT_A_TIME;

    thread_local! {
        /// Whether the app on this thread can dictate, as by the mic button of a remote.
        pub(crate) static HEARS: Cell<bool> = const { Cell::new(false) };
    }

    /// Says how many samples it has heard, as it hears them and at the end.
    async fn count(mut sound: Sound, tell: tokio::sync::mpsc::UnboundedSender<Event>) -> Event {
        let mut heard = 0;
        while let Some(samples) = sound.recv().await {
            heard += samples.len();
            let _ = tell.send(Event::Partial(heard.to_string()));
        }
        Event::Final(heard.to_string())
    }

    /// The next of what a dictation says, but for how loud it is.
    async fn next(dictation: &mut Dictation) -> Option<Event> {
        loop {
            match dictation.recv().await {
                Some(Event::Level(_)) => {}
                event => return event,
            }
        }
    }

    #[tokio::test]
    async fn a_finished_dictation_makes_out_all_it_was_given() {
        let _one = ONE_TEST_AT_A_TIME.lock().await;
        let (remote, heard) = unbounded_channel();
        let mut dictation = begin(Source::Remote(heard), |hearing| hearing.by(count));
        assert_eq!(next(&mut dictation).await, Some(Event::Started));
        remote.send(vec![0.5; 100]).unwrap();
        assert_eq!(next(&mut dictation).await, Some(Event::Partial("100".to_owned())));

        // Still on its way when the person lets go of the button.
        remote.send(vec![0.5; 20]).unwrap();
        finish();
        assert_eq!(next(&mut dictation).await, Some(Event::Partial("120".to_owned())));
        assert_eq!(next(&mut dictation).await, Some(Event::Final("120".to_owned())));
        assert_eq!(next(&mut dictation).await, None);
    }

    #[tokio::test]
    async fn a_dictation_is_called_off_by_a_stop_or_by_another() {
        struct Gone(Rc<Cell<u32>>);
        impl Drop for Gone {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let _one = ONE_TEST_AT_A_TIME.lock().await;
        let gone = Rc::new(Cell::new(0));
        let dictate = || {
            let (remote, heard) = unbounded_channel();
            let recognizer = Gone(Rc::clone(&gone));
            let dictation = begin(Source::Remote(heard), |hearing| {
                hearing.by(|_sound, _tell| async move {
                    let _recognizer = recognizer;
                    std::future::pending().await
                })
            });
            (remote, dictation)
        };
        let (_first_remote, mut first) = dictate();
        assert_eq!(next(&mut first).await, Some(Event::Started));
        let (_second_remote, mut second) = dictate();
        assert_eq!(next(&mut second).await, Some(Event::Started));
        assert_eq!(next(&mut first).await, Some(Event::Stopped));
        assert_eq!((next(&mut first).await, gone.get()), (None, 1), "nothing is left of it");

        stop();
        assert_eq!(next(&mut second).await, Some(Event::Stopped));
        assert_eq!(gone.get(), 2);
    }

    #[tokio::test]
    async fn the_air_is_free_once_a_dictation_is_over_however_it_ends() {
        let _one = ONE_TEST_AT_A_TIME.lock().await;
        let failed = Event::ChosenFailed { by: "Sharp ears".into(), why: "Out of memory.".into() };
        for last in [Event::Final("hello".into()), Event::Error(Trouble::Said("No.".into())), failed] {
            let (_remote, heard) = unbounded_channel();
            let ends_with = last.clone();
            let mut dictation = start_by(Source::Remote(heard), |hearing| {
                hearing.by(|mut sound, _tell| async move {
                    while sound.recv().await.is_some() {}
                    ends_with
                })
            });
            assert_eq!(next(&mut dictation).await, Some(Event::Started));
            assert!(timeout(Duration::from_millis(20), air::free()).await.is_err(), "nothing plays over it");
            finish();
            assert_eq!(next(&mut dictation).await, Some(last));
            timeout(Duration::from_secs(5), air::free()).await.expect("plugins can play again");
        }
    }

    #[tokio::test]
    async fn how_loud_it_is_shows_as_it_is_heard() {
        let _one = ONE_TEST_AT_A_TIME.lock().await;
        for (sample, range) in [(0.0, 0.0..0.01), (0.03, 0.3..0.6), (0.9, 0.95..1.01)] {
            let (remote, heard) = unbounded_channel();
            let mut dictation = begin(Source::Remote(heard), |hearing| hearing.by(count));
            remote.send(vec![sample; 800]).unwrap();
            assert_eq!(dictation.recv().await, Some(Event::Started));
            let level = dictation.recv().await;
            assert!(matches!(level, Some(Event::Level(level)) if range.contains(&level)), "{sample}: {level:?}");
        }
    }
}
