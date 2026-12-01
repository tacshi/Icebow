use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

use crate::app_icon::{self, AppIcon};

const LOOK: &str = "appearance";
const ICON: &str = "icon";

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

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

#[derive(Clone, Copy)]
pub(crate) struct Prefs {
    chosen: Signal<Chosen>,
    folder: Stored<PathBuf>,
}

impl Prefs {
    pub(crate) fn start(folder: PathBuf) -> Self {
        let chosen = Chosen::read(&folder);
        set_color_scheme(chosen.look);
        app_icon::show(chosen.icon);
        Self { chosen: signal(chosen), folder: stored(folder) }
    }

    pub(crate) fn look(&self) -> Appearance {
        self.chosen.with(|chosen| chosen.look)
    }

    pub(crate) fn set_look(&self, look: Appearance) {
        set_color_scheme(look);
        self.keep(|chosen| chosen.look = look);
    }

    pub(crate) fn icon(&self) -> AppIcon {
        self.chosen.with(|chosen| chosen.icon)
    }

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
        let folder = std::env::temp_dir().join(format!("gannet-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(Chosen::read(&folder), Chosen::default());
        for look in [Appearance::Dark, Appearance::Light, Appearance::System] {
            for icon in AppIcon::ALL {
                Chosen { look, icon }.write(&folder);
                assert_eq!(Chosen::read(&folder), Chosen { look, icon });
            }
        }
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen { look: Appearance::Dark, icon: AppIcon::Ink });
        std::fs::write(folder.join("prefs"), "appearance = sepia\nicon=tartan\nlater=1\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen::default());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
