use anyhow::Result;
use tern_proto::{Area, Key, Picture, Prompt};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

pub(crate) fn look(display: usize, view: Option<Area>, width: u32) -> Result<Picture> {
    system::look(display, view, width)
}

pub(crate) fn click(display: usize, x: f64, y: f64) -> Result<()> {
    system::click(display, x, y)
}

pub(crate) fn type_text(text: &str) -> Result<()> {
    system::type_text(text)
}

pub(crate) fn press(key: Key) -> Result<()> {
    system::press(key)
}

pub(crate) fn prompt() -> Option<Prompt> {
    system::prompt()
}

pub(crate) const WATCHES: bool = cfg!(target_os = "macos");

#[cfg(not(target_os = "macos"))]
mod system {
    use anyhow::{Result, bail};
    use tern_proto::{Area, Key, Picture, Prompt};

    const NOT_YET: &str = "Tern shows a Mac\u{2019}s screen, and not yet this computer\u{2019}s.";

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
