//! Windows' own part in dictation. It all happens on this computer: X-ASR makes
//! out English and Chinese, and SAPI, which comes with Windows, the other languages. SAPI also
//! stands in while X-ASR's model is being downloaded, the first time the mic is used.

mod model;
mod sapi;
mod x_asr;

use tokio::sync::{mpsc::UnboundedSender, oneshot};

use self::model::Model;
use super::{Event, Trouble, hearing::Hearing};
use crate::audio::{Sound, microphone::windows::Com};

pub(super) async fn dictate(hearing: Hearing) -> Result<Event, Trouble> {
    hearing.by(recognize).await
}

/// Makes out `sound` on a thread of its own, which stops once nobody waits for this.
async fn recognize(sound: Sound, tell: UnboundedSender<Event>) -> Event {
    let (over, last) = oneshot::channel();
    let thread = std::thread::Builder::new().name("icebow-dictation".to_owned()).spawn(move || {
        let _com = Com::begin();
        let last = make_out(sound, &tell, &|| over.is_closed());
        let _ = over.send(last);
    });
    match thread {
        Ok(_) => last.await.unwrap_or(Event::Stopped),
        Err(why) => not_started(&why),
    }
}

fn make_out(sound: Sound, tell: &UnboundedSender<Event>, called_off: &dyn Fn() -> bool) -> Event {
    if x_asr::speaks(sapi::language()) {
        match model::find() {
            Model::Here(folder) => return x_asr::make_out(sound, &folder, tell, called_off),
            Model::Coming { percent } => {
                let _ = tell.send(Event::Downloading { percent });
            }
        }
    }
    sapi::make_out(sound, tell, called_off).unwrap_or_else(|why| not_started(&why))
}

fn not_started(why: &dyn std::fmt::Display) -> Event {
    log::warn!("dictation failed: {why}");
    Event::Error(Trouble::Known("app.dictation.recognition_not_started_windows"))
}
