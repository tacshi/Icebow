//! What a dictation hears, from the microphone to whatever makes it out.

#[cfg(any(target_os = "android", target_os = "ios", target_os = "macos"))]
use std::pin::Pin;
use std::{pin::pin, time::Duration};

use nsh_core::prelude::timer;
use tokio::sync::{
    mpsc::{UnboundedSender, unbounded_channel},
    watch,
};
use web_time::Instant;

use super::Event;
use crate::audio::{Sound, Trouble, microphone::Microphone};

const LEVEL_EVERY: Duration = Duration::from_millis(50);
/// How long sound still on its way is waited for once the person is done, as it is from a remote.
const DRAIN_WITHIN: Duration = Duration::from_millis(250);

/// Whose microphone a dictation listens to.
pub(crate) enum Source {
    /// This device's own.
    Microphone,
    /// A remote's, as heard so far and until it is let go of.
    Remote(Sound),
}

/// One dictation as a recognizer has it. Dropping what it makes of it calls the dictation off.
pub(super) struct Hearing {
    pub(super) source: Source,
    /// Becomes `true` once the person is done.
    pub(super) finish: watch::Receiver<bool>,
    pub(super) tell: UnboundedSender<Event>,
}

impl Hearing {
    /// Opens the microphone and has `recognize` make out what it hears, which ends when the person is
    /// done. Gives the event that ends the dictation.
    pub(super) async fn by<F: Future<Output = Event>>(
        self,
        recognize: impl FnOnce(Sound, UnboundedSender<Event>) -> F,
    ) -> Result<Event, Trouble> {
        let Self { source, finish, tell } = self;
        let microphone = match source {
            Source::Microphone => Microphone::open().await?,
            Source::Remote(heard) => Microphone::elsewhere(heard),
        };
        let _ = tell.send(Event::Started);
        let (to, sound) = unbounded_channel();
        let mut recognized = pin!(recognize(sound, tell.clone()));
        let passed = async move {
            pass(
                microphone,
                finish,
                |samples| {
                    let _ = to.send(samples);
                },
                tell,
            )
            .await;
        };
        tokio::select! {
            last = &mut recognized => return Ok(last),
            () = passed => {}
        }
        Ok(recognized.await)
    }
}

/// Passes on what `microphone` hears until the person is done, and shows how loud it is.
async fn pass(
    mut microphone: Microphone,
    mut finish: watch::Receiver<bool>,
    to: impl Fn(Vec<f32>),
    tell: UnboundedSender<Event>,
) {
    let mut shown: Option<Instant> = None;
    let mut heard = |samples: Vec<f32>| {
        if !samples.is_empty() && shown.is_none_or(|at| at.elapsed() >= LEVEL_EVERY) {
            shown = Some(Instant::now());
            let _ = tell.send(Event::Level(level(&samples)));
        }
        to(samples);
    };
    loop {
        tokio::select! {
            biased;
            _ = finish.wait_for(|finish| *finish) => break,
            samples = microphone.next() => match samples {
                Some(samples) => heard(samples),
                None => return,
            },
        }
    }
    microphone.close();
    let rest = async {
        while let Some(samples) = microphone.next().await {
            heard(samples);
        }
    };
    tokio::select! {
        () = rest => {}
        () = timer(DRAIN_WITHIN) => {}
    }
}

/// How much longer a recognition may take, which is as long as it likes until the person is done.
#[cfg(any(target_os = "android", target_os = "ios", target_os = "macos"))]
#[derive(Default)]
pub(super) struct TimeLeft(Option<Pin<Box<dyn Future<Output = ()>>>>);

#[cfg(any(target_os = "android", target_os = "ios", target_os = "macos"))]
impl TimeLeft {
    /// The person is done: the last words are made out soon, or not at all.
    pub(super) fn finish(&mut self) {
        const FINISH_WITHIN: Duration = Duration::from_millis(1_500);
        self.0 = Some(Box::pin(timer(FINISH_WITHIN)));
    }

    pub(super) fn finishing(&self) -> bool {
        self.0.is_some()
    }

    pub(super) async fn over(&mut self) {
        match &mut self.0 {
            Some(left) => left.await,
            None => std::future::pending().await,
        }
    }
}

/// How loud `samples` are, with speech spread over most of 0 to 1.
fn level(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    let decibels = 20.0 * mean.sqrt().max(1e-5).log10();
    ((decibels + 50.0) / 40.0).clamp(0.0, 1.0)
}
