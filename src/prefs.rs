use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

const LOOK: &str = "appearance";
const ICON: &str = "icon";
const PIN: &str = "pin";
const STAGE_WIDTH: &str = "stage_width";
const STAGE_SPLIT: &str = "stage_split";
const TRAY: &str = "tray";

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Chosen {
    look: Appearance,
    icon: AppIcon,
    pinned: Vec<(String, String)>,
    stage_width: Option<f32>,
    stage_split: Option<f32>,
    tray_icon: bool,
}

impl Default for Chosen {
    fn default() -> Self {
        Self {
            look: Appearance::default(),
            icon: AppIcon::default(),
            pinned: Vec::new(),
            stage_width: None,
            stage_split: None,
            tray_icon: true,
        }
    }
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
                (STAGE_WIDTH, raw) => {
                    if let Ok(width) = raw.parse::<f32>()
                        && width.is_finite()
                        && (280.0..=1600.0).contains(&width)
                    {
                        chosen.stage_width = Some(width.round());
                    }
                }
                (STAGE_SPLIT, raw) => {
                    if let Ok(ratio) = raw.parse::<f32>()
                        && ratio.is_finite()
                        && (0.2..=0.8).contains(&ratio)
                    {
                        chosen.stage_split = Some((ratio * 100.0).round() / 100.0);
                    }
                }
                (TRAY, "off" | "false" | "0") => chosen.tray_icon = false,
                (TRAY, "on" | "true" | "1") => chosen.tray_icon = true,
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
        if let Some(width) = self.stage_width {
            out.push_str(&format!("{STAGE_WIDTH}={}\n", width.round() as u32));
        }
        if let Some(ratio) = self.stage_split {
            out.push_str(&format!("{STAGE_SPLIT}={ratio:.2}\n"));
        }
        if !self.tray_icon {
            out.push_str(&format!("{TRAY}=off\n"));
        }
        let _ = std::fs::write(folder.join("prefs"), out);
    }
}

/// The app icon people chose; presence shows it on the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AppIcon {
    #[default]
    Ink,
    Sea,
    Sun,
    Night,
}

impl AppIcon {
    pub(crate) const ALL: [AppIcon; 4] = [AppIcon::Ink, AppIcon::Sea, AppIcon::Sun, AppIcon::Night];

    pub(crate) fn key(self) -> &'static str {
        match self {
            AppIcon::Ink => "ink",
            AppIcon::Sea => "sea",
            AppIcon::Sun => "sun",
            AppIcon::Night => "night",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            AppIcon::Ink => "Ink",
            AppIcon::Sea => "Sea",
            AppIcon::Sun => "Sun",
            AppIcon::Night => "Night",
        }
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

    pub(crate) fn stage_width(&self) -> Option<f32> {
        self.chosen.with(|chosen| chosen.stage_width)
    }

    pub(crate) fn set_stage_width(&self, width: Option<f32>) {
        let cleaned = width.filter(|w| w.is_finite()).map(|w| w.clamp(280.0, 1600.0).round());
        self.keep(|chosen| chosen.stage_width = cleaned);
    }

    pub(crate) fn stage_split(&self) -> Option<f32> {
        self.chosen.with(|chosen| chosen.stage_split)
    }

    pub(crate) fn set_stage_split(&self, ratio: Option<f32>) {
        let cleaned = ratio.filter(|r| r.is_finite()).map(|r| (r.clamp(0.2, 0.8) * 100.0).round() / 100.0);
        self.keep(|chosen| chosen.stage_split = cleaned);
    }

    pub(crate) fn tray_icon(&self) -> bool {
        self.chosen.with(|chosen| chosen.tray_icon)
    }

    pub(crate) fn set_tray_icon(&self, shown: bool) {
        self.keep(|chosen| chosen.tray_icon = shown);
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
    fn each_icon_reads_back_by_its_key_and_nothing_else_is_one() {
        for icon in AppIcon::ALL {
            assert_eq!(AppIcon::from_key(icon.key()), Some(icon));
        }
        assert_eq!(AppIcon::from_key("Ink"), None);
        assert_eq!(AppIcon::from_key(""), None);
    }

    #[test]
    fn what_was_chosen_reads_back_and_anything_else_is_as_it_was() {
        let folder = std::env::temp_dir().join(format!("gannet-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(Chosen::read(&folder), Chosen::default());
        for look in [Appearance::Dark, Appearance::Light, Appearance::System] {
            for icon in AppIcon::ALL {
                let pinned = vec![("claude-agent-acp".to_owned(), "opus".to_owned())];
                let entry =
                    Chosen { look, icon, pinned, stage_width: Some(460.0), stage_split: Some(0.62), tray_icon: false };
                entry.write(&folder);
                assert_eq!(Chosen::read(&folder), entry);
            }
        }
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(
            Chosen::read(&folder),
            Chosen {
                look: Appearance::Dark,
                icon: AppIcon::Ink,
                pinned: Vec::new(),
                stage_width: None,
                stage_split: None,
                tray_icon: true,
            }
        );
        std::fs::write(
            folder.join("prefs"),
            "appearance = sepia\nicon=tartan\nstage_width=9999\nstage_split=0.05\nlater=1\n",
        )
        .unwrap();
        assert_eq!(Chosen::read(&folder), Chosen::default());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
