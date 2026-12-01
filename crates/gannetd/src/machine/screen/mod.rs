use std::time::Duration;

use anyhow::Result;
use gannet_proto::{Area, Key, Picture};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

const PROMPTS: Duration = Duration::from_secs(2);

/// Whether this host can show its computer's screen to a device elsewhere, and act on it.
pub(crate) fn shown() -> bool {
    system::shown()
}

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

/// Whether the point (`x`, `y`) is in `area`: its top and left edges are, its bottom and right edges
/// belong to what lies beyond.
#[cfg(any(target_os = "macos", windows))]
fn holds(area: &Area, x: f64, y: f64) -> bool {
    (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
}

/// The part of `view` on a display `width` by `height`, if a point or more of it is.
#[cfg(any(target_os = "macos", windows))]
fn inside(view: Area, width: f64, height: f64) -> Option<Area> {
    let x = view.x.clamp(0.0, width);
    let y = view.y.clamp(0.0, height);
    let right = (view.x + view.width).clamp(0.0, width);
    let bottom = (view.y + view.height).clamp(0.0, height);
    (right - x >= 1.0 && bottom - y >= 1.0).then_some(Area { x, y, width: right - x, height: bottom - y })
}

pub(crate) fn watch(heard: impl Fn(bool) -> bool + Send + 'static) {
    if !cfg!(target_os = "macos") || !shown() {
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

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use anyhow::{Result, bail};
    use gannet_proto::{Area, Key, Picture, Prompt};

    const NOT_YET: &str = "Gannet shows the screen of a Mac or a Windows PC, and not yet this computer\u{2019}s.";

    pub(super) fn shown() -> bool {
        false
    }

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

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn an_area_holds_its_top_left_and_not_its_far_edges() {
        let area = Area { x: 10.0, y: 20.0, width: 100.0, height: 50.0 };
        assert!(holds(&area, 10.0, 20.0) && holds(&area, 109.5, 69.5));
        assert!(!holds(&area, 110.0, 30.0) && !holds(&area, 50.0, 70.0) && !holds(&area, 9.0, 30.0));
    }

    #[test]
    fn a_view_is_kept_on_its_display() {
        let asked = Area { x: -10.0, y: 900.0, width: 100.0, height: 200.0 };
        assert_eq!(inside(asked, 1512.0, 982.0), Some(Area { x: 0.0, y: 900.0, width: 90.0, height: 82.0 }));
        assert_eq!(inside(Area { x: 2000.0, y: 0.0, width: 10.0, height: 10.0 }, 1512.0, 982.0), None);
    }
}
