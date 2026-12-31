//! The apps connected to this host, one of which it may ask to tell or change its own settings, to
//! open a page of them, or to play a plugin's sound, and which may dictate to a plugin.

mod asked;
mod preview;

use std::{
    collections::HashMap,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use icebow_proto::{AppAct, AudioState, DeviceId, SessionId, SettingNow};

pub(super) use preview::PreviewHub;

use self::asked::Asked;
use super::{
    Host,
    plugins::{SpeechAsk, SpeechGiven},
    shared::Change,
};

const ANSWERING: Duration = Duration::from_secs(10);

/// An app connected now, on a device, or on this computer itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct App {
    connection: u64,
    pub(crate) device: Option<DeviceId>,
    /// Whether it plays the sounds of plugins.
    plays: bool,
}

#[derive(Default)]
pub(super) struct Apps {
    next: AtomicU64,
    /// The last connected last.
    open: Mutex<Vec<App>>,
    /// Where the person last wrote to each session from.
    wrote: Mutex<HashMap<SessionId, Option<DeviceId>>>,
    asked: Asked<Result<Vec<SettingNow>, String>>,
}

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the ids of what is asked of an app start with, so that no other app answers for it.
fn asked_of(connection: u64) -> String {
    format!("app-{connection}-")
}

impl Apps {
    fn on(&self, device: Option<&DeviceId>) -> Option<App> {
        held(&self.open).iter().rev().find(|app| app.device.as_ref() == device).cloned()
    }

    /// The app of the device the person last wrote to a session from, the first of `line` they wrote
    /// to, or, where that is not open, the one on this computer, or the only one there is.
    fn usual(&self, line: &[SessionId]) -> Option<App> {
        let wrote = line.iter().find_map(|session| held(&self.wrote).get(session).cloned());
        let only = || match held(&self.open).as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        };
        wrote.and_then(|device| self.on(device.as_ref())).or_else(|| self.on(None)).or_else(only)
    }
}

/// How many sessions up from one that an agent started the person's own is looked for.
const FAR: usize = 8;

impl Host {
    /// `session`, then the one that asked for it or that it is beside, and so on up.
    fn line_of(&self, session: &SessionId) -> Vec<SessionId> {
        let above = |session: &SessionId| {
            let summary = self.shared.store().summary(session).ok().flatten()?;
            self.pushes.parent_of(&summary)
        };
        std::iter::successors(Some(session.clone()), above).take(FAR).collect()
    }

    /// Takes note of an app that tells its settings and may play sounds, and gives the number it
    /// goes by while connected.
    pub(crate) fn app_opened(&self, device: Option<DeviceId>, plays: bool) -> u64 {
        let connection = self.apps.next.fetch_add(1, Ordering::Relaxed);
        held(&self.apps.open).push(App { connection, device, plays });
        connection
    }

    pub(crate) fn app_closed(&self, connection: u64) {
        held(&self.apps.open).retain(|app| app.connection != connection);
        self.plugins.app_gone(connection);
    }

    pub(crate) fn wrote_from(&self, session: SessionId, device: Option<&DeviceId>) {
        held(&self.apps.wrote).insert(session, device.cloned());
    }

    pub(crate) fn app_on(&self, device: Option<&DeviceId>) -> Option<App> {
        self.apps.on(device)
    }

    /// The app on the device called `wanted` or, with none named, the one the person of `session`
    /// uses; and what its device is called.
    pub(crate) fn app_for(&self, session: &SessionId, wanted: &str) -> Result<(App, String)> {
        self.find_app(Some(session), wanted)
    }

    /// As [`Host::app_for`], of the apps that play sounds: its connection, and what its device is
    /// called.
    pub(super) fn speaker(&self, session: Option<&SessionId>, wanted: &str) -> Result<(u64, String)> {
        let (app, device) = self.find_app(session, wanted)?;
        if !app.plays {
            bail!("Icebow on {device} is too old to play sounds. Update it there first.")
        }
        Ok((app.connection, device))
    }

    fn find_app(&self, session: Option<&SessionId>, wanted: &str) -> Result<(App, String)> {
        let own = self.name().unwrap_or_else(|| "this computer".to_owned());
        let names: HashMap<DeviceId, String> =
            self.pairing.devices()?.into_iter().map(|device| (device.id, device.name)).collect();
        let called = |app: &App| match &app.device {
            Some(device) => names.get(device).cloned().unwrap_or_else(|| "another device".to_owned()),
            None => own.clone(),
        };
        let wanted = wanted.trim();
        let found = match wanted {
            "" => self.apps.usual(&session.map(|session| self.line_of(session)).unwrap_or_default()),
            "here" => self.apps.on(None),
            _ => held(&self.apps.open).iter().rev().find(|app| called(app).eq_ignore_ascii_case(wanted)).cloned(),
        };
        if let Some(app) = found {
            let name = called(&app);
            return Ok((app, name));
        }
        let mut open: Vec<String> = held(&self.apps.open).iter().map(called).collect();
        open.sort();
        open.dedup();
        match open.as_slice() {
            [] => bail!("No Icebow app that can do this is connected. The person has to open Icebow, or update it."),
            open => bail!("Name the `device` whose app to use. Open now: {}.", open.join(", ")),
        }
    }

    /// Has `app` do `act`, and answers with its settings after it.
    pub(crate) async fn ask_app(&self, app: &App, act: AppAct) -> Result<Vec<SettingNow>> {
        let tell = |request| self.shared.tell(Change::App { connection: app.connection, request, act });
        match self.apps.asked.ask(&asked_of(app.connection), ANSWERING, tell).await {
            Some(answer) => answer.map_err(|why| anyhow!(why)),
            None => bail!("The Icebow app did not answer in time."),
        }
    }

    /// Takes the answer of the app `connection` to what it was asked.
    pub(crate) fn app_answered(
        &self,
        connection: u64,
        request: &str,
        settings: Vec<SettingNow>,
        error: String,
    ) -> bool {
        let answer = if error.is_empty() { Ok(settings) } else { Err(error) };
        request.starts_with(&asked_of(connection)) && self.apps.asked.answer(request, answer)
    }

    /// Takes in how far the app `connection` has come with a plugin's sound.
    pub(crate) fn app_played(&self, connection: u64, play: &str, state: AudioState, error: &str) -> bool {
        self.plugins.sound_heard(connection, play, state, error)
    }

    /// Takes note that the app `connection` was too slow to hear all it was told.
    pub(crate) fn app_missed(&self, connection: u64) {
        self.plugins.app_missed(connection);
    }

    /// Begins the dictation `ask` of the app `connection`.
    pub(crate) fn app_dictates(&self, connection: u64, ask: SpeechAsk) {
        self.plugins.begin_speech(connection, ask);
    }

    /// Takes in what the app `connection` has for its `dictation`, and says whether that goes on.
    pub(crate) fn app_said(&self, connection: u64, dictation: &str, given: SpeechGiven) -> bool {
        self.plugins.give_speech(connection, dictation, given)
    }

    pub(crate) fn app_unsaid(&self, connection: u64, dictation: &str) {
        self.plugins.cancel_speech(connection, dictation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(apps: &Apps, connection: u64, device: Option<&str>) {
        let device = device.map(|id| DeviceId(id.to_owned()));
        held(&apps.open).push(App { connection, device, plays: true });
    }

    #[test]
    fn the_app_the_person_wrote_from_is_the_one_changed() {
        let apps = Apps::default();
        let session = SessionId("w-1".into());
        // One that an agent there started, which the person wrote nothing to.
        let started = [SessionId("w-2".into()), session.clone()];
        let line = std::slice::from_ref(&session);
        assert_eq!(apps.usual(line), None);
        opened(&apps, 1, Some("phone"));
        assert_eq!(apps.usual(line).unwrap().connection, 1, "the only one open");
        opened(&apps, 2, Some("tablet"));
        assert_eq!(apps.usual(line), None, "one of two is not guessed");
        held(&apps.wrote).insert(session.clone(), Some(DeviceId("tablet".into())));
        assert_eq!(apps.usual(line).unwrap().connection, 2);
        opened(&apps, 3, None);
        assert_eq!(apps.usual(line).unwrap().connection, 2);
        assert_eq!(apps.usual(&started).unwrap().connection, 2, "from where they wrote to what started it");
        assert_eq!(apps.usual(&started[..1]).unwrap().connection, 3);
        held(&apps.open).retain(|app| app.connection != 2);
        assert_eq!(apps.usual(line).unwrap().connection, 3, "else the one on this computer");
    }

    #[tokio::test]
    async fn only_the_app_that_was_asked_answers() {
        let asked = Asked::<u8>::default();
        let mut id = String::new();
        let unheard = asked.ask(&asked_of(1), Duration::from_millis(5), |given| id = given).await;
        assert_eq!(unheard, None);
        assert!(id.starts_with("app-1-") && !id.starts_with(&asked_of(11)));
        assert!(!asked.answer(&id, 1), "an answer too late is for nobody");
        let heard = asked.ask("app-1-", Duration::from_secs(5), |id| assert!(asked.answer(&id, 7))).await;
        assert_eq!(heard, Some(7));
    }
}
