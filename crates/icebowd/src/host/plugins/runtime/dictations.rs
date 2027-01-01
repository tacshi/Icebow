//! The dictations that go on, between the apps they are of and the plugins that make them out, and
//! what plugins (`"inject": ["speech"]`) say of them and of their recognizers. The sound is held only
//! until the plugin has it, and is never kept or logged.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Bytes, PluginRecognizer, RecognizerState, SpeechNews};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout_at},
};

use super::super::manifest::DeclaredRecognizer;
use crate::host::shared::{Change, Shared};

/// How many may dictate at once, over all apps.
const MOST_AT_ONCE: usize = 4;
/// How long one may last. It is then finished as if the person had, so that no words are lost.
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// How much of the sound may wait for a plugin that is still beginning, or is slow: a minute of it.
const MOST_WAITING: usize = 600;
const LARGEST_PIECE: usize = 64 * 1024;
/// How much text is taken of one dictation, in bytes.
const MOST_TEXT: usize = 32 * 1024;
/// The most characters shown of why a plugin could not do it.
const MOST_SAID: usize = 400;

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What an app has for a dictation that goes on.
pub(crate) enum SpeechGiven {
    Sound(Bytes),
    /// The person is done.
    Finish,
}

/// What a plugin says was heard, as text alone.
fn heard(text: &str) -> String {
    let within = &text[..text.floor_char_boundary(MOST_TEXT.min(text.len()))];
    within.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

fn said(why: &str) -> String {
    why.chars().filter(|c| !c.is_control()).take(MOST_SAID).collect()
}

struct Going {
    /// What the plugin knows it by.
    id: String,
    plugin: String,
    connection: u64,
    /// What the app knows it by.
    dictation: String,
    to: mpsc::Sender<SpeechGiven>,
    /// Ends the task that waits for it when this is dropped.
    _wanted: oneshot::Sender<()>,
}

/// One dictation, as what makes it out has it.
pub(super) struct Dictation {
    id: String,
    given: mpsc::Receiver<SpeechGiven>,
    until: Instant,
}

impl Dictation {
    /// What the plugin knows it by.
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// Waits for the next of its sound. There is no more once the person is done, or it has lasted as
    /// long as it may.
    pub(super) async fn next_sound(&mut self) -> Option<Bytes> {
        if let Ok(Some(SpeechGiven::Sound(sound))) = timeout_at(self.until, self.given.recv()).await {
            return Some(sound);
        }
        self.given.close();
        None
    }
}

/// The dictations that go on now, of all apps by all plugins.
pub(in crate::host::plugins) struct Dictations {
    shared: Arc<Shared>,
    next: AtomicU64,
    going: Mutex<Vec<Going>>,
}

impl Dictations {
    pub(in crate::host::plugins) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, next: AtomicU64::new(1), going: Mutex::default() }
    }

    fn tell(&self, connection: u64, dictation: String, news: SpeechNews) {
        self.shared.tell(Change::Speech { connection, dictation, news });
    }

    /// Has the app `connection` begin its `dictation`, which `plugin` makes out. The second of what this
    /// gives ends once it is called off.
    pub(super) fn begin(
        &self,
        connection: u64,
        dictation: &str,
        plugin: &str,
    ) -> Result<(Dictation, oneshot::Receiver<()>)> {
        let mut going = held(&self.going);
        if going.len() >= MOST_AT_ONCE {
            bail!("{MOST_AT_ONCE} others are dictating on this computer already.")
        }
        let id = format!("dictation-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (to, given) = mpsc::channel(MOST_WAITING);
        let (wanted, unwanted) = oneshot::channel();
        going.push(Going {
            id: id.clone(),
            plugin: plugin.to_owned(),
            connection,
            dictation: dictation.to_owned(),
            to,
            _wanted: wanted,
        });
        Ok((Dictation { id, given, until: Instant::now() + LONGEST }, unwanted))
    }

    /// Gives the plugin what the app `connection` has for its `dictation`, and says whether that is
    /// still going on.
    pub(super) fn give(&self, connection: u64, dictation: &str, what: SpeechGiven) -> bool {
        if matches!(&what, SpeechGiven::Sound(sound) if sound.0.len() > LARGEST_PIECE) {
            return false;
        }
        let mut going = held(&self.going);
        let Some(at) = going.iter().position(|one| one.connection == connection && one.dictation == dictation) else {
            return false;
        };
        match going[at].to.try_send(what) {
            // Closed once it has heard all it will.
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                let one = going.remove(at);
                let why = "The speech recognizer could not keep up.".to_owned();
                self.tell(connection, one.dictation, SpeechNews::Failed { why });
                false
            }
        }
    }

    /// Calls off what the app `connection` dictates: `dictation`, or whatever it is.
    pub(in crate::host::plugins) fn call_off(&self, connection: u64, dictation: Option<&str>) {
        let meant = |one: &Going| one.connection == connection && dictation.is_none_or(|it| one.dictation == it);
        held(&self.going).retain(|one| !meant(one));
    }

    /// Takes in `text`, all that `plugin` has heard so far, and says whether it is still wanted.
    fn partial(&self, plugin: &str, id: &str, text: &str) -> bool {
        let going = held(&self.going);
        let Some(one) = going.iter().find(|one| one.plugin == plugin && one.id == id) else { return false };
        // Told while this is held, so that none comes after how it ended.
        self.tell(one.connection, one.dictation.clone(), SpeechNews::Partial { text: heard(text) });
        true
    }

    /// Ends the dictation `id`, which `plugin` can't go on with, also while the person still speaks.
    fn failed(&self, plugin: &str, id: &str, why: &str) {
        let its_own = held(&self.going).iter().any(|one| one.plugin == plugin && one.id == id);
        if its_own {
            self.end(id, Err(why.to_owned()));
        }
    }

    /// Tells the app `connection` why its `dictation` can't begin.
    pub(super) fn refuse(&self, connection: u64, dictation: String, why: &str) {
        self.tell(connection, dictation, SpeechNews::Failed { why: said(why) });
    }

    /// Tells how the dictation `id` ended, unless it was called off.
    pub(super) fn end(&self, id: &str, how: Result<String, String>) {
        let mut going = held(&self.going);
        let Some(at) = going.iter().position(|one| one.id == id) else { return };
        let one = going.remove(at);
        let news = match how {
            Ok(text) => SpeechNews::Final { text: heard(&text) },
            Err(why) => SpeechNews::Failed { why: said(&why) },
        };
        self.tell(one.connection, one.dictation, news);
    }

    /// Fails what the app `connection` dictates, which missed some of what it was told.
    pub(in crate::host::plugins) fn missed(&self, connection: u64) {
        let ids: Vec<String> =
            held(&self.going).iter().filter(|one| one.connection == connection).map(|one| one.id.clone()).collect();
        for id in ids {
            self.end(&id, Err("The connection to this computer was too slow.".to_owned()));
        }
    }
}

/// The recognizers of one plugin.
pub(in crate::host::plugins) struct PluginSpeech {
    plugin: String,
    declared: Vec<DeclaredRecognizer>,
    told: Mutex<Told>,
    all: Arc<Dictations>,
}

/// What the plugin's process said of its recognizers.
#[derive(Default)]
struct Told {
    /// Which process, counted from the first. One that was replaced may take a while to go.
    by: u64,
    /// Of those that are not ready.
    states: BTreeMap<String, RecognizerState>,
}

/// The recognizers of a plugin as one process of it has them.
pub(in crate::host::plugins) struct ProcessSpeech {
    of: Arc<PluginSpeech>,
    process: u64,
}

impl PluginSpeech {
    pub(in crate::host::plugins) fn new(plugin: &str, declared: &[DeclaredRecognizer], all: Arc<Dictations>) -> Self {
        Self { plugin: plugin.to_owned(), declared: declared.to_vec(), told: Mutex::default(), all }
    }

    pub(super) fn named(&self, recognizer: &str) -> Result<&DeclaredRecognizer> {
        let one = self.declared.iter().find(|one| one.id == recognizer);
        one.with_context(|| format!("Plugin `{}` has no recognizer `{recognizer}`.", self.plugin))
    }

    /// The recognizers as apps show them, of a plugin that can use the internet when `online`.
    pub(in crate::host::plugins) fn recognizers(&self, online: bool) -> Vec<PluginRecognizer> {
        let told = held(&self.told);
        let shown = |one: &DeclaredRecognizer| PluginRecognizer {
            id: one.id.clone(),
            name: one.name.trim().to_owned(),
            languages: one.languages.clone(),
            online,
            state: told.states.get(&one.id).cloned().unwrap_or_default(),
        };
        self.declared.iter().map(shown).collect()
    }

    /// Has a new process of the plugin speak for it from now on. What the one before said no longer
    /// counts, and the second of what this gives is whether there was any.
    pub(in crate::host::plugins) fn by_new_process(self: &Arc<Self>) -> (ProcessSpeech, bool) {
        let mut told = held(&self.told);
        told.by += 1;
        let said_any = !std::mem::take(&mut told.states).is_empty();
        (ProcessSpeech { of: self.clone(), process: told.by }, said_any)
    }
}

impl ProcessSpeech {
    /// Takes in the state of `recognizer`, and says whether it is another than before.
    fn set(&self, recognizer: &str, state: RecognizerState) -> bool {
        let mut told = held(&self.of.told);
        if told.by != self.process {
            return false;
        }
        let before = match state.is_ready() {
            true => told.states.remove(recognizer),
            false => told.states.insert(recognizer.to_owned(), state.clone()),
        };
        before.unwrap_or_default() != state
    }

    /// Forgets what this process said of the recognizers, now that it is gone, and says whether there
    /// was any.
    pub(super) fn forget(&self) -> bool {
        let mut told = held(&self.of.told);
        told.by == self.process && !std::mem::take(&mut told.states).is_empty()
    }

    /// Answers the plugin's call of `method` with `params`. `changed` is called when apps are to
    /// show its recognizers anew.
    pub(super) fn answer(&self, method: &str, params: &Value, changed: impl FnOnce()) -> Result<Value> {
        match method {
            "speech.partial" => {
                let id = params["dictation"].as_str().context("`speech.partial` requires `dictation`")?;
                let text = params["text"].as_str().context("`speech.partial` requires `text`")?;
                Ok(json!({ "wanted": self.of.all.partial(&self.of.plugin, id, text) }))
            }
            "speech.failed" => {
                let id = params["dictation"].as_str().context("`speech.failed` requires `dictation`")?;
                let why = params["why"].as_str().context("`speech.failed` requires `why`")?;
                self.of.all.failed(&self.of.plugin, id, why);
                Ok(json!({}))
            }
            "speech.status" => {
                let recognizer = params["recognizer"].as_str().context("`speech.status` requires `recognizer`")?;
                let recognizer = &self.of.named(recognizer)?.id;
                let state = match params["state"].as_str() {
                    Some("ready") => RecognizerState::Ready,
                    Some("preparing") => {
                        let percent = params["percent"].as_f64().map(|percent| percent.clamp(0.0, 100.0) as u8);
                        RecognizerState::Preparing { percent }
                    }
                    Some("unavailable") => {
                        RecognizerState::Unavailable { why: said(params["why"].as_str().unwrap_or_default()) }
                    }
                    _ => bail!("`speech.status` requires `state`: `ready`, `preparing` or `unavailable`."),
                };
                if self.set(recognizer, state) {
                    changed();
                }
                Ok(json!({}))
            }
            _ => bail!("Unknown Icebow host method `{method}`."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_text_alone_and_no_longer_than_it_may_be() {
        assert_eq!(heard("One,\n\ttwo\u{7}\u{1b}[31m."), "One,\n\ttwo[31m.");
        let long = heard(&"字".repeat(MOST_TEXT));
        assert!(long.len() <= MOST_TEXT && long.len() > MOST_TEXT - 3 && long.ends_with('字'));
        assert_eq!(said(&"why\n".repeat(1000)).len(), MOST_SAID);
    }

    #[tokio::test]
    async fn one_that_does_not_keep_up_fails_and_makes_room() {
        let home = std::env::temp_dir().join(format!("icebow-dictations-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let all = Dictations::new(Shared::open(&home).unwrap());
        let mut changes = all.shared.listen();
        let (slow, called_off) = all.begin(1, "a", "ears").unwrap();
        for _ in 0..MOST_WAITING {
            assert!(all.give(1, "a", SpeechGiven::Sound(Bytes(vec![0; 2]))));
        }
        assert!(!all.give(1, "a", SpeechGiven::Finish), "none of it was taken");
        assert!(called_off.await.is_err());
        let told = changes.try_recv().unwrap();
        assert!(matches!(told, Change::Speech { connection: 1, news: SpeechNews::Failed { .. }, .. }), "{told:?}");
        assert!(!all.partial("ears", &slow.id, "late"));
        all.end(&slow.id, Ok("late".into()));
        assert!(changes.try_recv().is_err(), "nothing comes after its end");

        let (mut done, _called_off) = all.begin(1, "b", "ears").unwrap();
        assert!(all.give(1, "b", SpeechGiven::Finish));
        assert!(done.next_sound().await.is_none());
        assert!(all.give(1, "b", SpeechGiven::Finish), "it still goes on, as its text is to come");
        assert!(!all.partial("mouth", &done.id, "not its own"));
        all.failed("mouth", &done.id, "not its own");
        assert!(changes.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&home);
    }
    #[test]
    fn a_process_that_was_replaced_says_nothing_more_of_the_recognizers() {
        let home = std::env::temp_dir().join(format!("icebow-dictations-replaced-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let all = Arc::new(Dictations::new(Shared::open(&home).unwrap()));
        let declared = serde_json::from_value(json!([{ "id": "sharp", "name": "Sharp ears" }])).unwrap();
        let declared: Vec<DeclaredRecognizer> = declared;
        let speech = Arc::new(PluginSpeech::new("ears", &declared, all));
        let state = || speech.recognizers(false).remove(0).state;
        let says = |process: &ProcessSpeech, state: &str| {
            process.answer("speech.status", &json!({ "recognizer": "sharp", "state": state }), || {}).unwrap();
        };

        let (first, said_any) = speech.by_new_process();
        assert!(!said_any);
        says(&first, "unavailable");
        assert!(matches!(state(), RecognizerState::Unavailable { .. }));
        // As when its key was changed: the new one begins while the other still goes.
        let (second, said_any) = speech.by_new_process();
        assert!(said_any && state() == RecognizerState::Ready);
        says(&second, "preparing");
        says(&first, "ready");
        assert!(!first.forget());
        assert_eq!(state(), RecognizerState::Preparing { percent: None });
        assert!(second.forget() && state() == RecognizerState::Ready);
        let _ = std::fs::remove_dir_all(&home);
    }
}
