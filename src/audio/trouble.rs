//! Why something was not heard or not made out.

use crate::i18n::tr_string;

/// It is put into words only once it is shown. It may come from any thread, and what language the app
/// is in is known on the app's own alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// A sentence of Icebow's, by its key.
    Known(&'static str),
    /// What the system says about it.
    Said(String),
}

impl Trouble {
    /// What the system `said`, or the sentence `known` if that is nothing.
    #[cfg_attr(not(any(target_os = "ios", target_os = "macos")), allow(dead_code))]
    pub(super) fn said_or(said: Option<String>, known: &'static str) -> Self {
        said.map_or(Self::Known(known), Self::Said)
    }

    pub(crate) fn words(&self) -> String {
        match self {
            Self::Known(key) => tr_string(key),
            Self::Said(words) => words.clone(),
        }
    }
}
