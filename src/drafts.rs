//! What the Line holds and has not sent: one shared new-session draft across all computers,
//! projects, and Just chat, plus a draft per open session. Agent option overrides for a new session
//! stay scoped to the host they were chosen for. The draft of the place shown is in signals the
//! Line reads and writes; the others wait aside until their place is shown again. What is sent is
//! taken out of its draft, and what the host does not take is put back in it.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use alton_proto::{Chosen, Quote, SessionId};
use nsh_core::prelude::*;

/// Where a draft is written: a host's home, and the session open on it, none for a new one.
pub(crate) type LineOf = (PathBuf, Option<SessionId>);

/// Which draft slot a [`LineOf`] uses for message text and attachments: all new-session targets
/// share [`Slot::New`], while each open session keeps its own slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Slot {
    New,
    Session(PathBuf, SessionId),
}

impl Slot {
    fn of(line: &LineOf) -> Self {
        match &line.1 {
            Some(session) => Self::Session(line.0.clone(), session.clone()),
            None => Self::New,
        }
    }
}

/// What is in a Line and not sent: the words, the parts quoted, the earlier message it changes, what
/// goes along with it, and the agent's settings chosen for a new session.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Unsent {
    pub(crate) draft: String,
    pub(crate) quotes: Vec<Quote>,
    pub(crate) editing: Option<u64>,
    pub(crate) attached: Vec<PathBuf>,
    pub(crate) preferred: Vec<Chosen>,
}

impl Unsent {
    /// This, said and not sent, put back ahead of what was written in its Line since. What both
    /// hold is kept once, as it was written since.
    fn before(self, since: Unsent) -> Unsent {
        let words = [self.draft, since.draft].into_iter().filter(|words| !words.trim().is_empty());
        Unsent {
            draft: words.collect::<Vec<_>>().join("\n\n"),
            quotes: ahead(self.quotes, since.quotes, |one, other| one.words == other.words),
            editing: since.editing.or(self.editing),
            attached: ahead(self.attached, since.attached, PartialEq::eq),
            preferred: ahead(self.preferred, since.preferred, |one, other| one.id == other.id),
        }
    }
}

/// `first`, less what `then` holds again, followed by `then`.
fn ahead<T>(mut first: Vec<T>, then: Vec<T>, same: impl Fn(&T, &T) -> bool) -> Vec<T> {
    first.retain(|one| !then.iter().any(|other| same(one, other)));
    first.extend(then);
    first
}

/// The Line's drafts: the one shown, and the others kept aside by where they were written.
#[derive(Clone, Copy)]
pub(crate) struct Drafts {
    draft: Signal<String>,
    quotes: Signal<Vec<Quote>>,
    editing: Signal<Option<u64>>,
    attached: Signal<Vec<PathBuf>>,
    preferred: Signal<Vec<Chosen>>,
    aside: Stored<HashMap<Slot, Unsent>>,
    preferred_aside: Stored<HashMap<PathBuf, Vec<Chosen>>>,
    shown: Stored<Option<LineOf>>,
    forked: Stored<Option<String>>,
}

impl Drafts {
    pub(crate) fn new() -> Self {
        Self {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            editing: signal(None),
            attached: signal(Vec::new()),
            preferred: signal(Vec::new()),
            aside: stored(HashMap::new()),
            preferred_aside: stored(HashMap::new()),
            shown: stored(None),
            forked: stored(None),
        }
    }

    /// Shows the draft written for `to`, and keeps the one shown until now aside for its place.
    /// Moving between new-session targets on different computers keeps the unsent message and
    /// attachments in place while switching host-scoped agent option overrides.
    pub(crate) fn speak_to(&self, to: LineOf) {
        let was = self.shown.get();
        if was.as_ref() == Some(&to) {
            return;
        }
        let was_slot = was.as_ref().map(Slot::of);
        let to_slot = Slot::of(&to);
        batch(|| {
            if was_slot.as_ref() != Some(&to_slot) {
                let now = self.written_message();
                let next = self.aside.with(|all| {
                    if let Some(was_slot) = was_slot.filter(|_| now != Unsent::default()) {
                        all.insert(was_slot, now);
                    }
                    all.remove(&to_slot).unwrap_or_default()
                });
                self.write_message(next);
            }
            let prev_preferred = self.preferred.get_untracked();
            let next_preferred = self.preferred_aside.with(|all| {
                if let Some((was_home, None)) = &was {
                    if prev_preferred.is_empty() {
                        all.remove(was_home);
                    } else {
                        all.insert(was_home.clone(), prev_preferred);
                    }
                }
                if to.1.is_none() { all.remove(&to.0).unwrap_or_default() } else { Vec::new() }
            });
            self.preferred.set(next_preferred);
        });
        self.shown.replace(Some(to));
    }

    /// Shows the draft for `to` on the host at `home`, when it is that host's Line that is shown.
    pub(crate) fn follow(&self, home: &PathBuf, to: Option<SessionId>) {
        let here = self.shown.with(|shown| shown.as_ref().is_some_and(|(at, _)| at == home));
        if here {
            self.speak_to((home.clone(), to));
        }
    }

    /// What the Line shown holds now, excluding host-scoped agent option overrides.
    fn written_message(&self) -> Unsent {
        Unsent {
            draft: self.draft.get_untracked(),
            quotes: self.quotes.get_untracked(),
            editing: self.editing.get_untracked(),
            attached: self.attached.get_untracked(),
            preferred: Vec::new(),
        }
    }

    /// What the Line shown holds now.
    fn written(&self) -> Unsent {
        Unsent { preferred: self.preferred.get_untracked(), ..self.written_message() }
    }

    fn write_message(&self, unsent: Unsent) {
        batch(|| {
            self.draft.set(unsent.draft);
            self.quotes.set(unsent.quotes);
            self.editing.set(unsent.editing);
            self.attached.set(unsent.attached);
        });
    }

    fn write(&self, unsent: Unsent) {
        batch(|| {
            self.draft.set(unsent.draft);
            self.quotes.set(unsent.quotes);
            self.editing.set(unsent.editing);
            self.attached.set(unsent.attached);
            self.preferred.set(unsent.preferred);
        });
    }

    /// Takes what the Line shown holds to send it, with `words`, its words as sent, and leaves the
    /// Line empty.
    pub(crate) fn take(&self, words: String) -> Unsent {
        let said = Unsent { draft: words, ..self.written() };
        self.write(Unsent::default());
        said
    }

    /// Puts `said`, not sent, back in the Line it was said in, ahead of what was written there
    /// since, whether that Line is shown or kept aside. True when it is the Line shown.
    pub(crate) fn put_back(&self, line: &LineOf, said: Unsent) -> bool {
        let slot = Slot::of(line);
        let shown = self.shown.get();
        let message_shown = shown.as_ref().map(Slot::of).as_ref() == Some(&slot);
        let preferred_shown = shown.as_ref() == Some(line);
        let Unsent { draft, quotes, editing, attached, preferred } = said;
        let message = Unsent { draft, quotes, editing, attached, preferred: Vec::new() };
        batch(|| {
            if message_shown {
                self.write_message(message.before(self.written_message()));
            } else {
                self.aside.with(|all| {
                    let since = all.remove(&slot).unwrap_or_default();
                    all.insert(slot, message.before(since));
                });
            }
            if line.1.is_none() && !preferred.is_empty() {
                if preferred_shown {
                    self.preferred.update(|since| {
                        *since = ahead(preferred, std::mem::take(since), |one, other| one.id == other.id);
                    });
                } else {
                    self.preferred_aside.with(|all| {
                        let since = all.remove(&line.0).unwrap_or_default();
                        all.insert(line.0.clone(), ahead(preferred, since, |one, other| one.id == other.id));
                    });
                }
            }
        });
        message_shown
    }

    pub(crate) fn draft(&self) -> Signal<String> {
        self.draft
    }

    pub(crate) fn quotes(&self) -> Signal<Vec<Quote>> {
        self.quotes
    }

    pub(crate) fn editing(&self) -> Signal<Option<u64>> {
        self.editing
    }

    /// Quotes `quote` in what is said next, or gives words quoted already its reply.
    pub(crate) fn quote(&self, quote: Quote) {
        self.quotes.update(|quotes| match quotes.iter_mut().find(|kept| kept.words == quote.words) {
            Some(kept) => kept.reply = quote.reply,
            None => quotes.push(quote),
        });
    }

    /// Makes what is written a change of the earlier message `said`, starting from its words.
    pub(crate) fn edit(&self, said: u64, words: &str) {
        batch(|| {
            self.quotes.set(Vec::new());
            self.editing.set(Some(said));
            self.draft.set(words.to_owned());
        });
    }

    pub(crate) fn hold_for_fork(&self, words: Option<String>) {
        self.forked.replace(words);
    }

    pub(crate) fn fork_opened(&self) {
        if let Some(words) = self.forked.replace(None) {
            self.draft.set(words);
        }
    }

    pub(crate) fn attached(&self) -> Vec<PathBuf> {
        self.attached.get()
    }

    pub(crate) fn has_attached(&self) -> bool {
        self.attached.with(|attached| !attached.is_empty())
    }

    pub(crate) fn attach(&self, files: Vec<PathBuf>) {
        self.attached.update(|attached| {
            for file in files {
                if !attached.contains(&file) {
                    attached.push(file);
                }
            }
        });
    }

    pub(crate) fn detach(&self, file: &Path) {
        self.attached.update(|attached| attached.retain(|kept| kept != file));
    }

    /// The agent's settings chosen for the new session.
    pub(crate) fn preferred(&self) -> Vec<Chosen> {
        self.preferred.get()
    }

    /// Chooses `value` for the agent's setting `option` in the new session, or nothing.
    pub(crate) fn prefer(&self, option: &str, value: &str) {
        self.preferred.update(|preferred| {
            preferred.retain(|kept| kept.id != option);
            if !value.is_empty() {
                preferred.push(Chosen { id: option.to_owned(), value: value.to_owned() });
            }
        });
    }

    /// Lets go of the agent's settings chosen, as when another agent is chosen.
    pub(crate) fn forget_preferred(&self) {
        self.preferred.set(Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_not_sent_goes_back_ahead_of_what_was_written_since_and_what_both_hold_is_kept_once() {
        let file = |name: &str| PathBuf::from("desk").join(name);
        let chose = |value: &str| Chosen { id: "model".into(), value: value.into() };
        let said = Unsent {
            draft: "Read the tide notes".into(),
            quotes: vec![Quote::from("high water")],
            editing: Some(4),
            attached: vec![file("tide notes.txt"), file("chart.png")],
            preferred: vec![chose("large")],
        };
        assert_eq!(said.clone().before(Unsent::default()), said, "into an empty line, all of it as it was");
        let since = Unsent {
            draft: "And the chart".into(),
            quotes: vec![Quote { words: "high water".into(), reply: "At Whitby".into() }],
            attached: vec![file("chart.png"), file("survey.csv")],
            preferred: vec![chose("default")],
            ..Unsent::default()
        };
        let back = said.before(since);
        assert_eq!(back.draft, "Read the tide notes\n\nAnd the chart");
        assert_eq!(back.quotes, [Quote { words: "high water".into(), reply: "At Whitby".into() }]);
        assert_eq!(back.editing, Some(4));
        assert_eq!(back.attached, [file("tide notes.txt"), file("chart.png"), file("survey.csv")]);
        assert_eq!(back.preferred, [chose("default")]);
        let replied = Unsent { quotes: vec![Quote::from("low water")], ..Unsent::default() };
        let typed = Unsent { draft: "Later".into(), editing: Some(9), ..Unsent::default() };
        let back = replied.before(typed);
        assert_eq!((back.draft.as_str(), back.editing), ("Later", Some(9)));
    }

    #[test]
    fn what_was_not_sent_goes_back_to_the_line_it_was_said_in_even_while_another_is_shown() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let new = (PathBuf::from("home"), None);
        let open = (PathBuf::from("home"), Some(SessionId("w1".into())));
        drafts.speak_to(new.clone());
        drafts.attach(vec![PathBuf::from("tide notes.txt")]);
        let said = drafts.take("Read the tide notes".into());
        assert_eq!(drafts.written(), Unsent::default(), "sending empties the line");
        assert!(drafts.put_back(&new, said.clone()));
        assert_eq!(drafts.written(), said);
        let said = drafts.take("Read the tide notes".into());
        drafts.draft.set("And the chart".into());
        drafts.speak_to(open);
        drafts.draft.set("Something else".into());
        assert!(!drafts.put_back(&new, said));
        assert_eq!(drafts.draft.get_untracked(), "Something else", "the line shown keeps what it holds");
        drafts.speak_to(new);
        let back = drafts.written();
        assert_eq!(back.draft, "Read the tide notes\n\nAnd the chart");
        assert_eq!(back.attached, [PathBuf::from("tide notes.txt")]);
    }

    #[test]
    fn new_session_draft_follows_across_hosts_while_keeping_host_preferred_and_session_drafts_apart() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let pc_new = (PathBuf::from("pc"), None);
        let mac_new = (PathBuf::from("mac"), None);
        let pc_open = (PathBuf::from("pc"), Some(SessionId("w1".into())));

        drafts.speak_to(pc_new.clone());
        drafts.draft.set("Fix the bug".into());
        drafts.attach(vec![PathBuf::from("shot.png")]);
        drafts.prefer("model", "pc-model");

        // Switching to another computer on the new-session screen keeps text and attachments,
        // while swapping host-scoped model/agent preferences.
        drafts.speak_to(mac_new.clone());
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug");
        assert_eq!(drafts.attached(), [PathBuf::from("shot.png")]);
        assert!(drafts.preferred().is_empty());

        drafts.draft.set("Fix the bug on Mac".into());
        drafts.prefer("model", "mac-model");

        drafts.speak_to(pc_new.clone());
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [PathBuf::from("shot.png")]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

        // Existing sessions keep their own independent draft slot.
        drafts.speak_to(pc_open.clone());
        assert_eq!(drafts.written(), Unsent::default());
        drafts.draft.set("Session note".into());

        // Returning to new session on either host restores the shared new-session draft and that host's prefs.
        drafts.speak_to(mac_new.clone());
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [PathBuf::from("shot.png")]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);

        // A failed new-session send from pc restores text into the visible new-session line even if
        // the user switched to mac, while restoring pc's preferred options only to pc.
        drafts.speak_to(pc_new.clone());
        let failed = drafts.take("Fix the bug on Mac".into());
        drafts.speak_to(mac_new.clone());
        assert!(drafts.put_back(&pc_new, failed));
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [PathBuf::from("shot.png")]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);
        drafts.speak_to(pc_new);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

        // Session draft stayed intact throughout.
        drafts.speak_to(pc_open);
        assert_eq!(drafts.draft.get_untracked(), "Session note");
    }
}
