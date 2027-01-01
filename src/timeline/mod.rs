mod clock;
pub(crate) mod drafts;
pub(crate) mod naming;

pub(crate) use clock::HostClock;

use crate::i18n::{said, said_changes, tr_args, tr_args_string, tr_string};
use std::{collections::BTreeMap, sync::Arc};

use icebow_client::{By, Step};
use icebow_proto::{
    CiState, CompactMode, CompactionStatus, CompactionTrigger, HandedFile, ICEBOW, Mention, PluginCardAction,
    PluginCardBlock, PluginCardTone, PrOffer, Quote, SessionId, SessionMove, SessionState, SessionSummary, StepDetail,
    StepKind, Task, TaskState, Todo, notice,
};
use nsh_core::prelude::SharedString;

pub(crate) fn live(task: &Task) -> bool {
    matches!(task.state, TaskState::Running | TaskState::Paused)
}

pub(crate) fn in_background(session: &SessionSummary) -> usize {
    session.tasks.iter().filter(|task| live(task)).count()
}

/// How the list shows a session: one whose turn ended and that offers the person something to say
/// yes or no to waits for them, as one that asks does, until they settle or archive it; one whose
/// agent left finite background jobs running (ignoring long-lived `monitor` and `daemon` watches,
/// matching `notice::has_background_jobs`) still works, as one Icebow is about to retry does; one
/// Icebow gave up retrying needs the person.
pub(crate) fn shown_state(session: &SessionSummary) -> SessionState {
    let put_away = session.settled || session.archived;
    match session.state {
        SessionState::Stopped if session.retrying() && !put_away => SessionState::Running,
        SessionState::Stopped if on_its_way(session) => SessionState::Running,
        SessionState::Stopped if session.gave_up() => SessionState::Waiting,
        SessionState::Done | SessionState::Stopped if offers(session) && !put_away => SessionState::Waiting,
        SessionState::Done | SessionState::Stopped if notice::has_background_jobs(session) => SessionState::Running,
        state => state,
    }
}

/// Whether a session was stopped to move to another computer, where it goes on.
pub(crate) fn on_its_way(session: &SessionSummary) -> bool {
    session.moving.as_ref().is_some_and(SessionMove::under_way)
}

/// Whether a session offers what waits on the person's yes or no: to watch the CI of its push, to
/// open a pull request for its branch, or what the watch on its pull request found, such as checks
/// to fix or a merge to confirm.
fn offers(session: &SessionSummary) -> bool {
    let pushed = session.ci.as_ref().is_some_and(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered));
    let watched = session.pr_watch.as_ref().and_then(|watch| watch.pending_offer.as_ref());
    pushed || watched.is_some_and(|offer| !matches!(offer, PrOffer::Unknown))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub text: SharedString,
    pub about: Vec<Quote>,
    pub from: Option<SharedString>,
    pub pictures: Vec<SentPicture>,
    /// The files and folders sent with it that are not pictures: shown by their names.
    pub files: Vec<SentFile>,
    pub mentions: Vec<Mention>,
    pub at: u64,
    pub back: Option<Back>,
    /// True while this user message is still optimistic (uploading attachments or awaiting host
    /// confirmation), driving its entrance and sending animations.
    pub sending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Back {
    pub said: u64,
    pub fork: bool,
    pub rewind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Going {
    /// A picture a step looked at, among those of its stretch, opened in the preview layer.
    Picture {
        all: Vec<Viewed>,
        at: usize,
    },
    Fork {
        before: Option<u64>,
        words: Option<SharedString>,
    },
    /// Back to a message, with the files too for `files`.
    Rewind {
        to: u64,
        files: bool,
    },
    Edit(u64, SharedString),
    Canvas {
        producer: SharedString,
        id: SharedString,
    },
    File(SharedString),
    PluginCardAction {
        plugin: SharedString,
        card_id: SharedString,
        action_id: SharedString,
        open_canvas: SharedString,
        /// What the card's fields hold, `null` for a card that has none.
        payload: serde_json::Value,
    },
    Compact {
        instructions: Option<SharedString>,
        mode: CompactMode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fork {
    Before(u64),
    Latest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub text: SharedString,
    pub reply: Option<Reply>,
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self { text: text.into(), reply: None }
    }
}

impl From<&str> for Answer {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub whole: SharedString,
    pub at: u64,
    pub fork: Option<Fork>,
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
    pub name: SharedString,
    pub address: SharedString,
    /// The step that looked at it, by its id.
    pub of: Option<SharedString>,
    /// The person's own attachment, looked at again: shown on its step, never among the pictures
    /// the work shows.
    pub own: bool,
}

/// A picture a step looked at, shown in the preview layer alongside the others of its stretch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Viewed {
    pub name: SharedString,
    pub address: SharedString,
}

/// Loading or upload state of a picture sent with a user message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PictureLoad {
    /// Local file preview on the sending device while uploading (`uploading == true`) or
    /// awaiting the host's `Update::Attached` URL (`uploading == false`).
    Uploading { local: SharedString, uploading: bool },
    /// Picture is known to be attached, awaiting its `Update::Attached` URL from the host.
    Pending,
    /// Resolved URL ready to display and open in the picture viewer.
    Ready(SharedString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SentPicture {
    pub name: SharedString,
    pub load: PictureLoad,
}

impl SentPicture {
    pub(crate) fn ready_address(&self) -> Option<&SharedString> {
        match &self.load {
            PictureLoad::Ready(address) => Some(address),
            PictureLoad::Uploading { .. } | PictureLoad::Pending => None,
        }
    }
}

/// A non-picture file or folder sent with a user message, in its confirmed, uploading, or
/// pending-metadata state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SentFile {
    Ready(HandedFile),
    Uploading { name: SharedString, bytes: Option<u64>, is_dir: bool, uploading: bool },
    Pending { name: Option<SharedString> },
}

/// Local attachment metadata captured on submit so the optimistic Turn 1 bubble reserves the
/// exact attachment slots immediately before upload and `Update::Attached` complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalAttachment {
    pub name: SharedString,
    pub local_path: SharedString,
    pub bytes: Option<u64>,
    pub is_dir: bool,
    pub is_picture: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingFirstAttachments {
    pub items: Vec<LocalAttachment>,
    pub uploading: bool,
}

/// Whether a session's steps show pictures kept beside it: a picture of its own, or one its
/// agent's words show.
pub(crate) fn shows_pictures(steps: &[Step]) -> bool {
    steps.iter().any(|step| match step.by {
        By::Picture => true,
        By::Answer | By::AgentSaid => icebow_proto::shows_kept_pictures(&step.text),
        _ => false,
    })
}

pub(crate) fn is_picture(name: &str) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    matches!(ending.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic")
}

pub(crate) fn is_video(name: &str) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    matches!(ending.as_str(), "mov" | "mp4" | "m4v" | "webm" | "mkv" | "avi")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Attached {
    pub from: String,
    pub files: Vec<HandedFile>,
}

fn shows_as_picture(file: &HandedFile) -> bool {
    file.place.is_empty() && is_picture(&file.name)
}

/// What a message sent, as its bubble shows it: its pictures (resolved once this device knows
/// where it loads them, or pending placeholders beforehand so the bubble never shifts down), and
/// its other files and folders.
fn sent<'a>(
    attached: Option<&Attached>,
    files: impl IntoIterator<Item = &'a HandedFile>,
) -> (Vec<SentPicture>, Vec<SentFile>) {
    let (pictures, others): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| shows_as_picture(file));
    let pictures = pictures
        .into_iter()
        .map(|file| {
            let load = match attached {
                Some(attached) => PictureLoad::Ready(icebow_client::address(&attached.from, file).into()),
                None => PictureLoad::Pending,
            };
            SentPicture { name: file.name.clone().into(), load }
        })
        .collect();
    let others = others.into_iter().cloned().map(SentFile::Ready).collect();
    (pictures, others)
}

fn parse_first_attached_moment(steps: &[Step], expected: usize) -> Option<Vec<SharedString>> {
    if expected == 0 {
        return None;
    }
    let first_turn_end = steps.iter().position(|step| step.by == By::Person).unwrap_or(steps.len());
    let listed = steps[..first_turn_end]
        .iter()
        .find_map(|step| (step.by == By::Moment).then(|| step.text.strip_prefix("Attached ")).flatten())?
        .trim();
    if listed.is_empty() {
        return None;
    }
    if expected == 1 {
        return Some(vec![SharedString::from(listed.to_owned())]);
    }
    let (head, last) = listed.rsplit_once(" and ")?;
    let mut names: Vec<SharedString> = head
        .split(", ")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| SharedString::from(name.to_owned()))
        .collect();
    let last = last.trim();
    if !last.is_empty() {
        names.push(SharedString::from(last.to_owned()));
    }
    (names.len() == expected).then_some(names)
}

pub(crate) fn local_attachment_slots(items: &[LocalAttachment], uploading: bool) -> (Vec<SentPicture>, Vec<SentFile>) {
    let mut pictures = Vec::new();
    let mut files = Vec::new();
    for item in items {
        if item.is_picture && !item.is_dir {
            pictures.push(SentPicture {
                name: item.name.clone(),
                load: PictureLoad::Uploading { local: item.local_path.clone(), uploading },
            });
        } else {
            files.push(SentFile::Uploading {
                name: item.name.clone(),
                bytes: item.bytes,
                is_dir: item.is_dir,
                uploading,
            });
        }
    }
    (pictures, files)
}

fn pending_first_slots(
    pending: Option<&PendingFirstAttachments>,
    attached_count: u32,
    steps: &[Step],
) -> (Vec<SentPicture>, Vec<SentFile>) {
    if let Some(pending) = pending {
        return local_attachment_slots(&pending.items, pending.uploading);
    }
    let later_files: usize = steps.iter().filter(|step| step.by == By::Person).map(|step| step.files.len()).sum();
    let remaining = (attached_count as usize).saturating_sub(later_files);
    if remaining == 0 {
        return (Vec::new(), Vec::new());
    }
    if let Some(names) = parse_first_attached_moment(steps, remaining) {
        let mut pictures = Vec::new();
        let mut files = Vec::new();
        for name in names {
            if is_picture(&name) {
                pictures.push(SentPicture { name, load: PictureLoad::Pending });
            } else {
                files.push(SentFile::Pending { name: Some(name) });
            }
        }
        return (pictures, files);
    }
    let pictures = (0..remaining.min(4))
        .map(|_| SentPicture { name: SharedString::default(), load: PictureLoad::Pending })
        .collect();
    (pictures, Vec::new())
}

/// Where the picture this device loads from `address`, served from `from`, is kept beside its
/// session, as words point at it: the way back from [`icebow_client::address`].
pub(crate) fn kept_at(from: &str, address: &str) -> Option<String> {
    HandedFile::from_words(&format!("icebow:{}", address.strip_prefix(from)?)).map(|file| file.in_words())
}

/// Where this device loads the picture kept beside a session, served from `from`, that `address`,
/// from words, points at.
pub(crate) fn loads_at(from: &str, address: &str) -> Option<String> {
    HandedFile::from_words(address).map(|file| icebow_client::address(from, &file))
}

impl Attached {
    fn pictures<'a>(&self, files: impl IntoIterator<Item = &'a HandedFile>) -> Vec<Picture> {
        files
            .into_iter()
            .filter(|file| shows_as_picture(file))
            .map(|file| Picture {
                name: file.name.clone().into(),
                address: icebow_client::address(&self.from, file).into(),
                of: None,
                own: !file.at.starts_with("shown"),
            })
            .collect()
    }

    /// The agent's words with each picture they show from beside the session pointed at where
    /// this device loads it.
    fn shown_in(&self, text: &str) -> String {
        icebow_proto::change_pictures(text, |address| self.loads(address))
    }

    /// Where this device loads the picture kept beside the session that `address`, from words,
    /// points at.
    fn loads(&self, address: &str) -> Option<String> {
        loads_at(&self.from, address)
    }

    /// The files sent with the first message: multiset difference `self.files \ later_person_files`
    /// so attaching the same filename on Turn 1 and Turn 2 keeps one copy on Turn 1.
    fn first<'a>(&'a self, steps: &'a [Step]) -> impl Iterator<Item = &'a HandedFile> {
        let mut later: Vec<&HandedFile> =
            steps.iter().filter(|step| step.by == By::Person).flat_map(|step| step.files.iter()).collect();
        let mut kept = Vec::new();
        for file in &self.files {
            if let Some(pos) = later.iter().position(|other| *other == file) {
                later.swap_remove(pos);
            } else {
                kept.push(file);
            }
        }
        kept.into_iter()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Step {
        text: SharedString,
        times: u32,
        detail: Option<Arc<StepDetail>>,
    },
    Moment {
        text: SharedString,
        detail: Option<Arc<StepDetail>>,
    },
    Note(SharedString),
    Picture(Picture),
    Todos(Vec<Todo>),
    /// A plan the agent put to the person to approve, kept in the conversation.
    Proposal(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stands {
    Live,
    Done,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Work {
    pub entries: Vec<Entry>,
    pub from_ms: u64,
    pub to_ms: u64,
    pub stands: Stands,
    pub busy: Option<SharedString>,
    /// When it began to be `busy` with that, if its host says.
    pub busy_since_ms: Option<u64>,
    /// Whether this stretch stays open by default (e.g. split mid-turn by a new message or
    /// holding still-running async subagents).
    pub keep_open: bool,
    /// Whether `StepStatus::Running` async subagent steps in this stretch are still live.
    pub subagents_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visual {
    pub title: SharedString,
    pub svg: SharedString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CanvasCard {
    pub producer: SharedString,
    pub id: SharedString,
    pub title: SharedString,
    pub rev: u64,
}

/// What the person has put into the fields of one session's plugin cards, by plugin, card and
/// field. Kept apart from the views: a card that updates, or a session left and come back to, loses
/// none of it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct CardInputs(BTreeMap<String, BTreeMap<String, BTreeMap<String, serde_json::Value>>>);

impl CardInputs {
    pub(crate) fn typed(&self, plugin: &str, card: &str, field: &str) -> Option<serde_json::Value> {
        self.0.get(plugin)?.get(card)?.get(field).cloned()
    }

    pub(crate) fn fill(&mut self, plugin: &str, card: &str, field: &str, value: serde_json::Value) {
        let card = self.0.entry(plugin.to_owned()).or_default().entry(card.to_owned()).or_default();
        card.insert(field.to_owned(), value);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PluginCardData {
    pub plugin: SharedString,
    pub card_id: SharedString,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub body: SharedString,
    pub blocks: Vec<PluginCardBlock>,
    pub tone: PluginCardTone,
    pub actions: Vec<PluginCardAction>,
}

impl PluginCardData {
    /// The card in the person's language when it is Icebow's own, of a change of settings.
    pub(crate) fn said(mut self) -> Self {
        if self.plugin != ICEBOW {
            return self;
        }
        self.title = said(&self.title);
        for action in &mut self.actions {
            action.label = said(&action.label).to_string();
        }
        for block in &mut self.blocks {
            let PluginCardBlock::List { items } = block else { continue };
            for item in items {
                item.subtitle = said_changes(&item.subtitle).to_string();
            }
        }
        self
    }
}

impl Visual {
    pub(crate) fn proportion(&self) -> Option<f32> {
        let at = self.svg.find("viewBox=")?;
        let rest = &self.svg[at + "viewBox=".len()..];
        let quote = rest.chars().next().filter(|quote| *quote == '"' || *quote == '\'')?;
        let rest = &rest[1..];
        let numbers: Vec<f32> = rest[..rest.find(quote)?]
            .split(|letter: char| letter.is_whitespace() || letter == ',')
            .filter_map(|number| number.parse().ok())
            .collect();
        let (wide, tall) = (*numbers.get(2)?, *numbers.get(3)?);
        (wide > 0.0 && tall > 0.0).then_some(wide / tall)
    }
}

/// Identifies an expandable step across timeline updates so its open/closed state survives
/// switching sessions or live steps moving from `going()` into `shown()`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum StepKey {
    Id(SharedString),
    At(usize, usize),
    /// Separate expansion key for the bottom live "Waiting on …" row when its underlying
    /// running step is already rendered in `lines()`.
    WaitingId(SharedString),
    WaitingAt(usize, usize),
}

impl StepKey {
    pub(crate) fn for_waiting(self) -> Self {
        match self {
            Self::Id(id) | Self::WaitingId(id) => Self::WaitingId(id),
            Self::At(work, entry) | Self::WaitingAt(work, entry) => Self::WaitingAt(work, entry),
        }
    }
}

/// The stretches of a conversation's work the person opened to their steps or folded, by their
/// place in it, and the individual steps whose details they expanded. One the person left alone
/// shows its steps while its work goes on, and folds once it is over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Folds {
    works: Vec<(usize, bool)>,
    steps: Vec<StepKey>,
}

impl Folds {
    /// Whether the stretch at `at` shows its steps, `live` while its work goes on.
    pub(crate) fn open(&self, at: usize, live: bool) -> bool {
        self.works.iter().find(|(kept, _)| *kept == at).map_or(live, |(_, open)| *open)
    }

    /// Folds the stretch at `at`, `live` while its work goes on, if it shows its steps, or opens it.
    pub(crate) fn turn(&mut self, at: usize, live: bool) {
        let open = !self.open(at, live);
        self.works.retain(|(kept, _)| *kept != at);
        self.works.push((at, open));
    }

    /// Whether the individual step `key` is currently expanded.
    pub(crate) fn step_open(&self, key: &StepKey) -> bool {
        self.steps.iter().any(|kept| kept == key)
    }

    /// Toggles the expanded state of an individual step `key`.
    pub(crate) fn turn_step(&mut self, key: StepKey) {
        if let Some(at) = self.steps.iter().position(|kept| kept == &key) {
            self.steps.remove(at);
        } else {
            self.steps.push(key);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoleCard {
    pub handle: SharedString,
    pub label: SharedString,
    pub agent: SharedString,
    pub child: SessionId,
    pub asked: SharedString,
    pub host: Option<icebow_proto::HostId>,
    pub computer: Option<SharedString>,
    /// True while `Call::Consult` is in flight and has not yet been acknowledged by the host.
    pub sending: bool,
    /// Access level requested while `sending` (once bound, live `RoleCardStatus` supplies access).
    pub read_only: bool,
    /// Client wall-clock timestamp (`unix_ms`) when this optimistic card entered transit.
    pub sending_since_ms: Option<u64>,
}

/// A child session started from this session via `start_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpawnedCard {
    pub child: SessionId,
    pub computer: SharedString,
    pub here: bool,
    pub agent: SharedString,
    pub model: SharedString,
    pub effort: SharedString,
    pub swapped_from: SharedString,
    pub asked: SharedString,
}

/// A context compaction divider rendered in the session timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompactionCard {
    pub id: SharedString,
    pub label: SharedString,
    pub status: CompactionStatus,
    pub trigger: CompactionTrigger,
    pub before_tokens: Option<u64>,
    pub after_tokens: Option<u64>,
    pub summary: SharedString,
    pub error: Option<SharedString>,
    /// When it began, while its turn is live and it is still under way.
    pub going_since_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    Said(Said),
    Work(Work),
    Answer(Answer),
    Visual(Visual),
    Canvas(CanvasCard),
    PluginCard(PluginCardData),
    Role(RoleCard),
    Spawned(SpawnedCard),
    Compacted(CompactionCard),
    /// It moved to the computer of this name.
    Moved(SharedString),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Now {
    pub live: bool,
    pub waiting: bool,
    pub stopped: bool,
    pub has_live_tasks: bool,
    pub begun_ms: u64,
    pub since_ms: u64,
    pub saying: Option<String>,
    pub busy: Option<String>,
    /// When it began to be `busy` with that, if its host says.
    pub busy_since_ms: Option<u64>,
    pub attached: Option<Attached>,
    pub pending_first: Option<PendingFirstAttachments>,
    pub attached_count: u32,
    pub idle: bool,
    pub forks: bool,
    /// The name of the computer it is on.
    pub computer: SharedString,
}

impl Work {
    pub(crate) fn default_open(&self) -> bool {
        self.stands == Stands::Live || self.keep_open
    }

    pub(crate) fn has_running_subagent(&self) -> bool {
        self.entries.iter().any(|entry| {
            matches!(
                entry,
                Entry::Step { detail: Some(detail), .. }
                    if detail.subagent.is_some() && detail.status == icebow_proto::StepStatus::Running
            )
        })
    }

    pub(crate) fn steps(&self) -> u32 {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::Step { times, .. } => *times,
                Entry::Moment { .. } => 1,
                Entry::Note(_) | Entry::Picture(_) | Entry::Todos(_) | Entry::Proposal(_) => 0,
            })
            .sum()
    }

    pub(crate) fn doing(&self) -> Option<SharedString> {
        if self.stands != Stands::Live {
            return None;
        }
        if let Some(busy) = self.busy.as_deref() {
            if self.waiting_step().is_some() && !busy.trim_start().starts_with("Waiting ") {
                return Some(tr_args("app.step.waiting_on_what", &[("what", &said(busy.trim()))]));
            }
            return Some(said(busy));
        }
        self.going().or_else(|| self.going_todos())
    }

    pub(crate) fn doing_is_todo(&self) -> bool {
        self.stands == Stands::Live && self.busy.is_none() && self.going().is_none() && self.going_todos().is_some()
    }

    fn going_todos(&self) -> Option<SharedString> {
        let items = self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Todos(items) => Some(items.as_slice()),
            _ => None,
        })?;
        let mut going =
            items.iter().filter(|item| item.state == icebow_proto::TodoState::Going && !item.text.trim().is_empty());
        let first = going.next()?;
        let rest = going.count();
        if rest == 0 {
            Some(first.text.clone().into())
        } else {
            Some(tr_args("app.step.count_in_progress_task", &[("count", &(rest + 1)), ("task", &first.text)]))
        }
    }

    fn waiting_step(&self) -> Option<(usize, &Arc<StepDetail>)> {
        if self.stands != Stands::Live {
            return None;
        }
        let busy = self.busy.as_deref()?.trim();
        if busy.is_empty() {
            return None;
        }
        self.entries.iter().enumerate().rev().find_map(|(at, entry)| {
            let Entry::Step { text, detail: Some(detail), .. } = entry else {
                return None;
            };
            if detail.status != icebow_proto::StepStatus::Running {
                return None;
            }
            matches_waiting_busy(busy, text, detail).then_some((at, detail))
        })
    }

    pub(crate) fn doing_detail(&self) -> Option<(usize, Arc<StepDetail>)> {
        if self.stands != Stands::Live {
            return None;
        }
        if self.busy.is_some() {
            return self.waiting_step().map(|(at, detail)| (at, Arc::clone(detail)));
        }
        let at = self.entries.len().checked_sub(1)?;
        match self.entries.get(at)? {
            Entry::Step { detail: Some(detail), .. } => Some((at, Arc::clone(detail))),
            _ => None,
        }
    }

    /// How long it has been at what it is [`doing`](Self::doing), by `now_ms`: the time of the step
    /// that names, not of the whole stretch.
    pub(crate) fn doing_took_ms(&self, now_ms: u64) -> Option<u64> {
        if self.stands != Stands::Live {
            return None;
        }
        let of_step = self.doing_detail().and_then(|(_, detail)| detail.took_ms(now_ms));
        of_step.or_else(|| self.busy_since_ms.map(|since| now_ms.saturating_sub(since)))
    }

    fn going(&self) -> Option<SharedString> {
        if self.stands != Stands::Live || self.busy.is_some() {
            return None;
        }
        match self.entries.last()? {
            Entry::Step { text, times: 1, .. } => Some(said(text)),
            Entry::Step { text, times, .. } => Some(format!("{} \u{00d7}{times}", said(text)).into()),
            Entry::Moment { .. } | Entry::Note(_) | Entry::Picture(_) | Entry::Todos(_) | Entry::Proposal(_) => None,
        }
    }

    pub(crate) fn shown(&self, open: bool) -> Vec<(usize, Entry)> {
        let going = usize::from(self.going().is_some());
        let behind = &self.entries[..self.entries.len() - going];
        let live = self.stands == Stands::Live;
        let kept = |entry: &Entry| match entry {
            Entry::Todos(_) => !live,
            Entry::Note(_) | Entry::Picture(_) | Entry::Proposal(_) => true,
            Entry::Step { .. } | Entry::Moment { .. } => open,
        };
        behind.iter().enumerate().filter(|(_, entry)| kept(entry)).map(|(at, entry)| (at, entry.clone())).collect()
    }
}

fn matches_waiting_busy(busy: &str, text: &str, detail: &StepDetail) -> bool {
    let step_text = text.trim();
    if !step_text.is_empty() && busy == step_text {
        return true;
    }
    let Some(rest) = busy.strip_prefix("Waiting for ") else {
        return false;
    };
    if rest.contains(", held by ") {
        return false;
    }
    let is_command_step =
        detail.command.is_some() || detail.kind == Some(StepKind::Command) || step_text.starts_with("Run ");
    if !is_command_step {
        return false;
    }
    let step_target = step_text.strip_prefix("Run ").unwrap_or(step_text).trim();
    if let Some(target) = rest.strip_suffix(" to finish").map(str::trim).filter(|t| !t.is_empty()) {
        if !step_target.is_empty() && (step_target == target || step_target.starts_with(target)) {
            return true;
        }
        if let Some(cmd) = detail.command.as_deref() {
            let cmd_line: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
            if !cmd_line.is_empty() && (cmd_line == target || cmd_line.starts_with(target)) {
                return true;
            }
        }
        return false;
    }
    if let Some(prefix) = rest.strip_suffix('\u{2026}').map(str::trim).filter(|p| !p.is_empty()) {
        if !step_target.is_empty() && step_target.starts_with(prefix) {
            return true;
        }
        if let Some(cmd) = detail.command.as_deref() {
            let cmd_line: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
            if !cmd_line.is_empty() && cmd_line.starts_with(prefix) {
                return true;
            }
        }
    }
    false
}

/// What Glance's tile of a session shows of its work, read from the end of its steps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Glimpse {
    /// The step its turn is on, while it works.
    pub doing: Option<SharedString>,
    /// Semantic kind inferred from the active step's structured detail (when not overridden by a
    /// live `busy` string), so Glance tiles render the same step icon as the session timeline.
    pub doing_kind: Option<StepKind>,
    /// The last thing its agent said, as one plain line.
    pub said: Option<SharedString>,
    /// The to-dos of its last turn done, and all of them, when it keeps a list.
    pub todos: Option<(usize, usize)>,
    /// The steps its last turn took.
    pub steps: u32,
}

fn is_guardian_review_detail(text: &str, detail: &StepDetail) -> bool {
    if detail.id.starts_with("guardian_assessment") {
        return true;
    }
    let trimmed = text.trim();
    trimmed.eq_ignore_ascii_case("Guardian Review")
        || trimmed
            .strip_prefix("Guardian Review")
            .or_else(|| trimmed.strip_prefix("Guardian review"))
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' ') || rest.starts_with('\u{2026}'))
}

fn infer_doing_kind(text: &str, detail: &StepDetail) -> Option<StepKind> {
    if let Some(kind) = detail.kind
        && kind != StepKind::Other
    {
        if kind == StepKind::Think && is_guardian_review_detail(text, detail) {
            return Some(StepKind::Guardian);
        }
        return Some(kind);
    }
    if detail.id.starts_with("guardian_assessment") {
        return Some(StepKind::Guardian);
    }
    if detail.subagent.is_some() {
        return Some(StepKind::Subagent);
    }
    if detail.file.is_some() {
        let first = text.split_whitespace().next().unwrap_or_default();
        return Some(match first {
            "Edit" | "Edited" | "Write" | "Wrote" | "Append" | "Create" | "Created" | "Update" | "Updated"
            | "Delete" | "Deleted" | "Move" | "Moved" | "Patch" => StepKind::Edit,
            "Search" | "Find" | "Grep" | "Glob" | "List" => StepKind::Search,
            _ => StepKind::Read,
        });
    }
    if detail.command.is_some() || detail.exit_code.is_some() || detail.computer.is_some() {
        return Some(StepKind::Command);
    }
    None
}

/// The glimpse of a session from its `steps`: while its turn is `live`, the step it is on is what
/// its agent says it is `busy` with, else its last step while nothing came after it.
pub(crate) fn glimpse(steps: &[Step], live: bool, busy: Option<&str>) -> Glimpse {
    let turn = steps.iter().rposition(|step| step.by == By::Person).map_or(steps, |at| &steps[at + 1..]);
    let (doing, doing_kind) = if live {
        if let Some(busy) = busy {
            (Some(said(busy)), None)
        } else {
            // Asking an agent beside it adds that agent's card, which is no step of this one's.
            match turn.iter().rev().find(|step| step.by != By::Role) {
                Some(step) if step.by == By::Agent => {
                    let kind = step.detail.as_ref().and_then(|d| infer_doing_kind(&step.text, d));
                    (Some(said(&step.text)), kind)
                }
                _ => (None, None),
            }
        }
    } else {
        (None, None)
    };
    let said = steps
        .iter()
        .rev()
        .filter(|step| matches!(step.by, By::AgentSaid | By::Answer))
        .map(|step| plain(&step.text))
        .find(|said| !said.is_empty());
    let todos = turn.iter().rev().find(|step| step.by == By::Todos).map(|step| {
        let done = step.todos.iter().filter(|todo| todo.state == icebow_proto::TodoState::Done).count();
        (done, step.todos.len())
    });
    let is_work =
        |step: &&Step| matches!(step.by, By::Agent | By::Moment | By::Compacted) && moved_from(step).is_none();
    let steps = turn.iter().filter(is_work).count();
    Glimpse {
        doing,
        doing_kind,
        said: said.map(Into::into),
        todos: todos.filter(|(_, all)| *all > 0),
        steps: u32::try_from(steps).unwrap_or(u32::MAX),
    }
}

/// The to-dos pinned over the Line. While a `live` turn goes on, its own list, or, until it
/// writes one, the list of the turn before when that one ended with some of it left, as when an
/// agent stopped at its quota and the person said to go on. Between turns, the last list while
/// some of it is left to do.
pub(crate) fn pinned_todos(steps: &[Step], live: bool) -> Vec<Todo> {
    let last = |steps: &[Step]| steps.iter().rev().find(|step| step.by == By::Todos).map(|step| step.todos.clone());
    let left = |todos: Vec<Todo>| {
        if todos
            .iter()
            .any(|todo| !matches!(todo.state, icebow_proto::TodoState::Done | icebow_proto::TodoState::Skipped))
        {
            todos
        } else {
            Vec::new()
        }
    };
    if !live {
        return left(last(steps).unwrap_or_default());
    }
    let answered = |steps: &[Step]| steps.iter().rposition(|step| step.by == By::Answer);
    let Some(ended) = answered(steps) else { return last(steps).unwrap_or_default() };
    if let Some(now) = last(&steps[ended + 1..]) {
        return now;
    }
    let before = &steps[..ended];
    left(last(answered(before).map_or(before, |at| &before[at + 1..])).unwrap_or_default())
}

/// The computer `step` says its session came here from, when that is what it says.
pub(crate) fn moved_from(step: &Step) -> Option<&str> {
    (step.by == By::Moment).then(|| step.text.strip_prefix("Moved here from ")).flatten()
}

/// An agent's words as one plain line: without code fences, headings, bullets, bold and code marks.
fn plain(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|line| !line.starts_with("```")).map(|line| {
        let line = line.trim_start_matches('#').trim_start();
        line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line)
    });
    let joined = lines.collect::<Vec<_>>().join(" ").replace("**", "").replace('`', "");
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn ago(now_ms: f64, then_ms: u64) -> String {
    let minutes = ((now_ms - then_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => tr_string("app.time.just_now"),
        1..=59 => tr_args_string("app.time.minutes_ago", &[("n", &minutes)]),
        60..=1439 => tr_args_string("app.time.hours_ago", &[("n", &(minutes / 60))]),
        _ => tr_args_string("app.time.days_ago", &[("n", &(minutes / 1440))]),
    }
}

/// The time since `then_ms` in its largest whole unit, as a list's rows show it: `now`, `12m`,
/// `3h`, `2d`.
pub(crate) fn brief(now_ms: f64, then_ms: u64) -> String {
    let minutes = ((now_ms - then_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => tr_string("app.time.now"),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// How long one step took. Most take no time worth counting, which `0s` would tell wrongly.
pub(crate) fn step_lasted(ms: u64) -> String {
    if ms < 1000 { "<1s".to_owned() } else { lasted(ms) }
}

pub(crate) fn lasted(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

/// How long until `at_ms` arrives, formatted concisely for reset countdowns: `now`, `<1m`, `42m`,
/// `2h 14m`, `4d 6h`.
pub(crate) fn resets_in(now_ms: f64, at_ms: u64) -> String {
    let left_ms = (at_ms as f64) - now_ms;
    if left_ms <= 0.0 {
        return tr_string("app.time.now");
    }
    let total_secs = (left_ms / 1000.0).ceil() as u64;
    if total_secs < 60 {
        return "<1m".to_owned();
    }
    let total_mins = total_secs / 60;
    if total_mins < 60 {
        return format!("{total_mins}m");
    }
    let total_hours = total_mins / 60;
    let rem_mins = total_mins % 60;
    if total_hours < 24 {
        return if rem_mins == 0 { format!("{total_hours}h") } else { format!("{total_hours}h {rem_mins}m") };
    }
    let days = total_hours / 24;
    let rem_hours = total_hours % 24;
    if rem_hours == 0 { format!("{days}d") } else { format!("{days}d {rem_hours}h") }
}

struct Building {
    blocks: Vec<Block>,
    work: Vec<Entry>,
    from_ms: u64,
    last_ms: u64,
}

impl Building {
    fn close(&mut self, at: u64, stands: Stands) {
        if self.work.is_empty() {
            return;
        }
        let entries = std::mem::take(&mut self.work);
        self.blocks.push(Block::Work(Work {
            entries,
            from_ms: self.from_ms,
            to_ms: at,
            stands,
            busy: None,
            busy_since_ms: None,
            keep_open: false,
            subagents_live: false,
        }));
    }

    fn mark(&mut self, at: u64) {
        if at > 0 {
            self.from_ms = at;
            self.last_ms = at;
        }
    }

    fn todos(&mut self, items: &[Todo]) {
        if items.is_empty() {
            self.work.retain(|entry| !matches!(entry, Entry::Todos(_)));
            return;
        }
        let before = self.work.iter_mut().find(|entry| matches!(entry, Entry::Todos(_)));
        match before {
            Some(entry) => *entry = Entry::Todos(items.to_vec()),
            None => self.work.push(Entry::Todos(items.to_vec())),
        }
    }

    fn mention(&mut self, sessions: &[Mention]) {
        let said = self.blocks.iter_mut().rev().find_map(|block| match block {
            Block::Said(said) => Some(said),
            _ => None,
        });
        if let Some(said) = said {
            said.mentions.extend_from_slice(sessions);
        }
    }

    fn step(&mut self, text: &str, detail: Option<&StepDetail>) {
        let collapsible_plain = |d: Option<&StepDetail>| {
            d.is_none_or(|d| {
                d.id.is_empty()
                    && d.status == icebow_proto::StepStatus::Done
                    && d.computer.is_none()
                    && !d.is_expandable()
                    && d.file.is_none()
                    && d.subagent.is_none()
            })
        };
        let collapsible_tool = |d: Option<&StepDetail>| {
            d.is_some_and(|d| {
                d.status == icebow_proto::StepStatus::Done
                    && d.tool.is_some()
                    && d.computer.is_none()
                    && d.command.is_none()
                    && d.exit_code.is_none()
                    && d.file.is_none()
                    && d.subagent.is_none()
                    && d.prompt.is_none()
            })
        };
        if let Some(Entry::Step { text: before, times, detail: prev }) = self.work.last_mut()
            && before == text
            && prev.as_deref().and_then(|d| d.kind) == detail.and_then(|d| d.kind)
        {
            if collapsible_plain(detail) && collapsible_plain(prev.as_deref()) {
                *times += 1;
                return;
            }
            if collapsible_tool(detail)
                && collapsible_tool(prev.as_deref())
                && let (Some(prev_arc), Some(next_d)) = (prev.as_mut(), detail)
                && prev_arc.tool == next_d.tool
            {
                *times += 1;
                let prev_d = Arc::make_mut(prev_arc);
                if let (Some(from), Some(took), Some(more)) = (prev_d.started_ms, prev_d.took_ms(0), next_d.took_ms(0))
                {
                    prev_d.finished_ms = Some(from + took + more);
                }
                prev_d.output = next_d.output.clone();
                prev_d.cut = next_d.cut;
                return;
            }
        }
        self.work.push(Entry::Step { text: text.to_owned().into(), times: 1, detail: detail.cloned().map(Arc::new) });
    }
}

const FENCE: &str = "```svg";
const MOST_DRAWN: usize = 256 * 1024;

fn drawable(svg: &str) -> bool {
    let begins = svg.starts_with("<svg") || (svg.starts_with("<?xml") && svg.contains("<svg"));
    begins && svg.ends_with("</svg>") && svg.len() <= MOST_DRAWN && !svg.to_lowercase().contains("<script")
}

fn drawn_at(text: &str) -> Option<(usize, &str, usize)> {
    let mut from = 0;
    while let Some(found) = text[from..].find(FENCE) {
        let at = from + found;
        from = at + FENCE.len();
        let opens = at == 0 || text[..at].ends_with('\n');
        let line = text[from..].find('\n')?;
        if !opens || !text[from..from + line].trim().is_empty() {
            continue;
        }
        let body = from + line + 1;
        let close = text[body..].find("\n```")?;
        let svg = text[body..body + close].trim();
        let after = body + close + "\n```".len();
        let after = text[after..].find('\n').map_or(text.len(), |line| after + line + 1);
        if drawable(svg) {
            return Some((at, svg, after));
        }
    }
    None
}

fn answered(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some((at, svg, after)) = drawn_at(rest) {
        let before = rest[..at].trim();
        if !before.is_empty() {
            blocks.push(Block::Answer(before.to_owned().into()));
        }
        blocks.push(Block::Visual(Visual { title: SharedString::default(), svg: svg.to_owned().into() }));
        rest = &rest[after..];
    }
    let rest = rest.trim();
    if !rest.is_empty() || blocks.is_empty() {
        blocks.push(Block::Answer(rest.to_owned().into()));
    }
    blocks
}

#[derive(Clone, PartialEq, Eq)]
struct CachedTurnPrefix {
    first: Option<Said>,
    begun_ms: u64,
    idle: bool,
    attached_count: u32,
    attached_hash: u64,
    split_at: usize,
    first_seq: u64,
    last_seq: u64,
    /// Exact copy of the cached prefix steps so cache reuse is verified by full structural
    /// equality (catching equal-length text/output mutations and plugin-card action changes).
    prefix_steps: Vec<Step>,
    blocks: Vec<Block>,
    work: Vec<Entry>,
    from_ms: u64,
    last_ms: u64,
}

#[inline]
fn fx_mix(h: &mut u64, v: u64) {
    *h = (h.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
}

#[inline]
fn fx_bytes(h: &mut u64, bytes: &[u8]) {
    fx_mix(h, bytes.len() as u64);
    let (chunks, rem) = bytes.as_chunks::<8>();
    for &chunk in chunks {
        fx_mix(h, u64::from_ne_bytes(chunk));
    }
    if !rem.is_empty() {
        let mut tail = 0_u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= (b as u64) << (i * 8);
        }
        fx_mix(h, tail);
    }
}

fn hash_attached(attached: Option<&Attached>) -> u64 {
    let mut h = 0_u64;
    if let Some(a) = attached {
        fx_mix(&mut h, 1);
        fx_bytes(&mut h, a.from.as_bytes());
        fx_mix(&mut h, a.files.len() as u64);
        for file in &a.files {
            fx_bytes(&mut h, file.at.as_bytes());
            fx_mix(&mut h, file.bytes);
            fx_bytes(&mut h, file.name.as_bytes());
        }
    }
    h
}

/// Maximum distinct sessions retained in `TURN_PREFIX_CACHE`. Each session occupies at most one
/// slot (extended or replaced in place as steps append/mutate), preventing unbounded deep copies
/// of large tool outputs across streaming appends while still keeping Main + Stage panes warm.
const MAX_PREFIX_CACHE_ENTRIES: usize = 4;

std::thread_local! {
    #[cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]
    static TURN_PREFIX_CACHE: std::cell::RefCell<std::collections::VecDeque<CachedTurnPrefix>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[cfg(test)]
pub(super) fn turn_prefix_cache_len() -> usize {
    TURN_PREFIX_CACHE.with(|cache| cache.borrow().len())
}

#[cfg(test)]
pub(super) fn clear_turn_prefix_cache() {
    TURN_PREFIX_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn matches_session_slot(entry: &CachedTurnPrefix, prefix_slice: &[Step], begun_ms: u64, first: &Option<Said>) -> bool {
    entry.begun_ms == begun_ms && entry.first == *first && entry.prefix_steps.first() == prefix_slice.first()
}

pub(crate) fn build(steps: &[Step], now: Now, first: Option<Said>) -> Vec<Block> {
    let attached = now.attached.as_ref();
    let first =
        first.map(|first| attach_first_said(first, attached, now.pending_first.as_ref(), now.attached_count, steps));
    // Cache every step before the live tail step so streaming ticks that only mutate or append the
    // final step reuse all prior completed turns and all prior Work entries (via Arc<StepDetail>).
    let split_at = steps.len().saturating_sub(1);
    let can_cache_prefix = split_at >= 8 && now.pending_first.is_none();

    let mut built = if can_cache_prefix {
        let attached_hash = hash_attached(attached);
        let prefix_slice = &steps[..split_at];
        let first_seq = prefix_slice[0].seq;
        let last_seq = prefix_slice[split_at - 1].seq;
        let cached = TURN_PREFIX_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            // 1. Exact prefix hit: reuse cached blocks/work directly and touch LRU order.
            if let Some(pos) = cache.iter().rposition(|c| {
                c.split_at == split_at
                    && c.first_seq == first_seq
                    && c.last_seq == last_seq
                    && c.begun_ms == now.begun_ms
                    && c.idle == now.idle
                    && c.attached_count == now.attached_count
                    && c.attached_hash == attached_hash
                    && c.first == first
                    && c.prefix_steps.as_slice() == prefix_slice
            }) {
                let entry = cache.remove(pos)?;
                let result = (entry.blocks.clone(), entry.work.clone(), entry.from_ms, entry.last_ms);
                cache.push_back(entry);
                return Some(result);
            }
            // 2. Incremental prefix extension: extend this session's single cached slot IN PLACE
            //    by pushing only the newly settled prefix step(s), avoiding cloning all prior steps
            //    and never accumulating multiple historical snapshots for the same session.
            if let Some(pos) = cache.iter().rposition(|c| {
                c.split_at < split_at
                    && c.first_seq == first_seq
                    && c.begun_ms == now.begun_ms
                    && c.idle == now.idle
                    && c.attached_count == now.attached_count
                    && c.attached_hash == attached_hash
                    && c.first == first
                    && prefix_slice.get(..c.split_at) == Some(c.prefix_steps.as_slice())
            }) {
                let mut entry = cache.remove(pos)?;
                let mut extended =
                    Building { blocks: entry.blocks, work: entry.work, from_ms: entry.from_ms, last_ms: entry.last_ms };
                let added = &prefix_slice[entry.split_at..];
                for step in added {
                    record_step(&mut extended, step, attached, now.idle);
                }
                entry.prefix_steps.extend_from_slice(added);
                entry.split_at = split_at;
                entry.last_seq = last_seq;
                entry.blocks = extended.blocks.clone();
                entry.work = extended.work.clone();
                entry.from_ms = extended.from_ms;
                entry.last_ms = extended.last_ms;
                cache.push_back(entry);
                return Some((extended.blocks, extended.work, extended.from_ms, extended.last_ms));
            }
            None
        });
        if let Some((blocks, work, from_ms, last_ms)) = cached {
            Building { blocks, work, from_ms, last_ms }
        } else {
            let mut prefix = Building {
                blocks: first.clone().map(Block::Said).into_iter().collect(),
                work: Vec::new(),
                from_ms: 0,
                last_ms: 0,
            };
            prefix.mark(now.begun_ms);
            for step in prefix_slice {
                record_step(&mut prefix, step, attached, now.idle);
            }
            let entry = CachedTurnPrefix {
                first: first.clone(),
                begun_ms: now.begun_ms,
                idle: now.idle,
                attached_count: now.attached_count,
                attached_hash,
                split_at,
                first_seq,
                last_seq,
                prefix_steps: prefix_slice.to_vec(),
                blocks: prefix.blocks.clone(),
                work: prefix.work.clone(),
                from_ms: prefix.from_ms,
                last_ms: prefix.last_ms,
            };
            TURN_PREFIX_CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                // Replace any existing slot for this same session in place so rewinds or in-place
                // prefix mutations never multiply entries for one session.
                if let Some(pos) =
                    cache.iter().rposition(|c| matches_session_slot(c, prefix_slice, now.begun_ms, &first))
                {
                    cache.remove(pos);
                } else if cache.len() >= MAX_PREFIX_CACHE_ENTRIES {
                    cache.pop_front();
                }
                cache.push_back(entry);
            });
            prefix
        }
    } else {
        let mut fresh =
            Building { blocks: first.map(Block::Said).into_iter().collect(), work: Vec::new(), from_ms: 0, last_ms: 0 };
        fresh.mark(now.begun_ms);
        fresh
    };

    let tail = if can_cache_prefix { &steps[split_at..] } else { steps };
    for step in tail {
        record_step(&mut built, step, attached, now.idle);
    }
    finish_building(&mut built, now);
    built.blocks
}

fn attach_first_said(
    first: Said,
    attached: Option<&Attached>,
    pending_first: Option<&PendingFirstAttachments>,
    attached_count: u32,
    steps: &[Step],
) -> Said {
    let (pictures, files) = match attached {
        Some(attached) => sent(Some(attached), attached.first(steps)),
        None => pending_first_slots(pending_first, attached_count, steps),
    };
    Said { pictures, files, ..first }
}

fn person_said_block(step: &Step, attached: Option<&Attached>, idle: bool) -> Block {
    let loads = |address: &str| attached.and_then(|a| a.loads(address));
    let about = step.about.iter().map(|quote| quote.picture_at(loads)).collect();
    let from = step.from.clone().map(Into::into);
    let (pictures, files) = sent(attached, &step.files);
    let back = step.point.as_ref().map(|point| Back { said: step.seq, fork: point.fork, rewind: point.rewind && idle });
    let text = step.text.clone().into();
    Block::Said(Said { text, about, from, pictures, files, mentions: Vec::new(), at: step.at, back, sending: false })
}

fn record_step(built: &mut Building, step: &Step, attached: Option<&Attached>, idle: bool) {
    let shown = |text: &str| attached.map_or_else(|| text.to_owned(), |a| a.shown_in(text));
    if step.at > 0 {
        built.last_ms = step.at;
    }
    match step.by {
        By::Person => {
            built.close(step.at, Stands::Done);
            built.blocks.push(person_said_block(step, attached, idle));
            built.mark(step.at);
        }
        By::Answer => {
            built.close(step.at, Stands::Done);
            let mut blocks = answered(&shown(&step.text));
            let last = blocks.iter_mut().rev().find_map(|block| match block {
                Block::Answer(answer) => Some(answer),
                _ => None,
            });
            if let Some(last) = last {
                last.reply = Some(Reply { whole: step.text.clone().into(), at: step.at, fork: None, turn: step.turn });
            }
            built.blocks.extend(blocks);
            built.mark(step.at);
        }
        By::Visual => {
            built.close(step.at, Stands::Done);
            let svg = step.drawn.clone().unwrap_or_default().into();
            built.blocks.push(Block::Visual(Visual { title: step.text.clone().into(), svg }));
            built.mark(step.at);
        }
        By::Canvas => {
            built.close(step.at, Stands::Done);
            if let Some(canvas) = &step.canvas {
                built.blocks.push(Block::Canvas(CanvasCard {
                    producer: canvas.producer.clone().into(),
                    id: canvas.id.clone().into(),
                    title: step.text.clone().into(),
                    rev: canvas.rev,
                }));
            }
            built.mark(step.at);
        }
        By::PluginCard => {
            built.close(step.at, Stands::Done);
            if let Some(card) = &step.plugin_card {
                let next = PluginCardData {
                    plugin: card.plugin.clone().into(),
                    card_id: card.card_id.clone().into(),
                    title: step.text.clone().into(),
                    subtitle: card.subtitle.clone().into(),
                    body: card.body.clone().into(),
                    blocks: card.blocks.clone(),
                    tone: card.tone,
                    actions: card.actions.clone(),
                };
                if !card.card_id.is_empty()
                    && let Some(existing) =
                        built.blocks.iter_mut().rev().take_while(|block| !matches!(block, Block::Said(_))).find_map(
                            |block| match block {
                                Block::PluginCard(existing)
                                    if existing.plugin.as_ref() == card.plugin
                                        && existing.card_id.as_ref() == card.card_id =>
                                {
                                    Some(existing)
                                }
                                _ => None,
                            },
                        )
                {
                    *existing = next;
                } else {
                    built.blocks.push(Block::PluginCard(next));
                }
            }
            built.mark(step.at);
        }
        By::Role => {
            built.close(step.at, Stands::Done);
            if let Some(role) = &step.role {
                built.blocks.push(Block::Role(RoleCard {
                    handle: role.handle.clone().into(),
                    label: role.label.clone().into(),
                    agent: role.agent.clone().into(),
                    child: role.child.clone(),
                    asked: step.text.clone().into(),
                    host: role.host.clone(),
                    computer: role.computer.clone().map(SharedString::from),
                    sending: false,
                    read_only: true,
                    sending_since_ms: None,
                }));
            }
            built.mark(step.at);
        }
        By::Spawned => {
            built.close(step.at, Stands::Done);
            if let Some(spawned) = &step.spawned {
                built.blocks.push(Block::Spawned(SpawnedCard {
                    child: spawned.child.clone(),
                    computer: spawned.computer.clone().into(),
                    here: spawned.here,
                    agent: spawned.agent.clone().into(),
                    model: spawned.model.clone().into(),
                    effort: spawned.effort.clone().into(),
                    swapped_from: spawned.swapped_from.clone().into(),
                    asked: step.text.clone().into(),
                }));
            }
            built.mark(step.at);
        }
        By::CompletionReview { .. } => {}
        By::Agent => built.step(&step.text, step.detail.as_ref()),
        By::Moment => match moved_from(step) {
            Some(from) => {
                built.close(step.at, Stands::Done);
                built.blocks.push(Block::Moved(from.to_owned().into()));
                built.mark(step.at);
            }
            None => {
                built
                    .work
                    .push(Entry::Moment { text: step.text.clone().into(), detail: step.detail.clone().map(Arc::new) });
            }
        },
        By::Compacted => {
            built.close(step.at, Stands::Done);
            let card = match &step.compacted {
                Some(info) => CompactionCard {
                    id: info.id.clone().into(),
                    label: step.text.clone().into(),
                    status: info.status,
                    trigger: info.trigger,
                    before_tokens: info.before_tokens,
                    after_tokens: info.after_tokens,
                    summary: info.summary.clone().into(),
                    error: info.error.clone().map(Into::into),
                    going_since_ms: None,
                },
                None => CompactionCard { label: step.text.clone().into(), ..CompactionCard::default() },
            };
            built.blocks.push(Block::Compacted(card));
            built.mark(step.at);
        }
        By::Mentions => built.mention(&step.mentions),
        By::Todos => built.todos(&step.todos),
        By::Picture => {
            let named = step.detail.as_ref().map(|d| SharedString::from(d.id.clone()));
            for mut picture in attached.map(|a| a.pictures(&step.files)).unwrap_or_default() {
                picture.of.clone_from(&named);
                built.work.push(Entry::Picture(picture));
            }
        }
        By::AgentSaid => built.work.push(Entry::Note(shown(&step.text).into())),
        By::Proposal => built.work.push(Entry::Proposal(step.text.clone().into())),
    }
}

fn finish_building(built: &mut Building, now: Now) {
    let forks_latest = now.forks && now.idle;
    let (live, waiting, stopped, has_live_tasks) = (now.live, now.waiting, now.stopped, now.has_live_tasks);
    if live {
        if let Some(saying) = now.saying.filter(|saying| !saying.trim().is_empty()) {
            built.work.push(Entry::Note(saying.into()));
        }
        let entries = std::mem::take(&mut built.work);
        let earliest_active_ms = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Step { detail: Some(d), .. } | Entry::Moment { detail: Some(d), .. }
                    if d.status == icebow_proto::StepStatus::Running =>
                {
                    d.started_ms.filter(|&ms| ms > 0)
                }
                _ => None,
            })
            .chain(now.busy_since_ms.filter(|&ms| ms > 0))
            .min();
        let base_from_ms = if built.from_ms > 0 { built.from_ms.max(now.since_ms) } else { now.since_ms };
        let from_ms = match (base_from_ms > 0, earliest_active_ms) {
            (true, Some(earliest)) => base_from_ms.min(earliest),
            (false, Some(earliest)) => earliest,
            _ => base_from_ms,
        };
        let mut busy = now.busy;
        // The divider of a compaction under way says so and for how long, so the work after it
        // shows only once it has something else to show.
        let compacting = match built.blocks.last_mut() {
            Some(Block::Compacted(card)) if card.status == CompactionStatus::InProgress => {
                card.going_since_ms = (from_ms > 0).then_some(from_ms);
                busy.take_if(|busy| *busy == card.label.as_str());
                true
            }
            _ => false,
        };
        if !compacting || !entries.is_empty() {
            built.blocks.push(Block::Work(Work {
                entries,
                from_ms,
                to_ms: 0,
                stands: Stands::Live,
                busy: busy.map(Into::into),
                busy_since_ms: now.busy_since_ms,
                keep_open: true,
                subagents_live: true,
            }));
        }
    } else {
        let stands = if stopped { Stands::Stopped } else { Stands::Done };
        let at = built.last_ms;
        built.close(at, stands);
    }
    aim_work(&mut built.blocks, live, waiting, stopped, has_live_tasks);
    aim_forks(&mut built.blocks, forks_latest);
    aim_moves(&mut built.blocks, now.computer);
}

fn aim_work(blocks: &mut [Block], live: bool, waiting: bool, stopped: bool, has_live_tasks: bool) {
    let mut seen_answer = false;
    for block in blocks.iter_mut().rev() {
        match block {
            Block::Answer(_) => seen_answer = true,
            Block::Work(work) => {
                let in_active_turn = !seen_answer && (live || waiting);
                work.subagents_live = in_active_turn || (!stopped && has_live_tasks);
                work.keep_open = work.stands == Stands::Live
                    || in_active_turn
                    || (work.subagents_live && work.has_running_subagent());
            }
            Block::Said(_)
            | Block::Visual(_)
            | Block::Canvas(_)
            | Block::PluginCard(_)
            | Block::Role(_)
            | Block::Spawned(_)
            | Block::Compacted(_)
            | Block::Moved(_) => {}
        }
    }
}

/// Each move is told by where it came from: it went to where the next one came from, and the last
/// to the `computer` it is on.
fn aim_moves(blocks: &mut [Block], computer: SharedString) {
    let mut to = computer;
    for block in blocks.iter_mut().rev() {
        if let Block::Moved(told) = block {
            std::mem::swap(told, &mut to);
        }
    }
}

fn aim_forks(blocks: &mut [Block], latest: bool) {
    let mut next = latest.then_some(Fork::Latest);
    for block in blocks.iter_mut().rev() {
        match block {
            Block::Said(said) => next = said.back.filter(|back| back.fork).map(|back| Fork::Before(back.said)),
            Block::Answer(Answer { reply: Some(reply), .. }) => reply.fork = next,
            Block::Answer(_)
            | Block::Work(_)
            | Block::Visual(_)
            | Block::Canvas(_)
            | Block::PluginCard(_)
            | Block::Role(_)
            | Block::Spawned(_)
            | Block::Compacted(_)
            | Block::Moved(_) => {}
        }
    }
}

#[cfg(test)]
mod tests;
