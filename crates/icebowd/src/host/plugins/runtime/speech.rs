//! Dictation by the recognizer of a plugin (`"inject": ["speech"]`). An app sends the sound as it is
//! recorded. A task for each dictation hands it on to the plugin's process, and has that app told what
//! was heard.

use std::{
    sync::{Arc, OnceLock, atomic::Ordering},
    time::{Duration, Instant},
};

use anyhow::bail;
use serde_json::json;
use tokio::{sync::oneshot, time::timeout};

use super::{
    super::{ForgeCallError, PluginManager, PluginSlot},
    calls::CallGuard,
    dictations::{Dictation, SpeechGiven},
    subprocess::{PluginProcess, RpcCallError},
};

/// How long a plugin may take to begin, with its process, to take a piece of the sound, and to tell the
/// text once all is said.
const BEGINS_WITHIN: Duration = Duration::from_secs(10);
const TAKES_WITHIN: Duration = Duration::from_secs(60);
const ENDS_WITHIN: Duration = Duration::from_secs(60);

/// What an app asks for when the person begins to dictate.
pub(crate) struct SpeechAsk {
    /// What the app calls the dictation.
    pub(crate) dictation: String,
    pub(crate) plugin: String,
    pub(crate) recognizer: String,
    pub(crate) language: String,
}

impl PluginManager {
    /// Begins the dictation `ask` of the app `connection`, in place of any it has. All that comes of
    /// it, also that it cannot begin, is told that app as [`Change::Speech`].
    pub(in crate::host) fn begin_speech(self: &Arc<Self>, connection: u64, ask: SpeechAsk) {
        self.dictations.call_off(connection, None);
        let begun = self.get_slot(&ask.plugin).and_then(|slot| {
            slot.speech.named(&ask.recognizer)?;
            if !slot.enabled {
                bail!("{} is turned off on this computer.", slot.manifest.name)
            }
            Ok((self.dictations.begin(connection, &ask.dictation, &slot.manifest.id)?, slot))
        });
        let ((dictation, called_off), slot) = match begun {
            Ok(begun) => begun,
            Err(why) => return self.dictations.refuse(connection, ask.dictation, &format!("{why:#}")),
        };
        let manager = self.clone();
        tokio::spawn(async move { manager.dictate(&slot, dictation, called_off, &ask).await });
    }

    /// Takes in what the app `connection` has for its `dictation`, and says whether that goes on.
    pub(in crate::host) fn give_speech(&self, connection: u64, dictation: &str, given: SpeechGiven) -> bool {
        self.dictations.give(connection, dictation, given)
    }

    pub(in crate::host) fn cancel_speech(&self, connection: u64, dictation: &str) {
        self.dictations.call_off(connection, Some(dictation));
    }

    async fn dictate(
        &self,
        slot: &PluginSlot,
        mut dictation: Dictation,
        called_off: oneshot::Receiver<()>,
        ask: &SpeechAsk,
    ) {
        let id = dictation.id().to_owned();
        // The process, once it was told of this.
        let told = OnceLock::new();
        let how = tokio::select! {
            how = self.recognize(slot, &told, &mut dictation, ask) => Some(how),
            _ = called_off => None,
        };
        // After an answer that it could not, or that came in time, the plugin knows that it is over.
        if !matches!(how, Some(Ok(_) | Err(ForgeCallError::App(_))))
            && let Some(process) = told.get()
        {
            process.notify("plugin.speech.cancel", &json!({ "dictation": id }));
        }
        let Some(how) = how else { return };
        let name = &slot.manifest.name;
        let how = how.map_err(|why| match why {
            _ if slot.decommissioned.load(Ordering::SeqCst) => format!("{name} was turned off or changed."),
            ForgeCallError::Timeout(_) => format!("{name} took too long to answer."),
            ForgeCallError::App(why) | ForgeCallError::Transport(why) => why,
        });
        self.dictations.end(&id, how);
    }

    /// The text of all that is said in `dictation`. That is one call of the plugin from its beginning to
    /// its end, so one that begins well and then crashes each time is given up on too.
    async fn recognize(
        &self,
        slot: &PluginSlot,
        told: &OnceLock<Arc<PluginProcess>>,
        dictation: &mut Dictation,
        ask: &SpeechAsk,
    ) -> Result<String, ForgeCallError> {
        let Some(guard) = CallGuard::acquire(&slot.scope) else { return Err(slot.given_up_on()) };
        let mut asked_at = Instant::now();
        let text = self.make_out(slot, told, dictation, ask, &mut asked_at).await;
        guard.finish(asked_at.elapsed(), &text);
        text.map_err(ForgeCallError::from)
    }

    /// As [`recognize`](Self::recognize). `asked_at` is when the plugin was last asked for something.
    async fn make_out(
        &self,
        slot: &PluginSlot,
        told: &OnceLock<Arc<PluginProcess>>,
        dictation: &mut Dictation,
        ask: &SpeechAsk,
        asked_at: &mut Instant,
    ) -> Result<String, RpcCallError> {
        let id = dictation.id().to_owned();
        let (plugin, name) = (&slot.manifest.id, &slot.manifest.name);
        let stopped = || Err(RpcCallError::Transport(format!("{name} stopped working.")));
        let begin = async {
            let process = slot.ensure_process(&self.icebow_home, &self.bridge, &self.triggers).await?;
            let process = told.get_or_init(|| process);
            let asked = json!({ "dictation": id, "recognizer": ask.recognizer, "language": ask.language });
            process.request("plugin.speech.start", asked, BEGINS_WITHIN).await.map(|_| process)
        };
        let late = |_| Err(RpcCallError::timed_out(plugin, "plugin.speech.start", BEGINS_WITHIN));
        let process = timeout(BEGINS_WITHIN, begin).await.unwrap_or_else(late)?;
        let mut exited = process.exited();
        loop {
            let sound = tokio::select! {
                sound = dictation.next_sound() => sound,
                _ = exited.wait_for(|gone| *gone) => return stopped(),
            };
            let Some(data) = sound else { break };
            *asked_at = Instant::now();
            let sound = json!({ "dictation": id, "data": data });
            match timeout(TAKES_WITHIN, process.hand_over("plugin.speech.sound", &sound)).await {
                Ok(true) => {}
                Ok(false) => return stopped(),
                Err(_) => return Err(RpcCallError::timed_out(plugin, "plugin.speech.sound", TAKES_WITHIN)),
            }
        }
        *asked_at = Instant::now();
        let answer = process.request("plugin.speech.finish", json!({ "dictation": id }), ENDS_WITHIN).await?;
        let text = answer["text"].as_str().map(str::to_owned);
        text.ok_or_else(|| RpcCallError::App(format!("{name} answered with no text.")))
    }
}
