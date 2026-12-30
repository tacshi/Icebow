//! The sounds plugins play on this device, one after another, and what the person sees of them.

use std::{path::PathBuf, time::Duration};

use icebow_proto::{AudioPace, AudioState, PluginAudioCommand};
use nsh_core::prelude::*;
use tokio::sync::oneshot;

use crate::{
    host::Host,
    i18n::l,
    sound::{self, Heard, Speaker},
    ui::{BAR, Icon, NavFocusable, floating_pill, small_icon_button},
    voice,
};

/// A shorter sound is over before the person could read what it is.
const LONG: Duration = Duration::from_secs(1);

/// A sound that plays, or waits for those before it. Dropped, it stops.
struct Turn {
    id: u64,
    host: Host,
    play: String,
    shown: SharedString,
    /// Given once it is this one's turn.
    floor: Option<oneshot::Sender<()>>,
    _stays: oneshot::Sender<()>,
}

/// Reactive, `Copy` handle on what plugins play here.
#[derive(Clone, Copy)]
pub(super) struct Sounds {
    /// The one that plays first.
    turns: Stored<Vec<Turn>>,
    next: Stored<u64>,
    /// What the first is, once one of them has played for [`LONG`], until none is left.
    shown: Signal<Option<SharedString>>,
    folder: Stored<PathBuf>,
    owner: Owner,
}

impl Sounds {
    /// `folder` is for the files it plays from.
    pub(super) fn new(folder: PathBuf) -> Self {
        Self {
            turns: stored(Vec::new()),
            next: stored(0),
            shown: signal(None),
            folder: stored(folder),
            owner: Owner::current(),
        }
    }

    /// Plays what each of `hosts` asks for, for as long as it is one of them.
    pub(super) fn watch(self, hosts: impl Fn() -> Vec<Host> + 'static) {
        effect(move || {
            let hosts = hosts();
            let asked: Vec<_> = hosts.iter().map(|host| (*host, host.take_sounds())).collect();
            untracked(|| {
                if self.turns.with(|turns| turns.iter().any(|turn| !hosts.contains(&turn.host))) {
                    self.keep(|turn| hosts.contains(&turn.host));
                }
                for (host, asked) in asked {
                    if asked.afresh {
                        self.keep(|turn| turn.host != host);
                    }
                    for command in asked.commands {
                        self.hear(host, command);
                    }
                }
            });
        });
    }

    fn hear(self, host: Host, command: PluginAudioCommand) {
        match command {
            PluginAudioCommand::Play { play, by, title, from, pace, queue } => {
                if !queue {
                    self.clear();
                }
                let shown = if title.is_empty() { by } else { format!("{by} · {title}") };
                self.join(host, play, shown.into(), from, pace);
            }
            PluginAudioCommand::Stop { plays } => self.keep(|turn| turn.host != host || !plays.contains(&turn.play)),
            PluginAudioCommand::Unknown => {}
        }
    }

    fn join(self, host: Host, play: String, shown: SharedString, from: String, pace: AudioPace) {
        let id = self.next.with(|next| {
            *next += 1;
            *next
        });
        let (stays, gone) = oneshot::channel();
        let (floor, my_turn) = oneshot::channel();
        let hushed = sound::hushed();
        let turn = Turn { id, host, play: play.clone(), shown, floor: Some(floor), _stays: stays };
        self.turns.with(|turns| turns.push(turn));
        self.give_floor();
        self.owner.run(|| {
            drop(spawn(async move {
                let (state, why) = tokio::select! {
                    biased;
                    _ = gone => return,
                    () = hushed => (AudioState::Stopped, String::new()),
                    played = self.play(host, &play, from, pace, my_turn) => match played {
                        Ok(state) => (state, String::new()),
                        Err(why) => (AudioState::Failed, why),
                    },
                };
                host.report_sound(play, state, why);
                self.keep(|turn| turn.id != id);
            }));
        });
    }

    /// Plays what is served at `from`, which is fetched before its turn comes, and says how it ended.
    async fn play(
        self,
        host: Host,
        play: &str,
        from: String,
        pace: AudioPace,
        my_turn: oneshot::Receiver<()>,
    ) -> Result<AudioState, String> {
        let clip = sound::fetch(from, self.folder.with(|folder| folder.clone())).await?;
        let _ = my_turn.await;
        // The microphone would take it for the person's words.
        voice::quiet().await;
        let mut speaker = Speaker::play(clip, pace).await?;
        let mut long = false;
        loop {
            let heard = tokio::select! {
                heard = speaker.next() => heard,
                () = timer(LONG), if long => {
                    long = false;
                    self.shown.set(self.turns.with(|turns| turns.first().map(|first| first.shown.clone())));
                    continue;
                }
            };
            match heard {
                Heard::Playing => {
                    host.report_sound(play.to_owned(), AudioState::Playing, String::new());
                    long = true;
                }
                Heard::Ended => return Ok(AudioState::Ended),
                Heard::Silenced => {
                    sound::hush();
                    return Ok(AudioState::Stopped);
                }
                Heard::Failed(why) => return Err(why),
            }
        }
    }

    /// Stops all of them, which each host hears of.
    fn clear(self) {
        for turn in self.turns.with(std::mem::take) {
            turn.host.report_sound(turn.play, AudioState::Stopped, String::new());
        }
        self.shown.set(None);
    }

    fn keep(self, stays: impl Fn(&Turn) -> bool) {
        self.turns.with(|turns| turns.retain(stays));
        self.give_floor();
    }

    /// What plays now, with a button to stop it and all that waits: under the top bar, and under what
    /// takes `strip` of the page below that.
    pub(super) fn playing(self, strip: impl Fn() -> f32 + Copy + 'static) -> impl IntoElement {
        floating_pill(
            "plugin-sound",
            Icon::Sound,
            move || self.shown.get(),
            move |pill| pill.top(move || px(safe_area().top.0 + BAR + strip() + 8.0)),
            || {
                small_icon_button(Icon::Stop, l("app.plugin_sound.stop"))
                    .rounded_full()
                    .test_id("plugin-sound-stop")
                    .on_press(sound::hush)
                    .nav_focus_in_scope(90, 22, false, || {
                        sound::hush();
                        true
                    })
            },
        )
    }

    /// Lets the first of them play, which it may be doing already.
    fn give_floor(self) {
        let first = self.turns.with(|turns| {
            let first = turns.first_mut()?;
            if let Some(floor) = first.floor.take() {
                let _ = floor.send(());
            }
            Some(first.shown.clone())
        });
        if first.is_none() || self.shown.with_untracked(Option::is_some) {
            self.shown.set(first);
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use icebow_proto::Call;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::host::{Place, Shared, take_asked};

    /// What was reported since the last time, each as `play state`.
    fn reported() -> String {
        let one = |call| match call {
            Call::AudioHeard { play, state, .. } => Some(format!("{play} {state:?}")),
            _ => None,
        };
        take_asked().into_iter().filter_map(one).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn what_stops_or_fails_is_reported_and_makes_way() {
        #[component]
        fn Playing() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-plugin-sounds-{}", std::process::id()));
            let host = Host::start_test(Place::Here(home.clone()), Shared::new(signal(home.clone())));
            let sounds = Sounds::new(home);
            sounds.watch(move || vec![host]);
            // It takes a connection and says nothing, so what is served there never comes.
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let never = format!("http://{}/get/sound", silent.local_addr().unwrap());
            let play = move |play: &str, from: &str, queue: bool| {
                host.hear_for_test(Update::PluginAudio(PluginAudioCommand::Play {
                    play: play.into(),
                    by: "Reader".into(),
                    title: String::new(),
                    from: from.into(),
                    pace: AudioPace::default(),
                    queue,
                }));
            };
            let done = signal(false);
            drop(spawn(async move {
                let soon = || timer(Duration::from_millis(100));
                play("a", &never, true);
                play("b", "", true);
                soon().await;
                assert_eq!(reported(), "b Failed", "nothing waits on one that cannot be had");

                play("c", &never, true);
                soon().await;
                host.hear_for_test(Update::PluginAudio(PluginAudioCommand::Stop { plays: vec!["a".into()] }));
                soon().await;
                assert_eq!(reported(), "", "the host knows what it stopped");
                assert_eq!(sounds.turns.with(|turns| turns.len()), 1);

                play("d", &never, false);
                soon().await;
                assert_eq!(reported(), "c Stopped", "what does not queue replaces what is there");
                sound::hush();
                soon().await;
                assert_eq!(reported(), "d Stopped");
                assert!(sounds.turns.with(|turns| turns.is_empty()));

                play("e", &never, true);
                soon().await;
                host.hear_for_test(Update::Link(Link::Lost("sleep".into())));
                play("f", &never, true);
                soon().await;
                let left = sounds.turns.with(|turns| turns.iter().map(|turn| turn.play.clone()).collect::<Vec<_>>());
                assert_eq!(left, ["f"], "a lost link ends what came before it alone");
                drop(silent);
                done.set(true);
            }));
            view().child(when(move || done.get(), || text("done")))
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<Playing>())).unwrap();
        app.wait_for("text:done").unwrap();
    }
}
