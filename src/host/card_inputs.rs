//! What the person has put into the fields of plugins' cards on this host, by session, and kept on
//! disk (`<home>/card_inputs.json`) for closing the app not to lose it.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    time::Duration,
};

use icebow_proto::SessionId;
use nsh_core::prelude::*;

use super::Host;
use crate::timeline::CardInputs;

const FILE: &str = "card_inputs.json";
const DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy)]
pub(super) struct KeptCards {
    all: Stored<HashMap<SessionId, Signal<CardInputs>>>,
    /// Counts the changes, so only the last of a burst writes.
    turn: Stored<u64>,
    /// Whether something has changed since the file was written.
    unwritten: Stored<bool>,
}

impl KeptCards {
    pub(super) fn load(home: &Path) -> Self {
        let kept = read(home).into_iter().map(|(id, inputs)| (SessionId(id), signal(inputs))).collect();
        Self { all: stored(kept), turn: stored(0), unwritten: stored(false) }
    }

    /// Lets go of the sessions `known` says are gone; the file follows at its next write.
    pub(super) fn retain(self, known: impl Fn(&SessionId) -> bool) {
        self.all.with(|all| all.retain(|id, _| known(id)));
    }

    pub(super) fn forget(self, home: &Path) {
        self.all.with(HashMap::clear);
        self.unwritten.replace(false);
        let _ = std::fs::remove_file(home.join(FILE));
    }

    fn filled(self) -> BTreeMap<String, CardInputs> {
        self.all.with(|all| {
            all.iter()
                .map(|(id, inputs)| (id.0.clone(), inputs.get_untracked()))
                .filter(|(_, inputs)| !inputs.is_empty())
                .collect()
        })
    }
}

impl Host {
    /// What the person has put into the fields of the session's plugin cards.
    pub(crate) fn card_inputs(&self, session: &SessionId) -> Signal<CardInputs> {
        if let Some(kept) = self.cards.all.with(|all| all.get(session).copied()) {
            return kept;
        }
        let made = self.owner.run(|| signal(CardInputs::default()));
        self.cards.all.with(|all| all.insert(session.clone(), made));
        made
    }

    /// Writes the fields to disk once they have stopped changing for a moment.
    pub(crate) fn keep_card_inputs(self) {
        self.cards.unwritten.replace(true);
        let turn = self.cards.turn.with(|turn| {
            *turn += 1;
            *turn
        });
        self.owner.run(|| {
            set_timeout(DEBOUNCE, move || {
                if self.cards.turn.try_with(|latest| *latest) == Some(turn) {
                    self.flush_card_inputs();
                }
            });
        });
    }

    /// Writes the fields now, as when the app goes to the background.
    pub(super) fn flush_card_inputs(self) {
        if self.cards.unwritten.replace(false) {
            write(self.place().home(), &self.cards.filled());
        }
    }
}

fn read(home: &Path) -> BTreeMap<String, CardInputs> {
    let kept = std::fs::read(home.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
    kept.unwrap_or_default()
}

fn write(home: &Path, filled: &BTreeMap<String, CardInputs>) {
    let target = home.join(FILE);
    if filled.is_empty() {
        let _ = std::fs::remove_file(target);
        return;
    }
    let Ok(bytes) = serde_json::to_vec(filled) else { return };
    let unfinished = home.join(format!("{FILE}.tmp"));
    if std::fs::write(&unfinished, bytes).is_ok() {
        let _ = std::fs::rename(&unfinished, target);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn filled_fields_come_back_from_disk_and_an_emptied_file_goes() {
        let home = std::env::temp_dir().join(format!("icebow-card-inputs-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut inputs = CardInputs::default();
        inputs.fill("linear", "card", "note", json!("ship it"));
        let filled = BTreeMap::from([("w1".to_owned(), inputs)]);

        write(&home, &filled);
        assert_eq!(read(&home), filled);

        write(&home, &BTreeMap::new());
        assert!(!home.join(FILE).exists());
        assert!(read(&home).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
