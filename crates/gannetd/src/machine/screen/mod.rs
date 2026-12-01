use std::time::Duration;

use anyhow::Result;
use gannet_proto::{Area, Key, Picture};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

const PROMPTS: Duration = Duration::from_secs(2);

pub(crate) const SHOWN: bool = cfg!(target_os = "macos");

pub(crate) enum Act {
    Look { display: usize, view: Option<Area>, width: u32 },
    Click { display: usize, x: f64, y: f64 },
    Type(String),
    Press(Key),
}

pub(crate) async fn act(act: Act) -> Result<Option<Picture>> {
    tokio::task::spawn_blocking(move || match act {
        Act::Look { display, view, width } => system::look(display, view, width).map(Some),
        Act::Click { display, x, y } => system::click(display, x, y).map(|()| None),
        Act::Type(text) => system::type_text(&text).map(|()| None),
        Act::Press(key) => system::press(key).map(|()| None),
    })
    .await?
}

pub(crate) fn watch(heard: impl Fn(bool) -> bool + Send + 'static) {
    if !SHOWN {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PROMPTS).await;
            let asking = tokio::task::spawn_blocking(|| system::prompt().is_some()).await.unwrap_or(false);
            if !heard(asking) {
                return;
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
mod system {
    use anyhow::{Result, bail};
    use gannet_proto::{Area, Key, Picture, Prompt};

    const NOT_YET: &str = "Gannet shows a Mac\u{2019}s screen, and not yet this computer\u{2019}s.";

    pub(super) fn look(_: usize, _: Option<Area>, _: u32) -> Result<Picture> {
        bail!(NOT_YET)
    }

    pub(super) fn click(_: usize, _: f64, _: f64) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn type_text(_: &str) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn press(_: Key) -> Result<()> {
        bail!(NOT_YET)
    }

    pub(super) fn prompt() -> Option<Prompt> {
        None
    }
}
