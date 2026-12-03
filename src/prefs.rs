use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

use crate::app_icon::{self, AppIcon};

const LOOK: &str = "appearance";
const ICON: &str = "icon";
const PIN: &str = "pin";

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Chosen {
    look: Appearance,
    icon: AppIcon,
    pinned: Vec<(String, String)>,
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
                (PIN, pair) => {
                    if let Some((agent, model)) = pair.split_once('\t')
                        && !agent.is_empty()
                        && !model.is_empty()
                    {
                        let entry = (agent.to_owned(), model.to_owned());
                        if !chosen.pinned.contains(&entry) {
                            chosen.pinned.push(entry);
                        }
                    }
                }
                _ => {}
            }
        }
        chosen
    }

    fn write(&self, folder: &Path) {
        let _ = std::fs::create_dir_all(folder);
        let mut out = format!("{LOOK}={}\n{ICON}={}\n", named(self.look), self.icon.key());
        for (agent, model) in &self.pinned {
            out.push_str(&format!("{PIN}={agent}\t{model}\n"));
        }
        let _ = std::fs::write(folder.join("prefs"), out);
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

    pub(crate) fn pinned(&self) -> Vec<(SharedString, SharedString)> {
        self.chosen.with(|chosen| {
            chosen.pinned.iter().map(|(a, m)| (SharedString::from(a.clone()), SharedString::from(m.clone()))).collect()
        })
    }

    pub(crate) fn toggle_pin(&self, agent: &str, model: &str) {
        if agent.is_empty() || model.is_empty() {
            return;
        }
        let target = (agent.to_owned(), model.to_owned());
        self.keep(|chosen| {
            if let Some(at) = chosen.pinned.iter().position(|entry| *entry == target) {
                chosen.pinned.remove(at);
            } else {
                chosen.pinned.push(target);
            }
        });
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
                let pinned = vec![("claude-agent-acp".to_owned(), "opus".to_owned())];
                let entry = Chosen { look, icon, pinned };
                entry.write(&folder);
                assert_eq!(Chosen::read(&folder), entry);
            }
        }
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen { look: Appearance::Dark, icon: AppIcon::Ink, pinned: Vec::new() });
        std::fs::write(folder.join("prefs"), "appearance = sepia\nicon=tartan\nlater=1\n").unwrap();
        assert_eq!(Chosen::read(&folder), Chosen::default());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
