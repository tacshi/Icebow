//! What a person chose for this device alone: how the app looks. A host's settings are the
//! host's to keep (`mayfly_proto::HostSettings`); these stay on the device, in a small file
//! beside its key.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

/// The file's one line for how the app looks.
const LOOK: &str = "appearance";

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

/// How the app looks, as the file in `folder` says: the system's way where it says nothing.
fn kept(folder: &Path) -> Appearance {
    let file = std::fs::read_to_string(folder.join("prefs")).unwrap_or_default();
    let look = file.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim() == LOOK);
    match look.map(|(_, look)| look.trim()) {
        Some("light") => Appearance::Light,
        Some("dark") => Appearance::Dark,
        _ => Appearance::System,
    }
}

/// This device's own choices. `Copy`: made once, when the app starts.
#[derive(Clone, Copy)]
pub(crate) struct Prefs {
    look: Signal<Appearance>,
    folder: Stored<PathBuf>,
}

impl Prefs {
    /// Reads what was chosen from `folder`, and has the app look that way from its first frame.
    pub(crate) fn start(folder: PathBuf) -> Self {
        let look = kept(&folder);
        set_color_scheme(look);
        Self { look: signal(look), folder: stored(folder) }
    }

    /// How the app looks: the system's way, or always light or dark.
    pub(crate) fn look(&self) -> Appearance {
        self.look.get()
    }

    /// Has the app look `look` from now on, on this device.
    pub(crate) fn set_look(&self, look: Appearance) {
        self.look.set(look);
        set_color_scheme(look);
        self.folder.with(|folder| {
            let _ = std::fs::create_dir_all(&*folder);
            let _ = std::fs::write(folder.join("prefs"), format!("{LOOK}={}\n", named(look)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_chosen_reads_back_and_anything_else_is_the_systems_way() {
        let folder = std::env::temp_dir().join(format!("mf-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(kept(&folder), Appearance::System);
        std::fs::create_dir_all(&folder).unwrap();
        for look in [Appearance::Dark, Appearance::Light, Appearance::System] {
            std::fs::write(folder.join("prefs"), format!("{LOOK}={}\n", named(look))).unwrap();
            assert_eq!(kept(&folder), look);
        }
        std::fs::write(folder.join("prefs"), "appearance = sepia\nlater=1\n").unwrap();
        assert_eq!(kept(&folder), Appearance::System);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
