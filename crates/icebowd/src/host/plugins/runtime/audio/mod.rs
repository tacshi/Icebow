//! What a running plugin asks about the sounds it plays: `audio.play`, `stop` and `status`. Each is
//! held here until the app that plays it is done with it, and served to that app by a door of their
//! own.

mod asked;

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use anyhow::{Result, bail};
use icebow_proto::{AudioKind, AudioPlay, AudioState, PluginAudioCommand, SessionId};
use serde_json::{Value, json};

use self::asked::Sound;
use crate::{
    host::shared::{Change, Shared},
    router::{self, Door, Told},
};

/// How many sounds of one plugin may wait or play at once, and how much they may hold together.
const MOST_AT_ONCE: usize = 32;
const MOST_HELD: usize = 32 * 1024 * 1024;
/// How many of those that are over a plugin can still ask after.
const MOST_OVER: usize = 32;
/// The most characters kept of why an app could not play one.
const MOST_SAID: usize = 400;

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Kept {
    plugin: String,
    connection: u64,
    kind: AudioKind,
    /// Empty once it is over.
    bytes: Vec<u8>,
    told: AudioPlay,
}

impl Kept {
    fn end(&mut self, state: AudioState, error: &str) {
        self.told.state = state;
        error.clone_into(&mut self.told.error);
        if state.is_over() {
            self.bytes = Vec::new();
        }
    }
}

/// The sounds of all plugins.
pub(in crate::host::plugins) struct Sounds {
    shared: Arc<Shared>,
    next: AtomicU64,
    /// The latest last.
    kept: Arc<Mutex<Vec<Kept>>>,
    /// Opened with the first sound.
    door: Mutex<Option<Door>>,
}

impl Sounds {
    pub(in crate::host::plugins) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, next: AtomicU64::new(0), kept: Arc::default(), door: Mutex::default() }
    }

    /// Where the door serves the sounds, each by its id.
    fn served_at(&self) -> Result<String> {
        let mut door = held(&self.door);
        if let Some(door) = &*door {
            return Ok(door.files());
        }
        let kept = self.kept.clone();
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let id = asked.get("name").filter(|_| path == router::GET)?;
            let kept = held(&kept);
            let sound = kept.iter().find(|one| one.told.play_id == *id && !one.told.state.is_over())?;
            Some(Told::Held(sound.kind.media_type(), sound.bytes.clone()))
        };
        let opened = router::open("", Arc::new(told))?;
        let files = opened.files();
        *door = Some(opened);
        Ok(files)
    }

    /// Keeps `sound` for the app `connection`, in place of all that this app was to play unless it
    /// queues.
    fn keep(&self, plugin: &str, connection: u64, device: String, sound: Sound) -> Result<AudioPlay> {
        let Sound { kind, bytes, queue, .. } = sound;
        let mut kept = held(&self.kept);
        let makes_way = |one: &Kept| !queue && one.connection == connection && !one.told.state.is_over();
        let under_way =
            || kept.iter().filter(|one| one.plugin == plugin && !one.told.state.is_over() && !makes_way(one));
        if under_way().count() >= MOST_AT_ONCE {
            bail!("Plugin `{plugin}` has {MOST_AT_ONCE} sounds waiting already. Wait for some to end, or stop them.")
        }
        if under_way().map(|one| one.bytes.len()).sum::<usize>() + bytes.len() > MOST_HELD {
            bail!(
                "The waiting sounds of plugin `{plugin}` may hold {} MB together. Wait for some to end, or stop them.",
                MOST_HELD / 1024 / 1024
            )
        }
        for one in kept.iter_mut().filter(|one| makes_way(one)) {
            one.end(AudioState::Stopped, "");
        }
        let play_id = format!("play-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let told = AudioPlay { play_id, device, state: AudioState::Waiting, error: String::new() };
        kept.push(Kept { plugin: plugin.to_owned(), connection, kind, bytes, told: told.clone() });
        let over = |one: &Kept| one.plugin == plugin && one.told.state.is_over();
        let mut excess = kept.iter().filter(|one| over(one)).count().saturating_sub(MOST_OVER);
        kept.retain(|one| {
            let goes = excess > 0 && over(one);
            excess -= usize::from(goes);
            !goes
        });
        Ok(told)
    }

    /// Has the app `connection`, whose device is called `device`, play `sound` of `plugin`, which the
    /// person knows as `by`.
    fn play(&self, plugin: &str, by: &str, sound: Sound, connection: u64, device: String) -> Result<AudioPlay> {
        let served_at = self.served_at()?;
        let (title, pace, queue) = (sound.title.clone(), sound.pace, sound.queue);
        let told = self.keep(plugin, connection, device, sound)?;
        let from = format!("{served_at}{}", told.play_id);
        let command =
            PluginAudioCommand::Play { play: told.play_id.clone(), by: by.to_owned(), title, from, pace, queue };
        self.shared.tell(Change::PluginAudio { connection, command });
        Ok(told)
    }

    /// Stops `play` of `plugin`, or all it plays, and says how many that were.
    fn stop(&self, plugin: &str, play: Option<&str>) -> usize {
        let mut stopped = BTreeMap::<u64, Vec<String>>::new();
        for one in held(&self.kept).iter_mut() {
            let meant = one.plugin == plugin && play.is_none_or(|play| one.told.play_id == play);
            if meant && !one.told.state.is_over() {
                one.end(AudioState::Stopped, "");
                stopped.entry(one.connection).or_default().push(one.told.play_id.clone());
            }
        }
        let count = stopped.values().map(Vec::len).sum();
        for (connection, plays) in stopped {
            self.shared.tell(Change::PluginAudio { connection, command: PluginAudioCommand::Stop { plays } });
        }
        count
    }

    fn of(&self, plugin: &str) -> Vec<AudioPlay> {
        held(&self.kept).iter().filter(|one| one.plugin == plugin).map(|one| one.told.clone()).collect()
    }

    /// Takes in how far the app `connection` has come with `play`.
    pub(in crate::host::plugins) fn heard(&self, connection: u64, play: &str, state: AudioState, error: &str) -> bool {
        if matches!(state, AudioState::Waiting | AudioState::Unknown) {
            return false;
        }
        let error: String = error.chars().filter(|c| !c.is_control()).take(MOST_SAID).collect();
        let mut kept = held(&self.kept);
        let meant = |one: &&mut Kept| one.connection == connection && one.told.play_id == play;
        match kept.iter_mut().find(meant).filter(|one| !one.told.state.is_over()) {
            Some(one) => {
                one.end(state, &error);
                true
            }
            None => false,
        }
    }

    /// Lets go of what was to play on the app `connection`, which is gone.
    pub(in crate::host::plugins) fn left(&self, connection: u64) {
        self.give_up(connection, "The Icebow app it played on was closed.");
    }

    /// Lets go of what was to play on the app `connection`, which missed some of what it was told,
    /// and has it stop all it may still play.
    pub(in crate::host::plugins) fn missed(&self, connection: u64) {
        let plays = self.give_up(connection, "The connection to the Icebow app it played on was too slow.");
        if !plays.is_empty() {
            self.shared.tell(Change::PluginAudio { connection, command: PluginAudioCommand::Stop { plays } });
        }
    }

    /// Ends what is not over on the app `connection`, for the reason `why`, and gives all that this
    /// app was told to play and is known of.
    fn give_up(&self, connection: u64, why: &str) -> Vec<String> {
        let end = |one: &mut Kept| {
            if !one.told.state.is_over() {
                one.end(AudioState::Failed, why);
            }
            one.told.play_id.clone()
        };
        held(&self.kept).iter_mut().filter(|one| one.connection == connection).map(end).collect()
    }
}

/// The sounds of one plugin.
pub(in crate::host::plugins) struct PluginSounds {
    plugin: String,
    name: String,
    /// Where the plugin keeps its data.
    folder: PathBuf,
    all: Arc<Sounds>,
    closed: AtomicBool,
}

impl PluginSounds {
    pub(in crate::host::plugins) fn new(plugin: &str, name: &str, folder: PathBuf, all: Arc<Sounds>) -> Self {
        Self { plugin: plugin.to_owned(), name: name.to_owned(), folder, all, closed: AtomicBool::new(false) }
    }

    /// Stops what the plugin plays, and has it play no more: it may go on asking until its process
    /// has ended.
    pub(in crate::host::plugins) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.all.stop(&self.plugin, None);
    }

    /// Answers the plugin's call of `method` with `params`. `speaker` finds the app to play on, by
    /// the session it is for and the device the plugin names, as [`HostBridge::speaker`] does.
    ///
    /// [`HostBridge::speaker`]: super::subprocess::HostBridge::speaker
    pub(super) fn answer(
        &self,
        method: &str,
        params: &Value,
        speaker: impl FnOnce(Option<&SessionId>, &str) -> Result<(u64, String)>,
    ) -> Result<Value> {
        match method {
            "audio.play" => {
                let sound = Sound::read(params, &self.folder)?;
                let (connection, device) = speaker(sound.session.as_ref(), &sound.device)?;
                let told = self.all.play(&self.plugin, &self.name, sound, connection, device)?;
                // Looked at only now, so that one it was closed during is stopped by one of the two.
                if self.closed.load(Ordering::SeqCst) {
                    self.all.stop(&self.plugin, Some(&told.play_id));
                    bail!("Plugin `{}` is being stopped.", self.plugin)
                }
                Ok(serde_json::to_value(told)?)
            }
            "audio.stop" => Ok(json!({ "stopped": self.all.stop(&self.plugin, params["play_id"].as_str()) })),
            "audio.status" => Ok(json!({ "plays": self.all.of(&self.plugin) })),
            _ => bail!("Unknown Icebow host method `{method}`."),
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::AudioPace;

    use super::*;

    /// Runs `check` with the sounds of a host of its own.
    fn with_sounds(name: &str, check: impl FnOnce(&Sounds)) {
        let home = std::env::temp_dir().join(format!("icebow-sounds-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        check(&Sounds::new(Shared::open(&home).unwrap()));
        let _ = std::fs::remove_dir_all(&home);
    }

    fn sound(size: usize, queue: bool) -> Sound {
        Sound {
            session: None,
            device: String::new(),
            title: String::new(),
            kind: AudioKind::Mp3,
            bytes: vec![1; size],
            pace: AudioPace::default(),
            queue,
        }
    }

    fn keep(sounds: &Sounds, plugin: &str, connection: u64, size: usize) -> Result<String> {
        sounds.keep(plugin, connection, "Phone".into(), sound(size, true)).map(|told| told.play_id)
    }

    fn state(sounds: &Sounds, plugin: &str, play: &str) -> AudioState {
        sounds.of(plugin).into_iter().find(|one| one.play_id == play).unwrap().state
    }

    #[test]
    fn a_sound_is_told_of_by_its_own_app_until_it_is_over() {
        with_sounds("told", |sounds| {
            let play = keep(sounds, "reader", 1, 4).unwrap();
            assert!(!sounds.heard(2, &play, AudioState::Ended, ""), "another app");
            assert!(sounds.heard(1, &play, AudioState::Playing, ""));
            assert_eq!(held(&sounds.kept)[0].bytes.len(), 4, "a browser may still be fetching it");
            assert!(sounds.heard(1, &play, AudioState::Ended, ""));
            assert!(held(&sounds.kept)[0].bytes.is_empty());
            assert!(!sounds.heard(1, &play, AudioState::Playing, ""), "nothing comes after its end");
            assert_eq!(state(sounds, "reader", &play), AudioState::Ended);
            assert!(sounds.of("other").is_empty());

            let play = keep(sounds, "reader", 1, 4).unwrap();
            for nothing in [AudioState::Waiting, AudioState::Unknown] {
                assert!(!sounds.heard(1, &play, nothing, ""));
            }
            assert!(sounds.heard(1, &play, AudioState::Failed, &"why\n".repeat(1000)));
            let told = sounds.of("reader").pop().unwrap();
            assert_eq!((told.state, told.error.len()), (AudioState::Failed, MOST_SAID));
        });
    }

    #[test]
    fn what_does_not_queue_takes_the_place_of_all_on_its_app() {
        with_sounds("replaced", |sounds| {
            let old = keep(sounds, "reader", 1, MOST_HELD).unwrap();
            let (elsewhere, others) = (keep(sounds, "chime", 2, 1).unwrap(), keep(sounds, "chime", 1, 1).unwrap());
            let new = sounds.keep("reader", 1, "Phone".into(), sound(MOST_HELD, false)).unwrap().play_id;
            let states = [("reader", &old), ("chime", &others), ("chime", &elsewhere), ("reader", &new)]
                .map(|(plugin, play)| state(sounds, plugin, play));
            assert_eq!(
                states,
                [AudioState::Stopped, AudioState::Stopped, AudioState::Waiting, AudioState::Waiting],
                "it has the room of what it replaces"
            );
            assert!(sounds.keep("reader", 2, "Mac".into(), sound(1, false)).is_err());
            assert_eq!(state(sounds, "chime", &elsewhere), AudioState::Waiting, "what is refused replaces nothing");
        });
    }

    #[test]
    fn an_app_that_missed_something_stops_all_it_was_told_to_play() {
        with_sounds("missed", |sounds| {
            let mut changes = sounds.shared.listen();
            sounds.missed(1);
            assert!(changes.try_recv().is_err(), "it plays nothing");
            let (over, waits) = (keep(sounds, "reader", 1, 1).unwrap(), keep(sounds, "reader", 1, 1).unwrap());
            let elsewhere = keep(sounds, "reader", 2, 1).unwrap();
            sounds.stop("reader", Some(&over));
            changes.try_recv().unwrap();
            sounds.missed(1);
            let Ok(Change::PluginAudio { connection: 1, command: PluginAudioCommand::Stop { plays } }) =
                changes.try_recv()
            else {
                panic!("it is told to stop")
            };
            assert_eq!(plays, [over.clone(), waits.clone()], "it may have missed the first stop");
            let states = [&over, &waits, &elsewhere].map(|play| state(sounds, "reader", play));
            assert_eq!(states, [AudioState::Stopped, AudioState::Failed, AudioState::Waiting]);
        });
    }

    #[test]
    fn a_plugin_stops_its_own_sounds_alone_and_each_app_is_told_of_its_own() {
        with_sounds("stopped", |sounds| {
            let mut changes = sounds.shared.listen();
            let mut told = || match changes.try_recv() {
                Ok(Change::PluginAudio { connection, command: PluginAudioCommand::Stop { plays } }) => {
                    Some((connection, plays))
                }
                _ => None,
            };
            let (one, two) = (keep(sounds, "reader", 1, 1).unwrap(), keep(sounds, "reader", 2, 1).unwrap());
            let (three, others) = (keep(sounds, "reader", 1, 1).unwrap(), keep(sounds, "chime", 1, 1).unwrap());
            assert_eq!(sounds.stop("chime", Some(&one)), 0);
            assert_eq!(told(), None);
            assert_eq!(sounds.stop("reader", Some(&one)), 1);
            assert_eq!(told(), Some((1, vec![one.clone()])));
            assert_eq!(sounds.stop("reader", None), 2);
            assert_eq!((told(), told()), (Some((1, vec![three])), Some((2, vec![two]))));
            assert_eq!(state(sounds, "reader", &one), AudioState::Stopped);
            assert_eq!(state(sounds, "chime", &others), AudioState::Waiting);
            sounds.left(1);
            assert_eq!(state(sounds, "chime", &others), AudioState::Failed);
        });
    }

    #[test]
    fn what_waits_is_bounded_and_what_is_over_is_forgotten_in_time() {
        with_sounds("bounded", |sounds| {
            let plays: Vec<String> = (0..MOST_AT_ONCE).map(|_| keep(sounds, "reader", 1, 1).unwrap()).collect();
            assert!(keep(sounds, "reader", 1, 1).unwrap_err().to_string().contains("waiting already"));
            assert!(keep(sounds, "chime", 1, 1).is_ok(), "each plugin has room of its own");
            for play in &plays {
                sounds.heard(1, play, AudioState::Ended, "");
            }
            let large = keep(sounds, "reader", 1, MOST_HELD).unwrap();
            assert!(keep(sounds, "reader", 1, 1).unwrap_err().to_string().contains("32 MB"));
            sounds.stop("reader", None);
            keep(sounds, "reader", 1, 1).unwrap();
            let known = sounds.of("reader");
            assert_eq!(known.len(), MOST_OVER + 1);
            assert!(known.iter().all(|one| one.play_id != plays[0]) && known.iter().any(|one| one.play_id == large));
        });
    }
}
