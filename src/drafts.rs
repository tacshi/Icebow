//! What the Line holds and has not sent: a draft for each place it speaks to, a host and the
//! session open on it or a new one. The draft of the place shown is in signals the Line reads and
//! writes; the others wait aside until their place is shown again. What is sent is taken out of
//! its draft, and what the host does not take is put back in it.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gannet_proto::{Chosen, Quote, SessionId};
use nsh_core::prelude::*;

/// Where a draft is written: a host's home, and the session open on it, none for a new one.
pub(crate) type LineOf = (PathBuf, Option<SessionId>);

/// A session pointed at with an @, to go along with what is said: the home of the host it is on,
/// how that host is reached, and what it and the session are called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub home: PathBuf,
    pub session: SessionId,
    pub title: SharedString,
    pub host: gannet_client::Host,
    pub on: SharedString,
}

/// What is in a Line and not sent: the words, the parts quoted, the earlier message it changes, what
/// goes along with it, and the agent's settings chosen for a new session.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Unsent {
    pub(crate) draft: String,
    pub(crate) quotes: Vec<Quote>,
    pub(crate) editing: Option<u64>,
    pub(crate) attached: Vec<PathBuf>,
    pub(crate) pointed: Vec<Pointed>,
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
            pointed: ahead(self.pointed, since.pointed, PartialEq::eq),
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
    pointed: Signal<Vec<Pointed>>,
    preferred: Signal<Vec<Chosen>>,
    aside: Stored<HashMap<LineOf, Unsent>>,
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
            pointed: signal(Vec::new()),
            preferred: signal(Vec::new()),
            aside: stored(HashMap::new()),
            shown: stored(None),
            forked: stored(None),
        }
    }

    /// Shows the draft written for `to`, and keeps the one shown until now aside for its place.
    pub(crate) fn speak_to(&self, to: LineOf) {
        let was = self.shown.get();
        if was.as_ref() == Some(&to) {
            return;
        }
        batch(|| {
            let now = self.written();
            let next = self.aside.with(|all| {
                if let Some(was) = was.filter(|_| now != Unsent::default()) {
                    all.insert(was, now);
                }
                all.remove(&to).unwrap_or_default()
            });
            self.write(next);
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

    /// What the Line shown holds now.
    fn written(&self) -> Unsent {
        Unsent {
            draft: self.draft.get_untracked(),
            quotes: self.quotes.get_untracked(),
            editing: self.editing.get_untracked(),
            attached: self.attached.get_untracked(),
            pointed: self.pointed.get_untracked(),
            preferred: self.preferred.get_untracked(),
        }
    }

    fn write(&self, unsent: Unsent) {
        batch(|| {
            self.draft.set(unsent.draft);
            self.quotes.set(unsent.quotes);
            self.editing.set(unsent.editing);
            self.attached.set(unsent.attached);
            self.pointed.set(unsent.pointed);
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
        if self.shown.with(|shown| shown.as_ref() == Some(line)) {
            self.write(said.before(self.written()));
            return true;
        }
        self.aside.with(|all| {
            let since = all.remove(line).unwrap_or_default();
            all.insert(line.clone(), said.before(since));
        });
        false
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

    pub(crate) fn pointed(&self) -> Vec<Pointed> {
        self.pointed.get()
    }

    pub(crate) fn point(&self, at: Pointed) {
        self.pointed.update(|pointed| {
            if !pointed.contains(&at) {
                pointed.push(at);
            }
        });
    }

    pub(crate) fn keep_pointed(&self, keeps: impl Fn(&Pointed) -> bool) {
        self.pointed.update(|pointed| pointed.retain(|at| keeps(at)));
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
            ..Unsent::default()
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
}
