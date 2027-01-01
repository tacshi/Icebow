//! What the Line holds and has not sent: one shared new-session draft across all computers,
//! projects, and No project, plus a draft per open session. Agent option overrides for a new session
//! stay scoped to the host they were chosen for. The draft of the place shown is in signals the
//! Line reads and writes; the others wait aside until their place is shown again. What is sent is
//! taken out of its draft, and what the host does not take is put back in it. The desk
//! also keeps the new-session draft on disk, for closing the app not to lose it.

mod kept;

pub(crate) use kept::keep;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use icebow_proto::{Chosen, MAX_DRAFT_BYTES, Quote, SessionId, SessionSummary};
use nsh_core::prelude::*;
use web_time::SystemTime;

static ORIGIN_COUNTER: AtomicU64 = AtomicU64::new(1);

fn fresh_origin() -> String {
    let seq = ORIGIN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    // A page is no process of its own.
    let program = if icebow_ground::IN_BROWSER { 0 } else { std::process::id() };
    format!("c-{program:x}-{seq:x}-{:x}", nanos as u64)
}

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

/// A host-local file or folder chosen directly on a paired computer (staged without upload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteAttachment {
    /// Host home directory identifying which computer owns `path`.
    pub(crate) host: PathBuf,
    /// Display name of the computer (e.g. `"RockyMac"`).
    pub(crate) host_name: SharedString,
    /// Full absolute path on that computer.
    pub(crate) path: String,
    pub(crate) name: SharedString,
    pub(crate) is_dir: bool,
    pub(crate) bytes: Option<u64>,
}

/// An unsent attachment waiting in the composer Line: either a file/folder on this device
/// (`Local`) or one picked directly on the target host computer (`Remote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DraftAttachment {
    Local(PathBuf),
    Remote(RemoteAttachment),
}

impl DraftAttachment {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Local(path) => format!("file {}", path.display()),
            Self::Remote(item) => format!("host {} {}", item.host.display(), item.path),
        }
    }

    pub(crate) fn name(&self) -> SharedString {
        match self {
            Self::Local(file) => file
                .file_name()
                .map_or_else(|| file.to_string_lossy(), |name| name.to_string_lossy())
                .into_owned()
                .into(),
            Self::Remote(item) => item.name.clone(),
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
    pub(crate) attached: Vec<DraftAttachment>,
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

/// Adds `items` to `attached`, each only once.
fn attach_new(attached: &mut Vec<DraftAttachment>, items: impl IntoIterator<Item = DraftAttachment>) {
    for item in items {
        if !attached.contains(&item) {
            attached.push(item);
        }
    }
}

/// What is written to a session shown in the Stage and not sent. It is apart from the Line, which
/// belongs to the session open beside it.
#[derive(Clone, Copy)]
pub(crate) struct Reply {
    draft: Signal<String>,
    attached: Signal<Vec<DraftAttachment>>,
}

impl Reply {
    pub(crate) fn new() -> Self {
        Self { draft: signal(String::new()), attached: signal(Vec::new()) }
    }

    pub(crate) fn draft(&self) -> Signal<String> {
        self.draft
    }

    pub(crate) fn attached(&self) -> Vec<DraftAttachment> {
        self.attached.get()
    }

    pub(crate) fn has_attached(&self) -> bool {
        self.attached.with(|attached| !attached.is_empty())
    }

    pub(crate) fn attach(&self, items: impl IntoIterator<Item = DraftAttachment>) {
        self.attached.update(|attached| attach_new(attached, items));
    }

    pub(crate) fn detach(&self, item: &DraftAttachment) {
        self.attached.update(|attached| attached.retain(|kept| kept != item));
    }

    /// Takes `text` out to be sent, with what goes along with it, and leaves this empty.
    pub(crate) fn take(&self, text: String) -> Unsent {
        let attached = self.attached.get_untracked();
        self.clear();
        Unsent { draft: text, attached, ..Unsent::default() }
    }

    /// Puts what was not sent back, ahead of what was written since.
    pub(crate) fn put_back(&self, said: Unsent) {
        let since =
            Unsent { draft: self.draft.get_untracked(), attached: self.attached.get_untracked(), ..Unsent::default() };
        let Unsent { draft, attached, .. } = said.before(since);
        batch(|| {
            self.draft.set(draft);
            self.attached.set(attached);
        });
    }

    pub(crate) fn clear(&self) {
        batch(|| {
            self.draft.set(String::new());
            self.attached.set(Vec::new());
        });
    }
}

/// Per-session remote draft sync bookkeeping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SyncSlot {
    /// Highest server revision observed for this session.
    seen_rev: u64,
    /// Last draft text known to match the server (either pushed by us or received from server).
    synced_text: String,
    /// True when the local draft diverged from `synced_text` and has not yet been pushed.
    dirty: bool,
    /// Newer peer draft received while an IME composition was active on the shown composer.
    pending_remote: Option<String>,
}

/// How a plugin-generated draft enters the composer message box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DraftPlace {
    /// A `/spell` draft: replaces the spell text.
    Replace,
    /// An action's draft: goes after what is already written as a new paragraph.
    Append,
}

/// One-step Undo snapshot saved right before a plugin draft is put into the message box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftUndo {
    pub(crate) previous: String,
    pub(crate) label: SharedString,
}

/// A plugin draft that arrived after the person edited the message box meanwhile: offered as a
/// tappable line rather than overwriting what they typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OfferedDraft {
    pub(crate) label: SharedString,
    pub(crate) text: String,
    pub(crate) place: DraftPlace,
}

/// Quiet waiting state while a draft-giving `/spell` is running on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingDraft {
    pub(crate) id: u64,
    pub(crate) label: SharedString,
    pub(crate) original: String,
}

fn append_paragraph(before: &str, draft: &str) -> String {
    let trimmed = before.trim_end();
    if trimmed.is_empty() { draft.to_owned() } else { format!("{trimmed}\n\n{draft}") }
}

fn swap_aside<T: Clone + PartialEq + 'static>(
    shown: Signal<Option<T>>,
    aside: Stored<HashMap<Slot, T>>,
    was_slot: Option<&Slot>,
    to_slot: &Slot,
) {
    let prev = shown.get_untracked();
    let next = aside.with(|all| {
        if let Some(ws) = was_slot {
            match prev {
                Some(v) => {
                    all.insert(ws.clone(), v);
                }
                None => {
                    all.remove(ws);
                }
            }
        }
        all.remove(to_slot)
    });
    if shown.with_untracked(|cur| *cur != next) {
        shown.set(next);
    }
}

fn take_slot_opt<T: Clone + 'static>(
    shown: Signal<Option<T>>,
    aside: Stored<HashMap<Slot, T>>,
    is_shown: bool,
    slot: &Slot,
) -> Option<T> {
    if is_shown {
        let v = shown.get_untracked();
        shown.set(None);
        v
    } else {
        aside.with(|all| all.remove(slot))
    }
}

fn store_slot_opt<T: 'static>(aside: Stored<HashMap<Slot, T>>, slot: Slot, val: Option<T>) {
    aside.with(|all| match val {
        Some(v) => {
            all.insert(slot, v);
        }
        None => {
            all.remove(&slot);
        }
    });
}

static WAIT_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The Line's drafts: the one shown, and the others kept aside by where they were written.
#[derive(Clone, Copy)]
pub(crate) struct Drafts {
    draft: Signal<String>,
    quotes: Signal<Vec<Quote>>,
    editing: Signal<Option<u64>>,
    attached: Signal<Vec<DraftAttachment>>,
    preferred: Signal<Vec<Chosen>>,
    undo: Signal<Option<DraftUndo>>,
    offered: Signal<Option<OfferedDraft>>,
    waiting: Signal<Option<WaitingDraft>>,
    aside: Stored<HashMap<Slot, Unsent>>,
    undo_aside: Stored<HashMap<Slot, DraftUndo>>,
    offered_aside: Stored<HashMap<Slot, OfferedDraft>>,
    waiting_aside: Stored<HashMap<Slot, WaitingDraft>>,
    preferred_aside: Stored<HashMap<PathBuf, Vec<Chosen>>>,
    pre_edit: Stored<HashMap<Slot, (String, Vec<Quote>)>>,
    shown: Stored<Option<LineOf>>,
    forked: Stored<Option<String>>,
    origin: Stored<String>,
    sync: Stored<HashMap<(PathBuf, SessionId), SyncSlot>>,
    composing: Stored<bool>,
    /// Counts what changes the new-session draft while it is not the one shown.
    new_aside: Signal<u64>,
}

impl Drafts {
    pub(crate) fn new() -> Self {
        Self::with_origin(fresh_origin())
    }

    pub(crate) fn with_origin(origin: impl Into<String>) -> Self {
        Self {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            editing: signal(None),
            attached: signal(Vec::new()),
            preferred: signal(Vec::new()),
            undo: signal(None),
            offered: signal(None),
            waiting: signal(None),
            aside: stored(HashMap::new()),
            undo_aside: stored(HashMap::new()),
            offered_aside: stored(HashMap::new()),
            waiting_aside: stored(HashMap::new()),
            preferred_aside: stored(HashMap::new()),
            pre_edit: stored(HashMap::new()),
            shown: stored(None),
            forked: stored(None),
            origin: stored(origin.into()),
            sync: stored(HashMap::new()),
            composing: stored(false),
            new_aside: signal(0),
        }
    }

    /// Shows the draft written for `to`, and keeps the one shown until now aside for its place.
    /// Moving between new-session targets on different computers keeps the unsent message and
    /// attachments in place while switching host-scoped agent option overrides.
    ///
    /// Returns the previously shown existing session when it has an unsynced local draft edit
    /// ready to flush immediately.
    pub(crate) fn speak_to(&self, to: LineOf) -> Option<(PathBuf, SessionId)> {
        let was = self.shown.get();
        if was.as_ref() == Some(&to) {
            return None;
        }
        let was_dirty = match &was {
            Some((was_home, Some(was_session))) => {
                let text = self.draft.get_untracked();
                let editing = self.editing.get_untracked();
                let should_flush = editing.is_none()
                    && text.len() <= MAX_DRAFT_BYTES
                    && self.sync.with(|all| {
                        let slot = all.entry((was_home.clone(), was_session.clone())).or_default();
                        if text != slot.synced_text {
                            slot.dirty = true;
                        }
                        slot.dirty
                    });
                should_flush.then(|| (was_home.clone(), was_session.clone()))
            }
            _ => None,
        };
        let was_slot = was.as_ref().map(Slot::of);
        let to_slot = Slot::of(&to);
        batch(|| {
            if was_slot.as_ref() != Some(&to_slot) {
                let now = self.written_message();
                let next = self.aside.with(|all| {
                    if let Some(was_slot) = was_slot.as_ref().filter(|_| now != Unsent::default()) {
                        all.insert(was_slot.clone(), now);
                    }
                    all.remove(&to_slot).unwrap_or_default()
                });
                self.write_message(next);
                swap_aside(self.undo, self.undo_aside, was_slot.as_ref(), &to_slot);
                swap_aside(self.offered, self.offered_aside, was_slot.as_ref(), &to_slot);
                swap_aside(self.waiting, self.waiting_aside, was_slot.as_ref(), &to_slot);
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
            if self.preferred.with_untracked(|cur| *cur != next_preferred) {
                self.preferred.set(next_preferred);
            }
        });
        self.shown.replace(Some(to));
        was_dirty
    }

    /// Shows the draft for `to` on the host at `home`, when it is that host's Line that is shown.
    /// Returns the previously shown existing session on `home` if it has an unsynced draft edit.
    pub(crate) fn follow(&self, home: &PathBuf, to: Option<SessionId>) -> Option<(PathBuf, SessionId)> {
        let here = self.shown.with(|shown| shown.as_ref().is_some_and(|(at, _)| at == home));
        if here { self.speak_to((home.clone(), to)) } else { None }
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
            if self.draft.with_untracked(|cur| *cur != unsent.draft) {
                self.draft.set(unsent.draft);
            }
            if self.quotes.with_untracked(|cur| *cur != unsent.quotes) {
                self.quotes.set(unsent.quotes);
            }
            if self.editing.with_untracked(|cur| *cur != unsent.editing) {
                self.editing.set(unsent.editing);
            }
            if self.attached.with_untracked(|cur| *cur != unsent.attached) {
                self.attached.set(unsent.attached);
            }
        });
    }

    fn write(&self, unsent: Unsent) {
        batch(|| {
            let preferred = unsent.preferred;
            self.write_message(Unsent { preferred: Vec::new(), ..unsent });
            if self.preferred.with_untracked(|cur| *cur != preferred) {
                self.preferred.set(preferred);
            }
        });
    }

    /// Takes what the Line shown holds to send it, with `words`, its words as sent, and leaves the
    /// Line empty.
    pub(crate) fn take(&self, words: String) -> Unsent {
        let said = Unsent { draft: words, ..self.written() };
        if let Some(shown) = self.shown.get() {
            self.pre_edit.with(|all| {
                all.remove(&Slot::of(&shown));
            });
            if let (home, Some(session)) = shown {
                self.sync.with(|all| {
                    let slot = all.entry((home, session)).or_default();
                    slot.dirty = false;
                    slot.synced_text.clear();
                    slot.pending_remote = None;
                });
            }
        }
        self.write(Unsent::default());
        batch(|| {
            if self.undo.with_untracked(Option::is_some) {
                self.undo.set(None);
            }
            if self.offered.with_untracked(Option::is_some) {
                self.offered.set(None);
            }
        });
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
                if line.1.is_none() {
                    self.new_aside.update(|changes| *changes += 1);
                }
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
        if let Some(session) = &line.1 {
            let (text, is_editing) = self.session_draft_state(&line.0, session);
            if !is_editing {
                self.sync.with(|all| {
                    let entry = all.entry((line.0.clone(), session.clone())).or_default();
                    entry.dirty = text != entry.synced_text && text.len() <= MAX_DRAFT_BYTES;
                });
            }
        }
        message_shown
    }

    /// Has what is being written to `session` wait for it at the host at `to`, where it goes on, in
    /// place of what came along of it, unless that is the later: it may be from another device.
    pub(crate) fn goes_to(&self, session: &SessionId, from: &Path, to: &Path) {
        let slot = |home: &Path| Slot::Session(home.to_path_buf(), session.clone());
        let (was, now) = (slot(from), slot(to));
        let shown = self.shown.get().as_ref().map(Slot::of);
        let mut written = if shown.as_ref() == Some(&was) {
            let written = self.written_message();
            self.write_message(Unsent::default());
            written
        } else {
            self.aside.with(|all| all.remove(&was)).unwrap_or_default()
        };
        let was_shown = shown.as_ref() == Some(&was);
        let moved_undo = take_slot_opt(self.undo, self.undo_aside, was_shown, &was);
        let moved_offered = take_slot_opt(self.offered, self.offered_aside, was_shown, &was);
        let moved_waiting = take_slot_opt(self.waiting, self.waiting_aside, was_shown, &was);
        let known = self.sync.with(|all| all.remove(&(from.to_path_buf(), session.clone()))).unwrap_or_default();
        let came = self.sync.with(|all| all.get(&(to.to_path_buf(), session.clone())).cloned()).unwrap_or_default();
        if written.editing.is_none() && !known.dirty && came.seen_rev >= known.seen_rev.max(1) {
            written.draft = came.synced_text;
        }
        let text = written.draft.clone();
        if shown.as_ref() == Some(&now) {
            self.write_message(written);
            self.undo.set(moved_undo);
            self.offered.set(moved_offered);
            self.waiting.set(moved_waiting);
        } else {
            if written == Unsent::default() {
                self.aside.with(|all| all.remove(&now));
            } else {
                self.aside.with(|all| all.insert(now.clone(), written));
            }
            store_slot_opt(self.undo_aside, now.clone(), moved_undo);
            store_slot_opt(self.offered_aside, now.clone(), moved_offered);
            store_slot_opt(self.waiting_aside, now, moved_waiting);
        }
        self.sync.with(|all| {
            let kept = all.entry((to.to_path_buf(), session.clone())).or_default();
            kept.dirty = text != kept.synced_text && text.len() <= MAX_DRAFT_BYTES;
        });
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
        if self.editing.get_untracked().is_none()
            && let Some(shown) = self.shown.get()
        {
            let prev = (self.draft.get_untracked(), self.quotes.get_untracked());
            self.pre_edit.with(|all| {
                all.insert(Slot::of(&shown), prev);
            });
        }
        batch(|| {
            self.quotes.set(Vec::new());
            self.editing.set(Some(said));
            self.draft.set(words.to_owned());
            self.undo.set(None);
        });
    }

    /// Cancels rewind-editing of an earlier message and restores any unsent draft text & quotes
    /// from before editing began (falling back to the latest synced draft text).
    pub(crate) fn cancel_edit(&self) {
        let shown = self.shown.get();
        let saved = shown.as_ref().and_then(|line| self.pre_edit.with(|all| all.remove(&Slot::of(line))));
        let (restored_text, restored_quotes) = match saved {
            Some(pair) => pair,
            None => {
                let synced = match &shown {
                    Some((home, Some(session))) => self
                        .sync
                        .with(|all| all.get(&(home.clone(), session.clone())).map(|s| s.synced_text.clone()))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                (synced, Vec::new())
            }
        };
        if let Some((home, Some(session))) = shown {
            self.sync.with(|all| {
                let slot = all.entry((home, session)).or_default();
                slot.dirty = restored_text != slot.synced_text && restored_text.len() <= MAX_DRAFT_BYTES;
            });
        }
        batch(|| {
            self.editing.set(None);
            self.quotes.set(restored_quotes);
            self.draft.set(restored_text);
            self.undo.set(None);
        });
    }

    /// Records whether the visible composer currently has an active IME composition.
    pub(crate) fn set_composing(&self, active: bool) {
        let was = self.composing.replace(active);
        if was
            && !active
            && self.editing.get_untracked().is_none()
            && let Some((home, Some(session))) = self.shown.get()
        {
            let deferred = self.sync.with(|all| {
                let slot = all.get_mut(&(home, session))?;
                let remote = slot.pending_remote.take()?;
                if slot.dirty {
                    None
                } else {
                    slot.synced_text = remote.clone();
                    Some(remote)
                }
            });
            if let Some(remote_text) = deferred
                && self.draft.get_untracked() != remote_text
            {
                self.draft.set(remote_text);
            }
        }
    }

    /// Returns the currently shown existing session, if any.
    pub(crate) fn shown_session(&self) -> Option<(PathBuf, SessionId)> {
        match self.shown.get() {
            Some((home, Some(session))) => Some((home, session)),
            _ => None,
        }
    }

    /// Inspects the shown session after `draft` changes, marking it dirty when it diverged from
    /// the last synced text and returning `(home, session)` if a debounced push should be scheduled.
    pub(crate) fn note_local_edit(&self) -> Option<(PathBuf, SessionId)> {
        let (home, session) = self.shown_session()?;
        if self.editing.get_untracked().is_some() {
            return None;
        }
        let should_push = self.draft.with_untracked(|text| {
            self.sync.with(|all| {
                let slot = all.entry((home.clone(), session.clone())).or_default();
                slot.dirty = *text != slot.synced_text;
                slot.dirty && text.len() <= MAX_DRAFT_BYTES
            })
        });
        should_push.then_some((home, session))
    }

    /// Returns `(text, origin)` to push for `(home, session)` when it has an unsynced local draft
    /// edit within [`MAX_DRAFT_BYTES`].
    pub(crate) fn take_pending_push(&self, home: &Path, session: &SessionId) -> Option<(String, String)> {
        let (text, is_editing) = self.session_draft_state(home, session);
        if is_editing || text.len() > MAX_DRAFT_BYTES {
            return None;
        }
        let key = (home.to_path_buf(), session.clone());
        let needs_push = self.sync.with(|all| {
            let Some(slot) = all.get_mut(&key) else {
                return false;
            };
            if !slot.dirty || text == slot.synced_text {
                slot.dirty = false;
                return false;
            }
            true
        });
        needs_push.then(|| (text, self.origin.get()))
    }

    /// Records that `pushed_text` was dispatched to the host for `(home, session)`.
    pub(crate) fn mark_pushed(&self, home: &Path, session: &SessionId, pushed_text: &str) {
        let (current, _) = self.session_draft_state(home, session);
        let key = (home.to_path_buf(), session.clone());
        self.sync.with(|all| {
            let slot = all.entry(key).or_default();
            slot.synced_text = pushed_text.to_owned();
            slot.dirty = current != pushed_text;
        });
    }

    /// Sessions on `home` that still have unsynced local draft edits (for example, written while
    /// offline and waiting to flush on reconnect).
    pub(crate) fn dirty_sessions_for(&self, home: &Path) -> Vec<SessionId> {
        self.sync.with(|all| {
            all.iter()
                .filter(|((at, _), slot)| at == home && slot.dirty)
                .map(|((_, session), _)| session.clone())
                .collect()
        })
    }

    /// Reconciles synced session drafts carried in `sessions` from `home`.
    ///
    /// Ignores self-echoes (`origin == self.origin`) and avoids overwriting an actively composing,
    /// rewind-editing, or locally dirty composer.
    pub(crate) fn apply_remote(&self, home: &Path, sessions: &[SessionSummary]) {
        if self.sync.with(|all| !all.is_empty()) {
            let known: HashSet<&SessionId> = sessions.iter().map(|s| &s.id).collect();
            self.sync.with(|all| all.retain(|(at, id), _| at != home || known.contains(id)));
        }
        if !sessions.iter().any(|s| s.draft.as_ref().is_some_and(|d| d.rev > 0)) {
            return;
        }

        let my_origin = self.origin.get();
        let shown = self.shown.get();
        let composing = self.composing.get();

        for session in sessions {
            let Some(remote) = &session.draft else {
                continue;
            };
            if remote.rev == 0 {
                continue;
            }
            let key = (home.to_path_buf(), session.id.clone());
            let is_shown = shown.as_ref().is_some_and(|(at, open)| at == home && open.as_ref() == Some(&session.id));
            let is_self_echo = !remote.origin.is_empty() && remote.origin == my_origin;

            let should_apply = self.sync.with(|all| {
                let slot = all.entry(key.clone()).or_default();
                if remote.rev <= slot.seen_rev {
                    return false;
                }
                slot.seen_rev = remote.rev;
                if is_self_echo {
                    if !slot.dirty {
                        slot.synced_text = remote.text.clone();
                    }
                    return false;
                }
                if is_shown {
                    let editing = self.editing.get_untracked().is_some();
                    if composing && !editing && !slot.dirty {
                        slot.synced_text = remote.text.clone();
                        slot.pending_remote = Some(remote.text.clone());
                        return false;
                    }
                    if editing || slot.dirty {
                        let local = self.draft.get_untracked();
                        slot.synced_text = remote.text.clone();
                        slot.pending_remote = None;
                        if !editing {
                            slot.dirty = local != remote.text;
                        }
                        return false;
                    }
                } else {
                    let aside_editing = self.aside.with(|aside| {
                        aside
                            .get(&Slot::Session(home.to_path_buf(), session.id.clone()))
                            .is_some_and(|u| u.editing.is_some())
                    });
                    if aside_editing || slot.dirty {
                        let local = self.aside.with(|aside| {
                            aside
                                .get(&Slot::Session(home.to_path_buf(), session.id.clone()))
                                .map(|u| u.draft.clone())
                                .unwrap_or_default()
                        });
                        slot.synced_text = remote.text.clone();
                        if !aside_editing {
                            slot.dirty = local != remote.text;
                        }
                        return false;
                    }
                }
                slot.synced_text = remote.text.clone();
                slot.pending_remote = None;
                slot.dirty = false;
                true
            });

            if !should_apply {
                continue;
            }
            if is_shown {
                if self.draft.get_untracked() != remote.text {
                    self.draft.set(remote.text.clone());
                }
            } else {
                let slot_key = Slot::Session(home.to_path_buf(), session.id.clone());
                self.aside.with(|aside| {
                    let entry = aside.entry(slot_key.clone()).or_default();
                    entry.draft = remote.text.clone();
                    if *entry == Unsent::default() {
                        aside.remove(&slot_key);
                    }
                });
            }
        }
    }

    /// Drops draft sync state and off-screen session drafts belonging to `home` (e.g. on unpair).
    pub(crate) fn forget_host(&self, home: &Path) {
        self.sync.with(|all| all.retain(|(at, _), _| at != home));
        self.preferred_aside.with(|all| {
            all.remove(home);
        });
        self.pre_edit.with(|all| {
            all.retain(|slot, _| match slot {
                Slot::New => true,
                Slot::Session(at, _) => at != home,
            });
        });
        let keep_slot = |slot: &Slot| match slot {
            Slot::New => true,
            Slot::Session(at, _) => at != home,
        };
        self.undo_aside.with(|all| all.retain(|slot, _| keep_slot(slot)));
        self.offered_aside.with(|all| all.retain(|slot, _| keep_slot(slot)));
        self.waiting_aside.with(|all| all.retain(|slot, _| keep_slot(slot)));
        let strip_remote = |items: &mut Vec<DraftAttachment>| {
            items.retain(|item| !matches!(item, DraftAttachment::Remote(r) if r.host == home));
        };
        if self
            .attached
            .with_untracked(|items| items.iter().any(|i| matches!(i, DraftAttachment::Remote(r) if r.host == home)))
        {
            self.attached.update(strip_remote);
        }
        self.aside.with(|all| {
            all.retain(|slot, unsent| match slot {
                Slot::New => {
                    strip_remote(&mut unsent.attached);
                    *unsent != Unsent::default()
                }
                Slot::Session(at, _) => at != home,
            });
        });
        if self.shown.with(|shown| shown.as_ref().is_some_and(|(at, _)| at == home)) {
            let was_session = self.shown.with(|shown| shown.as_ref().is_some_and(|(_, s)| s.is_some()));
            self.shown.replace(None);
            if was_session {
                self.write(Unsent::default());
                batch(|| {
                    self.undo.set(None);
                    self.offered.set(None);
                    self.waiting.set(None);
                });
            } else {
                self.preferred.set(Vec::new());
            }
        }
    }

    fn session_draft_state(&self, home: &Path, session: &SessionId) -> (String, bool) {
        let is_shown = self
            .shown
            .with(|shown| shown.as_ref().is_some_and(|(at, open)| at == home && open.as_ref() == Some(session)));
        if is_shown {
            (self.draft.get_untracked(), self.editing.get_untracked().is_some())
        } else {
            self.aside.with(|all| {
                all.get(&Slot::Session(home.to_path_buf(), session.clone()))
                    .map(|u| (u.draft.clone(), u.editing.is_some()))
                    .unwrap_or_default()
            })
        }
    }

    /// The new-session draft wherever it is, for the effect that reads it to run again as it changes.
    pub(crate) fn new_session(&self) -> Unsent {
        self.new_aside.with(|_| ());
        let shown = Unsent {
            draft: self.draft.get(),
            quotes: self.quotes.get(),
            editing: None,
            attached: self.attached.get(),
            preferred: Vec::new(),
        };
        let is_shown = self.shown.with(|line| matches!(line, Some((_, None))));
        if is_shown { shown } else { self.aside.with(|all| all.get(&Slot::New).cloned()).unwrap_or_default() }
    }

    /// Sets the new-session draft aside until its Line is first shown.
    pub(crate) fn restore_new_session(&self, unsent: Unsent) {
        self.aside.with(|all| all.insert(Slot::New, unsent));
    }

    pub(crate) fn hold_for_fork(&self, words: Option<String>) {
        self.forked.replace(words);
    }

    pub(crate) fn clear_fork_hold(&self) -> bool {
        self.forked.replace(None).is_some()
    }

    pub(crate) fn fork_opened(&self) {
        if let Some(words) = self.forked.replace(None) {
            self.draft.set(words);
        }
    }

    pub(crate) fn attached(&self) -> Vec<DraftAttachment> {
        self.attached.get()
    }

    pub(crate) fn has_attached(&self) -> bool {
        self.attached.with(|attached| !attached.is_empty())
    }

    pub(crate) fn attach(&self, files: Vec<PathBuf>) {
        self.attached.update(|attached| attach_new(attached, files.into_iter().map(DraftAttachment::Local)));
    }

    pub(crate) fn attach_to(&self, line: &LineOf, files: Vec<PathBuf>) {
        let target_slot = Slot::of(line);
        let is_shown =
            self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&target_slot));
        if is_shown {
            self.attach(files);
        } else {
            self.aside.with(|all| {
                let entry = all.entry(target_slot).or_default();
                attach_new(&mut entry.attached, files.into_iter().map(DraftAttachment::Local));
            });
        }
    }

    pub(crate) fn attach_remote(&self, items: Vec<RemoteAttachment>) {
        self.attached.update(|attached| attach_new(attached, items.into_iter().map(DraftAttachment::Remote)));
    }

    pub(crate) fn detach(&self, item: &DraftAttachment) {
        self.attached.update(|attached| attached.retain(|kept| kept != item));
    }

    /// The agent's settings chosen for the new session.
    pub(crate) fn preferred(&self) -> Vec<Chosen> {
        self.preferred.get()
    }

    /// The new-session option overrides currently held for `home`, untracked.
    pub(crate) fn preferred_for(&self, home: &Path) -> Vec<Chosen> {
        if self.shown.with(|shown| shown.is_none() || matches!(shown, Some((shown_home, None)) if shown_home == home)) {
            self.preferred.get_untracked()
        } else {
            self.preferred_aside.with(|all| all.get(home).cloned().unwrap_or_default())
        }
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

    /// Chooses `value` for the agent's setting `option` in the new session on `home`, or nothing,
    /// without touching another computer's draft overrides if `home` is not currently shown.
    pub(crate) fn prefer_for(&self, home: &Path, option: &str, value: &str) {
        if self.shown.with(|shown| shown.is_none() || matches!(shown, Some((shown_home, None)) if shown_home == home)) {
            self.prefer(option, value);
        } else {
            self.preferred_aside.with(|all| {
                let kept = all.entry(home.to_path_buf()).or_default();
                kept.retain(|entry| entry.id != option);
                if !value.is_empty() {
                    kept.push(Chosen { id: option.to_owned(), value: value.to_owned() });
                }
                if kept.is_empty() {
                    all.remove(home);
                }
            });
        }
    }

    /// Drops every new-session option override for `home`, as when its active agent changes.
    pub(crate) fn clear_preferred_for(&self, home: &Path) {
        if self.shown.with(|shown| shown.is_none() || matches!(shown, Some((shown_home, None)) if shown_home == home)) {
            if self.preferred.with_untracked(|cur| !cur.is_empty()) {
                self.preferred.set(Vec::new());
            }
        } else {
            self.preferred_aside.with(|all| {
                all.remove(home);
            });
        }
    }

    /// Drops any new-session option overrides for `home` that are now persisted in `options` or
    /// incompatible with the agent's offered choices.
    pub(crate) fn clear_preferred_matching(&self, home: &Path, options: &[icebow_proto::AgentOption]) {
        let should_drop = |chosen: &Chosen| {
            options.iter().any(|opt| {
                opt.id == chosen.id
                    && (opt.chosen == chosen.value
                        || (!opt.choices.is_empty() && !opt.choices.iter().any(|choice| choice.value == chosen.value)))
            })
        };
        if self.shown.with(|shown| matches!(shown, Some((shown_home, None)) if shown_home == home)) {
            if self.preferred.with_untracked(|cur| cur.iter().any(should_drop)) {
                self.preferred.update(|cur| cur.retain(|chosen| !should_drop(chosen)));
            }
        } else {
            self.preferred_aside.with(|all| {
                if let Some(kept) = all.get_mut(home) {
                    kept.retain(|chosen| !should_drop(chosen));
                    if kept.is_empty() {
                        all.remove(home);
                    }
                }
            });
        }
    }

    pub(crate) fn undo(&self) -> Signal<Option<DraftUndo>> {
        self.undo
    }

    pub(crate) fn offered(&self) -> Signal<Option<OfferedDraft>> {
        self.offered
    }

    pub(crate) fn waiting(&self) -> Signal<Option<WaitingDraft>> {
        self.waiting
    }

    /// Reads the current draft text for `line`, whether shown or kept aside.
    pub(crate) fn draft_text_for(&self, line: &LineOf) -> String {
        let slot = Slot::of(line);
        let is_shown = self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&slot));
        if is_shown {
            self.draft.get_untracked()
        } else {
            self.aside.with(|all| all.get(&slot).map(|u| u.draft.clone()).unwrap_or_default())
        }
    }

    /// Whether `line` is currently waiting for a draft-giving `/spell` whose unchanged text is `text`.
    pub(crate) fn is_waiting_for(&self, line: &LineOf, text: &str) -> bool {
        let slot = Slot::of(line);
        let is_shown = self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&slot));
        if is_shown {
            self.waiting.with_untracked(|w| w.as_ref().is_some_and(|w| w.original == text))
        } else {
            self.waiting_aside.with(|all| all.get(&slot).is_some_and(|w| w.original == text))
        }
    }

    /// Marks `line` as waiting on a plugin draft (e.g. a `"gives": "draft"` `/spell`).
    pub(crate) fn begin_waiting(&self, line: &LineOf, label: SharedString, original: String) -> u64 {
        let id = WAIT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let entry = WaitingDraft { id, label, original };
        let slot = Slot::of(line);
        let is_shown = self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&slot));
        if is_shown {
            self.waiting.set(Some(entry));
        } else {
            self.waiting_aside.with(|all| {
                all.insert(slot, entry);
            });
        }
        id
    }

    /// Clears the waiting indicator for `line` if it still matches `id`.
    pub(crate) fn end_waiting(&self, line: &LineOf, id: u64) {
        let slot = Slot::of(line);
        let is_shown = self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&slot));
        if is_shown {
            if self.waiting.with_untracked(|w| w.as_ref().is_some_and(|w| w.id == id)) {
                self.waiting.set(None);
            }
        } else {
            self.waiting_aside.with(|all| {
                if all.get(&slot).is_some_and(|w| w.id == id) {
                    all.remove(&slot);
                }
            });
        }
    }

    /// Places a plugin draft into `line` when its text is still `expected_before` (recording one
    /// Undo); otherwise offers it as a tappable line so what the person typed meanwhile is never
    /// overwritten. Returns `true` when placed directly.
    pub(crate) fn receive_plugin_draft(
        &self,
        line: &LineOf,
        text: String,
        place: DraftPlace,
        label: SharedString,
        expected_before: &str,
    ) -> bool {
        let slot = Slot::of(line);
        let is_shown = self.shown.with(|shown| shown.is_none() || shown.as_ref().map(Slot::of).as_ref() == Some(&slot));
        let (current, is_editing) = if is_shown {
            (self.draft.get_untracked(), self.editing.get_untracked().is_some())
        } else {
            self.aside.with(|all| all.get(&slot).map(|u| (u.draft.clone(), u.editing.is_some())).unwrap_or_default())
        };
        if !is_editing && current == expected_before {
            let next = match place {
                DraftPlace::Replace => text,
                DraftPlace::Append => append_paragraph(&current, &text),
            };
            let undo = DraftUndo { previous: current, label };
            if is_shown {
                batch(|| {
                    self.draft.set(next.clone());
                    self.undo.set(Some(undo));
                    self.offered.set(None);
                });
            } else {
                self.aside.with(|all| {
                    let entry = all.entry(slot.clone()).or_default();
                    entry.draft = next.clone();
                    if *entry == Unsent::default() {
                        all.remove(&slot);
                    }
                });
                self.undo_aside.with(|all| {
                    all.insert(slot.clone(), undo);
                });
                self.offered_aside.with(|all| {
                    all.remove(&slot);
                });
                if line.1.is_none() {
                    self.new_aside.update(|changes| *changes += 1);
                }
            }
            if let Some(session) = &line.1 {
                self.sync.with(|all| {
                    let entry = all.entry((line.0.clone(), session.clone())).or_default();
                    entry.dirty = next != entry.synced_text && next.len() <= MAX_DRAFT_BYTES;
                });
            }
            true
        } else {
            let offer = OfferedDraft { label, text, place };
            if is_shown {
                self.offered.set(Some(offer));
            } else {
                self.offered_aside.with(|all| {
                    all.insert(slot, offer);
                });
            }
            false
        }
    }

    /// Restores what was in the shown message box before the last plugin draft was placed.
    pub(crate) fn undo_plugin_draft(&self) -> bool {
        let Some(undo) = self.undo.get_untracked() else {
            return false;
        };
        batch(|| {
            self.draft.set(undo.previous.clone());
            self.undo.set(None);
        });
        if let Some((home, session)) = self.shown_session() {
            self.sync.with(|all| {
                let entry = all.entry((home, session)).or_default();
                entry.dirty = undo.previous != entry.synced_text && undo.previous.len() <= MAX_DRAFT_BYTES;
            });
        }
        true
    }

    pub(crate) fn dismiss_undo(&self) {
        if self.undo.with_untracked(Option::is_some) {
            self.undo.set(None);
        }
    }

    /// Applies the pending offered draft to the shown message box and records one Undo for what
    /// was there before tapping.
    pub(crate) fn accept_offered_draft(&self) -> bool {
        let Some(offered) = self.offered.get_untracked() else {
            return false;
        };
        let current = self.draft.get_untracked();
        let next = match offered.place {
            DraftPlace::Replace => offered.text,
            DraftPlace::Append => append_paragraph(&current, &offered.text),
        };
        batch(|| {
            self.draft.set(next.clone());
            self.undo.set(Some(DraftUndo { previous: current, label: offered.label }));
            self.offered.set(None);
        });
        if let Some((home, session)) = self.shown_session() {
            self.sync.with(|all| {
                let entry = all.entry((home, session)).or_default();
                entry.dirty = next != entry.synced_text && next.len() <= MAX_DRAFT_BYTES;
            });
        }
        true
    }

    pub(crate) fn dismiss_offered_draft(&self) {
        if self.offered.with_untracked(Option::is_some) {
            self.offered.set(None);
        }
    }

    /// Drops a single new-session option override for `home`, as when Settings changes it directly.
    pub(crate) fn clear_preferred_option(&self, home: &Path, option: &str) {
        if self.shown.with(|shown| matches!(shown, Some((shown_home, None)) if shown_home == home)) {
            if self.preferred.with_untracked(|cur| cur.iter().any(|chosen| chosen.id == option)) {
                self.preferred.update(|cur| cur.retain(|chosen| chosen.id != option));
            }
        } else {
            self.preferred_aside.with(|all| {
                if let Some(kept) = all.get_mut(home) {
                    kept.retain(|chosen| chosen.id != option);
                    if kept.is_empty() {
                        all.remove(home);
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_that_was_not_sent_goes_back_ahead_of_what_was_written_since() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let file = |name: &str| DraftAttachment::Local(PathBuf::from("desk").join(name));
        let reply = Reply::new();
        reply.attach([file("chart.png"), file("chart.png")]);
        let said = reply.take("Look at the chart".into());
        assert_eq!((said.draft.as_str(), said.attached.len()), ("Look at the chart", 1));
        assert!(!reply.has_attached());

        reply.draft().set("And the notes".into());
        reply.attach([file("notes.txt")]);
        reply.put_back(said);
        assert_eq!(reply.draft().get_untracked(), "Look at the chart\n\nAnd the notes");
        assert_eq!(reply.attached.get_untracked(), [file("chart.png"), file("notes.txt")]);
    }

    #[test]
    fn what_was_not_sent_goes_back_ahead_of_what_was_written_since_and_what_both_hold_is_kept_once() {
        let file = |name: &str| DraftAttachment::Local(PathBuf::from("desk").join(name));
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
        assert_eq!(back.attached, [DraftAttachment::Local(PathBuf::from("tide notes.txt"))]);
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
        assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
        assert!(drafts.preferred().is_empty());

        drafts.draft.set("Fix the bug on Mac".into());
        drafts.prefer("model", "mac-model");

        drafts.speak_to(pc_new.clone());
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

        // Existing sessions keep their own independent draft slot.
        drafts.speak_to(pc_open.clone());
        assert_eq!(drafts.written(), Unsent::default());
        drafts.draft.set("Session note".into());

        // Returning to new session on either host restores the shared new-session draft and that host's prefs.
        drafts.speak_to(mac_new.clone());
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);

        // A failed new-session send from pc restores text into the visible new-session line even if
        // the user switched to mac, while restoring pc's preferred options only to pc.
        drafts.speak_to(pc_new.clone());
        let failed = drafts.take("Fix the bug on Mac".into());
        drafts.speak_to(mac_new.clone());
        assert!(drafts.put_back(&pc_new, failed));
        assert_eq!(drafts.draft.get_untracked(), "Fix the bug on Mac");
        assert_eq!(drafts.attached(), [DraftAttachment::Local(PathBuf::from("shot.png"))]);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "mac-model".into() }]);
        drafts.speak_to(pc_new);
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "pc-model".into() }]);

        // Session draft stayed intact throughout.
        drafts.speak_to(pc_open);
        assert_eq!(drafts.draft.get_untracked(), "Session note");
    }

    fn summary_with_draft(id: &str, draft: Option<icebow_proto::SessionDraft>) -> SessionSummary {
        SessionSummary {
            id: SessionId(id.into()),
            title: id.into(),
            asked: None,
            projects: Vec::new(),
            state: icebow_proto::SessionState::Done,
            says: String::new(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
            pinned: false,
            context_usage: None,
            draft,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
        }
    }

    #[test]
    fn a_draft_follows_its_session_to_another_computer_unless_a_later_one_came_along() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (mac, pc) = (PathBuf::from("/mac"), PathBuf::from("/pc"));
        let id = SessionId("w1".into());
        let told = |text: &str, rev| {
            let draft = icebow_proto::SessionDraft { text: text.into(), rev, updated_ms: 10, origin: "ios-2".into() };
            [summary_with_draft("w1", Some(draft))]
        };
        // What was known here, what was then written here, what came along, and what is to be there.
        for (known, written, came, wanted) in [
            (Some("ebb"), Some("ebb and flow"), Some(("ebb", 1)), "ebb and flow"),
            (Some("ebb"), Some(""), Some(("ebb", 1)), ""),
            (Some("ebb"), None, Some(("ebb, from the phone", 2)), "ebb, from the phone"),
            (None, None, Some(("ebb, from the phone", 1)), "ebb, from the phone"),
            (None, Some("flow"), None, "flow"),
        ] {
            let drafts = Drafts::new();
            drafts.speak_to((mac.clone(), Some(id.clone())));
            if let Some(known) = known {
                drafts.apply_remote(&mac, &told(known, 1));
            }
            if let Some(written) = written {
                drafts.draft().set(written.into());
                drafts.note_local_edit();
            }
            if let Some((came, rev)) = came {
                drafts.apply_remote(&pc, &told(came, rev));
            }
            drafts.goes_to(&id, &mac, &pc);
            assert_eq!(drafts.draft().get_untracked(), "", "nothing is left where it was");
            drafts.speak_to((pc.clone(), Some(id.clone())));
            assert_eq!(drafts.draft().get_untracked(), wanted);
            // The computer it went to is told of it when it has something else.
            let pushed = drafts.take_pending_push(&pc, &id).map(|(text, _)| text);
            assert_eq!(pushed.as_deref(), (came.map(|(came, _)| came) != Some(wanted)).then_some(wanted));
        }
    }

    #[test]
    fn remote_draft_sync_applies_clears_ignores_echoes_and_protects_active_edits() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::with_origin("mac-1");
        let home = PathBuf::from("home");
        let w1 = SessionId("w1".into());
        let w2 = SessionId("w2".into());

        drafts.speak_to((home.clone(), Some(w1.clone())));

        // Incoming remote draft updates the shown composer when clean.
        drafts.apply_remote(
            &home,
            &[
                summary_with_draft(
                    "w1",
                    Some(icebow_proto::SessionDraft {
                        text: "commit".into(),
                        rev: 1,
                        updated_ms: 10,
                        origin: "ios-2".into(),
                    }),
                ),
                summary_with_draft(
                    "w2",
                    Some(icebow_proto::SessionDraft {
                        text: "background draft".into(),
                        rev: 1,
                        updated_ms: 10,
                        origin: "ios-2".into(),
                    }),
                ),
            ],
        );
        assert_eq!(drafts.draft().get_untracked(), "commit");
        assert!(drafts.note_local_edit().is_none(), "remote-applied draft is not dirty");

        // Switching to w2 shows its synced background draft without marking either dirty.
        assert_eq!(drafts.speak_to((home.clone(), Some(w2.clone()))), None);
        assert_eq!(drafts.draft().get_untracked(), "background draft");
        assert!(drafts.note_local_edit().is_none());

        // Local edit marks w2 dirty; pushing & self-echo never clobber subsequent typing.
        drafts.draft().set("local edit".into());
        assert_eq!(drafts.note_local_edit(), Some((home.clone(), w2.clone())));
        let (text, origin) = drafts.take_pending_push(&home, &w2).expect("pending push");
        assert_eq!((text.as_str(), origin.as_str()), ("local edit", "mac-1"));
        drafts.mark_pushed(&home, &w2, &text);
        assert!(drafts.take_pending_push(&home, &w2).is_none());

        // User keeps typing before the echo arrives.
        drafts.draft().set("local edit more".into());
        assert_eq!(drafts.note_local_edit(), Some((home.clone(), w2.clone())));
        drafts.apply_remote(
            &home,
            &[
                summary_with_draft("w1", None),
                summary_with_draft(
                    "w2",
                    Some(icebow_proto::SessionDraft {
                        text: "local edit".into(),
                        rev: 2,
                        updated_ms: 20,
                        origin: "mac-1".into(),
                    }),
                ),
            ],
        );
        assert_eq!(drafts.draft().get_untracked(), "local edit more", "self-echo must not clobber newer local text");

        // Switching away from a dirty session returns it for immediate flush.
        assert_eq!(drafts.speak_to((home.clone(), Some(w1.clone()))), Some((home.clone(), w2.clone())));
        assert_eq!(drafts.take_pending_push(&home, &w2), Some(("local edit more".into(), "mac-1".into())));

        // IME composing protects the shown editor from incoming remote overwrites.
        drafts.set_composing(true);
        drafts.apply_remote(
            &home,
            &[summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft {
                    text: "from phone while composing".into(),
                    rev: 2,
                    updated_ms: 30,
                    origin: "ios-2".into(),
                }),
            )],
        );
        assert_eq!(drafts.draft().get_untracked(), "commit");
        drafts.set_composing(false);

        // Sending via take() clears dirty state so a pending debounce timer will not re-upload.
        drafts.draft().set("about to send".into());
        assert!(drafts.note_local_edit().is_some());
        let _ = drafts.take("about to send".into());
        assert!(drafts.take_pending_push(&home, &w1).is_none());

        // Host-side clear (origin == "") clears a clean remote draft.
        drafts.apply_remote(
            &home,
            &[summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft {
                    text: "from phone".into(),
                    rev: 3,
                    updated_ms: 40,
                    origin: "ios-2".into(),
                }),
            )],
        );
        assert_eq!(drafts.draft().get_untracked(), "from phone");
        drafts.apply_remote(
            &home,
            &[summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft { text: String::new(), rev: 4, updated_ms: 50, origin: String::new() }),
            )],
        );
        assert_eq!(drafts.draft().get_untracked(), "");

        // Rewind-editing does not push to shared draft, and cancel_edit restores synced text.
        drafts.apply_remote(
            &home,
            &[summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft {
                    text: "synced follow-up".into(),
                    rev: 5,
                    updated_ms: 60,
                    origin: "ios-2".into(),
                }),
            )],
        );
        drafts.edit(2, "earlier turn words");
        assert!(drafts.note_local_edit().is_none());
        assert!(drafts.take_pending_push(&home, &w1).is_none());
        drafts.cancel_edit();
        assert_eq!(drafts.editing().get_untracked(), None);
        assert_eq!(drafts.draft().get_untracked(), "synced follow-up");

        // Oversized drafts are never pushed.
        drafts.draft().set("a".repeat(MAX_DRAFT_BYTES + 1));
        assert!(drafts.note_local_edit().is_none());
        assert!(drafts.take_pending_push(&home, &w1).is_none());
    }

    #[test]
    fn clear_preferred_matching_drops_confirmed_options_without_clobbering_newer_choices() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let mac = PathBuf::from("mac");
        let pc = PathBuf::from("pc");
        let opt = |id: &str, chosen: &str| icebow_proto::AgentOption {
            id: id.into(),
            name: id.into(),
            about: String::new(),
            category: id.into(),
            choices: Vec::new(),
            current: String::new(),
            chosen: chosen.into(),
        };

        drafts.speak_to((mac.clone(), None));
        drafts.prefer("mode", "auto");
        drafts.prefer("model", "large");

        // An earlier in-flight reply for `accept-edits` must not wipe the newer `auto` choice.
        drafts.clear_preferred_matching(&mac, &[opt("mode", "accept-edits"), opt("model", "large")]);
        assert_eq!(drafts.preferred(), [Chosen { id: "mode".into(), value: "auto".into() }]);

        // Once the server confirms `auto`, the optimistic draft entry is cleared cleanly.
        drafts.clear_preferred_matching(&mac, &[opt("mode", "auto")]);
        assert!(drafts.preferred().is_empty());

        // Switching away keeps `preferred_aside` clean too when Settings updates or confirms it.
        drafts.prefer("mode", "plan");
        drafts.speak_to((pc.clone(), None));
        drafts.clear_preferred_option(&mac, "mode");
        drafts.speak_to((mac, None));
        assert!(drafts.preferred().is_empty());
    }

    #[test]
    fn prefer_for_and_clear_preferred_keep_hosts_and_providers_isolated() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let mac = PathBuf::from("mac");
        let pc = PathBuf::from("pc");

        // Writing a preference for `pc` while `mac` is still shown never leaks onto `mac`.
        drafts.speak_to((mac.clone(), None));
        drafts.prefer_for(&pc, "model", "sonnet");
        assert!(drafts.preferred().is_empty());
        drafts.speak_to((pc.clone(), None));
        assert_eq!(drafts.preferred(), [Chosen { id: "model".into(), value: "sonnet".into() }]);

        // Switching back to `mac` keeps `mac` clean; clearing `pc` drops its aside overrides too.
        drafts.speak_to((mac.clone(), None));
        assert!(drafts.preferred().is_empty());
        drafts.clear_preferred_for(&pc);
        drafts.speak_to((pc, None));
        assert!(drafts.preferred().is_empty());

        // Incompatible overrides (e.g. Claude's `sonnet` after switching to Antigravity) are pruned
        // while valid pending overrides for the active provider stay intact.
        drafts.speak_to((mac.clone(), None));
        drafts.prefer_for(&mac, "model", "sonnet");
        drafts.prefer_for(&mac, "thought_level", "high");
        let agy_options = vec![
            icebow_proto::AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                choices: vec![icebow_proto::OptionChoice {
                    value: "gemini-pro".into(),
                    name: "Gemini Pro".into(),
                    about: String::new(),
                }],
                current: "gemini-pro".into(),
                chosen: String::new(),
            },
            icebow_proto::AgentOption {
                id: "thought_level".into(),
                name: "Thinking".into(),
                about: String::new(),
                category: "thought_level".into(),
                choices: vec![
                    icebow_proto::OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                    icebow_proto::OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                ],
                current: "low".into(),
                chosen: String::new(),
            },
        ];
        drafts.clear_preferred_matching(&mac, &agy_options);
        assert_eq!(drafts.preferred(), [Chosen { id: "thought_level".into(), value: "high".into() }]);
    }

    #[test]
    fn cancel_edit_restores_local_draft_and_quotes_and_composing_defers_remote_sync() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let home = PathBuf::from("mac");
        let w1 = SessionId("w1".into());
        drafts.speak_to((home.clone(), Some(w1.clone())));

        // Type unsent local draft + add a quote, enter rewind-edit, then cancel.
        drafts.draft().set("unsent local work".into());
        assert_eq!(drafts.note_local_edit(), Some((home.clone(), w1.clone())));
        let q = Quote { words: "selected line".into(), reply: "looks right".into() };
        drafts.quote(q.clone());
        drafts.edit(3, "earlier message");
        assert_eq!(drafts.draft().get_untracked(), "earlier message");
        assert!(drafts.quotes().get_untracked().is_empty());

        drafts.cancel_edit();
        assert_eq!(drafts.editing().get_untracked(), None);
        assert_eq!(drafts.draft().get_untracked(), "unsent local work");
        assert_eq!(drafts.quotes().get_untracked(), vec![q]);
        let (pushed, _) = drafts.take_pending_push(&home, &w1).expect("unsent pre-edit draft stays dirty");
        assert_eq!(pushed, "unsent local work");
        drafts.mark_pushed(&home, &w1, &pushed);

        // Remote draft update arriving mid-IME composition defers until composition ends.
        drafts.set_composing(true);
        drafts.apply_remote(
            &home,
            &[summary_with_draft(
                "w1",
                Some(icebow_proto::SessionDraft {
                    text: "from ipad".into(),
                    rev: 2,
                    updated_ms: 99,
                    origin: "ipad-1".into(),
                }),
            )],
        );
        assert_eq!(drafts.draft().get_untracked(), "unsent local work");
        drafts.set_composing(false);
        assert_eq!(drafts.draft().get_untracked(), "from ipad");
        assert!(drafts.take_pending_push(&home, &w1).is_none(), "remote sync must not mark local slot dirty");
    }

    #[test]
    fn plugin_drafts_replace_or_append_offer_one_undo_preserve_typing_and_route_off_screen() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let drafts = Drafts::new();
        let home = PathBuf::from("mac");
        let w1 = (home.clone(), Some(SessionId("w1".into())));
        let w2 = (home.clone(), Some(SessionId("w2".into())));
        drafts.speak_to(w1.clone());

        // 1. Spell replaces the spell text and offers one Undo back to the spell.
        drafts.draft().set("/standup".into());
        let placed = drafts.receive_plugin_draft(
            &w1,
            "Yesterday: shipped actions\nToday: polish UI".into(),
            DraftPlace::Replace,
            "/standup".into(),
            "/standup",
        );
        assert!(placed);
        assert_eq!(drafts.draft().get_untracked(), "Yesterday: shipped actions\nToday: polish UI");
        assert!(drafts.undo().get_untracked().is_some());
        assert!(drafts.undo_plugin_draft());
        assert_eq!(drafts.draft().get_untracked(), "/standup");
        assert!(drafts.undo().get_untracked().is_none(), "only one Undo is offered");

        // 2. Action appends as a new paragraph when text already exists.
        drafts.draft().set("Check this:".into());
        let placed = drafts.receive_plugin_draft(
            &w1,
            "Explain this:\n\nlet x = 1;".into(),
            DraftPlace::Append,
            "Explain this".into(),
            "Check this:",
        );
        assert!(placed);
        assert_eq!(drafts.draft().get_untracked(), "Check this:\n\nExplain this:\n\nlet x = 1;");
        assert!(drafts.undo_plugin_draft());
        assert_eq!(drafts.draft().get_untracked(), "Check this:");

        // 3. Typing meanwhile does NOT overwrite; offers a tappable line instead.
        drafts.draft().set("I started typing something else".into());
        let placed = drafts.receive_plugin_draft(
            &w1,
            "Late draft".into(),
            DraftPlace::Append,
            "Explain this".into(),
            "Check this:",
        );
        assert!(!placed);
        assert_eq!(drafts.draft().get_untracked(), "I started typing something else");
        assert_eq!(drafts.offered().get_untracked().as_ref().map(|o| o.text.as_str()), Some("Late draft"));
        assert!(drafts.accept_offered_draft());
        assert_eq!(drafts.draft().get_untracked(), "I started typing something else\n\nLate draft");
        assert!(drafts.offered().get_untracked().is_none());
        assert!(drafts.undo_plugin_draft());
        assert_eq!(drafts.draft().get_untracked(), "I started typing something else");

        // 4. Draft arriving after switching to another session goes to the originating session.
        drafts.speak_to(w2.clone());
        drafts.draft().set("Unrelated work in w2".into());
        let placed = drafts.receive_plugin_draft(
            &w1,
            "Returned for w1".into(),
            DraftPlace::Append,
            "Summarize".into(),
            "I started typing something else",
        );
        assert!(placed);
        assert_eq!(drafts.draft().get_untracked(), "Unrelated work in w2", "w2 stays untouched");
        drafts.speak_to(w1.clone());
        assert_eq!(drafts.draft().get_untracked(), "I started typing something else\n\nReturned for w1");
        assert!(drafts.undo().get_untracked().is_some(), "Undo followed the off-screen session");
    }
}
