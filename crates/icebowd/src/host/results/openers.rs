//! What this host opens files and changes in: its editors and what plugins offer, and the one that
//! the person chose.

use anyhow::Result;
use icebow_proto::Opener;

use super::Results;
use crate::{
    host::shared::{Screen, Settings},
    machine::editors::Editor,
};

const OPEN_IN: &str = "open_in";

impl Results {
    pub(in crate::host) fn openers(&self, screen: Screen) -> Vec<Opener> {
        let mut out: Vec<Opener> = if screen == Screen::Elsewhere {
            Vec::new()
        } else {
            self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() }).collect()
        };
        if let Some(plugins) = self.plugins.get() {
            out.extend(plugins.openers(screen != Screen::Elsewhere));
        }
        out
    }

    pub(in crate::host) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = Settings::read(&self.shared, |s| s.get(OPEN_IN)).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    pub(super) fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    /// Keeps `opener` as the one that things open in from now on.
    pub(super) fn choose_opener(&self, opener: &str) -> Result<()> {
        Settings::write(&self.shared, |s| s.set(OPEN_IN, opener))
    }
}
