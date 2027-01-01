//! What a `git` or `gh` command does, as far as its words tell, and the files it reaches for.

use super::{flags::Given, paths::Place};

/// What a command does, the least first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Effect {
    /// It only reads.
    Reads,
    /// It changes things as work does every day, and loses nothing.
    Changes,
    /// Its words do not tell, or it is more than that.
    Untold,
    /// The person is asked, whatever they allowed before.
    Gated,
}

pub(super) struct Told<'a> {
    effect: Effect,
    /// Whether it works on another repository than the one it runs in.
    elsewhere: bool,
    /// The folders it goes to first, one from the other.
    folders: Vec<&'a str>,
    files: Vec<&'a str>,
    /// Revisions, names or files.
    words: Vec<&'a str>,
    words_are_files: bool,
}

impl<'a> Told<'a> {
    /// A command that does `effect` with what it was `given`, when Icebow knows all of that.
    pub(super) fn of(effect: Effect, given: &Given<'a>) -> Self {
        Self {
            effect,
            elsewhere: false,
            folders: Vec::new(),
            files: [given.files(), given.strays()].concat(),
            words: given.words().to_vec(),
            words_are_files: false,
        }
        .also(given)
    }

    /// One of whose words nothing is known but the files that go by options.
    pub(super) fn of_files(effect: Effect, given: &Given<'a>) -> Self {
        Self { files: given.files().to_vec(), words: Vec::new(), ..Self::of(effect, given) }
    }

    /// The same, with options that came before it.
    fn also(self, given: &Given) -> Self {
        let least = match (given.is_gated(), given.is_unknown()) {
            (true, _) => Effect::Gated,
            (false, true) => Effect::Untold,
            (false, false) => Effect::Reads,
        };
        self.at_least(least)
    }

    /// The same, given `own` of the program itself, before the subcommand.
    pub(super) fn after(mut self, own: &Given<'a>) -> Self {
        self.files.extend(own.files());
        self.also(own)
    }

    pub(super) fn at_least(mut self, effect: Effect) -> Self {
        self.effect = self.effect.max(effect);
        self
    }

    /// The same, run from these `folders`, each from the one before.
    pub(super) fn from(mut self, folders: impl Iterator<Item = &'a str>) -> Self {
        self.folders.extend(folders);
        self
    }

    pub(super) fn elsewhere(mut self, elsewhere: bool) -> Self {
        self.elsewhere |= elsewhere;
        self
    }

    /// The same, where each word names a file, in the repository or not.
    pub(super) fn with_files_for_words(mut self, files: bool) -> Self {
        self.words_are_files = files;
        self
    }

    pub(super) fn is_gated(&self) -> bool {
        self.effect == Effect::Gated
    }

    /// Whether it reads the repository it runs in, and does nothing else. Another may have git run what
    /// its own settings say.
    pub(super) fn only_reads(&self) -> bool {
        self.effect == Effect::Reads && !self.elsewhere
    }

    /// Whether it is everyday work on the repository at `place`, and needs no asking.
    pub(super) fn is_routine(&self, place: &Place) -> bool {
        if self.effect > Effect::Changes || self.elsewhere || self.words_are_files {
            return false;
        }
        let mut place = place.clone();
        for folder in &self.folders {
            if !place.holds_folder(folder) {
                return false;
            }
            place = place.gone_to(folder);
        }
        self.files.iter().all(|file| place.holds_file(file))
    }

    /// Whether it reaches, from `place`, for what no command may have unasked.
    pub(super) fn is_refused(&self, place: &Place) -> bool {
        let mut place = place.clone();
        for folder in &self.folders {
            if place.refuses(folder) {
                return true;
            }
            place = place.gone_to(folder);
        }
        self.files.iter().any(|file| *file != "-" && place.refuses(file))
            || self.words.iter().any(
                |word| {
                    if self.words_are_files { place.refuses(word) } else { place.refuses_named(word) }
                },
            )
    }
}
