pub(crate) mod naming;

use icebow_client::{By, Step};
use icebow_proto::{
    CiState, CompactMode, CompactionStatus, CompactionTrigger, HandedFile, Mention, PluginCardAction, PluginCardTone,
    PrOffer, Quote, SessionId, SessionState, SessionSummary, StepDetail, StepKind, Task, TaskState, Todo,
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
/// agent left something running in the background still works, as one Icebow is about to retry
/// does; one Icebow gave up retrying needs the person.
pub(crate) fn shown_state(session: &SessionSummary) -> SessionState {
    let put_away = session.settled || session.archived;
    match session.state {
        SessionState::Stopped if session.retrying() && !put_away => SessionState::Running,
        SessionState::Stopped if session.gave_up() => SessionState::Waiting,
        SessionState::Done | SessionState::Stopped if offers(session) && !put_away => SessionState::Waiting,
        SessionState::Done | SessionState::Stopped if in_background(session) > 0 => SessionState::Running,
        state => state,
    }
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Back {
    pub said: u64,
    pub fork: bool,
    pub rewind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Going {
    Fork { before: Option<u64>, words: Option<SharedString> },
    Rewind(u64),
    Edit(u64, SharedString),
    Canvas { producer: SharedString, id: SharedString },
    File(SharedString),
    PluginCardAction { plugin: SharedString, card_id: SharedString, action_id: SharedString, open_canvas: SharedString },
    Compact { instructions: Option<SharedString>, mode: CompactMode },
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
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

fn pending_first_slots(
    pending: Option<&PendingFirstAttachments>,
    attached_count: u32,
    steps: &[Step],
) -> (Vec<SentPicture>, Vec<SentFile>) {
    if let Some(pending) = pending {
        let mut pictures = Vec::new();
        let mut files = Vec::new();
        for item in &pending.items {
            if item.is_picture && !item.is_dir {
                pictures.push(SentPicture {
                    name: item.name.clone(),
                    load: PictureLoad::Uploading { local: item.local_path.clone(), uploading: pending.uploading },
                });
            } else {
                files.push(SentFile::Uploading {
                    name: item.name.clone(),
                    bytes: item.bytes,
                    is_dir: item.is_dir,
                    uploading: pending.uploading,
                });
            }
        }
        return (pictures, files);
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

    /// The files sent with the first message: those attached that no later message sent.
    fn first<'a>(&'a self, steps: &'a [Step]) -> impl Iterator<Item = &'a HandedFile> {
        let later = |file: &HandedFile| steps.iter().any(|step| step.by == By::Person && step.files.contains(file));
        self.files.iter().filter(move |file| !later(file))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Step {
        text: SharedString,
        times: u32,
        detail: Option<StepDetail>,
    },
    Moment {
        text: SharedString,
        detail: Option<StepDetail>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PluginCardData {
    pub plugin: SharedString,
    pub card_id: SharedString,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub body: SharedString,
    pub tone: PluginCardTone,
    pub actions: Vec<PluginCardAction>,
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
        (wide > 0.0 && tall > 0.0).then(|| wide / tall)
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
    pub attached: Option<Attached>,
    pub pending_first: Option<PendingFirstAttachments>,
    pub attached_count: u32,
    pub idle: bool,
    pub forks: bool,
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
                return Some(format!("Waiting on {}", busy.trim()).into());
            }
            return Some(busy.to_owned().into());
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
            Some(format!("{} in progress \u{00b7} {}", rest + 1, first.text).into())
        }
    }

    fn waiting_step(&self) -> Option<(usize, &StepDetail)> {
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

    pub(crate) fn doing_detail(&self) -> Option<(usize, StepDetail)> {
        if self.stands != Stands::Live {
            return None;
        }
        if self.busy.is_some() {
            return self.waiting_step().map(|(at, detail)| (at, detail.clone()));
        }
        let at = self.entries.len().checked_sub(1)?;
        match self.entries.get(at)? {
            Entry::Step { detail: Some(detail), .. } => Some((at, detail.clone())),
            _ => None,
        }
    }

    fn going(&self) -> Option<SharedString> {
        if self.stands != Stands::Live || self.busy.is_some() {
            return None;
        }
        match self.entries.last()? {
            Entry::Step { text, times: 1, .. } => Some(text.clone()),
            Entry::Step { text, times, .. } => Some(format!("{text} \u{00d7}{times}").into()),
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
            (Some(busy.to_owned().into()), None)
        } else {
            match turn.last() {
                Some(step) if step.by == By::Agent => {
                    let kind = step.detail.as_ref().and_then(|d| infer_doing_kind(&step.text, d));
                    (Some(step.text.clone().into()), kind)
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
    let steps = turn.iter().filter(|step| matches!(step.by, By::Agent | By::Moment | By::Compacted)).count();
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
        0 => "Just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

/// The time since `then_ms` in its largest whole unit, as a list's rows show it: `now`, `12m`,
/// `3h`, `2d`.
pub(crate) fn brief(now_ms: f64, then_ms: u64) -> String {
    let minutes = ((now_ms - then_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => "now".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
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
        return "now".to_owned();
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
        let collapsible = |d: Option<&StepDetail>| {
            d.is_none_or(|d| {
                d.id.is_empty()
                    && d.status == icebow_proto::StepStatus::Done
                    && d.computer.is_none()
                    && !d.is_expandable()
                    && d.file.is_none()
                    && d.subagent.is_none()
            })
        };
        if collapsible(detail)
            && let Some(Entry::Step { text: before, times, detail: prev }) = self.work.last_mut()
            && collapsible(prev.as_ref())
            && before == text
            && prev.as_ref().and_then(|d| d.kind) == detail.and_then(|d| d.kind)
        {
            *times += 1;
            return;
        }
        self.work.push(Entry::Step { text: text.to_owned().into(), times: 1, detail: detail.cloned() });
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

pub(crate) fn build(steps: &[Step], now: Now, first: Option<Said>) -> Vec<Block> {
    let attached = now.attached.as_ref();
    let first =
        first.map(|first| attach_first_said(first, attached, now.pending_first.as_ref(), now.attached_count, steps));
    let mut built =
        Building { blocks: first.map(Block::Said).into_iter().collect(), work: Vec::new(), from_ms: 0, last_ms: 0 };
    built.mark(now.begun_ms);
    for step in steps {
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
    Block::Said(Said { text, about, from, pictures, files, mentions: Vec::new(), at: step.at, back })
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
                last.reply = Some(Reply { whole: step.text.clone().into(), at: step.at, fork: None });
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
                built.blocks.push(Block::PluginCard(PluginCardData {
                    plugin: card.plugin.clone().into(),
                    card_id: card.card_id.clone().into(),
                    title: step.text.clone().into(),
                    subtitle: card.subtitle.clone().into(),
                    body: card.body.clone().into(),
                    tone: card.tone,
                    actions: card.actions.clone(),
                }));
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
        By::Moment => built.work.push(Entry::Moment { text: step.text.clone().into(), detail: step.detail.clone() }),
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
                },
                None => CompactionCard { label: step.text.clone().into(), ..CompactionCard::default() },
            };
            built.blocks.push(Block::Compacted(card));
            built.mark(step.at);
        }
        By::Mentions => built.mention(&step.mentions),
        By::Todos => built.todos(&step.todos),
        By::Picture => {
            let shown = attached.map(|a| a.pictures(&step.files)).unwrap_or_default();
            built.work.extend(shown.into_iter().map(Entry::Picture));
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
        let from_ms = if built.from_ms > 0 { built.from_ms.max(now.since_ms) } else { now.since_ms };
        let entries = std::mem::take(&mut built.work);
        built.blocks.push(Block::Work(Work {
            entries,
            from_ms,
            to_ms: 0,
            stands: Stands::Live,
            busy: now.busy.map(Into::into),
            keep_open: true,
            subagents_live: true,
        }));
    } else {
        let stands = if stopped { Stands::Stopped } else { Stands::Done };
        let at = built.last_ms;
        built.close(at, stands);
    }
    aim_work(&mut built.blocks, live, waiting, stopped, has_live_tasks);
    aim_forks(&mut built.blocks, forks_latest);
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
            | Block::Compacted(_) => {}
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
            | Block::Compacted(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::TodoState;

    use super::*;

    fn step(by: By, text: &str, at: u64) -> Step {
        Step {
            text: text.into(),
            by,
            about: Vec::new(),
            from: None,
            drawn: None,
            canvas: None,
            plugin_card: None,
            role: None,
            spawned: None,
            compacted: None,
            detail: None,
            files: Vec::new(),
            mentions: Vec::new(),
            todos: Vec::new(),
            at,
            seq: 0,
            point: None,
        }
    }

    #[test]
    fn a_time_reads_as_how_long_ago() {
        let now = 1_000_000_000.0;
        let before = |minutes: f64| (now - minutes * 60_000.0) as u64;
        assert_eq!(ago(now, before(0.5)), "Just now");
        assert_eq!(ago(now, before(1.0)), "1 min ago");
        assert_eq!(ago(now, before(59.9)), "59 min ago");
        assert_eq!(ago(now, before(60.0)), "1 h ago");
        assert_eq!(ago(now, before(23.0 * 60.0 + 59.0)), "23 h ago");
        assert_eq!(ago(now, before(24.0 * 60.0)), "1 d ago");
        assert_eq!(ago(now, before(9.0 * 24.0 * 60.0)), "9 d ago");
    }

    #[test]
    fn a_glimpse_says_the_step_a_turn_is_on_what_was_said_last_and_how_far_its_to_dos_are() {
        let todo = |text: &str, state| Todo { text: text.into(), state };
        let listed = Step {
            todos: vec![todo("Read", TodoState::Done), todo("Fix", TodoState::Done), todo("Test", TodoState::Going)],
            ..step(By::Todos, "", 0)
        };
        let steps = [
            step(By::Person, "Fix the tides", 0),
            step(By::Agent, "Read tides.csv", 0),
            step(By::Answer, "The **Tuesday** times were off.", 0),
            step(By::Person, "Now test it", 0),
            listed,
            step(By::Agent, "Edit tides.csv", 0),
            step(By::AgentSaid, "Fixed `tue`; running\n\n- the tests", 0),
            step(By::Moment, "Compacted", 0),
            step(By::Agent, "cargo test", 0),
        ];
        let live = glimpse(&steps, true, None);
        assert_eq!(live.doing.as_deref(), Some("cargo test"));
        assert_eq!(live.said.as_deref(), Some("Fixed tue; running the tests"));
        assert_eq!(live.todos, Some((2, 3)));
        assert_eq!(live.steps, 3, "the steps of the last turn only");
        let busy = glimpse(&steps, true, Some("Drawing\u{2026}"));
        assert_eq!(busy.doing.as_deref(), Some("Drawing\u{2026}"), "what the agent says it is busy with comes first");
        assert_eq!(glimpse(&steps, false, Some("Drawing")).doing, None, "an ended turn is on no step");
        let talking = glimpse(&steps[..7], true, None);
        assert_eq!(talking.doing, None, "a turn whose agent spoke after its last step is on none");
        let first = glimpse(&steps[..3], false, None);
        assert_eq!(first.said.as_deref(), Some("The Tuesday times were off."));
        assert_eq!(first.todos, None, "a turn with no list has no to-dos");
        assert_eq!(glimpse(&[], true, None), Glimpse::default());

        let tool_step = Step {
            detail: Some(StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() }),
            ..step(By::Agent, "Read Docs from NSH", 0)
        };
        let with_kind = glimpse(&[tool_step], true, None);
        assert_eq!(with_kind.doing.as_deref(), Some("Read Docs from NSH"));
        assert_eq!(with_kind.doing_kind, Some(StepKind::Tool));
        let busy_override = glimpse(
            &[Step {
                detail: Some(StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() }),
                ..step(By::Agent, "Read Docs", 0)
            }],
            true,
            Some("Thinking\u{2026}"),
        );
        assert_eq!(busy_override.doing_kind, None, "busy override clears previous step's structured kind");
        let legacy_guardian = glimpse(
            &[Step {
                detail: Some(StepDetail {
                    id: "guardian_assessment:7f93".into(),
                    kind: Some(StepKind::Think),
                    ..StepDetail::default()
                }),
                ..step(By::Agent, "Guardian Review", 0)
            }],
            true,
            None,
        );
        assert_eq!(legacy_guardian.doing_kind, Some(StepKind::Guardian));
    }

    #[test]
    fn a_compacted_step_builds_a_dedicated_compaction_divider_block() {
        let info = icebow_client::CompactionRef {
            id: "c-1".into(),
            status: CompactionStatus::Completed,
            trigger: CompactionTrigger::Manual,
            before_tokens: Some(168_000),
            after_tokens: Some(31_000),
            summary: "Kept auth diff.".into(),
            error: None,
        };
        let steps = [
            step(By::Person, "First ask", 1_000),
            step(By::Answer, "First answer.", 2_000),
            Step { compacted: Some(info), ..step(By::Compacted, "Compacted \u{00b7} 168k \u{2192} 31k", 3_000) },
        ];
        let blocks = build(&steps, Now::default(), None);
        assert!(matches!(
            blocks.last(),
            Some(Block::Compacted(card))
                if card.label == "Compacted \u{00b7} 168k \u{2192} 31k"
                    && card.summary == "Kept auth diff."
                    && card.before_tokens == Some(168_000)
                    && card.after_tokens == Some(31_000)
        ));
    }

    #[test]
    fn a_turn_said_to_go_on_after_one_stopped_short_pins_the_list_it_left_until_it_writes_its_own() {
        let todo = |text: &str, state| Todo { text: text.into(), state };
        let list = |states: [TodoState; 2]| Step {
            todos: vec![todo("Find the cause", states[0]), todo("Fix it", states[1])],
            ..step(By::Todos, "", 0)
        };
        let stopped = [
            step(By::Person, "Fix the tides", 0),
            list([TodoState::Done, TodoState::Going]),
            step(By::Answer, "Quota reached.", 0),
            step(By::Person, "continue", 0),
        ];
        assert_eq!(pinned_todos(&stopped, true), list([TodoState::Done, TodoState::Going]).todos);
        let mut rewritten = stopped.to_vec();
        rewritten.push(list([TodoState::Done, TodoState::Done]));
        assert_eq!(pinned_todos(&rewritten, true), list([TodoState::Done, TodoState::Done]).todos);
        let mut finished = stopped.to_vec();
        finished[1] = list([TodoState::Done, TodoState::Done]);
        assert!(pinned_todos(&finished, true).is_empty(), "a list all done is not carried on");
        let mut older = stopped.to_vec();
        older.extend([step(By::Answer, "Done.", 0), step(By::Person, "Now docs", 0)]);
        assert!(pinned_todos(&older, true).is_empty(), "only the turn just before is carried on");
        assert_eq!(pinned_todos(&stopped[..3], false), list([TodoState::Done, TodoState::Going]).todos);
        assert!(pinned_todos(&finished[..3], false).is_empty());

        // A checklist with only Done + Skipped (cancelled) items unpins once the turn finishes.
        let mut with_skipped = stopped.to_vec();
        with_skipped[1] = list([TodoState::Done, TodoState::Skipped]);
        assert!(pinned_todos(&with_skipped[..3], false).is_empty());
        assert!(pinned_todos(&with_skipped, true).is_empty());

        // An explicit `plan_removed` (empty `By::Todos`) during a live turn clears the dock
        // instead of resurrecting the previous turn's unfinished to-dos.
        let mut cleared = stopped.to_vec();
        cleared.push(Step { todos: Vec::new(), ..step(By::Todos, "", 0) });
        assert!(pinned_todos(&cleared, true).is_empty());

        // An explicit `plan_removed` also drops the inline `Entry::Todos` card from the timeline.
        let blocks = build(
            &[
                step(By::Person, "Plan and clear", 1_000),
                list([TodoState::Done, TodoState::Going]),
                Step { todos: Vec::new(), ..step(By::Todos, "", 2_000) },
                step(By::Answer, "All set.", 3_000),
            ],
            Now::default(),
            None,
        );
        let has_todos_card = blocks.iter().any(|block| {
            matches!(block, Block::Work(work) if work.entries.iter().any(|entry| matches!(entry, Entry::Todos(_))))
        });
        assert!(!has_todos_card, "plan_removed must not leave an empty 0-of-0 to-dos card: {blocks:?}");
    }

    #[test]
    fn an_agents_words_read_as_one_plain_line() {
        assert_eq!(
            plain("## Done\n\nRan `cargo test`:\n\n```\nok\n```\n* all **green**"),
            "Done Ran cargo test: ok all green"
        );
        assert_eq!(plain("  \n "), "");
    }

    #[test]
    fn a_reply_forks_from_before_the_next_message_or_from_the_end_and_a_message_goes_back_only_once_still() {
        let point = Some(icebow_proto::Point { cursor: "before:1".into(), fork: true, rewind: true });
        let second = Step { seq: 4, point, ..step(By::Person, "Second", 20) };
        let steps = [step(By::Answer, "One", 10), second, step(By::Answer, "Two", 30)];
        let looks = |now: Now| {
            let blocks = build(&steps, now, first());
            let forks: Vec<Option<Fork>> = blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Answer(Answer { reply: Some(reply), .. }) => Some(reply.fork),
                    _ => None,
                })
                .collect();
            let backs: Vec<Option<Back>> = blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Said(said) => Some(said.back),
                    _ => None,
                })
                .collect();
            (forks, backs)
        };
        let (forks, backs) = looks(Now { idle: true, forks: true, ..Now::default() });
        assert_eq!(forks, [Some(Fork::Before(4)), Some(Fork::Latest)]);
        assert_eq!(backs, [None, Some(Back { said: 4, fork: true, rewind: true })]);
        let (forks, backs) = looks(Now { live: true, forks: true, ..Now::default() });
        assert_eq!(forks, [Some(Fork::Before(4)), None], "not from the end while it works");
        assert_eq!(backs[1], Some(Back { said: 4, fork: true, rewind: false }), "nor back while it works");
        let (forks, _) = looks(Now { idle: true, ..Now::default() });
        assert_eq!(forks[1], None, "an agent that cannot fork offers no fork from the end");
    }

    #[test]
    fn a_visual_keeps_the_proportion_its_view_box_gives() {
        let drawn = |svg: &str| Visual { title: "Flow".into(), svg: svg.to_owned().into() };
        assert_eq!(drawn(r#"<svg viewBox="0 0 640 320"></svg>"#).proportion(), Some(2.0));
        assert_eq!(drawn("<svg viewBox='0,0,300,300'></svg>").proportion(), Some(1.0));
        assert_eq!(drawn(r#"<svg width="10"></svg>"#).proportion(), None);
    }

    #[test]
    fn a_visual_drawn_in_a_turn_sits_between_the_work_before_and_after_it() {
        let visual = Step { drawn: Some("<svg></svg>".into()), ..step(By::Visual, "How it flows", 20) };
        let steps = [step(By::Agent, "Read main.rs", 10), visual, step(By::Agent, "Run tests", 30)];
        let blocks = build(&steps, Now::default(), first());
        let shapes: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                Block::Said(_) => "said",
                Block::Work(_) => "work",
                Block::Answer(_) => "answer",
                Block::Visual(_) => "visual",
                Block::Canvas(_) => "canvas",
                Block::PluginCard(_) => "plugin card",
                Block::Role(_) => "role",
                Block::Spawned(_) => "spawned",
                Block::Compacted(_) => "compacted",
            })
            .collect();
        assert_eq!(shapes, ["said", "work", "visual", "work"]);
    }

    #[test]
    fn an_svg_an_answer_writes_out_shows_as_a_picture_between_its_words() {
        let svg = "<svg viewBox=\"0 0 20 10\"><rect width=\"20\" height=\"10\"/></svg>";
        let text = format!("Here is the flow:\n\n```svg\n{svg}\n```\n\nIt starts on the phone.");
        let blocks = answered(&text);
        assert_eq!(
            blocks,
            [
                Block::Answer("Here is the flow:".into()),
                Block::Visual(Visual { title: SharedString::default(), svg: svg.into() }),
                Block::Answer("It starts on the phone.".into()),
            ]
        );
    }

    #[test]
    fn what_is_not_a_whole_safe_svg_stays_as_written() {
        let code = "```rust\nfn main() {}\n```";
        assert_eq!(answered(code), [Block::Answer(code.into())]);
        let scripted = "```svg\n<svg><script>alert(1)</script></svg>\n```";
        assert_eq!(answered(scripted), [Block::Answer(scripted.into())]);
        let unfinished = "```svg\n<svg viewBox=\"0 0 1 1\">\n```";
        assert_eq!(answered(unfinished), [Block::Answer(unfinished.into())]);
        let inline = "Use ```svg``` fences.";
        assert_eq!(answered(inline), [Block::Answer(inline.into())]);
    }

    fn first() -> Option<Said> {
        Some(Said { text: "Fix the tides".into(), ..Said::default() })
    }

    #[test]
    fn each_turn_is_what_was_said_its_work_folded_and_its_answer() {
        let steps = [
            step(By::Agent, "Read tides.csv", 2_000),
            step(By::AgentSaid, "The Tuesday time is wrong.", 3_000),
            step(By::Agent, "Edit tides.csv", 4_000),
            step(By::Answer, "Fixed Tuesday.", 65_000),
            step(By::Person, "Now Wednesday", 70_000),
            step(By::Agent, "Edit tides.csv", 71_000),
            step(By::Answer, "Added Wednesday.", 80_000),
        ];
        let blocks = build(&steps, Now { begun_ms: 1_000, ..Now::default() }, first());
        let kinds: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                Block::Said(_) => "said",
                Block::Work(_) => "work",
                Block::Answer(_) => "answer",
                Block::Visual(_) => "visual",
                Block::Canvas(_) => "canvas",
                Block::PluginCard(_) => "plugin card",
                Block::Role(_) => "role",
                Block::Spawned(_) => "spawned",
                Block::Compacted(_) => "compacted",
            })
            .collect();
        assert_eq!(kinds, ["said", "work", "answer", "said", "work", "answer"]);
        let Block::Work(work) = &blocks[1] else { panic!("work") };
        assert_eq!((work.steps(), work.stands, work.to_ms - work.from_ms), (2, Stands::Done, 64_000));
        assert_eq!(work.shown(false), [(1, Entry::Note("The Tuesday time is wrong.".into()))]);
        let Block::Work(second) = &blocks[4] else { panic!("work") };
        assert_eq!(second.to_ms - second.from_ms, 10_000);
    }

    #[test]
    fn a_step_done_again_and_again_is_one_line_that_counts() {
        let read = |at| step(By::Agent, "Read design-guides.md", at);
        let steps = [read(1), read(2), read(3), step(By::Agent, "Edit along.rs", 4), read(5)];
        let blocks = build(&steps, Now::default(), None);
        let Block::Work(work) = &blocks[0] else { panic!("work") };
        assert_eq!(work.entries.len(), 3);
        assert_eq!(work.entries[0], Entry::Step { text: "Read design-guides.md".into(), times: 3, detail: None });
        assert_eq!(work.steps(), 5);
    }

    #[test]
    fn a_running_turn_ends_in_live_work_that_thinks_until_it_does_something() {
        let now = |since_ms| Now { live: true, since_ms, begun_ms: 1_000, ..Now::default() };
        let blocks = build(&[], now(1_000), first());
        let Block::Work(thinking) = &blocks[1] else { panic!("live work") };
        assert_eq!((thinking.stands, thinking.doing(), thinking.from_ms), (Stands::Live, None, 1_000));
        let steps = [step(By::Agent, "Read tides.csv", 2_000), step(By::Agent, "Read tides.csv", 3_000)];
        let saying = Now { saying: Some("Looking at Tuesday".into()), ..now(1_000) };
        let blocks = build(&steps, saying, first());
        let Block::Work(live) = &blocks[1] else { panic!("live work") };
        assert_eq!(live.doing(), None, "the agent is writing");
        assert_eq!(live.shown(false), [(1, Entry::Note("Looking at Tuesday".into()))]);
        let blocks = build(&steps, now(1_000), first());
        let Block::Work(live) = &blocks[1] else { panic!("live work") };
        assert_eq!(live.doing().as_deref(), Some("Read tides.csv \u{00d7}2"));
        let drawing = Now { busy: Some("Drawing\u{2026}".into()), ..now(1_000) };
        let blocks = build(&steps, drawing, first());
        let Block::Work(live) = &blocks[1] else { panic!("live work") };
        assert_eq!(live.doing().as_deref(), Some("Drawing\u{2026}"));
        assert_eq!(live.shown(true), [(0, Entry::Step { text: "Read tides.csv".into(), times: 2, detail: None })]);
    }

    #[test]
    fn work_after_a_message_mid_turn_is_timed_from_that_message_and_work_cut_short_is_stopped() {
        let mut heads_up = step(By::Person, "Heads-up from w3", 30_000);
        heads_up.from = Some("\u{201c}Paste files\u{201d} on The Mac".into());
        let steps = [step(By::Agent, "Build", 5_000), heads_up, step(By::Agent, "Read message", 31_000)];
        let live = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, None);
        let Block::Said(said) = &live[1] else { panic!("said") };
        assert!(said.from.is_some());
        let Block::Work(after) = &live[2] else { panic!("work") };
        assert_eq!(after.from_ms, 30_000);
        let stopped = build(&steps, Now { stopped: true, begun_ms: 1_000, ..Now::default() }, None);
        let Block::Work(cut) = &stopped[2] else { panic!("work") };
        assert_eq!((cut.stands, cut.to_ms - cut.from_ms), (Stands::Stopped, 1_000));
    }

    fn entry(text: &str) -> Entry {
        Entry::Step { text: text.to_owned().into(), times: 1, detail: None }
    }

    fn note(text: &str) -> Entry {
        Entry::Note(text.to_owned().into())
    }

    #[test]
    fn work_left_alone_shows_its_steps_while_it_goes_on_and_folds_once_over_but_a_choice_stays() {
        let mut folds = Folds::default();
        assert!(folds.open(1, true), "working, its steps show");
        assert!(!folds.open(1, false), "once over, it folds");
        folds.turn(1, true);
        assert!(!folds.open(1, true) && !folds.open(1, false), "folded while it worked, it stays folded");
        folds.turn(3, false);
        assert!(folds.open(3, false), "opened once over, it stays open");
        folds.turn(3, false);
        assert!(!folds.open(3, false) && folds.open(5, true));
    }

    #[test]
    fn the_step_under_way_is_not_also_in_the_open_list() {
        let work = |entries: Vec<Entry>| Work {
            entries,
            from_ms: 0,
            to_ms: 0,
            stands: Stands::Live,
            busy: None,
            keep_open: true,
            subagents_live: true,
        };
        let running = work(vec![entry("Read"), note("Now the tests."), entry("Run the tests")]);
        assert_eq!(running.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
        let thinking = work(vec![entry("Read"), note("Now the tests.")]);
        assert_eq!(thinking.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
        let done = Work { stands: Stands::Done, ..running };
        assert_eq!(done.doing(), None);
        assert_eq!(done.shown(true).len(), 3, "a finished turn opens on every step it took");
    }

    #[test]
    fn what_the_agent_said_stays_in_sight_where_it_was_said_and_only_steps_fold() {
        let entries = vec![note("Resolved."), entry("Read"), note("Passes."), entry("Run")];
        for stands in [Stands::Live, Stands::Done, Stands::Stopped] {
            let work = Work {
                entries: entries.clone(),
                from_ms: 0,
                to_ms: 0,
                stands,
                busy: None,
                keep_open: stands == Stands::Live,
                subagents_live: stands == Stands::Live,
            };
            assert_eq!(work.shown(false), [(0, note("Resolved.")), (2, note("Passes."))], "{stands:?}");
        }
    }

    #[test]
    fn a_moment_like_an_attachment_is_a_step_taken_not_one_under_way() {
        let attached = step(By::Moment, "Attached tide.png", 2_000);
        let blocks = build(&[step(By::Agent, "Read tides.csv", 1_000), attached], live(), first());
        let Block::Work(work) = &blocks[1] else { panic!("live work") };
        assert_eq!(work.doing(), None, "the agent is thinking");
        assert_eq!(work.steps(), 2);
        assert_eq!(
            work.shown(true).last(),
            Some(&(1, Entry::Moment { text: "Attached tide.png".into(), detail: None }))
        );
    }

    #[test]
    fn live_work_falls_back_to_in_progress_todos_when_busy_and_last_step_are_absent() {
        let item = |text: &str, state| icebow_proto::Todo { text: text.to_owned(), state };
        let many = vec![
            item("Split src/desk/mod.rs", TodoState::Going),
            item("Split src/screens/github/mod.rs", TodoState::Going),
            item("Split src/screens/settings/mod.rs", TodoState::Waiting),
        ];
        let work = Work {
            entries: vec![Entry::Todos(many), note("Working in parallel.")],
            from_ms: 1_000,
            to_ms: 0,
            stands: Stands::Live,
            busy: None,
            keep_open: true,
            subagents_live: true,
        };
        assert_eq!(work.doing().as_deref(), Some("2 in progress \u{00b7} Split src/desk/mod.rs"));
        assert_eq!(work.shown(true).len(), 1, "active todos fallback does not hide the trailing note");
        let one =
            Work { entries: vec![Entry::Todos(vec![item("Split src/desk/mod.rs", TodoState::Going)])], ..work.clone() };
        assert_eq!(one.doing().as_deref(), Some("Split src/desk/mod.rs"));
        let done = Work { stands: Stands::Done, ..work };
        assert_eq!(done.doing(), None);
    }

    #[test]
    fn a_picture_the_agent_looked_at_stays_in_sight_once_its_address_is_known() {
        let shot = HandedFile { name: "gallery.png".into(), bytes: 1, at: "shown".into(), place: String::new() };
        let looked = Step { files: vec![shot], ..step(By::Picture, "gallery.png", 2_000) };
        let steps = [step(By::Agent, "Read gallery.png", 1_000), looked];
        let unknown = build(&steps, Now::default(), first());
        let Block::Work(work) = &unknown[1] else { panic!("work") };
        assert_eq!(work.entries.len(), 1, "no address yet, so nothing to show");
        let attached = Attached { from: "http://h/".into(), files: Vec::new() };
        let known = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
        let Block::Work(work) = &known[1] else { panic!("work") };
        let picture = Picture { name: "gallery.png".into(), address: "http://h/shown%2Fgallery.png".into() };
        assert_eq!(work.shown(false), [(1, Entry::Picture(picture))]);
        assert_eq!(work.steps(), 1);
    }

    #[test]
    fn a_quoted_picture_is_loaded_from_where_the_host_keeps_it() {
        let from = "http://h/";
        let address = "http://h/shown%2Fthe%20chip.png";
        assert_eq!(kept_at(from, address).as_deref(), Some("icebow:shown/the%20chip.png"));
        assert_eq!(kept_at(from, "https://example.com/chip.png"), None);
        let quote = Quote { reply: "Why red?".into(), ..Quote::picture("The chip", "icebow:shown/the%20chip.png") };
        let said = Step { about: vec![quote, Quote::from("at 02:14")], ..step(By::Person, "", 1_000) };
        let attached = Attached { from: from.into(), files: Vec::new() };
        let blocks = build(&[said], Now { attached: Some(attached), ..Now::default() }, None);
        let Block::Said(said) = &blocks[0] else { panic!("said") };
        assert_eq!(said.about[0].quoted_picture(), Some(("The chip", address)));
        assert_eq!(said.about[0].reply, "Why red?");
        assert_eq!(said.about[1], Quote::from("at 02:14"));
    }

    #[test]
    fn a_picture_the_agents_words_show_is_loaded_from_the_session_wherever_it_is_read() {
        let words = "Here it is:\n\n![The chip](icebow:shown/the%20chip.png)";
        let steps = [step(By::AgentSaid, words, 1_000), step(By::Answer, words, 2_000)];
        assert!(shows_pictures(&steps), "the session opens where its pictures are kept");
        assert!(!shows_pictures(&[step(By::Answer, "![a file](/Users/ada/chip.png)", 1_000)]));
        let attached = Attached { from: "http://h/".into(), files: Vec::new() };
        let blocks = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
        let shown = "Here it is:\n\n![The chip](http://h/shown%2Fthe%20chip.png)";
        let Block::Work(work) = &blocks[1] else { panic!("work") };
        assert_eq!(work.shown(false), [(0, Entry::Note(shown.into()))]);
        let Block::Answer(answer) = &blocks[2] else { panic!("answer") };
        assert_eq!(answer.text, shown);
        assert_eq!(answer.reply.as_ref().map(|reply| reply.whole.as_str()), Some(words), "copied as written");
    }

    #[test]
    fn the_to_dos_are_one_card_in_their_turn_that_changes_in_place_and_waits_for_the_turn_to_end() {
        let item = |text: &str, state| Todo { text: text.into(), state };
        let listed = |states: [TodoState; 2]| Step {
            todos: vec![item("Rename the field", states[0]), item("Run the tests", states[1])],
            ..step(By::Todos, "", 1_000)
        };
        let steps = [
            listed([TodoState::Going, TodoState::Waiting]),
            step(By::Agent, "Rename the field", 2_000),
            listed([TodoState::Done, TodoState::Going]),
            step(By::Agent, "Run the tests", 3_000),
        ];
        let blocks = build(&steps, live(), first());
        let Block::Work(going) = &blocks[1] else { panic!("live work") };
        assert_eq!(going.shown(true).iter().filter(|(_, entry)| matches!(entry, Entry::Todos(_))).count(), 0);
        let blocks = build(&steps, Now::default(), first());
        let Block::Work(done) = &blocks[1] else { panic!("work") };
        let todos = vec![item("Rename the field", TodoState::Done), item("Run the tests", TodoState::Going)];
        assert_eq!(done.shown(false), [(0, Entry::Todos(todos))]);
        assert_eq!(done.steps(), 2);
    }

    #[test]
    fn a_plan_answered_stays_in_sight_in_its_turn_and_is_no_step() {
        let plan = "# Fix the Tuesday times\n\n1. Read the tables";
        let steps = [
            step(By::Agent, "Read tides.csv", 1_000),
            step(By::Proposal, plan, 2_000),
            step(By::Moment, "You chose \u{201c}Yes, and use auto mode\u{201d}", 2_000),
        ];
        let blocks = build(&steps, Now::default(), first());
        let Block::Work(work) = &blocks[1] else { panic!("work") };
        assert_eq!(work.steps(), 2);
        assert_eq!(work.shown(false), [(1, Entry::Proposal(plan.into()))]);
    }

    fn live() -> Now {
        Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }
    }

    #[test]
    fn each_message_shows_what_was_sent_with_it_and_the_first_the_rest() {
        let file =
            |name: &str, at: &str| HandedFile { name: name.into(), bytes: 1, at: at.into(), place: String::new() };
        let folder = HandedFile { name: "tides".into(), bytes: 0, at: String::new(), place: "/code/tides".into() };
        let (tide, notes, moon) = (file("tide.png", "a1"), file("notes.txt", "a1"), file("moon.jpg", "b2"));
        let flash = file("flash.mov", "b2");
        let later = Step { files: vec![moon.clone(), flash.clone()], ..step(By::Person, "And this", 20) };
        let files = vec![tide, notes.clone(), folder.clone(), moon, flash.clone()];
        let attached = Attached { from: "http://h/".into(), files };
        let blocks = build(std::slice::from_ref(&later), Now { attached: Some(attached), ..Now::default() }, first());
        let said: Vec<&Said> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Said(said) => Some(said),
                _ => None,
            })
            .collect();
        let shown = |said: &Said| {
            said.pictures
                .iter()
                .filter_map(|picture| picture.ready_address().map(ToString::to_string))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(said[0]), ["http://h/a1%2Ftide.png"]);
        assert_eq!(
            said[0].files,
            [SentFile::Ready(notes), SentFile::Ready(folder)],
            "a file and a folder go with the first message"
        );
        assert_eq!(shown(said[1]), ["http://h/b2%2Fmoon.jpg"]);
        assert_eq!(said[1].files, [SentFile::Ready(flash.clone())], "a video goes with its own message, by name");
        let unknown = build(&[later], Now::default(), first());
        let Block::Said(said) = &unknown[1] else { panic!("what was said") };
        assert_eq!(
            said.pictures,
            [SentPicture { name: "moon.jpg".into(), load: PictureLoad::Pending }],
            "follow-up pictures reserve a pending placeholder before Update::Attached resolves their URL"
        );
        assert_eq!(said.files, [SentFile::Ready(flash)]);
    }

    #[test]
    fn pending_first_attachments_reserve_local_previews_and_uploading_files_before_host_attached() {
        let pending = PendingFirstAttachments {
            uploading: true,
            items: vec![
                LocalAttachment {
                    name: "Pasted image.png".into(),
                    local_path: "/tmp/pasted.png".into(),
                    bytes: Some(42_000),
                    is_dir: false,
                    is_picture: true,
                },
                LocalAttachment {
                    name: "spec.pdf".into(),
                    local_path: "/tmp/spec.pdf".into(),
                    bytes: Some(128_000),
                    is_dir: false,
                    is_picture: false,
                },
                LocalAttachment {
                    name: "assets".into(),
                    local_path: "/tmp/assets".into(),
                    bytes: None,
                    is_dir: true,
                    is_picture: false,
                },
            ],
        };
        let blocks = build(&[], Now { pending_first: Some(pending.clone()), ..Now::default() }, first());
        let Block::Said(said) = &blocks[0] else { panic!("first said") };
        assert_eq!(
            said.pictures,
            [SentPicture {
                name: "Pasted image.png".into(),
                load: PictureLoad::Uploading { local: "/tmp/pasted.png".into(), uploading: true },
            }]
        );
        assert_eq!(
            said.files,
            [
                SentFile::Uploading { name: "spec.pdf".into(), bytes: Some(128_000), is_dir: false, uploading: true },
                SentFile::Uploading { name: "assets".into(), bytes: None, is_dir: true, uploading: true },
            ]
        );

        // Once Update::Attached arrives, confirmed host attachments supersede pending_first.
        let confirmed = Attached {
            from: "http://h/".into(),
            files: vec![HandedFile {
                name: "Pasted image.png".into(),
                bytes: 42_000,
                at: "a1".into(),
                place: String::new(),
            }],
        };
        let resolved =
            build(&[], Now { attached: Some(confirmed), pending_first: Some(pending), ..Now::default() }, first());
        let Block::Said(said) = &resolved[0] else { panic!("first said") };
        assert_eq!(
            said.pictures,
            [SentPicture {
                name: "Pasted image.png".into(),
                load: PictureLoad::Ready("http://h/a1%2FPasted%20image.png".into())
            }]
        );
        assert!(said.files.is_empty());
    }

    #[test]
    fn cold_open_infers_turn_one_placeholders_from_attached_count_and_moment_without_shifting() {
        // Turn 1 with mixed attachments named in By::Moment before Update::Attached arrives.
        let steps = [step(By::Moment, "Attached Pasted image.png, notes.pdf and hero.webp", 1_000)];
        let blocks = build(&steps, Now { attached_count: 3, ..Now::default() }, first());
        let Block::Said(said) = &blocks[0] else { panic!("first said") };
        assert_eq!(
            said.pictures,
            [
                SentPicture { name: "Pasted image.png".into(), load: PictureLoad::Pending },
                SentPicture { name: "hero.webp".into(), load: PictureLoad::Pending },
            ]
        );
        assert_eq!(said.files, [SentFile::Pending { name: Some("notes.pdf".into()) }]);

        // Single attachment whose filename contains commas and "and" stays intact.
        let tricky = [step(By::Moment, "Attached draft, v1 and final.png", 1_000)];
        let blocks = build(&tricky, Now { attached_count: 1, ..Now::default() }, first());
        let Block::Said(said) = &blocks[0] else { panic!("first said") };
        assert_eq!(said.pictures, [SentPicture { name: "draft, v1 and final.png".into(), load: PictureLoad::Pending }]);

        // When all session attachments belong to a later By::Person turn, Turn 1 gets no placeholder.
        let later = Step {
            files: vec![HandedFile { name: "later.png".into(), bytes: 1, at: "b2".into(), place: String::new() }],
            ..step(By::Person, "Follow-up", 2_000)
        };
        let blocks = build(&[later], Now { attached_count: 1, ..Now::default() }, first());
        let Block::Said(turn1) = &blocks[0] else { panic!("turn 1") };
        let Block::Said(turn2) = &blocks[1] else { panic!("turn 2") };
        assert!(turn1.pictures.is_empty() && turn1.files.is_empty());
        assert_eq!(turn2.pictures, [SentPicture { name: "later.png".into(), load: PictureLoad::Pending }]);

        // Before steps arrive, fallback reserves up to 4 generic pending slots.
        let blocks = build(&[], Now { attached_count: 6, ..Now::default() }, first());
        let Block::Said(said) = &blocks[0] else { panic!("first said") };
        assert_eq!(said.pictures.len(), 4);
        assert!(said.pictures.iter().all(|p| p.load == PictureLoad::Pending));
    }

    #[test]
    fn the_sessions_a_message_points_at_go_with_it_the_first_message_too_and_not_into_the_work() {
        let mention = |title: &str, on: Option<&str>| Mention { title: title.into(), on: on.map(Into::into) };
        let (whitby, windows) = (mention("Chart Whitby", None), mention("Build for Windows", Some("The studio PC")));
        let mentions = |sessions: Vec<Mention>| Step { mentions: sessions, ..step(By::Mentions, "", 0) };
        let steps = [
            step(By::Moment, "Attached tide.png", 1_000),
            mentions(vec![whitby.clone()]),
            step(By::Answer, "Charted", 2_000),
            step(By::Person, "And the build", 3_000),
            mentions(vec![windows.clone()]),
            step(By::Agent, "Read notes.md", 4_000),
        ];
        let blocks = build(&steps, Now::default(), first());
        let pointed: Vec<Vec<Mention>> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Said(said) => Some(said.mentions.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(pointed, [vec![whitby], vec![windows]]);
        let worked: u32 = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Work(work) => Some(work.steps()),
                _ => None,
            })
            .sum();
        assert_eq!(worked, 2, "the attachment and the read, not the pointing");
    }

    #[test]
    fn a_time_lasted_reads_in_seconds_then_minutes_then_hours() {
        assert_eq!(lasted(12_400), "12s");
        assert_eq!(lasted(192_000), "3m 12s");
        assert_eq!(lasted(3_900_000), "1h 5m");
    }

    #[test]
    fn detailed_steps_do_not_coalesce_and_track_expanded_state_by_key() {
        let make = |id: &str, range: (u32, u32)| Step {
            detail: Some(StepDetail {
                id: id.into(),
                file: Some(icebow_proto::StepFile { path: "tests.rs".into(), lines: Some(range) }),
                ..StepDetail::default()
            }),
            ..step(By::Agent, "Read tests.rs", 1_000)
        };
        let steps = [make("c1", (1, 50)), make("c2", (560, 630))];
        let blocks = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, None);
        let Block::Work(work) = &blocks[0] else { panic!("work") };
        assert_eq!(work.entries.len(), 2, "steps with distinct details stay separate");
        let (idx, detail) = work.doing_detail().unwrap();
        assert_eq!(idx, 1);
        assert_eq!(detail.id, "c2");

        let mut folds = Folds::default();
        let key = StepKey::Id("c1".into());
        assert!(!folds.step_open(&key));
        folds.turn_step(key.clone());
        assert!(folds.step_open(&key));
        folds.turn_step(key.clone());
        assert!(!folds.step_open(&key));
    }

    #[test]
    fn mid_turn_message_keeps_previous_steps_open_and_subagents_live_until_turn_answers() {
        let subagent = |id: &str, role: &str, status: icebow_proto::StepStatus| Step {
            detail: Some(StepDetail {
                id: id.into(),
                status,
                subagent: Some(Box::new(icebow_proto::StepSubagent {
                    role: role.into(),
                    kind: Some("research".into()),
                    ..icebow_proto::StepSubagent::default()
                })),
                ..StepDetail::default()
            }),
            ..step(By::Agent, &format!("Subagent \u{00b7} {role}"), 1_500)
        };
        let steps = [
            subagent("sub_1", "Icebowd Deadlock Auditor", icebow_proto::StepStatus::Running),
            subagent("sub_2", "Startup Recovery Auditor", icebow_proto::StepStatus::Running),
            step(By::Agent, "Read store/mod.rs", 2_000),
            step(By::AgentSaid, "I'll report the root cause once the audit completes.", 2_500),
            step(By::Person, "w1413 found a deadlock, that maybe helpful", 3_000),
        ];

        // While the steered turn is still running, the earlier Work block stays open and its
        // subagents stay live rather than collapsing or flipping to Done.
        let blocks = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, first());
        let Block::Work(before_steer) = &blocks[1] else { panic!("work before steer") };
        assert_eq!(before_steer.stands, Stands::Done);
        assert!(before_steer.default_open(), "previous steps must not collapse on mid-turn message");
        assert!(before_steer.subagents_live, "subagents must stay live across mid-turn message");
        assert!(Folds::default().open(1, before_steer.default_open()));

        // Waiting on a permission/question card also keeps active-turn steps open and subagents live.
        let waiting = build(&steps, Now { waiting: true, begun_ms: 1_000, ..Now::default() }, first());
        let Block::Work(before_waiting) = &waiting[1] else { panic!("work while waiting") };
        assert!(before_waiting.default_open());
        assert!(before_waiting.subagents_live);

        // Once the turn finishes with an Answer and no live background tasks, earlier subagents
        // settle and do not resurrect when an unrelated later turn starts.
        let mut finished = steps.to_vec();
        finished.push(step(By::Answer, "Root cause fixed.", 4_000));
        finished.push(step(By::Person, "Now check another thing", 5_000));
        let later_turn =
            build(&finished, Now { live: true, since_ms: 5_000, begun_ms: 1_000, ..Now::default() }, first());
        let Block::Work(old_work) = &later_turn[1] else { panic!("old work") };
        assert!(!old_work.default_open(), "completed turn folds after its answer");
        assert!(!old_work.subagents_live, "completed turn subagents do not resurrect on later turns");

        // If background tasks are still running after a foreground Answer, running subagents stay
        // live and their Work stretch stays open until they finish.
        let bg_running =
            build(&finished[..6], Now { idle: true, has_live_tasks: true, begun_ms: 1_000, ..Now::default() }, first());
        let Block::Work(bg_work) = &bg_running[1] else { panic!("background work") };
        assert!(bg_work.subagents_live);
        assert!(bg_work.default_open());

        // Stopping the session settles running subagents and folds the stretch.
        let stopped = build(&steps, Now { stopped: true, begun_ms: 1_000, ..Now::default() }, first());
        let Block::Work(cut_work) = &stopped[1] else { panic!("stopped work") };
        assert!(!cut_work.subagents_live);
        assert!(!cut_work.default_open());
    }

    #[test]
    fn busy_matching_running_step_says_waiting_on_and_exposes_detail() {
        let running_cmd = Step {
            detail: Some(StepDetail {
                id: "call_339".into(),
                kind: Some(StepKind::Command),
                status: icebow_proto::StepStatus::Running,
                command: Some("cargo test --lib ui::settings::tests".into()),
                ..StepDetail::default()
            }),
            ..step(By::Agent, "Run settings UI headless tests", 2_000)
        };
        let done_cmd = Step {
            detail: Some(StepDetail {
                id: "call_338".into(),
                kind: Some(StepKind::Command),
                status: icebow_proto::StepStatus::Done,
                command: Some("cargo check --target aarch64-apple-ios --lib".into()),
                ..StepDetail::default()
            }),
            ..step(By::Agent, "Check iOS library build", 1_500)
        };
        let steps = [
            done_cmd,
            running_cmd,
            step(By::AgentSaid, "Thanks for the heads-up, waiting for the targeted test run now.", 2_500),
        ];

        // Exact match on a running step shown above mid-turn prose: prefix "Waiting on" and expose detail.
        let waiting = build(
            &steps,
            Now {
                live: true,
                since_ms: 1_000,
                begun_ms: 1_000,
                busy: Some("Run settings UI headless tests".into()),
                ..Now::default()
            },
            first(),
        );
        let Block::Work(work) = &waiting[1] else { panic!("live work") };
        assert_eq!(work.doing().as_deref(), Some("Waiting on Run settings UI headless tests"));
        let (idx, detail) = work.doing_detail().expect("running step detail attached to waiting row");
        assert_eq!(idx, 1);
        assert_eq!(detail.id, "call_339");
        assert_eq!(work.shown(true).len(), 3, "already-shown step and mid-turn note remain in shown()");

        // "Waiting for <cmd> to finish" and truncated forms match without double-prefixing.
        let waiting_for = build(
            &steps,
            Now {
                live: true,
                since_ms: 1_000,
                begun_ms: 1_000,
                busy: Some("Waiting for cargo test --lib ui::settings::tests to finish".into()),
                ..Now::default()
            },
            first(),
        );
        let Block::Work(work) = &waiting_for[1] else { panic!("live work") };
        assert_eq!(work.doing().as_deref(), Some("Waiting for cargo test --lib ui::settings::tests to finish"));
        assert_eq!(work.doing_detail().map(|(_, d)| d.id), Some("call_339".into()));

        let truncated = build(
            &steps,
            Now {
                live: true,
                since_ms: 1_000,
                begun_ms: 1_000,
                busy: Some("Waiting for cargo test --lib ui::set\u{2026}".into()),
                ..Now::default()
            },
            first(),
        );
        let Block::Work(work) = &truncated[1] else { panic!("live work") };
        assert_eq!(work.doing().as_deref(), Some("Waiting for cargo test --lib ui::set\u{2026}"));
        assert_eq!(work.doing_detail().map(|(_, d)| d.id), Some("call_339".into()));

        // Completed steps, generic busy labels, parallel summaries, and resource locks do not match.
        for non_matching in [
            "Check iOS library build",
            "Writing\u{2026}",
            "Working\u{2026}",
            "Thinking\u{2026}",
            "2 running \u{00b7} Run settings UI headless tests",
            "Waiting for the screen, held by \u{201c}Build\u{201d}",
        ] {
            let blocks = build(
                &steps,
                Now { live: true, since_ms: 1_000, begun_ms: 1_000, busy: Some(non_matching.into()), ..Now::default() },
                first(),
            );
            let Block::Work(work) = &blocks[1] else { panic!("live work") };
            assert_eq!(work.doing().as_deref(), Some(non_matching), "must not prefix {non_matching:?}");
            assert_eq!(work.doing_detail(), None, "must not attach detail for {non_matching:?}");
        }
    }
}
