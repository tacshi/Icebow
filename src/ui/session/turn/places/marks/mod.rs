//! The messages the person sent, as marks to find their way in a conversation by: which of them is
//! being read, and the way to any other.

mod rail;
mod stack;

use std::{collections::BTreeMap, rc::Rc, time::Duration};

use nsh_base::text_view::Parser;
use nsh_core::prelude::*;

use super::{
    super::{said_by_person, work::summed_up},
    Place,
};
use crate::{
    keybindings::{ActionId, PaneActive, current_keybindings},
    timeline::{Block, Said, SentFile},
    ui::{
        layout::{Reading, Seen},
        motion, paint,
        tokens::{self, Ink},
    },
};

/// How far below the top of the pane a message gone to is.
const BELOW_TOP: f32 = 24.0;
/// How far down what shows, as a share of it, a message is the one read as it comes up.
const READ_AT: f32 = 0.35;
/// How near its end a conversation is read to it.
const AT_END: f32 = 4.0;
/// About how many characters of a message a mark has: more than its preview shows.
const BRIEF: usize = 240;

/// A message the person sent, by its place in the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    place: usize,
    words: SharedString,
}

/// What a message was about, at a glance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gist {
    words: SharedString,
    /// How the first answer to it begins.
    reply: Option<SharedString>,
    /// The work done for it, in a line.
    work: Option<SharedString>,
    at: u64,
}

/// Where a message shown is.
#[derive(Clone, Copy, PartialEq)]
struct Spot {
    message: ElementRef,
    /// How far down the conversation it begins.
    top: f32,
}

type BlocksFn = Stored<Rc<dyn Fn() -> Rc<Vec<Block>>>>;

/// The marks of the conversation of the [`history`](crate::ui::history) below it.
#[derive(Clone, Copy)]
pub struct Marks {
    reading: Reading,
    blocks: BlocksFn,
    all: Memo<Vec<Mark>>,
    /// The messages shown, by their places.
    spots: Signal<BTreeMap<usize, Spot>>,
    /// The message to go to, which has to be shown for that.
    wanted: Signal<Option<usize>>,
    /// The message gone to last and how far down that was. It is the one read for as long as the
    /// conversation stays there, also where the end left it further down than others.
    reached: Signal<Option<(usize, f32)>>,
    lit: Signal<Option<usize>>,
    read: Memo<Option<usize>>,
}

impl Marks {
    /// Marks what the person sent among `blocks`, read as `reading` says.
    pub fn provide(reading: Reading, blocks: impl Fn() -> Rc<Vec<Block>> + 'static) -> Self {
        let blocks: BlocksFn = stored(Rc::new(blocks));
        let all = computed(move || sent_in(&blocks.get()()));
        let spots = signal(BTreeMap::<usize, Spot>::new());
        let reached = signal(None::<(usize, f32)>);
        let read = computed(move || {
            let seen = reading.seen();
            let stays = reached.get().filter(|(_, at)| seen.is_at(*at)).map(|(place, _)| place);
            // What others said has a spot as well, but none to go to: it is part of what followed.
            let sent = |spots: &BTreeMap<usize, Spot>| {
                let top = |mark: &Mark| Some((mark.place, spots.get(&mark.place)?.top));
                all.with(|all| being_read(all.iter().filter_map(top), seen))
            };
            stays.or_else(|| spots.with(sent))
        });
        effect(move || {
            let _ = all.with(Vec::len);
            reached.set(None);
        });
        let marks = Self { reading, blocks, all, spots, wanted: signal(None), reached, lit: signal(None), read };
        if let Some(kb) = current_keybindings() {
            let pane = PaneActive::current();
            let active = move || pane.is_none_or(|pane| pane.get());
            kb.register_action_when(ActionId::FeedPrevMessage, active, move || marks.step(false));
            kb.register_action_when(ActionId::FeedNextMessage, active, move || marks.step(true));
        }
        provide_context(marks);
        marks
    }

    pub(in crate::ui::session::turn) fn current() -> Option<Self> {
        use_context::<Self>()
    }

    /// The place of the message to go to, to be shown however early it is.
    pub(super) fn wanted(self) -> Option<usize> {
        self.wanted.get()
    }

    /// `turn`, the message at the [`Place`] here, to be found and gone to.
    pub(in crate::ui::session::turn) fn place(self, turn: View) -> View {
        let Some(Place(place)) = use_context::<Place>() else { return turn };
        let message = element_ref();
        cleanup(move || {
            // The marks may be gone first, with all of theirs.
            let lives = untracked(|| self.lit.try_get()).is_some();
            let is_this = |spots: &BTreeMap<usize, Spot>| spots.get(&place).is_some_and(|spot| spot.message == message);
            if lives && self.spots.with_untracked(is_this) {
                self.spots.update(|spots| {
                    spots.remove(&place);
                });
            }
        });
        turn.element_ref(&message).on_layout(move |bounds: &Bounds<Points>| {
            let spot = Spot { message, top: bounds.origin.y.0 };
            if self.spots.with_untracked(|spots| spots.get(&place) != Some(&spot)) {
                self.spots.update(|spots| {
                    spots.insert(place, spot);
                });
            }
        })
    }

    /// What lights up behind the words of the message at the [`Place`] here once it is gone to.
    pub(in crate::ui::session::turn) fn light(self) -> AnyElement {
        self.lights(|light| light.rounded(paint::CORNER_LG).bg(|| tokens::ink(Ink::LiveWash)))
    }

    /// What lights up around the pictures or files of the message at the [`Place`] here, sent without
    /// words, once it is gone to.
    pub(in crate::ui::session::turn) fn ring(self) -> AnyElement {
        self.lights(|light| light.rounded(paint::CORNER_MD))
    }

    fn lights(self, look: fn(View) -> View) -> AnyElement {
        let Some(Place(place)) = use_context::<Place>() else { return view().into_element() };
        when(
            move || self.lit.get() == Some(place),
            move || {
                let lands = motion().entering(motion::mark_lands());
                look(view().absolute().inset_0())
                    .border_2()
                    .border_color(paint::LIVE)
                    .pointer_events(PointerEvents::None)
                    .bind_motion(&lands)
                    .test_id("mark-landed")
            },
        )
        .into_element()
    }

    /// Goes to the message at `place`.
    fn go(self, place: usize) {
        if !self.wanted.try_set(Some(place)) {
            return;
        }
        // It may only just have been made, and laid out by then.
        request_animation_frame(move |_| {
            let Some(spot) = untracked(|| self.spots.try_get()).and_then(|spots| spots.get(&place).copied()) else {
                return;
            };
            drop(spawn(async move {
                let Some(depth) = self.reading.depth_of(spot.message).await else { return };
                if untracked(|| self.wanted.try_get()).flatten() == Some(place) {
                    self.reading.go_to(depth - BELOW_TOP, move || self.arrive(place));
                }
            }));
        });
    }

    fn arrive(self, place: usize) {
        let Some(seen) = untracked(|| self.reading.try_seen()) else { return };
        let _ = self.reached.try_set(Some((place, seen.at)));
        let _ = self.lit.try_set(Some(place));
        drop(set_timeout(Duration::from_millis(motion::LANDS as u64), move || {
            if untracked(|| self.lit.try_get()).flatten() == Some(place) {
                let _ = self.lit.try_set(None);
            }
        }));
    }

    /// Goes to the message before the one read, or after it for `later`, where there is one.
    fn step(self, later: bool) -> bool {
        let on_the_way = self.wanted.get_untracked().filter(|_| self.reading.on_the_way());
        let read = on_the_way.or(self.read.get_untracked());
        let seen = untracked(|| self.reading.seen());
        let above = |place: usize| {
            on_the_way.is_none()
                && self.spots.with_untracked(|spots| spots.get(&place).is_some_and(|spot| spot.top < seen.at))
        };
        let to = self.all.with_untracked(|all| next(all, read, later, above));
        if let Some(place) = to {
            self.go(place);
        }
        to.is_some()
    }

    fn gist(self, index: usize) -> Option<Gist> {
        let place = self.all.with(|all| all.get(index).map(|mark| mark.place))?;
        gist(&self.blocks.get()(), place)
    }
}

/// The message read: the last to have come up to where one is read, or the last of all at the end.
fn being_read(tops: impl DoubleEndedIterator<Item = (usize, f32)>, seen: Seen) -> Option<usize> {
    let line = if seen.end() - seen.at <= AT_END { f32::INFINITY } else { seen.at + seen.height * READ_AT };
    let mut first = None;
    for (place, top) in tops.rev() {
        if top <= line {
            return Some(place);
        }
        first = Some(place);
    }
    first
}

/// The place of the message to go to from the one `read`. The one before is that one itself while
/// what shows is further down the answer to it, and it is `above`.
fn next(all: &[Mark], read: Option<usize>, later: bool, above: impl Fn(usize) -> bool) -> Option<usize> {
    let at = read.and_then(|read| all.iter().position(|mark| mark.place == read))?;
    let to = match later {
        true => at + 1,
        false if above(all[at].place) => at,
        false => at.checked_sub(1)?,
    };
    all.get(to).map(|mark| mark.place)
}

fn sent_in(blocks: &[Block]) -> Vec<Mark> {
    let sent = |(place, block): (usize, &Block)| match block {
        Block::Said(said) if said_by_person(said) => Some(Mark { place, words: named(said) }),
        _ => None,
    };
    blocks.iter().enumerate().filter_map(sent).collect()
}

fn gist(blocks: &[Block], place: usize) -> Option<Gist> {
    let Block::Said(said) = blocks.get(place)? else { return None };
    // What follows the next message is about that one, whoever sent it.
    let after = || blocks[place + 1..].iter().take_while(|block| !matches!(block, Block::Said(_)));
    let work: Vec<_> =
        after().filter_map(|block| if let Block::Work(work) = block { Some(work) } else { None }).collect();
    let reply = after().find_map(|block| if let Block::Answer(answer) = block { begins(&answer.text) } else { None });
    Some(Gist { words: named(said), reply, work: summed_up(&work), at: said.at })
}

/// A message in one line: its words, or else what was sent without any.
fn named(said: &Said) -> SharedString {
    let words = brief(icebow_proto::clean_message_text(&said.text));
    if !words.is_empty() {
        return words.into();
    }
    let file = |file: &SentFile| match file {
        SentFile::Ready(file) => file.name.clone().into(),
        SentFile::Uploading { name, .. } => name.clone(),
        SentFile::Pending { name } => name.clone().unwrap_or_default(),
    };
    let sent: Vec<SharedString> =
        said.pictures.iter().map(|picture| picture.name.clone()).chain(said.files.iter().map(file)).collect();
    if sent.is_empty() {
        return said.about.first().map(|quote| brief(&quote.words)).unwrap_or_default().into();
    }
    sent.join(", ").into()
}

/// The first line of an answer as it is read, without its Markdown.
fn begins(answer: &str) -> Option<SharedString> {
    let read = Parser::new().markdown(answer).plain_text();
    let line = read.lines().map(brief).find(|line| !line.is_empty())?;
    Some(line.into())
}

fn brief(text: &str) -> String {
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word.chars().take(BRIEF));
        if line.chars().count() >= BRIEF {
            break;
        }
    }
    line
}

#[cfg(test)]
mod tests;
