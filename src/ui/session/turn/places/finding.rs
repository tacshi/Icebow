//! Finding words in a conversation: which of its messages have them all, which of those is shown,
//! and where they stand in each.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use nsh_base::{
    TextView, TextViewElement,
    text_view::{Document, Parser, TextViewApi, TextViewRange},
};
use nsh_core::prelude::*;

use super::{
    super::{background_searchable, is_automated},
    Place,
};
use crate::timeline::{Block, Entry};

/// What is looked for in the conversation of the [`history`](crate::ui::history) below it.
#[derive(Clone, Copy)]
pub struct Finding {
    /// In lower case: none while nothing is looked for.
    words: Memo<Vec<String>>,
    /// The places of the messages that have them, the earliest first.
    found: Signal<Vec<usize>>,
    shown: Signal<Option<usize>>,
    /// The message brought into view last, so that only the first of its texts to have the words
    /// brings it there.
    brought: Stored<Option<(Vec<String>, usize)>>,
}

impl Finding {
    /// Has the conversation below look for what `typed` says, `None` while nothing is looked for.
    pub fn provide(typed: impl Fn() -> Option<String> + 'static) -> Self {
        let words =
            computed(move || typed().unwrap_or_default().split_whitespace().map(str::to_lowercase).collect::<Vec<_>>());
        let finding = Self { words, found: signal(Vec::new()), shown: signal(None), brought: stored(None) };
        provide_context(finding);
        finding
    }

    /// Which of the messages found is shown, counted from the first, and how many there are.
    pub fn at(self) -> (usize, usize) {
        let shown = self.shown.get();
        self.found.with(|found| {
            let at = shown.and_then(|shown| found.iter().position(|at| *at == shown)).map_or(0, |at| at + 1);
            (at, found.len())
        })
    }

    /// Goes to the message found before the one shown, or after it for `later`, and round.
    pub fn step(self, later: bool) {
        let next = self.found.with_untracked(|found| next(found, self.shown.get_untracked(), later));
        self.brought.replace(None);
        self.shown.set(next);
    }

    /// Follows what the conversation has, `blocks`, and what is looked for. New words begin at the
    /// latest message that has them.
    pub(super) fn follow(self, blocks: impl Fn() -> std::rc::Rc<Vec<Block>> + 'static) {
        let looked = stored(Vec::new());
        let reads = stored(Reads::default());
        effect(move || {
            let words = self.words.get();
            if looked.with(|looked| *looked != words) {
                reads.replace(Reads::default());
            }
            let found: Vec<usize> = if words.is_empty() {
                Vec::new()
            } else {
                let blocks = blocks();
                reads.with(|reads| {
                    let found = blocks.iter().enumerate().filter(|(_, block)| has(block, &words, reads));
                    found.map(|(at, _)| at).collect()
                })
            };
            let anew = looked.replace(words.clone()) != words;
            batch(|| {
                let shown = self.shown.get_untracked().filter(|shown| !anew && found.contains(shown));
                let shown = shown.or(found.last().copied());
                if self.shown.get_untracked() != shown {
                    self.shown.set(shown);
                }
                if self.found.with_untracked(|was| *was != found) {
                    self.found.set(found);
                }
            });
        });
    }

    /// The place of the message shown.
    pub(super) fn shown(self) -> Option<usize> {
        self.shown.get()
    }

    /// Whether the message at the current [`Place`] matches the active Find query.
    pub(in crate::ui::session::turn) fn matches_here(self) -> bool {
        let Some(Place(place)) = use_context::<Place>() else { return false };
        self.found.with(|found| found.contains(&place))
    }

    /// `view`, which shows `document`, with what is looked for marked in it, brought into view when
    /// its message is the one shown.
    pub(in crate::ui::session::turn) fn mark(
        self,
        view: TextViewElement,
        document: impl Fn() -> Document + 'static,
    ) -> TextViewElement {
        let Some(Place(place)) = use_context::<Place>() else { return view };
        let has = computed(move || self.found.with(|found| found.contains(&place)));
        let ranges = computed(move || {
            if !has.get() {
                return Vec::new();
            }
            self.words.with(|words| occurrences(&document().plain_text(), words))
        });
        let here = signal(false);
        let text = component_ref::<TextView>();
        effect(move || {
            let words = self.words.get();
            let first = ranges.with(|ranges| ranges.first().copied());
            let (Some(first), true) = (first, self.shown.get() == Some(place)) else {
                here.set(false);
                return;
            };
            let key = Some((words, place));
            if self.brought.with(|brought| *brought == key) {
                return;
            }
            self.brought.replace(key);
            here.set(true);
            // It may only just have been made, and laid out by then.
            request_animation_frame(move |_| {
                if let Some(api) = text.api::<TextViewApi>() {
                    api.reveal_range(first);
                }
            });
        });
        view.component_ref(&text)
            .search_matches(move || ranges.get())
            .current_search_match(move || here.get().then_some(0))
    }
}

fn next(found: &[usize], shown: Option<usize>, later: bool) -> Option<usize> {
    let count = found.len();
    let at = shown.and_then(|shown| found.iter().position(|at| *at == shown));
    let next = match at {
        Some(at) if later => (at + 1) % count,
        Some(at) => (at + count - 1) % count,
        None => count.checked_sub(1)?,
    };
    found.get(next).copied()
}

/// Whether texts that have the words as they are written also have them as they are read, where an
/// address behind a link is not there. Each is told once, as a conversation is looked through again
/// with every word that comes.
#[derive(Default)]
struct Reads(HashMap<u64, bool>);

impl Reads {
    fn has(&mut self, text: &str, words: &[String]) -> bool {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        *self
            .0
            .entry(hasher.finish())
            .or_insert_with(|| !occurrences(&Parser::new().markdown(text).plain_text(), words).is_empty())
    }
}

/// Whether one of the texts of `block` that are always shown has all of `words`.
fn has(block: &Block, words: &[String], reads: &mut Reads) -> bool {
    let mut all_in = |text: &str| {
        let lower = text.to_lowercase();
        words.iter().all(|word| lower.contains(word.as_str())) && reads.has(text, words)
    };
    let all_in_plain = |text: &str| {
        let lower = text.to_lowercase();
        words.iter().all(|word| lower.contains(word.as_str()))
    };
    match block {
        Block::Said(said) => {
            if let Some((title, is_plain)) = background_searchable(said) {
                if is_plain { all_in_plain(&title) } else { all_in(&title) }
            } else {
                !is_automated(said) && all_in(&said.text)
            }
        }
        Block::Answer(answer) => all_in(&answer.text),
        Block::Work(work) => {
            work.entries.iter().any(|entry| if let Entry::Note(note) = entry { all_in(note) } else { false })
        }
        _ => false,
    }
}

/// Where `words` stand in `text`, in UTF-16 units, if it has them all.
fn occurrences(text: &str, words: &[String]) -> Vec<TextViewRange> {
    // One character may be several in lower case, so each keeps where its own stands.
    let mut lower = Vec::with_capacity(text.len());
    let mut at = 0;
    for c in text.chars() {
        let end = at + c.len_utf16() as u32;
        lower.extend(c.to_lowercase().map(|c| (c, at, end)));
        at = end;
    }
    let mut all = Vec::new();
    for word in words {
        let word: Vec<char> = word.chars().collect();
        let before = all.len();
        let stands = |part: &&[(char, u32, u32)]| part.iter().map(|(c, ..)| c).eq(word.iter());
        all.extend(
            lower.windows(word.len()).filter(stands).map(|part| TextViewRange::new(part[0].1, part[part.len() - 1].2)),
        );
        if all.len() == before {
            return Vec::new();
        }
    }
    all.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
    let mut end = 0;
    all.retain(|range| {
        range.start >= end && {
            end = range.end;
            true
        }
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, words: &[&str]) -> Vec<(u32, u32)> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        occurrences(text, &words).iter().map(|range| (range.start, range.end)).collect()
    }

    #[test]
    fn words_are_found_in_any_case_where_utf16_has_them() {
        assert_eq!(found("Tide, tide.", &["tide"]), [(0, 4), (6, 10)]);
        assert_eq!(found("\u{1f30a} Tide", &["tide"]), [(3, 7)], "a wave takes two units");
        assert_eq!(found("ÉTÉ été", &["été"]), [(0, 3), (4, 7)]);
        assert_eq!(found("the tide table", &["tide", "table"]), [(4, 8), (9, 14)]);
        assert_eq!(found("tidetable", &["tidetable", "table"]), [(0, 9)], "one inside another is marked once");
        assert!(found("the tide", &["tide", "table"]).is_empty(), "all of them or none");
    }

    #[test]
    fn what_only_the_writing_of_a_message_has_is_not_found() {
        let mut reads = Reads::default();
        let mut has = |text: &str, word: &str| {
            reads.0.clear();
            reads.has(text, &[word.to_owned()])
        };
        assert!(has("See [the table](https://tides.example/harbour).", "table"));
        assert!(!has("See [the table](https://tides.example/harbour).", "harbour"));
        assert!(has("**Tides** come", "tides"));
    }

    #[test]
    fn going_past_either_end_comes_round() {
        let found = [2, 5, 9];
        assert_eq!(next(&found, None, false), Some(9));
        assert_eq!(next(&found, Some(9), true), Some(2));
        assert_eq!(next(&found, Some(2), false), Some(9));
        assert_eq!(next(&found, Some(5), false), Some(2));
        assert_eq!(next(&[], None, true), None);
    }
}
