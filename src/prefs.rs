//! What a person chose for this device alone: how the app looks, and its icon. A host's
//! settings are the host's to keep (`tern_proto::HostSettings`); these stay on the device, in a
//! small file beside its key, a line for each choice.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

use crate::app_icon::{self, AppIcon};

/// The file's line for how the app looks, and for its icon.
const LOOK: &str = "appearance";
const ICON: &str = "icon";

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

/// What the file in a folder says was chosen. What it says nothing of, or nothing known of, is
/// as it was before anything was chosen: the system's way, and the icon Tern comes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Chosen {
    look: Appearance,
    icon: AppIcon,
}

impl Chosen {
    fn read(folder: &Path) -> Self {
        let file = std::fs::read_to_string(folder.join("prefs")).unwrap_or_default();
        let mut chosen = Self::default();
        for (key, value) in file.lines().filter_map(|line| line.split_once('=')) {
            match (key.trim(), value.trim()) {
                (LOOK, "light") => chosen.look = Appearance::Light,
                (LOOK, "dark") => chosen.look = Appearance::Dark,
                (ICON, icon) => chosen.icon = AppIcon::from_key(icon).unwrap_or_default(),
                _ => {}
            }
        }
        chosen
    }

    fn write(self, folder: &Path) {
        let _ = std::fs::create_dir_all(folder);
        let _ =
            std::fs::write(folder.join("prefs"), format!("{LOOK}={}\n{ICON}={}\n", named(self.look), self.icon.key()));
    }
}

/// This device's own choices. `Copy`: made once, when the app starts.
#[derive(Clone, Copy)]
pub(crate) struct Prefs {
    chosen: Signal<Chosen>,
    folder: Stored<PathBuf>,
}

impl Prefs {
    /// Reads what was chosen from `folder`, and has the app look that way, and show that
    /// icon, from its first frame.
    pub(crate) fn start(folder: PathBuf) -> Self {
        let chosen = Chosen::read(&folder);
        set_color_scheme(chosen.look);
        app_icon::show(chosen.icon);
        Self { chosen: signal(chosen), folder: stored(folder) }
    }

    /// How the app looks: the system's way, or always light or dark.
    pub(crate) fn look(&self) -> Appearance {
        self.chosen.with(|chosen| chosen.look)
    }

    /// Has the app look `look` from now on, on this device.
    pub(crate) fn set_look(&self, look: Appearance) {
        set_color_scheme(look);
        self.keep(|chosen| chosen.look = look);
    }

    /// The icon the system shows for the app on this device.
    pub(crate) fn icon(&self) -> AppIcon {
        self.chosen.with(|chosen| chosen.icon)
    }

    /// Has the system show `icon` for the app from now on, on this device.
    pub(crate) fn set_icon(&self, icon: AppIcon) {
        app_icon::show(icon);
        self.keep(|chosen| chosen.icon = icon);
    }

    fn keep(&self, change: impl FnOnce(&mut Chosen)) {
        self.chosen.update(change);
        let chosen = self.chosen.get_untracked();
        self.folder.with(|folder| chosen.write(folder));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_chosen_reads_back_and_anything_else_is_as_it_was() {
        let folder = std::env::temp_dir().join(format!("tern-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(Chosen::read(&folder), Chosen::default());
        for look in [Appearance::Dark, Appearance::Light, Appearance::System] {
            for icon in AppIcon::ALL {
                Chosen { look, icon }.write(&folder);
                assert_eq!(Chosen::read(&folder), Chosen { look, icon });
            }
        }
        // A file from before there were icons, and one with values nobody knows.
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen { look: Appearance::Dark, icon: AppIcon::Ink });
        std::fs::write(folder.join("prefs"), "appearance = sepia\nicon=tartan\nlater=1\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen::default());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
