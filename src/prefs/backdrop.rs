//! The picture the person chose to have behind Icebow.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

/// Where the pictures chosen are kept, in the folder of the preferences.
const FOLDER: &str = "backdrop";
/// The largest picture taken.
const LARGEST: u64 = 40 * 1024 * 1024;
/// The most points it may have, as each takes room while it is drawn, however small its file is.
const MOST_POINTS: u64 = 64_000_000;
/// How much of a picture shows at first, in a hundred of the most that leaves words readable.
const AT_FIRST: u8 = 60;

/// The kinds of pictures every computer and phone Icebow runs on can draw.
pub(crate) const BACKDROP_TYPES: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// A picture behind the app, and how much of it shows: 1 to 100, in a hundred of the most that
/// leaves words readable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Backdrop {
    pub picture: PathBuf,
    pub shows: u8,
}

/// Why a file cannot be the picture.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoBackdrop {
    NotAPicture,
    TooLarge,
    NotKept(String),
}

impl Backdrop {
    /// Reads what [`Self::line`] wrote, where the picture is still there.
    pub(super) fn read(folder: &Path, line: &str) -> Option<Self> {
        let (shows, name) = line.split_once(' ')?;
        let named = Path::new(name).file_name().is_some_and(|only| only == name);
        let picture = folder.join(FOLDER).join(name);
        (named && picture.is_file())
            .then(|| Self { picture, shows: shows.parse::<u8>().unwrap_or(AT_FIRST).clamp(1, 100) })
    }

    /// The picture by its name alone, as a phone moves the app's folder with each update.
    pub(super) fn line(&self) -> Option<String> {
        Some(format!("{} {}", self.shows, self.picture.file_name()?.to_str()?))
    }

    /// Keeps a copy of the picture at `from`, so it stays when that file goes.
    pub(crate) fn kept(folder: &Path, from: &Path) -> Result<Self, NoBackdrop> {
        let failed = |why: std::io::Error| NoBackdrop::NotKept(why.to_string());
        if std::fs::metadata(from).map_err(failed)?.len() > LARGEST {
            return Err(NoBackdrop::TooLarge);
        }
        let bytes = std::fs::read(from).map_err(failed)?;
        let kind = nsh_core::picker::sniff(&bytes)
            .and_then(nsh_core::picker::extension)
            .filter(|kind| BACKDROP_TYPES.contains(kind))
            .ok_or(NoBackdrop::NotAPicture)?;
        let size = nsh_core::picker::image_size(&bytes).ok_or(NoBackdrop::NotAPicture)?;
        let [across, down] = [size.width.0, size.height.0].map(|side| u64::try_from(side).unwrap_or(0));
        if across == 0 || down == 0 {
            return Err(NoBackdrop::NotAPicture);
        }
        if across.saturating_mul(down) > MOST_POINTS {
            return Err(NoBackdrop::TooLarge);
        }
        let folder = folder.join(FOLDER);
        std::fs::create_dir_all(&folder).map_err(failed)?;
        // Each has a name of its own: the one before may still be drawn, and is remembered by name.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let picture = folder.join(format!("{}.{kind}", now.as_millis()));
        std::fs::write(&picture, bytes).map_err(failed)?;
        Ok(Self { picture, shows: AT_FIRST })
    }
}

/// Lets `ui` follow the choice without knowing `Desk`.
#[derive(Clone, Default, PartialEq)]
struct BackdropState(Option<Backdrop>);

pub(crate) fn chosen_backdrop() -> Option<Backdrop> {
    try_global::<BackdropState>().and_then(|state| state.get().0)
}

pub(super) fn publish(backdrop: Option<Backdrop>) {
    if let Some(state) = try_global::<BackdropState>()
        && state.with_untracked(|state| state.0 != backdrop)
    {
        state.set(BackdropState(backdrop));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_kept_apart_from_the_file_it_came_from() {
        let folder = std::env::temp_dir().join(format!("mf-backdrop-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let from = folder.join("tide.png");
        std::fs::write(&from, nsh_core::image::rgba_png(1, 1, &[1, 2, 3, 255])).unwrap();
        let kept = Backdrop::kept(&folder, &from).unwrap();
        std::fs::remove_file(&from).unwrap();
        assert_eq!(Backdrop::read(&folder, &kept.line().unwrap()), Some(kept.clone()));

        // A small file that says it is a hundred thousand points on each side.
        let mut vast = nsh_core::image::rgba_png(1, 1, &[1, 2, 3, 255]);
        vast[16..24].copy_from_slice(&[0, 1, 134, 160, 0, 1, 134, 160]);
        std::fs::write(&from, vast).unwrap();
        assert_eq!(Backdrop::kept(&folder, &from), Err(NoBackdrop::TooLarge));

        std::fs::write(&from, "not a picture").unwrap();
        assert_eq!(Backdrop::kept(&folder, &from), Err(NoBackdrop::NotAPicture));
        assert_eq!(Backdrop::read(&folder, "60 ../tide.png"), None, "only a picture of its own folder");
        std::fs::remove_file(&kept.picture).unwrap();
        assert_eq!(Backdrop::read(&folder, &kept.line().unwrap()), None, "nor one that is gone");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
