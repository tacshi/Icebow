//! What a change in a session tells the person, in a notice's words. The app shows these notices on
//! the computer it runs on, and a host pushes the same ones to phones, where Icebow sleeps between
//! looks; what a pushed notice opens travels with it ([`Opens`]).

use std::{collections::HashMap, hash::Hash, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    AutoMergeStop, ChoiceKind, CiState, GitHubKind, GitHubLink, HostId, PrOffer, Request, SessionId, SessionState,
    SessionSummary, Task, TaskState,
};

/// How long a `Done` notice waits when a session has an active or opening pull request, so an
/// immediate PR Watch auto-wake (e.g. for merge conflicts) cancels it instead of pinging twice.
pub const DONE_HOLD: Duration = Duration::from_secs(10);

/// The category of a notice whose buttons answer its session's request, "Allow once" and "Deny".
pub const ANSWERED_HERE: &str = "dev.icebow.app.asks";

/// What happened to a session that is worth a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    NeedsYou,
    Done,
    CiFailed,
    /// Its pull request's watch offers something to do about it.
    Offered,
    /// Its pull request merged by itself once checks passed, as the person had set.
    AutoMerged,
    /// Its pull request was to merge by itself, and that was given up.
    AutoMergeStopped,
    /// Its turn stopped by itself and Icebow's retries did not mend it.
    Failed,
}

/// What each session last stood at, so that a change in one is news once, as it comes. `K` is
/// what names a session where it is kept.
#[derive(Debug, Clone)]
pub struct Seen<K> {
    stood: HashMap<K, Stands>,
    parents: HashMap<K, K>,
}

impl<K> Default for Seen<K> {
    fn default() -> Self {
        Seen { stood: HashMap::new(), parents: HashMap::new() }
    }
}

impl<K: Clone + Eq + Hash> Seen<K> {
    /// The news in `session`, named `key`, since it was last seen, and its notice. The first time
    /// a session is seen only marks how it stands.
    pub fn heard(&mut self, key: K, session: &SessionSummary) -> Option<(News, Notice)> {
        self.heard_with(key, session, None, false)
    }

    /// Like [`Self::heard`], while also tracking `parent` (so a parent session's `Done` notice is
    /// suppressed while any descendant session is still running) and `has_external_running_child`
    /// for child sessions tracked outside this map (such as remote errands).
    pub fn heard_with(
        &mut self,
        key: K,
        session: &SessionSummary,
        parent: Option<K>,
        has_external_running_child: bool,
    ) -> Option<(News, Notice)> {
        self.heard_with_ref(&key, session, parent.as_ref(), has_external_running_child)
    }

    /// Borrowed-key variant of [`Self::heard_with`] that avoids cloning `key`, `parent`, or
    /// allocating a [`Stands`] snapshot when a session's notice-relevant fields have not changed.
    pub fn heard_with_ref(
        &mut self,
        key: &K,
        session: &SessionSummary,
        parent: Option<&K>,
        has_external_running_child: bool,
    ) -> Option<(News, Notice)> {
        match parent {
            Some(parent) => {
                if self.parents.get(key) != Some(parent) {
                    self.parents.insert(key.clone(), parent.clone());
                }
            }
            None => {
                if self.parents.contains_key(key) {
                    self.parents.remove(key);
                }
            }
        }
        if let Some(before) = self.stood.get_mut(key) {
            if before.matches(session) {
                return None;
            }
            let now = before.followed_by(session);
            let prev = std::mem::replace(before, now.clone());
            let has_running_child =
                prev.finishes(&now) && (has_external_running_child || self.has_running_children(key));
            let news = prev.news(&now, has_running_child)?;
            return Some((news, notice(news, session)));
        }
        self.stood.insert(key.clone(), Stands::of(session));
        None
    }

    /// Whether any non-archived descendant session of `key` is currently running, waiting, or
    /// still has finite background jobs running.
    pub fn has_running_children(&self, key: &K) -> bool {
        self.stood.iter().any(|(candidate, stands)| {
            candidate != key && stands.is_active_child() && self.is_descendant(candidate, key)
        })
    }

    /// Ancestor session keys of `key`, nearest parent first (cycle-guarded).
    pub fn ancestors(&self, key: &K) -> Vec<K> {
        let mut out = Vec::new();
        let mut next = self.parents.get(key);
        for _ in 0..32 {
            let Some(parent) = next else {
                break;
            };
            if out.contains(parent) {
                break;
            }
            out.push(parent.clone());
            next = self.parents.get(parent);
        }
        out
    }

    fn is_descendant(&self, key: &K, ancestor: &K) -> bool {
        let mut next = self.parents.get(key);
        for _ in 0..32 {
            let Some(parent) = next else {
                return false;
            };
            if parent == ancestor {
                return true;
            }
            next = self.parents.get(parent);
        }
        false
    }

    /// Forgets a session that is gone.
    pub fn forget(&mut self, key: &K) {
        self.stood.remove(key);
        self.parents.remove(key);
    }
}

/// Whether a `Done` notice for `session` should wait briefly before sending, because PR Watch may
/// immediately auto-wake it (for example, to resolve merge conflicts on a newly pushed PR).
pub fn should_hold_done(session: &SessionSummary) -> bool {
    session.pr_watch.is_some()
        || session.links.iter().any(|link| link.kind == GitHubKind::PullRequest)
        || session
            .ci
            .as_ref()
            .is_some_and(|ci| ci.pr.is_some() || matches!(ci.state, CiState::PrOpening | CiState::Running))
}

fn is_daemon_or_monitor(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("monitor") || kind.eq_ignore_ascii_case("daemon")
}

/// Whether `tasks` contains any finite background job still running or paused (such as background
/// commands or subagents). Long-lived watches (`monitor`) and `daemon` tasks do not suppress `Done`.
pub fn has_background_tasks(tasks: &[Task]) -> bool {
    tasks
        .iter()
        .any(|task| matches!(task.state, TaskState::Running | TaskState::Paused) && !is_daemon_or_monitor(&task.kind))
}

/// Whether `session` still has finite background jobs running (such as background commands or
/// subagents). Long-lived watches (`monitor`) and `daemon` tasks do not suppress `Done`.
pub fn has_background_jobs(session: &SessionSummary) -> bool {
    has_background_tasks(&session.tasks)
}

/// Whether a message waits in `session` to be sent as soon as its turn ends.
fn sends_next(session: &SessionSummary) -> bool {
    session.held.first().is_some_and(|next| next.error.is_none())
}

/// Whether `news` of `session` is that the person is to unlock its computer, which they do where its
/// screen shows, not in the session.
pub fn is_to_unlock(news: News, session: &SessionSummary) -> bool {
    news == News::NeedsYou && session.request.as_ref().is_some_and(Request::asks_to_unlock)
}

/// Whether a held `Done` notice for `session` should be cancelled: the session woke back up,
/// needs the person, was archived, still has background jobs running, or PR Watch already found
/// conflicts or an offer to show.
pub fn cancel_held_done(session: &SessionSummary) -> bool {
    session.archived
        || session.state != SessionState::Done
        || has_background_jobs(session)
        || session.pr_watch.as_ref().is_some_and(|watch| watch.conflicts || watch.pending_offer.is_some())
}

/// The session's pull requests that are merged, the latest linked last.
fn merged_pulls(session: &SessionSummary) -> impl Iterator<Item = u64> + '_ {
    let merged = |link: &&GitHubLink| link.kind == GitHubKind::PullRequest && link.state.eq_ignore_ascii_case("merged");
    session.links.iter().filter(merged).map(|link| link.number)
}

/// How a session stands, as far as news goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stands {
    request: Option<String>,
    state: SessionState,
    ci_failed: bool,
    offered: bool,
    pr_conflicts: bool,
    /// The pull request waiting to merge by itself.
    auto_merging: Option<u64>,
    auto_merge_stopped: bool,
    merged: Vec<u64>,
    in_background: bool,
    archived: bool,
    retrying: bool,
    gave_up: bool,
}

impl Stands {
    fn of(session: &SessionSummary) -> Self {
        let pr_watched = session.pr_watch.is_some();
        let ci_failed = !pr_watched && session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed);
        let offered = session.pr_watch.as_ref().is_some_and(|watch| watch.pending_offer.is_some());
        let pr_conflicts = session.pr_watch.as_ref().is_some_and(|watch| watch.conflicts);
        let auto_merging = session.pr_watch.as_ref().filter(|watch| watch.auto_merge.is_some()).map(|w| w.number);
        let auto_merge_stopped = session.pr_watch.as_ref().is_some_and(|watch| watch.auto_merge_stopped.is_some());
        let merged = merged_pulls(session).collect();
        Stands {
            request: session.request.as_ref().map(|r| r.id.clone()),
            state: session.state,
            ci_failed,
            offered,
            pr_conflicts,
            auto_merging,
            auto_merge_stopped,
            merged,
            in_background: has_background_jobs(session),
            archived: session.archived,
            retrying: session.retrying(),
            gave_up: session.gave_up(),
        }
    }

    fn matches(&self, session: &SessionSummary) -> bool {
        let pr_watched = session.pr_watch.is_some();
        let ci_failed = !pr_watched && session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed);
        let offered = session.pr_watch.as_ref().is_some_and(|watch| watch.pending_offer.is_some());
        let pr_conflicts = session.pr_watch.as_ref().is_some_and(|watch| watch.conflicts);
        let auto_merging = session.pr_watch.as_ref().filter(|watch| watch.auto_merge.is_some()).map(|w| w.number);
        let auto_merge_stopped = session.pr_watch.as_ref().is_some_and(|watch| watch.auto_merge_stopped.is_some());
        self.state == session.state
            && self.request.as_deref() == session.request.as_ref().map(|r| r.id.as_str())
            && self.ci_failed == ci_failed
            && self.offered == offered
            && self.pr_conflicts == pr_conflicts
            && self.auto_merging == auto_merging
            && self.auto_merge_stopped == auto_merge_stopped
            && self.in_background == has_background_jobs(session)
            && self.archived == session.archived
            && self.retrying == session.retrying()
            && self.gave_up == session.gave_up()
            && self.merged.iter().copied().eq(merged_pulls(session))
    }

    /// How `session` stands, which stood as `self`. One that waited on the person and has a message
    /// to go on with at once waits still: it rests only if that cannot be sent.
    fn followed_by(&self, session: &SessionSummary) -> Stands {
        let now = Stands::of(session);
        let goes_on = self.state == SessionState::Waiting && now.state == SessionState::Done && sends_next(session);
        if goes_on { Stands { state: SessionState::Waiting, ..now } } else { now }
    }

    /// Whether its turn is over once it stands as `now`.
    fn finishes(&self, now: &Stands) -> bool {
        matches!(self.state, SessionState::Running | SessionState::Waiting) && now.state == SessionState::Done
    }

    fn is_active_child(&self) -> bool {
        !self.archived
            && (matches!(self.state, SessionState::Running | SessionState::Waiting)
                || self.retrying
                || self.in_background)
    }

    /// The news in a session that stood as `self` and stands as `now`.
    fn news(&self, now: &Stands, has_running_child: bool) -> Option<News> {
        let turned = match (self.state, now.state) {
            (_, SessionState::Waiting)
                if now.request.is_some() && (self.state != now.state || self.request != now.request) =>
            {
                Some(News::NeedsYou)
            }
            (SessionState::Running, SessionState::Waiting) => Some(News::NeedsYou),
            (SessionState::Running | SessionState::Waiting, SessionState::Done)
                if !now.pr_conflicts && !now.in_background && !has_running_child =>
            {
                Some(News::Done)
            }
            _ => None,
        };
        let auto_merged = self.auto_merging.is_some_and(|pr| !self.merged.contains(&pr) && now.merged.contains(&pr));
        turned
            .or(auto_merged.then_some(News::AutoMerged))
            .or((!self.auto_merge_stopped && now.auto_merge_stopped).then_some(News::AutoMergeStopped))
            .or((!self.ci_failed && now.ci_failed).then_some(News::CiFailed))
            .or((!self.offered && now.offered).then_some(News::Offered))
            .or((!self.gave_up && now.gave_up).then_some(News::Failed))
    }
}

/// A notice: whose it is, in one short line how it stands, and the answers its buttons give when
/// its session waits on a request that can be allowed or refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub answers: Option<Answers>,
}

/// The one-time choices bound to the notification's Allow once and Deny actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answers {
    pub request: String,
    pub allow: String,
    pub deny: String,
}

fn answers(request: &Request) -> Option<Answers> {
    let first = |kinds: &[ChoiceKind]| request.choices.iter().find(|choice| kinds.contains(&choice.kind));
    let allow = first(&[ChoiceKind::AllowOnce])?.id.clone();
    let deny = first(&[ChoiceKind::RejectOnce])?.id.clone();
    Some(Answers { request: request.id.clone(), allow, deny })
}

const GLANCE: usize = 80;
const ASKS: &str = "Waiting for you.";

/// Why a pull request no longer merges by itself, in a few words.
pub fn why_stopped(stop: &AutoMergeStop) -> String {
    match stop {
        AutoMergeStop::ChecksFailed { checks } if checks.is_empty() => "checks did not pass".to_owned(),
        AutoMergeStop::ChecksFailed { checks } => format!("{} did not pass", checks.join(", ")),
        AutoMergeStop::NewCommit { head_sha } => format!("new commit {}", head_sha.get(..7).unwrap_or(head_sha)),
        AutoMergeStop::ChangesRequested => "changes requested".to_owned(),
        AutoMergeStop::Conflicts { base } => format!("conflicts with {base}"),
        AutoMergeStop::Refused { why } if !why.trim().is_empty() => why.trim().to_owned(),
        AutoMergeStop::Refused { .. } | AutoMergeStop::Unknown => "it could not be merged".to_owned(),
    }
}

/// The notice of `news` in `session`.
fn notice(news: News, session: &SessionSummary) -> Notice {
    let offer = session.pr_watch.as_ref().and_then(|watch| Some((watch.number, watch.pending_offer.as_ref()?)));
    let state = match (news, offer) {
        (News::NeedsYou, _) => "Needs you",
        (News::Done, _) => "Done",
        (News::CiFailed, _) | (News::Offered, Some((_, PrOffer::FixCi { .. }))) => "CI failed",
        (News::Offered, Some((_, PrOffer::ResolveConflicts { .. }))) => "Merge conflicts",
        (News::Offered, Some((_, PrOffer::AddressComments { .. }))) => "Review comments",
        (News::Offered, Some((_, PrOffer::ChecksAwaitingApproval { .. }))) => "Checks await approval",
        (News::Offered, Some((_, PrOffer::ReadyToMerge { .. }))) => "Ready to merge",
        (News::Offered, _) => "Its pull request",
        (News::AutoMerged, _) => "Merged",
        (News::AutoMergeStopped, _) => "Auto-merge cancelled",
        (News::Failed, _) => "Stopped",
    };
    let why = match (news, &session.ci, &session.request, offer) {
        (News::CiFailed, Some(ci), _, _) if !ci.failed.is_empty() => ci.failed.join(", "),
        (News::CiFailed, Some(ci), _, _) => format!("On {}", ci.branch),
        (News::NeedsYou, _, Some(request), _) => request.title.clone(),
        (News::Offered, _, _, Some((number, _))) => format!("PR #{number}"),
        (News::AutoMerged, ..) => {
            let watched = session.pr_watch.as_ref().map(|watch| watch.number);
            watched.or_else(|| merged_pulls(session).last()).map(|pr| format!("PR #{pr}")).unwrap_or_default()
        }
        (News::AutoMergeStopped, ..) => {
            let stopped = session.pr_watch.as_ref().and_then(|w| Some((w.number, w.auto_merge_stopped.as_ref()?)));
            stopped.map(|(pr, why)| format!("PR #{pr} \u{00b7} {}", why_stopped(why))).unwrap_or_default()
        }
        (News::Failed, ..) => session.recovery.as_ref().map(|recovery| recovery.why.clone()).unwrap_or_default(),
        _ => session.says.trim_start_matches(ASKS).trim().to_owned(),
    };
    let body = match glance(&why) {
        why if why.is_empty() => state.to_owned(),
        why => format!("{state} \u{00b7} {why}"),
    };
    let answers = session.request.as_ref().filter(|_| news == News::NeedsYou).and_then(answers);
    Notice { title: glance(session.clean_title()), body, answers }
}

/// The notice that the computer called `name` asks to allow something on its screen.
pub fn asking(name: &str) -> Notice {
    asking_for(name, false)
}

/// The notice that the computer called `name` asks to allow something; when `at_computer` is true,
/// the system keeps the prompt for a person at the computer rather than a remote device.
pub fn asking_for(name: &str, at_computer: bool) -> Notice {
    let says = if at_computer {
        "Its system asks to allow something, and keeps it for a person at the computer."
    } else {
        "Its system asks to allow something. Open Icebow to see its screen and answer from here."
    };
    Notice { title: format!("{name} is asking"), body: says.to_owned(), answers: None }
}

fn rex_pane_notice(
    host_label: &str,
    session_label: Option<&str>,
    block_label: Option<&str>,
    state: &str,
    detail: Option<&str>,
    snippet: Option<&str>,
) -> Notice {
    let host = host_label.trim();
    let sess = session_label.map(str::trim).filter(|s| !s.is_empty());
    let title = match (host.is_empty(), sess) {
        (true, Some(s)) => format!("Rex \u{00b7} {}", glance(s)),
        (true, None) => "Rex".to_owned(),
        (false, Some(s)) if !s.eq_ignore_ascii_case(host) => format!("Rex \u{00b7} {} / {}", glance(host), glance(s)),
        (false, _) => format!("Rex \u{00b7} {}", glance(host)),
    };
    let why =
        detail.map(str::trim).filter(|s| !s.is_empty()).or_else(|| snippet.map(str::trim).filter(|s| !s.is_empty()));
    let blk = block_label.map(str::trim).filter(|s| !s.is_empty());
    let context = match (blk, why) {
        (Some(b), Some(w)) => format!("{b}: {}", glance(w)),
        (None, Some(w)) => glance(w),
        (Some(b), None) => b.to_owned(),
        (None, None) => String::new(),
    };
    let body = if context.is_empty() { state.to_owned() } else { format!("{state} \u{00b7} {context}") };
    Notice { title, body, answers: None }
}

/// The notice that a terminal pane on a connected Rex server is blocked and waiting for the person
/// (OSC 7501 `state=blocked`, e.g. `kind=permission`, `question`, or `auth`).
pub fn rex_blocked(
    host_label: &str,
    session_label: Option<&str>,
    block_label: Option<&str>,
    kind: Option<&str>,
    detail: Option<&str>,
    snippet: Option<&str>,
) -> Notice {
    let state = match kind.map(|k| k.trim().to_ascii_lowercase()).as_deref() {
        Some("permission") => "Permission needed",
        Some("question") => "Question waiting",
        Some("auth") => "Sign-in needed",
        _ => "Needs your input",
    };
    rex_pane_notice(host_label, session_label, block_label, state, detail, snippet)
}

/// The notice that a program or coding agent in a Rex terminal pane finished its turn
/// (OSC 7501 `state=done`).
pub fn rex_done(
    host_label: &str,
    session_label: Option<&str>,
    block_label: Option<&str>,
    detail: Option<&str>,
) -> Notice {
    rex_pane_notice(host_label, session_label, block_label, "Done", detail, None)
}

/// The notice that a program or coding agent in a Rex terminal pane stopped with an error
/// (OSC 7501 `state=error`).
pub fn rex_error(
    host_label: &str,
    session_label: Option<&str>,
    block_label: Option<&str>,
    detail: Option<&str>,
) -> Notice {
    rex_pane_notice(host_label, session_label, block_label, "Error", detail, None)
}

/// Returns `true` when an OSC 7501 `blocked` report (typically `kind=auth`) reflects an automatic
/// background sign-in / credential-refresh spinner (such as `agy`'s startup `⣿ Signing in...`)
/// rather than an interactive sign-in prompt waiting for the person.
pub fn is_rex_transient_auth_progress(kind: Option<&str>, detail: Option<&str>, screen_text: Option<&str>) -> bool {
    if detail.is_some_and(is_transient_auth_progress_line) {
        return true;
    }
    if !kind.is_none_or(|k| k.trim().is_empty() || k.trim().eq_ignore_ascii_case("auth")) {
        return false;
    }
    screen_text.and_then(last_active_auth_line).is_some_and(|line| is_transient_auth_progress_line(&line))
}

fn is_transient_auth_progress_line(raw: &str) -> bool {
    let stripped = strip_ansi_controls(raw);
    let inner = stripped.trim().trim_matches(['│', '┃', '║']).trim();
    if inner.is_empty() {
        return false;
    }
    let core = inner.trim_start_matches(|c: char| !c.is_alphanumeric()).trim_end();
    let stem = if let Some(s) = core.strip_suffix("...") {
        s.trim_end_matches('.').trim()
    } else if let Some(s) = core.strip_suffix('\u{2026}') {
        s.trim_end_matches(['.', '\u{2026}']).trim()
    } else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "signing in"
            | "signing out"
            | "logging in"
            | "authenticating"
            | "refreshing credentials"
            | "refreshing token"
            | "checking available plans"
            | "activating plan"
            | "fetching licenses"
            | "assigning license"
    )
}

fn last_active_auth_line(content: &str) -> Option<String> {
    let mut skipped_hints = 0usize;
    for raw_line in content.lines().rev() {
        let cleaned = strip_ansi_controls(raw_line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
            continue;
        }
        if skipped_hints < 3 && is_auth_footer_hint(trimmed) {
            skipped_hints += 1;
            continue;
        }
        return Some(trimmed.to_owned());
    }
    None
}

fn is_auth_footer_hint(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "? for shortcuts",
        "esc to cancel",
        "escape to cancel",
        "ctrl+c to cancel",
        "ctrl+c to quit",
        "ctrl+c to exit",
        "for help",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

fn strip_ansi_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        if (' '..='?').contains(&c) {
                            chars.next();
                        } else if ('@'..='~').contains(&c) {
                            chars.next();
                            break;
                        } else {
                            break;
                        }
                    }
                }
                Some(']' | '_' | 'P' | '^' | 'X') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\u{009c}' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(c) if !c.is_control() => {
                    chars.next();
                }
                _ => {}
            }
        } else if !ch.is_control() || ch == '\t' {
            out.push(ch);
        }
    }
    out
}

/// A custom sealed phone notification sent from a Rex agent or script via `icebow.notify`.
pub fn rex_notify(host_label: &str, title: &str, body: Option<&str>) -> Notice {
    let host = host_label.trim();
    let title = title.trim();
    let heading = match (host.is_empty(), title.is_empty()) {
        (false, false) => format!("Rex \u{00b7} {} \u{2014} {}", glance(host), glance(title)),
        (true, false) => format!("Rex \u{00b7} {}", glance(title)),
        (false, true) => format!("Rex \u{00b7} {}", glance(host)),
        (true, true) => "Rex".to_owned(),
    };
    let text = body
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(glance)
        .unwrap_or_else(|| if title.is_empty() { "Update from Rex.".to_owned() } else { glance(title) });
    Notice { title: heading, body: text, answers: None }
}

/// `said` in one line of at most about [`GLANCE`] characters, cut at a pause where it can be.
fn glance(said: &str) -> String {
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.chars().count() <= GLANCE {
        return said;
    }
    let cut: String = said.chars().take(GLANCE).collect();
    let pause = [", ", "; ", ": ", " \u{2014} ", " ("].iter().filter_map(|pause| cut.rfind(pause)).max();
    let kept = match pause.filter(|at| cut[..*at].chars().count() >= GLANCE / 2) {
        Some(at) => &cut[..at],
        None => cut
            .rsplit_once(' ')
            .filter(|(kept, _)| kept.chars().count() >= GLANCE / 2)
            .map_or(cut.as_str(), |(kept, _)| kept),
    };
    format!("{}\u{2026}", kept.trim_end_matches([',', ';', ':', '.', ' ']))
}

/// Maximum character count of a plugin notice's title (before the host prepends the plugin's name).
pub const MAX_PLUGIN_NOTICE_TITLE: usize = 80;
/// Maximum character count of a plugin notice's body.
pub const MAX_PLUGIN_NOTICE_BODY: usize = 240;

/// `text` trimmed, without the characters that change the direction of what follows them and so show a
/// line in another order than it is written in.
pub fn straight_text(text: &str) -> String {
    let turns = |c: &char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().filter(|c| !turns(c)).collect::<String>().trim().to_owned()
}

/// Formats a plugin's notice with the plugin's display name in front so a plugin cannot imitate
/// Icebow or another session.
pub fn plugin_notice(plugin_name: &str, title: &str, body: &str) -> Notice {
    let (name, title) = (straight_text(plugin_name), straight_text(title));
    let headed = if name.is_empty() { title } else { format!("{name} \u{00b7} {title}") };
    Notice { title: headed, body: straight_text(body), answers: None }
}

/// What a pushed notice opens when it is pressed, beside its words: a session of the host it came
/// from, with the answers its buttons give, that host's screen, its Rex terminal inspector, or the
/// app itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "opens", rename_all = "snake_case")]
pub enum Opens {
    Session {
        host: HostId,
        session: SessionId,
        #[serde(default, flatten, skip_serializing_if = "Option::is_none")]
        answers: Option<Answers>,
    },
    Screen {
        host: HostId,
    },
    Rex {
        host: HostId,
    },
    App {
        host: HostId,
    },
}

impl Opens {
    /// What a notice's payload opens, when a host pushed it.
    pub fn read(payload: &serde_json::Value) -> Option<Self> {
        Self::deserialize(payload).ok()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn stands(state: SessionState, ci_failed: bool) -> Stands {
        Stands {
            request: None,
            state,
            ci_failed,
            offered: false,
            pr_conflicts: false,
            auto_merging: None,
            auto_merge_stopped: false,
            merged: Vec::new(),
            in_background: false,
            archived: false,
            retrying: false,
            gave_up: false,
        }
    }

    fn session(wire: serde_json::Value) -> SessionSummary {
        let mut summary = json!({"id": "w1", "title": "Logo roundness and hover buttons", "state": "done", "says": ""});
        summary.as_object_mut().unwrap().extend(wire.as_object().unwrap().clone());
        serde_json::from_value(summary).unwrap()
    }

    #[test]
    fn a_session_is_news_when_it_comes_to_need_the_person_or_a_turn_ends_well() {
        let news = |before, now| stands(before, false).news(&stands(now, false), false);
        assert_eq!(news(SessionState::Running, SessionState::Waiting), Some(News::NeedsYou));
        assert_eq!(news(SessionState::Running, SessionState::Done), Some(News::Done));
        assert_eq!(news(SessionState::Waiting, SessionState::Done), Some(News::Done));
        assert_eq!(news(SessionState::Running, SessionState::Stopped), None);
        assert_eq!(news(SessionState::Waiting, SessionState::Running), None);
        assert_eq!(news(SessionState::Done, SessionState::Running), None);
        assert_eq!(news(SessionState::Done, SessionState::Done), None);
    }

    #[test]
    fn a_session_that_goes_on_with_what_waits_to_be_sent_once_answered_is_not_done() {
        let waiting =
            session(json!({"state": "waiting", "request": {"id": "unlock-1", "title": "Unlock", "choices": []}}));
        let done = |held: serde_json::Value| session(json!({"state": "done", "held": held}));
        let queued = || done(json!([{"id": "q1", "text": "It is unlocked now."}]));
        let news = |seen: &mut Seen<i32>, now: &SessionSummary| seen.heard(1, now).map(|(news, _)| news);

        let mut seen = Seen::default();
        news(&mut seen, &waiting);
        assert_eq!(news(&mut seen, &queued()), None, "it goes on at once");
        assert_eq!(news(&mut seen, &session(json!({"state": "running"}))), None);
        assert_eq!(news(&mut seen, &done(json!([]))), Some(News::Done), "that turn is done");

        let mut seen = Seen::default();
        news(&mut seen, &waiting);
        assert_eq!(news(&mut seen, &queued()), None);
        let failed = done(json!([{"id": "q1", "text": "It is unlocked now.", "error": "No agent."}]));
        assert_eq!(news(&mut seen, &failed), Some(News::Done), "it could not go on, so it rests");
    }

    #[test]
    fn a_session_is_news_again_when_the_ci_of_what_it_pushed_fails_or_its_pull_request_offers_something() {
        let done = stands(SessionState::Done, false);
        assert_eq!(done.news(&stands(SessionState::Done, true), false), Some(News::CiFailed));
        assert_eq!(stands(SessionState::Done, true).news(&stands(SessionState::Done, true), false), None);
        assert_eq!(
            stands(SessionState::Running, false).news(&stands(SessionState::Done, true), false),
            Some(News::Done)
        );
        assert_eq!(done.news(&done, false), None);
        assert_eq!(done.news(&Stands { offered: true, ..done.clone() }, false), Some(News::Offered));
    }

    #[test]
    fn a_turn_that_stopped_by_itself_is_news_only_once_icebow_stops_retrying_it() {
        let mut seen = Seen::default();
        seen.heard(1, &session(json!({"state": "running"})));
        let recovery = |retry_ms: u64| json!({"turn": 1, "attempts": 2, "limit": 2, "why": "The agent stopped unexpectedly.", "retry_ms": retry_ms});
        let retrying =
            session(json!({"state": "stopped", "says": "The agent stopped unexpectedly.", "recovery": recovery(9)}));
        assert!(retrying.retrying() && !retrying.gave_up());
        assert_eq!(seen.heard(1, &retrying), None, "a retry waits");
        assert_eq!(seen.heard(1, &session(json!({"state": "running", "recovery": recovery(0)}))), None);
        let running_stopped =
            session(json!({"state": "stopped", "says": "The agent stopped unexpectedly.", "recovery": recovery(0)}));
        assert!(
            !running_stopped.gave_up() && running_stopped.recovering(),
            "a retry that just stopped is not given up yet"
        );
        assert!(
            !session(json!({"state": "waiting", "recovery": recovery(0)})).recovering(),
            "approval prompts during a retried turn must not look like background recovery"
        );
        assert!(!session(json!({"state": "done", "recovery": recovery(0)})).recovering());
        assert_eq!(seen.heard(1, &running_stopped), None);
        let mut gave_up = recovery(0);
        gave_up["given_up"] = json!(true);
        let left = session(json!({"state": "stopped", "says": "The agent stopped unexpectedly.", "recovery": gave_up}));
        let (news, notice) = seen.heard(1, &left).expect("Icebow stopped retrying");
        assert_eq!(news, News::Failed);
        assert_eq!(notice.body, "Stopped \u{b7} The agent stopped unexpectedly.");
        assert_eq!(seen.heard(1, &left), None);
        let stopped_by_you = session(json!({"state": "stopped", "says": "Stopped by you."}));
        seen.heard(2, &session(json!({"state": "running"})));
        assert_eq!(seen.heard(2, &stopped_by_you), None);
    }

    #[test]
    fn each_new_waiting_request_notifies_once() {
        let mut seen = Seen::default();
        seen.heard(1, &session(json!({})));
        for id in ["plan", "next"] {
            let waiting = session(json!({"state":"waiting","request":{"id":id,"title":"Approve?","choices":[]}}));
            assert_eq!(seen.heard(1, &waiting).map(|v| v.0), Some(News::NeedsYou));
            assert_eq!(seen.heard(1, &waiting), None);
        }
    }

    #[test]
    fn a_change_is_news_once_and_a_session_first_seen_is_none() {
        let mut seen = Seen::default();
        let (running, done) = (session(json!({"state": "running"})), session(json!({"says": "Fixed it."})));
        assert_eq!(seen.heard("w1", &done), None, "first seen");
        assert_eq!(seen.heard("w1", &running), None);
        let (news, notice) = seen.heard("w1", &done).unwrap();
        assert_eq!((news, notice.body.as_str()), (News::Done, "Done \u{00b7} Fixed it."));
        assert_eq!(seen.heard("w1", &done), None, "told once");
        seen.forget(&"w1");
        assert_eq!(seen.heard("w1", &running), None, "forgotten, it is seen anew");
    }

    #[test]
    fn a_notice_is_headed_by_its_session_and_says_in_one_short_line_how_it_stands() {
        let said = "Everything you asked for this session is built and tested, except Codex screenshots, \
            which still don't show (details below). Nothing is committed.";
        assert_eq!(glance(said), "Everything you asked for this session is built and tested\u{2026}");
        assert_eq!(glance("Fixed the   flaky test."), "Fixed the flaky test.");
        assert!(glance(&"word ".repeat(30)).chars().count() <= GLANCE + 1);
        let done = notice(News::Done, &session(json!({ "says": said })));
        assert_eq!(done.title, "Logo roundness and hover buttons");
        assert_eq!(done.body, "Done \u{00b7} Everything you asked for this session is built and tested\u{2026}");
        let waiting = session(json!({"state": "waiting", "says": "Waiting for you. It wants to install a package."}));
        assert_eq!(notice(News::NeedsYou, &waiting).body, "Needs you \u{00b7} It wants to install a package.");
        let failed =
            session(json!({"ci": {"state": "failed", "branch": "w1", "commit": "abc", "failed": ["test", "lint"]}}));
        assert_eq!(notice(News::CiFailed, &failed).body, "CI failed \u{00b7} test, lint");
    }

    #[test]
    fn auto_handled_pr_conflicts_and_auto_wake_ci_failures_do_not_notify() {
        let mut seen = Seen::default();
        let running = session(json!({"state": "running", "pr_watch": {"number": 161, "conflicts": true}}));
        let done_conflicting = session(json!({"state": "done", "pr_watch": {"number": 161, "conflicts": true}}));
        assert_eq!(seen.heard("w1", &running), None);
        assert_eq!(seen.heard("w1", &done_conflicting), None, "PR Watch will auto-wake for conflicts");

        let mut seen = Seen::default();
        let watched = session(json!({"state": "done", "pr_watch": {"number": 161}}));
        let watched_ci_failed = session(json!({
            "state": "done",
            "pr_watch": {"number": 161},
            "ci": {"state": "failed", "branch": "w1", "commit": "abc", "failed": ["test"]}
        }));
        assert_eq!(seen.heard("w2", &watched), None);
        assert_eq!(
            seen.heard("w2", &watched_ci_failed),
            None,
            "PR Watch auto-handles CI failure without a premature CiFailed alert"
        );

        let with_fix_ci_offer = session(json!({
            "state": "done",
            "pr_watch": {"number": 161, "pending_offer": {"kind": "fix_ci", "failed": ["test"]}}
        }));
        assert_eq!(
            seen.heard("w2", &with_fix_ci_offer).map(|v| v.0),
            Some(News::Offered),
            "hitting the CI-fix cap notifies via the Fix CI offer card"
        );

        let cleared = session(json!({"state": "done", "pr_watch": {"number": 161, "auto_wake": true}}));
        assert_eq!(seen.heard("w2", &cleared), None);
        let with_offer = session(json!({
            "state": "done",
            "pr_watch": {"number": 161, "auto_wake": true, "pending_offer": {"kind": "ready_to_merge", "pr": 161}}
        }));
        assert_eq!(seen.heard("w2", &with_offer).map(|v| v.0), Some(News::Offered));
    }

    #[test]
    fn a_pull_request_that_merges_by_itself_or_no_longer_will_is_news_once() {
        let link = |state| json!([{"kind": "pull_request", "number": 7, "title": "Tides", "url": "", "state": state}]);
        let agreed = json!({"number": 7, "auto_merge": {"head_sha": "abc1234", "method": "squash"}});
        let waiting = session(json!({"links": link("open"), "pr_watch": agreed}));
        let merged = session(json!({"links": link("merged"), "pr_watch": agreed}));
        let let_go = session(json!({"links": link("merged")}));

        let mut seen = Seen::default();
        assert_eq!(seen.heard("w1", &waiting), None);
        let (news, told) = seen.heard("w1", &merged).expect("a merge nobody was there for is news");
        assert_eq!((news, told.body.as_str()), (News::AutoMerged, "Merged \u{00b7} PR #7"));
        assert_eq!(seen.heard("w1", &let_go), None);

        let stopped =
            |why| session(json!({"links": link("open"), "pr_watch": {"number": 7, "auto_merge_stopped": why}}));
        let failed = stopped(json!({"kind": "checks_failed", "checks": ["Windows"]}));
        let mut seen = Seen::default();
        assert_eq!(seen.heard("w1", &waiting), None);
        let (news, told) = seen.heard("w1", &failed).expect("giving up is news");
        assert_eq!(news, News::AutoMergeStopped);
        assert_eq!(told.body, "Auto-merge cancelled \u{00b7} PR #7 \u{00b7} Windows did not pass");
        assert_eq!(seen.heard("w1", &failed), None);
        assert_eq!(seen.heard("w1", &waiting), None, "setting it again is the person's own doing");

        let mut seen = Seen::default();
        assert_eq!(seen.heard("w1", &session(json!({"links": link("open"), "pr_watch": {"number": 7}}))), None);
        assert_eq!(seen.heard("w1", &let_go), None, "a merge by hand is not");
        let later = stopped(json!({"kind": "from_a_newer_host"}));
        assert_eq!(later.pr_watch.unwrap().auto_merge_stopped, Some(AutoMergeStop::Unknown));
    }

    #[test]
    fn done_hold_applies_to_pr_sessions_and_cancels_when_state_changes() {
        assert!(!should_hold_done(&session(json!({"state": "done"}))));
        assert!(should_hold_done(&session(json!({"state": "done", "pr_watch": {"number": 161}}))));
        assert!(should_hold_done(&session(json!({
            "state": "done",
            "links": [{"kind": "pull_request", "number": 161, "title": "Fix", "url": "https://example.com/161"}]
        }))));
        assert!(!cancel_held_done(&session(json!({"state": "done", "pr_watch": {"number": 161}}))));
        assert!(cancel_held_done(&session(json!({"state": "running", "pr_watch": {"number": 161}}))));
        assert!(cancel_held_done(&session(json!({"state": "done", "pr_watch": {"number": 161, "conflicts": true}}))));
        assert!(cancel_held_done(&session(json!({
            "state": "done",
            "pr_watch": {"number": 161, "pending_offer": {"kind": "ready_to_merge", "pr": 161}}
        }))));
        assert!(cancel_held_done(&session(json!({
            "state": "done",
            "tasks": [{"id": "bg-1", "name": "Build", "state": "running"}]
        }))));
        assert!(cancel_held_done(&session(json!({
            "state": "done",
            "tasks": [{"id": "bg-1", "name": "Build", "state": "paused"}]
        }))));
        assert!(!cancel_held_done(&session(json!({
            "state": "done",
            "tasks": [{"id": "bg-1", "name": "Build", "state": "completed"}]
        }))));
    }

    #[test]
    fn done_does_not_notify_while_background_tasks_are_still_running() {
        let mut seen = Seen::default();
        let bg = |id: &str, state: &str| json!({"id": id, "name": id, "state": state});

        // Turn 1 starts two background jobs and finishes: no Done notice yet.
        assert_eq!(seen.heard("w1", &session(json!({"state": "running"}))), None);
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "done",
                    "says": "Running tests in the background.",
                    "tasks": [bg("bg-1", "running"), bg("bg-2", "running")]
                }))
            ),
            None,
            "still running in the background"
        );

        // One job finishes and the agent wakes up to report, while the second job still runs.
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "running",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "running")]
                }))
            ),
            None
        );
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "done",
                    "says": "Clippy passed; tests are still going.",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "running")]
                }))
            ),
            None,
            "second background job is still running"
        );

        // A paused background job also suppresses Done, while NeedsYou still notifies.
        let waiting = session(json!({
            "state": "waiting",
            "request": {"id": "r1", "title": "Approve?", "choices": []},
            "tasks": [bg("bg-1", "completed"), bg("bg-2", "paused")]
        }));
        assert_eq!(seen.heard("w1", &waiting).map(|v| v.0), Some(News::NeedsYou));
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "done",
                    "says": "Still waiting on bg-2.",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "paused")]
                }))
            ),
            None,
            "paused background job still counts as live"
        );

        // Once all background jobs complete, the agent wakes up and finishes -> notifies Done.
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "done",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "completed")]
                }))
            ),
            None
        );
        assert_eq!(
            seen.heard(
                "w1",
                &session(json!({
                    "state": "running",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "completed")]
                }))
            ),
            None
        );
        let (news, notice) = seen
            .heard(
                "w1",
                &session(json!({
                    "state": "done",
                    "says": "All checks passed.",
                    "tasks": [bg("bg-1", "completed"), bg("bg-2", "completed")]
                })),
            )
            .unwrap();
        assert_eq!((news, notice.body.as_str()), (News::Done, "Done \u{00b7} All checks passed."));
    }

    #[test]
    fn monitor_and_daemon_tasks_do_not_suppress_done_notices() {
        let mut seen = Seen::default();
        assert_eq!(seen.heard("w1", &session(json!({"state": "running"}))), None);
        let monitor_only = session(json!({
            "state": "done",
            "says": "Watching the deploy.",
            "tasks": [{"id": "m1", "name": "Deploy watch", "kind": "monitor", "state": "running"}]
        }));
        assert!(!has_background_jobs(&monitor_only));
        assert!(!cancel_held_done(&monitor_only));
        assert_eq!(seen.heard("w1", &monitor_only).map(|v| v.0), Some(News::Done));

        assert_eq!(seen.heard("w1", &session(json!({"state": "running"}))), None);
        let daemon_only = session(json!({
            "state": "done",
            "says": "Started file watcher.",
            "tasks": [{"id": "d1", "name": "tsc --watch", "kind": "daemon", "state": "running"}]
        }));
        assert!(!has_background_jobs(&daemon_only));
        assert!(!cancel_held_done(&daemon_only));
        assert_eq!(seen.heard("w1", &daemon_only).map(|v| v.0), Some(News::Done));

        // If a finite subagent or shell job is running alongside a daemon, Done is still suppressed.
        assert_eq!(seen.heard("w1", &session(json!({"state": "running"}))), None);
        let daemon_and_subagent = session(json!({
            "state": "done",
            "says": "Subagent still working.",
            "tasks": [
                {"id": "d1", "name": "tsc --watch", "kind": "daemon", "state": "running"},
                {"id": "s1", "name": "Reviewer", "kind": "subagent", "state": "running"}
            ]
        }));
        assert!(has_background_jobs(&daemon_and_subagent));
        assert_eq!(seen.heard("w1", &daemon_and_subagent), None);
    }

    #[test]
    fn parent_done_is_suppressed_while_descendant_sessions_are_running() {
        let mut seen = Seen::default();
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "running"})), None, false), None);
        assert_eq!(seen.heard_with("w2", &session(json!({"id": "w2", "state": "running"})), Some("w1"), false), None);

        // Parent finishes while direct child w2 is still running -> suppressed.
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "done", "says": "Delegated."})), None, false), None);
        assert!(seen.has_running_children(&"w1"));

        // Grandchild w3 running keeps parent w1 suppressed even after w2 finishes.
        assert_eq!(seen.heard_with("w3", &session(json!({"id": "w3", "state": "running"})), Some("w2"), false), None);
        assert_eq!(seen.ancestors(&"w3"), vec!["w2", "w1"]);
        assert_eq!(seen.heard_with("w2", &session(json!({"id": "w2", "state": "done"})), Some("w1"), false), None);
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "running"})), None, false), None);
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "done"})), None, false), None);

        // Grandchild w3 waiting to retry keeps parent w1 suppressed too.
        let w3_retrying = session(json!({
            "id": "w3",
            "state": "stopped",
            "recovery": {"turn": 1, "attempts": 1, "limit": 2, "why": "Stopped.", "retry_ms": 9_000}
        }));
        assert_eq!(seen.heard_with("w3", &w3_retrying, Some("w2"), false), None);
        assert!(seen.has_running_children(&"w1"));
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "running"})), None, false), None);
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "done"})), None, false), None);

        // Once grandchild finishes, parent notifies on its next Done turn.
        assert_eq!(seen.heard_with("w3", &session(json!({"id": "w3", "state": "running"})), Some("w2"), false), None);
        assert_eq!(
            seen.heard_with("w3", &session(json!({"id": "w3", "state": "done"})), Some("w2"), false).map(|v| v.0),
            Some(News::Done)
        );
        assert!(!seen.has_running_children(&"w1"));
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "running"})), None, false), None);
        assert_eq!(
            seen.heard_with("w1", &session(json!({"state": "done", "says": "All done."})), None, false).map(|v| v.0),
            Some(News::Done)
        );

        // External running child (e.g. remote errand) also suppresses Done.
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "running"})), None, false), None);
        assert_eq!(seen.heard_with("w1", &session(json!({"state": "done"})), None, true), None);
    }

    #[test]
    fn a_pull_requests_offer_is_named_for_what_it_offers() {
        let offered = |offer: serde_json::Value| {
            notice(News::Offered, &session(json!({"pr_watch": {"number": 24, "pending_offer": offer}}))).body
        };
        assert_eq!(offered(json!({"kind": "ready_to_merge", "pr": 24})), "Ready to merge \u{00b7} PR #24");
        assert_eq!(offered(json!({"kind": "resolve_conflicts", "base": "main"})), "Merge conflicts \u{00b7} PR #24");
        assert_eq!(offered(json!({"kind": "fix_ci", "failed": ["test"]})), "CI failed \u{00b7} PR #24");
    }

    #[test]
    fn a_notice_that_needs_the_person_answers_from_its_buttons_with_only_the_one_time_choices() {
        let choices = json!([
            {"id": "always", "name": "Always", "kind": "allow_always"},
            {"id": "once", "name": "Once", "kind": "allow_once"},
            {"id": "no", "name": "No", "kind": "reject_once"}
        ]);
        let request = json!({"id": "r1", "title": "Run make test", "choices": choices});
        let waiting = session(json!({"state": "waiting", "request": request}));
        let answers = Answers { request: "r1".into(), allow: "once".into(), deny: "no".into() };
        assert_eq!(notice(News::NeedsYou, &waiting).answers, Some(answers));
        assert_eq!(notice(News::Done, &waiting).answers, None, "only a notice that needs the person");
        let persistent_only = json!({"id":"r2","title":"Continue?","choices":[choices[0],choices[2]]});
        assert!(notice(News::NeedsYou, &session(json!({"request":persistent_only}))).answers.is_none());
        let unrefusable = json!({"id": "r1", "title": "Run make test", "choices": [choices[1]]});
        assert_eq!(notice(News::NeedsYou, &session(json!({"request": unrefusable}))).answers, None);
    }

    #[test]
    fn what_a_push_opens_names_its_host_and_its_session_or_screen_and_reads_back() {
        let host = HostId("h1".into());
        let opens = Opens::Session { host: host.clone(), session: SessionId("w12".into()), answers: None };
        let wire = json!({"opens": "session", "host": "h1", "session": "w12"});
        assert_eq!(serde_json::to_value(&opens).unwrap(), wire);
        let mut pushed = wire;
        pushed["aps"] = json!({"alert": {"title": "Fix the test"}});
        assert_eq!(Opens::read(&pushed), Some(opens));
        let answers = Answers { request: "r1".into(), allow: "once".into(), deny: "no".into() };
        let asks = Opens::Session { host: host.clone(), session: SessionId("w12".into()), answers: Some(answers) };
        let wire = serde_json::to_value(&asks).unwrap();
        assert_eq!(
            (wire["request"].as_str(), wire["allow"].as_str(), wire["deny"].as_str()),
            (Some("r1"), Some("once"), Some("no"))
        );
        assert_eq!(Opens::read(&wire), Some(asks));
        assert_eq!(
            Opens::read(&json!({"opens": "screen", "host": "h1", "aps": {}})),
            Some(Opens::Screen { host: host.clone() })
        );
        assert_eq!(
            Opens::read(&json!({"opens": "rex", "host": "h1", "aps": {}})),
            Some(Opens::Rex { host: host.clone() })
        );
        let app_wire = json!({"opens": "app", "host": "h1"});
        assert_eq!(serde_json::to_value(Opens::App { host: host.clone() }).unwrap(), app_wire);
        assert_eq!(Opens::read(&json!({"opens": "app", "host": "h1", "aps": {}})), Some(Opens::App { host }));
        assert_eq!(Opens::read(&json!({"opens": "future_target", "host": "h1"})), None, "unknown target ignored");
        assert_eq!(Opens::read(&json!({"home": "/Users/ada/.icebow", "session": "w1"})), None, "shown here");

        let from_plugin = plugin_notice("Linear", "ENG-41 was assigned to you", "Priority changed to High.");
        assert_eq!(from_plugin.title, "Linear \u{00b7} ENG-41 was assigned to you");
        assert_eq!(from_plugin.body, "Priority changed to High.");
        assert!(from_plugin.answers.is_none());
        let turned = plugin_notice("\u{202e}wobecI", "\u{2067}Update\u{2069} now", "");
        assert_eq!(turned.title, "wobecI \u{00b7} Update now", "a name can't be shown back to front");

        let blocked = rex_blocked(
            "Linux Box",
            Some("backend"),
            Some("claude"),
            Some("permission"),
            None,
            Some("Allow running cargo test --workspace? (y/n)"),
        );
        assert_eq!(blocked.title, "Rex \u{00b7} Linux Box / backend");
        assert_eq!(blocked.body, "Permission needed \u{00b7} claude: Allow running cargo test --workspace? (y/n)");
        assert!(blocked.answers.is_none());

        let auth = rex_blocked("rex", Some("rex"), None, Some("auth"), Some("Enter sudo password"), None);
        assert_eq!(auth.title, "Rex \u{00b7} rex");
        assert_eq!(auth.body, "Sign-in needed \u{00b7} Enter sudo password");

        let done = rex_done(
            "rockymac-rex",
            Some("Icebow"),
            Some("shell"),
            Some("Started a new worktree on branch fix-rex-signing-in-notice."),
        );
        assert_eq!(done.title, "Rex \u{00b7} rockymac-rex / Icebow");
        assert_eq!(done.body, "Done \u{00b7} shell: Started a new worktree on branch fix-rex-signing-in-notice.");

        let done_brief = rex_done("rockymac-rex", Some("Icebow"), Some("shell"), None);
        assert_eq!(done_brief.body, "Done \u{00b7} shell");

        let err = rex_error("rockymac-rex", Some("Icebow"), Some("shell"), Some("Agent stopped with an error"));
        assert_eq!(err.title, "Rex \u{00b7} rockymac-rex / Icebow");
        assert_eq!(err.body, "Error \u{00b7} shell: Agent stopped with an error");
    }

    #[test]
    fn asking_notice_distinguishes_remote_and_at_computer_prompts() {
        let remote = asking("Studio");
        assert_eq!(remote.title, "Studio is asking");
        assert!(remote.body.contains("answer from here"));
        assert_eq!(remote, asking_for("Studio", false));

        let local = asking_for("Workstation", true);
        assert_eq!(local.title, "Workstation is asking");
        assert!(local.body.contains("at the computer"));
        assert!(!local.body.contains("answer from here"));
    }

    #[test]
    fn rex_transient_auth_progress_detects_automatic_signin_spinners_without_hiding_real_prompts() {
        // Opening `agy` renders a braille spinner `⣿ Signing in...` while OSC 7501 reports
        // `state=blocked, kind=auth` (either without detail or with `msg=Sign in required`).
        assert!(is_rex_transient_auth_progress(
            Some("auth"),
            None,
            Some("shibang@rockymac Icebow % agy\n\u{28ff} Signing in...\n"),
        ));
        assert!(is_rex_transient_auth_progress(
            Some("auth"),
            Some("Sign in required"),
            Some("shibang@rockymac Icebow % agy\n\u{280b} Signing in...\n  esc to cancel\n"),
        ));
        assert!(is_rex_transient_auth_progress(Some("auth"), Some("\u{28ff} Signing in\u{2026}"), None));
        assert!(is_rex_transient_auth_progress(
            Some("auth"),
            Some("Sign in required"),
            Some("\x1b[36m\u{2819}\x1b[0m Checking available plans...\n"),
        ));

        // Real interactive auth prompts must never be suppressed.
        assert!(!is_rex_transient_auth_progress(Some("auth"), Some("Enter sudo password"), None));
        assert!(!is_rex_transient_auth_progress(
            Some("auth"),
            Some("Sign in required"),
            Some("Welcome back! You are currently not signed in.\n\n\u{276f} 1. Continue with Google\n"),
        ));
        assert!(!is_rex_transient_auth_progress(
            Some("auth"),
            Some("Sign in required"),
            Some("Open the URL below in your browser:\nhttps://accounts.google.com/o/oauth2/auth\n"),
        ));
        assert!(!is_rex_transient_auth_progress(Some("auth"), None, Some("Waiting for browser sign-in\u{2026}\n"),));
        assert!(!is_rex_transient_auth_progress(
            Some("permission"),
            Some("Allow command?"),
            Some("\u{28ff} Signing in...\n"),
        ));
    }

    #[test]
    fn glance_uses_character_count_not_utf8_byte_offset_for_cjk_pauses() {
        // 16 CJK chars (48 UTF-8 bytes >= GLANCE/2 in bytes, but only 16 chars < GLANCE/2 = 45)
        // followed by ", " and 80 more CJK chars should NOT truncate prematurely at char 16.
        let text = format!("{}, {}", "测".repeat(16), "试".repeat(80));
        let summary = glance(&text);
        assert!(summary.chars().count() >= GLANCE / 2, "premature CJK truncation: {summary}");
    }
}
