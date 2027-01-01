//! The recognizers that the plugins of the person's computers have, and the one of them that makes
//! out what is dictated on this device, where one was chosen.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use icebow_proto::{Bytes, Call, RecognizerState, SPEECH_RATE, SpeechNews};
use nsh_core::prelude::*;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{
    desk::Desk,
    host::Host,
    i18n::{plugin_name, plugin_recognizer_name, tr_args_string, tr_string},
    prefs::RecognizerKey,
    voice::{self, Event, Sound},
};

/// How many samples go to the host at a time: a tenth of a second of them.
const PIECE: usize = SPEECH_RATE as usize / 10;
const _: () = assert!(SPEECH_RATE == voice::SAMPLE_RATE);

const CALLS_OFF_AGAIN: Duration = Duration::from_millis(250);

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A recognizer the person can choose.
#[derive(Clone, PartialEq)]
pub(crate) struct OfferedRecognizer {
    pub key: RecognizerKey,
    pub name: String,
    /// What its plugin is called.
    pub by: String,
    /// The languages it knows, as its plugin writes them. Empty when it takes any.
    pub languages: Vec<String>,
    /// Whether its plugin can use the internet, on any of the computers that have it.
    pub online: bool,
    /// The computers that have it, in the order they would be used, and how it is there.
    on: Vec<(Host, RecognizerState)>,
}

impl OfferedRecognizer {
    /// The computers it can be used on.
    pub(crate) fn computers(&self) -> impl Iterator<Item = Host> {
        self.on.iter().map(|(host, _)| *host)
    }

    /// Where it is used and how it is there: on the computer `named` alone, or, when that is empty,
    /// on the first where it is not out of order.
    pub(crate) fn used_on(&self, named: &str) -> Option<&(Host, RecognizerState)> {
        if !named.is_empty() {
            return self.on.iter().find(|(host, _)| host.is_known_as(named));
        }
        let works = |one: &&(Host, RecognizerState)| !matches!(one.1, RecognizerState::Unavailable { .. });
        self.on.iter().find(works).or_else(|| self.on.first())
    }
}

/// Why a recognizer that is not ready can't be used now, or nothing when it can.
pub(crate) fn not_ready(state: &RecognizerState) -> Option<String> {
    match state {
        RecognizerState::Ready | RecognizerState::Unknown => None,
        RecognizerState::Preparing { percent: None } => Some(tr_string("app.dictation.preparing")),
        RecognizerState::Preparing { percent: Some(percent) } => {
            Some(tr_args_string("app.dictation.preparing_percent", &[("percent", percent)]))
        }
        RecognizerState::Unavailable { why } if why.is_empty() => Some(tr_string("app.dictation.unavailable")),
        RecognizerState::Unavailable { why } => Some(why.clone()),
    }
}

/// What a recognizer is called while no computer that has it is connected.
pub(crate) fn name_of_missing(key: &RecognizerKey) -> String {
    plugin_recognizer_name(&key.plugin, &key.id, &key.id).to_string()
}

impl Desk {
    /// Every recognizer of the connected computers' plugins, once each. A computer comes before
    /// another as it is this one, then as the open session is on it.
    pub(crate) fn offered_recognizers(&self) -> Vec<OfferedRecognizer> {
        let mut hosts: Vec<Host> = Vec::new();
        for host in self.own().into_iter().chain([self.current()]).chain(self.hosts()) {
            if host.connected() && !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let mut offered: Vec<OfferedRecognizer> = Vec::new();
        for host in hosts {
            let plugins = host.with_settings(|settings| settings.map(|it| it.plugins.clone())).unwrap_or_default();
            for (plugin, one) in
                plugins.iter().flat_map(|plugin| plugin.recognizers.iter().map(move |one| (plugin, one)))
            {
                let key = RecognizerKey { plugin: plugin.id.clone(), id: one.id.clone() };
                let at = offered.iter().position(|known| known.key == key).unwrap_or_else(|| {
                    let name = plugin_recognizer_name(&key.plugin, &key.id, &one.name).to_string();
                    let by = plugin_name(&key.plugin, &plugin.name).to_string();
                    let languages = one.languages.clone();
                    offered.push(OfferedRecognizer { key, name, by, languages, online: false, on: Vec::new() });
                    offered.len() - 1
                });
                offered[at].online |= one.online;
                offered[at].on.push((host, one.state.clone()));
            }
        }
        offered
    }

    /// The recognizer called `key`, if any connected computer has it.
    pub(crate) fn offered_recognizer(&self, key: &RecognizerKey) -> Option<OfferedRecognizer> {
        self.offered_recognizers().into_iter().find(|one| one.key == *key)
    }

    /// Has the recognizer the person chose make out what is dictated here from now on.
    pub(in crate::desk) fn dictates_by_choice(self) {
        voice::choose_by(move || untracked(|| self.chosen_recognizer()));
    }

    /// Why the recognizer the person chose can't make out anything now, if it can't.
    pub(crate) fn dictation_waits(&self) -> Option<SharedString> {
        let chosen = self.offered_recognizer(&self.prefs.recognizer()?);
        self.recognizer_host(chosen.as_ref()).err().map(Into::into)
    }

    /// The computer that `chosen` is used on now, or why it can't be used.
    fn recognizer_host(&self, chosen: Option<&OfferedRecognizer>) -> Result<Host, String> {
        match chosen.and_then(|one| one.used_on(&self.prefs.recognizer_computer())) {
            None => Err(tr_string("app.dictation.not_connected")),
            Some((host, state)) => not_ready(state).map_or(Ok(*host), Err),
        }
    }

    fn chosen_recognizer(&self) -> Option<voice::Chosen> {
        let key = self.prefs.recognizer()?;
        let chosen = self.offered_recognizer(&key);
        let by = chosen.as_ref().map_or_else(|| name_of_missing(&key), |one| one.name.clone());
        let host = match self.recognizer_host(chosen.as_ref()) {
            Ok(host) => host,
            Err(why) => return Some(Err(Event::ChosenFailed { by, why })),
        };
        Some(Ok(Box::new(move |sound, tell| {
            Box::pin(async move {
                let so_far = |text| drop(tell.send(Event::Partial(text)));
                match make_out(host, &key, sound, so_far).await {
                    Ok(text) => Event::Final(text),
                    Err(why) => Event::ChosenFailed { by, why },
                }
            })
        })))
    }
}

/// A dictation that `host` was asked to make out, which is called off when this is dropped before its
/// end.
struct Asked {
    host: Host,
    dictation: String,
    news: UnboundedReceiver<SpeechNews>,
    over: bool,
}

fn lost(host: Host) -> String {
    tr_args_string("app.dictation.lost", &[("name", &host.computer_name())])
}

impl Asked {
    fn new(host: Host, by: &RecognizerKey) -> Result<Self, String> {
        let dictation = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        let news = host.hear_dictation(dictation.clone());
        let taken = host.ask(Call::StartSpeech {
            dictation: dictation.clone(),
            plugin: by.plugin.clone(),
            recognizer: by.id.clone(),
            language: crate::i18n::active_locale_tag(),
        });
        if taken { Ok(Self { host, dictation, news, over: false }) } else { Err(lost(host)) }
    }

    fn send(&self, samples: &[f32]) -> bool {
        let whole = |sample: &f32| ((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes();
        let data = Bytes(samples.iter().flat_map(whole).collect());
        self.host.ask(Call::SpeechSound { dictation: self.dictation.clone(), data })
    }

    fn finish(&self) -> bool {
        self.host.ask(Call::FinishSpeech { dictation: self.dictation.clone() })
    }

    /// Waits for the whole text, or why there is none, telling what there is so far until then.
    async fn end(&mut self, so_far: impl Fn(String)) -> Result<String, String> {
        loop {
            let how = match self.news.recv().await {
                Some(SpeechNews::Partial { text }) => {
                    so_far(text);
                    continue;
                }
                Some(SpeechNews::Unknown) => continue,
                Some(SpeechNews::Final { text }) => Ok(text),
                Some(SpeechNews::Failed { why }) => Err(why),
                None => return Err(lost(self.host)),
            };
            self.over = true;
            return how;
        }
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if self.over || !self.host.is_kept() {
            return;
        }
        let (host, dictation) = (self.host, self.dictation.clone());
        let call_off = move || host.ask(Call::CancelSpeech { dictation: dictation.clone() });
        // What is on its way may leave no room for this too, as on a slow connection, and the host would
        // go on for minutes. One that loses the connection calls it off by itself.
        if !call_off() {
            host.spawn_task(async move {
                while untracked(|| host.connected()) && !call_off() {
                    timer(CALLS_OFF_AGAIN).await;
                }
            });
        }
    }
}

/// Has the recognizer `by` on `host` make out `sound`, telling what it has so far as it goes, and gives
/// the whole text once `sound` ends, or why there is none.
async fn make_out(host: Host, by: &RecognizerKey, mut sound: Sound, so_far: impl Fn(String)) -> Result<String, String> {
    let mut asked = Asked::new(host, by)?;
    let mut waiting: Vec<f32> = Vec::new();
    let mut hears = true;
    loop {
        tokio::select! {
            biased;
            how = asked.end(&so_far) => return how,
            heard = sound.recv(), if hears => {
                hears = heard.is_some();
                waiting.extend(heard.unwrap_or_default());
                let whole = if hears { waiting.len() / PIECE * PIECE } else { waiting.len() };
                let sent = waiting.chunks(PIECE).take(whole.div_ceil(PIECE)).all(|piece| asked.send(piece));
                waiting.drain(..whole);
                if !sent || !(hears || asked.finish()) {
                    return Err(lost(host));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use icebow_proto::HostSettings;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::host::{take_all_asked, take_asked, take_no_asked};

    /// Runs `check` with the desk of a computer that is paired with another.
    fn with_desk(name: &'static str, check: fn(Desk) -> std::pin::Pin<Box<dyn Future<Output = ()>>>) {
        type Check = (&'static str, fn(Desk) -> std::pin::Pin<Box<dyn Future<Output = ()>>>);
        static CHECK: std::sync::Mutex<Option<Check>> = std::sync::Mutex::new(None);
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

        #[component]
        fn Checks() -> impl IntoElement {
            let (name, check) = CHECK.lock().unwrap().take().unwrap();
            let folder = std::env::temp_dir().join(format!("icebow-speech-{name}-{}", std::process::id()));
            let homes = [folder.join("own"), folder.join("other")];
            for home in &homes {
                std::fs::create_dir_all(home).unwrap();
            }
            let desk = Desk::test_with_homes(&homes);
            let went = signal(false);
            drop(spawn(async move {
                check(desk).await;
                let _ = std::fs::remove_dir_all(folder);
                went.set(true);
            }));
            view().child(when(move || went.get(), || text("went")))
        }

        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *CHECK.lock().unwrap() = Some((name, check));
        Headless::start(EngineConfig::new(Root::of::<Checks>())).unwrap().wait_for("text:went").unwrap();
    }

    /// Has `host` be there with a plugin whose recognizer is in `state`.
    fn has_ears(host: Host, state: &RecognizerState) {
        let plugin = serde_json::json!({
            "id": "ears", "name": "Ears", "version": "0.1.0", "enabled": true, "source": { "kind": "custom" },
            "recognizers": [{ "id": "sharp", "name": "Sharp ears", "state": state }],
        });
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            plugins: vec![serde_json::from_value(plugin).unwrap()],
            ..HostSettings::default()
        })));
    }

    fn sharp() -> RecognizerKey {
        RecognizerKey::from_key("ears:sharp").unwrap()
    }

    #[test]
    fn it_is_used_here_first_unless_it_is_out_of_order_or_a_computer_is_named() {
        with_desk("where", |desk| {
            Box::pin(async move {
                let [own, other] = desk.hosts()[..] else { panic!("two computers") };
                assert!(desk.offered_recognizers().is_empty());
                let broken = RecognizerState::Unavailable { why: "No model.".into() };
                has_ears(own, &RecognizerState::Ready);
                has_ears(other, &RecognizerState::Ready);
                let used = |named: &str| {
                    let [ref ears] = desk.offered_recognizers()[..] else { panic!("offered once") };
                    ears.used_on(named).map(|(host, _)| *host)
                };
                assert!(used("") == Some(own));
                assert!(used("a-computer-that-is-gone").is_none(), "no other takes the place of the one named");
                has_ears(own, &broken);
                assert!(used("") == Some(other));
                other.hear_for_test(Update::Link(Link::Unreachable));
                assert!(used("") == Some(own), "it says why it can't be used");
            })
        });
    }

    #[test]
    fn one_that_cannot_be_used_says_why() {
        with_desk("why", |desk| {
            Box::pin(async move {
                let failed = |by: &str| match desk.chosen_recognizer() {
                    Some(Err(Event::ChosenFailed { by: failed, why })) if failed == by => why,
                    Some(Err(other)) => panic!("{other:?}"),
                    Some(Ok(_)) => panic!("it can be used"),
                    None => panic!("none is chosen"),
                };
                assert!(desk.chosen_recognizer().is_none());
                desk.prefs().set_recognizer(Some(sharp()));
                assert_eq!(failed("sharp"), tr_string("app.dictation.not_connected"));
                has_ears(desk.hosts()[0], &RecognizerState::Unavailable { why: "No model.".into() });
                assert_eq!(failed("Sharp ears"), "No model.");
                has_ears(desk.hosts()[0], &RecognizerState::Preparing { percent: Some(40) });
                assert!(failed("Sharp ears").contains("40"));
                assert!(desk.dictation_waits().is_some_and(|why| why.contains("40")), "the mic button says so");
                has_ears(desk.hosts()[0], &RecognizerState::Ready);
                assert_eq!(desk.dictation_waits(), None);
            })
        });
    }

    #[test]
    fn the_chosen_one_makes_out_what_is_said() {
        with_desk("made-out", |desk| {
            Box::pin(async move {
                let own = desk.hosts()[0];
                has_ears(own, &RecognizerState::Ready);
                desk.prefs().set_recognizer(Some(sharp()));
                let soon = || timer(Duration::from_millis(50));
                let hear = |dictation: &str, news| {
                    own.hear_for_test(Update::Speech { dictation: dictation.to_owned(), news });
                };
                let start = || {
                    let Some(Ok(recognize)) = desk.chosen_recognizer() else { panic!("it can be used") };
                    let ((say, sound), (tell, told)) = (unbounded_channel(), unbounded_channel());
                    let last = signal(None);
                    let going = spawn(async move { last.set(Some(recognize(sound, tell).await)) });
                    (say, told, last, going)
                };

                take_all_asked();
                take_asked();
                let (say, mut told, last, _going) = start();
                // A piece and a half, and then the rest of the second.
                say.send(vec![1.0; 2400]).unwrap();
                soon().await;
                let asked = take_asked();
                let [Call::StartSpeech { dictation, plugin, recognizer, .. }, Call::SpeechSound { data, .. }] =
                    &asked[..]
                else {
                    panic!("{asked:?}")
                };
                assert_eq!((plugin.as_str(), recognizer.as_str()), ("ears", "sharp"));
                assert_eq!((data.0.len(), &data.0[..2]), (3200, &i16::MAX.to_le_bytes()[..]));
                hear(dictation, SpeechNews::Partial { text: "hel".into() });
                hear("of-another", SpeechNews::Partial { text: "no".into() });
                drop(say);
                soon().await;
                assert_eq!(told.try_recv().ok(), Some(Event::Partial("hel".into())));
                assert!(told.try_recv().is_err());
                let asked = take_asked();
                assert!(
                    matches!(&asked[..], [Call::SpeechSound { data, .. }, Call::FinishSpeech { .. }] if data.0.len() == 1600),
                    "{asked:?}"
                );
                hear(dictation, SpeechNews::Final { text: "hello".into() });
                soon().await;
                assert_eq!(last.get_untracked(), Some(Event::Final("hello".into())));
                assert!(take_asked().is_empty());

                // Its plugin fails midway.
                let (_say, mut told, last, _going) = start();
                soon().await;
                let asked = take_asked();
                let [Call::StartSpeech { dictation, .. }] = &asked[..] else { panic!("{asked:?}") };
                hear(dictation, SpeechNews::Partial { text: "hel".into() });
                hear(dictation, SpeechNews::Failed { why: "Out of memory.".into() });
                soon().await;
                assert_eq!(told.try_recv().ok(), Some(Event::Partial("hel".into())));
                let failed = Event::ChosenFailed { by: "Sharp ears".into(), why: "Out of memory.".into() };
                assert_eq!(last.get_untracked(), Some(failed));
                assert!(take_asked().is_empty(), "there is nothing left to call off");

                // There is no room for anything more on the way to the host for a while.
                let (_say, _told, _last, going) = start();
                soon().await;
                take_asked();
                take_no_asked();
                going.cancel();
                soon().await;
                take_all_asked();
                timer(CALLS_OFF_AGAIN * 2).await;
                let asked = take_asked();
                assert!(
                    asked.len() >= 2 && asked.iter().all(|call| matches!(call, Call::CancelSpeech { .. })),
                    "{asked:?}"
                );
                timer(CALLS_OFF_AGAIN * 2).await;
                assert!(take_asked().is_empty(), "it was called off");

                // The host is lost, and with it what it made out.
                let (_say, _told, last, _going) = start();
                soon().await;
                own.hear_for_test(Update::Link(Link::Lost("sleep".into())));
                soon().await;
                let last = last.get_untracked();
                assert!(matches!(&last, Some(Event::ChosenFailed { by, .. }) if by == "Sharp ears"), "{last:?}");
            })
        });
    }
}
