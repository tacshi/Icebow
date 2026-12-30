//! Composer attachments, pasted files, file/photo pickers, @-mentions, / commands, and
//! sending messages with `@provider` sidecar routing.

use crate::i18n::{tr, tr_args_string, tr_string};
use icebow_ground::{
    IN_BROWSER,
    files::{self, Lasts},
    off_thread,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use icebow_proto::{
    AgentCommand, AgentOffer, ArtifactFile, FoundFile, HostId, OptionKind, Quote, SessionId, SessionSummary,
    SidecarAccess, SidecarContextMode, provider_handles,
};
#[cfg(not(target_os = "ios"))]
use nsh_core::file_dialog::FileFilter;
use nsh_core::prelude::*;
use web_time::SystemTime;

use super::{Desk, Listed};
use crate::{
    drafts::{DraftAttachment, LineOf, RemoteAttachment, Reply},
    host::{Host, Pointed},
    timeline::naming,
    ui::{Asked, Given},
};

const OFFERED: usize = 6;
pub(super) const PASTED: &str = "pasted";
const PASTED_LASTS: Duration = Duration::from_secs(24 * 60 * 60);

fn numbered(name: String, taken: &[String]) -> String {
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem, format!(".{ending}")),
        _ => (name.as_str(), String::new()),
    };
    let mut count = 2;
    let mut made = name.clone();
    while taken.contains(&made) {
        made = format!("{stem} {count}{ending}");
        count += 1;
    }
    made
}

fn clean_piece(raw: &str) -> Option<&str> {
    let piece = raw.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    (!piece.is_empty() && piece != "." && piece != "..").then_some(piece)
}

pub(super) fn pasted_name(file: &PastedFile, taken: &[String]) -> String {
    let picture = file.mime.starts_with("image/");
    let video = file.mime.starts_with("video/");
    let own = clean_piece(&file.name).map(str::to_owned);
    let unnamed = |name: &str, default_stem: &str| {
        name.rsplit_once('.').map_or(name, |(stem, _)| stem).eq_ignore_ascii_case(default_stem)
    };
    let generated = picture && own.as_deref().is_some_and(|own| unnamed(own, "image"))
        || video && own.as_deref().is_some_and(|own| unnamed(own, "video"));
    let name = match own {
        Some(own) if !generated => own,
        own => {
            let ending = own.as_deref().and_then(|own| own.rsplit_once('.')).map(|(_, ending)| format!(".{ending}"));
            let kind = if picture {
                "image"
            } else if video {
                "video"
            } else {
                "file"
            };
            format!("Pasted {kind}{}", ending.unwrap_or_default())
        }
    };
    numbered(name, taken)
}

pub(super) fn now_nanos() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_nanos())
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
pub(super) fn fresh_slot(folder: &Path, stamp: u128, count: &mut usize, name: &str) -> Result<PathBuf, String> {
    let unkept = |why: std::io::Error| {
        tr_args_string("app.desk_composer.name_could_not_be_kept_to_attach_it_why", &[("name", &name), ("why", &why)])
    };
    std::fs::create_dir_all(folder).map_err(unkept)?;
    loop {
        *count += 1;
        let made = folder.join(format!("{stamp}-{count}"));
        match std::fs::create_dir(&made) {
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => continue,
            done => return done.map(|()| made).map_err(unkept),
        }
    }
}

/// Keeps each of `named` in `folder` by its own name, so each is in a folder of its own.
fn keep_pasted(folder: &Path, named: Vec<(String, Vec<u8>)>) -> Result<Vec<PathBuf>, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let keep = |(name, data): (String, Vec<u8>)| {
        let own = format!("{}-{}", now_nanos(), NEXT.fetch_add(1, Ordering::Relaxed));
        let file = folder.join(own).join(&name);
        files::keep(&file, &data, Lasts::ForNow).map(|()| file).map_err(|why| {
            tr_args_string(
                "app.desk_composer.name_could_not_be_kept_to_attach_it_why",
                &[("name", &name), ("why", &why)],
            )
        })
    };
    named.into_iter().map(keep).collect()
}

pub(super) fn clear_pasted(folder: &Path) {
    let Ok(all) = std::fs::read_dir(folder) else { return };
    for made in all.flatten() {
        let old = made
            .metadata()
            .and_then(|made| made.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > PASTED_LASTS));
        if old {
            let _ = std::fs::remove_dir_all(made.path());
        }
    }
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
pub(super) fn picked_name(suggested: &str, url_path: &str, fallback: &str) -> String {
    let from_url = clean_piece(url_path);
    let ext = from_url
        .and_then(|name| name.rsplit_once('.'))
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext);
    match clean_piece(suggested) {
        Some(own) => match ext {
            Some(ext) => {
                let has_ext =
                    own.rsplit_once('.').is_some_and(|(stem, cur)| !stem.is_empty() && cur.eq_ignore_ascii_case(ext));
                if has_ext { own.to_owned() } else { format!("{own}.{ext}") }
            }
            None => own.to_owned(),
        },
        None => match (from_url, ext) {
            (Some(name), _) => name.to_owned(),
            (None, Some(ext)) => format!("{fallback}.{ext}"),
            (None, None) => fallback.to_owned(),
        },
    }
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
pub(super) fn finish_staged(staged: Vec<(PathBuf, String)>, mut taken: Vec<String>) -> Result<Vec<PathBuf>, String> {
    let mut kept = Vec::with_capacity(staged.len());
    for (slot, raw_name) in staged {
        let name = numbered(raw_name, &taken);
        let temp = slot.join(".picked");
        let dest = slot.join(&name);
        if let Err(why) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_dir_all(&slot);
            return Err(tr_args_string(
                "app.desk_composer.name_could_not_be_kept_to_attach_it_why",
                &[("name", &name), ("why", &why)],
            ));
        }
        taken.push(name);
        kept.push(dest);
    }
    Ok(kept)
}

/// Has the browser ask for files of `kinds`, and holds those chosen in `folder` under names that are
/// not `taken`: a page is given what is in them, not where they are.
async fn choose_held(folder: PathBuf, mut taken: Vec<String>, kinds: &str) -> Result<Vec<PathBuf>, String> {
    let mut named = Vec::new();
    for (name, data) in files::choose(kinds).await {
        let name = numbered(name, &taken);
        taken.push(name.clone());
        named.push((name, data));
    }
    keep_pasted(&folder, named)
}

#[cfg(not(target_os = "ios"))]
async fn choose_gallery(
    folder: PathBuf,
    taken: Vec<String>,
    _look: Appearance,
) -> Result<Option<Vec<PathBuf>>, String> {
    if IN_BROWSER {
        let chosen = choose_held(folder, taken, "image/*,video/*").await?;
        return Ok((!chosen.is_empty()).then_some(chosen));
    }
    const TYPES: [&str; 10] = ["jpg", "jpeg", "png", "gif", "webp", "heic", "mp4", "mov", "m4v", "webm"];
    let asks = file_dialog()
        .title(tr_string("app.desk_composer.attach_photos_and_videos"))
        .button_label(tr_string("app.desk_composer.attach"))
        .filter(FileFilter::new(tr_string("app.desk_composer.photos_and_videos"), TYPES));
    asks.open_files()
        .await
        .map(|files| (!files.is_empty()).then_some(files))
        .map_err(|why| tr_args_string("app.desk_composer.the_photo_library_could_not_open_why", &[("why", &why)]))
}

#[cfg(target_os = "ios")]
use super::ios::choose as choose_gallery;

/// What is typed of the `/` command `draft` ends in, and what comes before that `/`: nothing, or the
/// `@provider` the command is for.
pub(super) fn command_asked(draft: &str) -> Option<(&str, &str)> {
    let (before, typed) = draft.split_at(draft.rfind('/')?);
    let typed = &typed[1..];
    let named = before.trim();
    let for_one = named.starts_with('@') && !named.contains(char::is_whitespace);
    let begins = before.is_empty() || for_one && before.ends_with(char::is_whitespace);
    (begins && !typed.contains(char::is_whitespace)).then_some((before, typed))
}

/// Icebow's own `/` commands. They are offered beside the ones the session's agent and the plugins
/// bring, and Icebow runs them itself: every other `/` command goes to the agent as it was typed.
///
/// A new one is a variant here, listed in [`OwnCommand::ALL`], and what it does in `Desk::run_own`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnCommand {
    /// Opens one of the session's artifacts in the Stage.
    Artifact,
    /// Asks the session's agent something on the side, in the Stage, while the session goes on.
    Btw,
}

impl OwnCommand {
    const ALL: [Self; 2] = [Self::Artifact, Self::Btw];

    const fn name(self) -> &'static str {
        match self {
            Self::Artifact => "artifact",
            Self::Btw => "btw",
        }
    }

    fn offer(self) -> AgentCommand {
        let (about, hint) = match self {
            Self::Artifact => (tr_string("app.host_send.review_session_artifacts"), "[name]"),
            Self::Btw => (tr_string("app.desk_composer.ask_on_the_side"), "[question]"),
        };
        AgentCommand { name: self.name().to_owned(), about, hint: hint.to_owned() }
    }

    /// Whether `session` is one to use this in. A sidecar is already on the side of its session, and
    /// has none of its own.
    fn fits(self, session: &SessionSummary) -> bool {
        match self {
            Self::Artifact => true,
            Self::Btw => session.role.is_none(),
        }
    }

    /// The command `text` begins with, and all that follows its name.
    pub(super) fn parse(text: &str) -> Option<(Self, &str)> {
        let typed = text.trim_start().strip_prefix('/')?;
        let (name, rest) = typed.split_at(typed.find(char::is_whitespace).unwrap_or(typed.len()));
        Self::ALL.into_iter().find(|own| own.name().eq_ignore_ascii_case(name)).map(|own| (own, rest))
    }
}

/// Puts Icebow's own commands that fit the open `session` ahead of those `offered`, where a long
/// list of the agent's cannot hide them. They take the place of others of the same name, as they do
/// when sent.
pub(super) fn with_own(offered: Vec<AgentCommand>, session: Option<&SessionSummary>) -> Vec<AgentCommand> {
    let own = |name: &str| OwnCommand::ALL.iter().any(|own| own.name().eq_ignore_ascii_case(name));
    let fitting = OwnCommand::ALL.into_iter().filter(|own| session.is_some_and(|session| own.fits(session)));
    fitting.map(OwnCommand::offer).chain(offered.into_iter().filter(|command| !own(&command.name))).collect()
}

/// What the draft looks for among the session's artifacts, once a space follows `/artifact`.
pub(crate) fn artifact_asked(draft: &str) -> Option<&str> {
    match OwnCommand::parse(draft)? {
        (OwnCommand::Artifact, rest) if !rest.is_empty() => Some(rest.trim()),
        _ => None,
    }
}

pub(super) fn found_by(command: &AgentCommand, asked: &str) -> Option<u8> {
    let name = command.name.to_lowercase();
    if name.starts_with(asked) {
        Some(0)
    } else if name.contains(asked) {
        Some(1)
    } else {
        command.about.to_lowercase().contains(asked).then_some(2)
    }
}

/// Clock-skew grace window when checking whether a remote session existed by the time a
/// historical session was last active.
const BARE_SESSION_CLOCK_SKEW_MS: u64 = 5 * 60 * 1000;

/// Picks the best host+session candidate for an unqualified session ID (`w191`) across all
/// connected hosts.
///
/// Rules:
/// 1. When viewing an existing historical session (`context_updated_ms = Some(ts)`), if the own
///    host already has a matching session, ignore remote candidates that began after
///    `ts + BARE_SESSION_CLOCK_SKEW_MS` (they could not have existed when that session ran).
/// 2. Non-archived sessions beat archived sessions.
/// 3. Lifecycle tier beats host locality: working (0) < done/unsettled (1) < settled (2).
/// 4. Within an active tier (working or done/unsettled), prefer the words' own host, then most
///    recently updated.
/// 5. Within settled (tier 2), prefer the most recently updated session first, then own host on a
///    tie — so a recent remote session that just settled still beats an old local session with the
///    same numeric ID.
pub(super) fn pick_bare_session<H>(
    mut candidates: Vec<(H, SessionSummary, bool)>,
    context_updated_ms: Option<u64>,
) -> Option<(H, SessionSummary)> {
    if candidates.is_empty() {
        return None;
    }
    if candidates.len() == 1 {
        let (host, session, _) = candidates.remove(0);
        return Some((host, session));
    }
    let has_own = candidates.iter().any(|(_, _, is_own)| *is_own);
    if has_own && let Some(ctx_ts) = context_updated_ms.filter(|&ts| ts > 0) {
        let cutoff = ctx_ts.saturating_add(BARE_SESSION_CLOCK_SKEW_MS);
        candidates.retain(|(_, session, is_own)| {
            *is_own || {
                let began = super::begun(session);
                began == 0 || began <= cutoff
            }
        });
    }
    candidates
        .into_iter()
        .min_by(|(_, a, a_own), (_, b, b_own)| {
            let a_tier = session_offer_tier(a);
            let b_tier = session_offer_tier(b);
            let a_ms = a.updated_ms.max(super::begun(a));
            let b_ms = b.updated_ms.max(super::begun(b));
            a.archived.cmp(&b.archived).then_with(|| a_tier.cmp(&b_tier)).then_with(|| {
                if a_tier < 2 {
                    (!*a_own).cmp(&!*b_own).then_with(|| b_ms.cmp(&a_ms))
                } else {
                    b_ms.cmp(&a_ms).then_with(|| (!*a_own).cmp(&!*b_own))
                }
            })
        })
        .map(|(host, session, _)| (host, session))
}

pub(super) fn session_offer_tier(session: &SessionSummary) -> u8 {
    let working = matches!(session.state, icebow_proto::SessionState::Running | icebow_proto::SessionState::Waiting)
        || icebow_proto::notice::has_background_jobs(session);
    if working {
        0
    } else if !session.settled {
        1
    } else {
        2
    }
}

/// Match rank for a `@prefix:` plugin source against `asked`: prefix matches rank ahead of
/// substring/label matches.
pub(super) fn named_offer_rank(primary: &str, label: &str, asked: &str) -> Option<u8> {
    if asked.is_empty() {
        return Some(1);
    }
    let primary = primary.to_lowercase();
    if primary.starts_with(asked) {
        Some(0)
    } else if primary.contains(asked) || label.to_lowercase().contains(asked) {
        Some(1)
    } else {
        None
    }
}

/// Selects up to `limit` items from three priority-ordered buckets (`extras` = roles/plugins,
/// `files`, `sessions`) for an empty `@` popup: keeps priority order (`roles/plugins` -> `files`
/// -> `sessions`) while ensuring no single bucket starves the others when all have candidates.
pub(super) fn pick_empty_offers<T>(extras: Vec<T>, files: Vec<T>, sessions: Vec<T>, limit: usize) -> Vec<T> {
    let counts = [extras.len(), files.len(), sessions.len()];
    let mut take = [0usize; 3];
    let mut left = limit;
    let active = counts.iter().filter(|&&n| n > 0).count();
    let fair = limit.checked_div(active).map_or(0, |q| q.max(1));
    for i in 0..3 {
        let give = counts[i].min(fair).min(left);
        take[i] = give;
        left -= give;
    }
    for i in 0..3 {
        if left == 0 {
            break;
        }
        let more = (counts[i] - take[i]).min(left);
        take[i] += more;
        left -= more;
    }
    let mut out = Vec::with_capacity(limit);
    out.extend(extras.into_iter().take(take[0]));
    out.extend(files.into_iter().take(take[1]));
    out.extend(sessions.into_iter().take(take[2]));
    out
}

/// Selects items for an empty `@` popup: keeps all ready `providers` (including the current Main
/// provider so users can consult it with a different model or effort) at the top, then distributes
/// remaining slots fairly across `extras` (signed-out providers and plugin sources), `files`, and
/// `sessions` without starving any non-empty group.
pub(super) fn pick_empty_at_offers<T>(
    providers: Vec<T>,
    extras: Vec<T>,
    files: Vec<T>,
    sessions: Vec<T>,
    limit: usize,
) -> Vec<T> {
    let active_rest =
        usize::from(!extras.is_empty()) + usize::from(!files.is_empty()) + usize::from(!sessions.is_empty());
    let rest_limit = limit.saturating_sub(providers.len()).max(active_rest);
    let mut out = Vec::with_capacity(providers.len() + rest_limit);
    out.extend(providers);
    out.extend(pick_empty_offers(extras, files, sessions, rest_limit));
    out
}

/// Merges non-empty `@` offers across roles/plugins, files, and sessions:
/// - Roles/plugins: `(match_rank, 0, 0)` (prefix = 0, substring/label = 1)
/// - Files: `(file.rank, 1, 0)` (name prefix = 0, name contains = 1, path = 2, subsequence = 3)
/// - Sessions: `(tier, 2, match_rank)` (working = 0, done/unsettled = 1, settled = 2; exact ID = 0
///   ahead of prefix = 1 within the same lifecycle tier)
///
/// Ranking sessions by lifecycle `tier` ahead of exact-vs-prefix `match_rank` ensures a working or
/// unsettled prefix match (e.g. `@w17` -> working `w179`) beats an old settled exact match (`w17`),
/// while exact matches still win within the same tier so shorter IDs stay reachable.
pub(super) fn merge_non_empty_offers<T>(
    extras: Vec<(u8, T)>,
    files: Vec<(u8, T)>,
    sessions: Vec<(u8, u8, T)>,
    limit: usize,
) -> Vec<T> {
    let mut all: Vec<((u8, u8, u8), T)> = extras
        .into_iter()
        .map(|(rank, item)| ((rank, 0u8, 0u8), item))
        .chain(files.into_iter().map(|(rank, item)| ((rank, 1u8, 0u8), item)))
        .chain(sessions.into_iter().map(|(tier, rank, item)| ((tier, 2u8, rank), item)))
        .collect();
    all.sort_by_key(|(priority, _)| *priority);
    all.into_iter().map(|(_, item)| item).take(limit).collect()
}

/// Matches an `@` query against a session's id (`w-4k9m2x` or legacy `w1208`) only — never its
/// title, since titles often look alike. Accepts empty queries (listing recent sessions), `w` /
/// `w-`, full or prefixed IDs (`@w-4k9`, `@w1208`), and shorthand without the `w` prefix (`@4k9`,
/// `@1208`). Exact matches rank ahead of prefix matches.
pub(super) fn session_mention_rank(id: &str, asked: &str) -> Option<u8> {
    let id = id.to_ascii_lowercase();
    let asked = asked.trim().to_ascii_lowercase();
    if let Some(code) = id.strip_prefix("w-").filter(|_| icebow_proto::is_generated_session_id(&id)) {
        if asked.is_empty() || asked == "w" || asked == "w-" {
            return Some(1);
        }
        let wanted = asked.strip_prefix("w-").or_else(|| asked.strip_prefix('w')).unwrap_or(&asked);
        if wanted.is_empty()
            || wanted.len() > icebow_proto::SESSION_ID_RANDOM_LEN
            || !wanted.bytes().all(icebow_proto::is_session_id_char)
        {
            return None;
        }
        return if code == wanted {
            Some(0)
        } else if code.starts_with(wanted) {
            Some(1)
        } else {
            None
        };
    }
    let digits = id.strip_prefix('w').filter(|_| icebow_proto::is_legacy_session_id(&id))?;
    if asked.is_empty() || asked == "w" {
        return Some(1);
    }
    let wanted = asked.strip_prefix('w').unwrap_or(&asked);
    if wanted.is_empty() || !wanted.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits == wanted {
        Some(0)
    } else if digits.starts_with(wanted) {
        Some(1)
    } else {
        None
    }
}

/// `draft` with `named` in place of the `@` that asks for something at its end, or after it, and
/// a space to go on from.
pub(super) fn written_in(draft: &str, named: &str) -> String {
    let kept = match asked_for(draft) {
        Some(asked) => &draft[..draft.len() - asked.len() - 1],
        None => draft,
    };
    let space = if kept.is_empty() || kept.ends_with(char::is_whitespace) { "" } else { " " };
    format!("{kept}{space}{named} ")
}

pub(super) fn asked_for(draft: &str) -> Option<&str> {
    let at = draft.rfind('@')?;
    let (before, after) = (&draft[..at], &draft[at + 1..]);
    let begins = before.chars().next_back().is_none_or(char::is_whitespace);
    (begins && !after.contains(char::is_whitespace)).then_some(after)
}

/// Strips the active autocomplete `token` (`@w1`, or a bare `w-4k9m2x`) from `draft` so an
/// in-progress query does not mark that session as already taken before the person picks it.
pub(super) fn without_active_query(draft: &str, token: &str) -> String {
    if token.is_empty() || token == "@" {
        return draft.to_owned();
    }
    let mut out = String::with_capacity(draft.len());
    let mut rest = draft;
    while let Some(pos) = rest.find(token) {
        let before_ok = rest[..pos].chars().next_back().is_none_or(char::is_whitespace);
        let after = &rest[pos + token.len()..];
        let after_ok = after.chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if before_ok && after_ok {
            out.push_str(&rest[..pos]);
            rest = after;
        } else {
            out.push_str(&rest[..pos + token.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// One enabled provider offered in `@` autocomplete (optionally pre-selecting a matched model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderOffer {
    pub agent: AgentOffer,
    pub handle: String,
    pub aliases: Vec<String>,
    pub is_main: bool,
    pub only_provider: bool,
    /// Set when the user matched a specific cached model choice (e.g. `@opus` -> `(value, name)`).
    pub preset_model: Option<(String, String)>,
    /// Set when this provider lives on another paired computer rather than the active host.
    pub remote_host: Option<HostId>,
    /// Display name of the paired computer when `remote_host` is `Some`.
    pub remote_computer: Option<String>,
}

impl ProviderOffer {
    /// Whether this is `agent`, named by its id or its display name.
    fn runs(&self, agent: &str) -> bool {
        !agent.is_empty() && (self.agent.name.eq_ignore_ascii_case(agent) || self.agent.id.eq_ignore_ascii_case(agent))
    }
}

/// Per-draft sidecar routing overrides selected via the inline route bar above the Line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SidecarDraft {
    pub agent_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_mode: SidecarContextMode,
}

impl SidecarDraft {
    pub(crate) fn for_agent(agent_id: &str) -> Self {
        Self { agent_id: agent_id.to_owned(), model: None, effort: None, context_mode: SidecarContextMode::Auto }
    }
}

/// What can go to an agent other than the one a session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForAnother {
    /// What is written in the Line.
    Draft,
    /// A review of what the open session changed.
    Review,
}

pub(crate) enum Offered {
    Provider(Box<ProviderOffer>),
    SourceTrigger(icebow_proto::PluginSourceSpec),
    SourceItem(icebow_proto::PluginSourceItem),
    Session(Box<Listed>),
    File(FoundFile),
}

pub(super) fn provider_offer_rank(offer: &ProviderOffer, asked: &str) -> Option<(u8, Option<(String, String)>)> {
    if asked.is_empty() {
        return Some((1, None));
    }
    if offer.handle.starts_with(asked) || offer.aliases.iter().any(|a| a.starts_with(asked)) {
        return Some((0, None));
    }
    if offer.handle.contains(asked)
        || offer.agent.name.to_lowercase().contains(asked)
        || offer.aliases.iter().any(|a| a.contains(asked))
    {
        return Some((1, None));
    }
    // Single-provider & power-user shortcut: allow typing a cached model name (e.g. `@opus`, `@o3`)
    // to match that provider and pre-select the model in the route bar.
    if let Some(opt) = offer.agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model)) {
        if let Some(choice) = opt
            .choices
            .iter()
            .find(|c| c.value.to_lowercase().starts_with(asked) || c.name.to_lowercase().starts_with(asked))
        {
            return Some((0, Some((choice.value.clone(), choice.name.clone()))));
        }
        if let Some(choice) =
            opt.choices.iter().find(|c| c.value.to_lowercase().contains(asked) || c.name.to_lowercase().contains(asked))
        {
            return Some((1, Some((choice.value.clone(), choice.name.clone()))));
        }
    }
    None
}

/// Kind of attachment picker to open for the composer Line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttachKind {
    Files,
    Folder,
    Photos,
}

/// What files are attached to: the Line of the place it was in when they were asked for, or a reply
/// written in the Stage.
#[derive(Clone)]
pub(crate) enum AttachTo {
    Line(LineOf),
    Reply(Reply),
}

impl Desk {
    /// Whether computer `on` currently lists session `id` (tracked only by session-ID set changes).
    pub(crate) fn has_session_on(&self, on: &str, id: &SessionId) -> bool {
        self.host_called(on).is_some_and(|host| host.has_session_id(id))
    }

    /// Resolves session `id` (with optional explicit computer `on`) for words written on `own`.
    /// When `on` is explicit, only the matching computer is consulted. When `on` is omitted,
    /// searches across all paired computers so an active or much more recent remote session (e.g.
    /// working `w191` on ROCKYPC) wins over an old settled local session with the same numeric ID.
    pub(crate) fn resolve_session(
        &self,
        id: &SessionId,
        on: Option<&str>,
        own: Host,
        self_session: Option<&SessionId>,
    ) -> Option<(Host, SessionSummary)> {
        if let Some(on) = on {
            let host = self.host_called(on)?;
            let session = host.session(id)?;
            return Some((host, session));
        }
        if self_session == Some(id)
            && let Some(session) = own.session(id)
        {
            return Some((own, session));
        }
        let context_updated_ms = self_session.and_then(|ctx_id| {
            let ctx = own.session(ctx_id)?;
            (session_offer_tier(&ctx) > 0).then(|| ctx.updated_ms.max(super::begun(&ctx)))
        });
        let own_home = own.place().home().clone();
        let candidates: Vec<(Host, SessionSummary, bool)> = self
            .hosts()
            .into_iter()
            .filter_map(|host| {
                let session = host.session(id)?;
                let is_own = *host.place().home() == own_home;
                Some((host, session, is_own))
            })
            .collect();
        pick_bare_session(candidates, context_updated_ms)
    }

    /// The sessions the words `said` on `own` name by their ids (`w4`, `w7 on The studio PC`), each
    /// once, but the session open there: those its agent is told about with them.
    fn pointed_in<'a>(&self, said: impl IntoIterator<Item = &'a str>, own: Host) -> Vec<Pointed> {
        let open = own.open_session().map(|s| s.id);
        let computers = self.computers();
        let mut pointed: Vec<Pointed> = Vec::new();
        for name in said.into_iter().flat_map(|words| naming::prose_names_in(words, &computers)) {
            let session = SessionId(name.id);
            let Some((host, _)) = self.resolve_session(&session, name.on.as_deref(), own, open.as_ref()) else {
                continue;
            };
            let itself = host.place().home() == own.place().home() && own.is_open(&session);
            if itself {
                continue;
            }
            let place = host.place();
            let at = Pointed { home: place.home().clone(), session, host: place.host(), on: host.called() };
            if !pointed.contains(&at) {
                pointed.push(at);
            }
        }
        pointed
    }

    /// Enabled providers across the active computer and all online paired peers with derived
    /// `@handle`s, ranked with local non-Main providers first, then remote-only providers.
    pub(crate) fn providers(&self) -> Vec<ProviderOffer> {
        let host = self.current();
        let current_home = host.place().home().clone();
        let local_enabled: Vec<AgentOffer> = host.agents().into_iter().filter(|a| a.found && !a.disabled).collect();
        let mut combined: Vec<(AgentOffer, Option<HostId>, Option<String>)> =
            local_enabled.into_iter().map(|agent| (agent, None, None)).collect();

        // Merge providers from other connected computers: add providers not installed locally, or
        // upgrade a locally unavailable (signed-out / spent) provider when an online peer is healthy.
        let hosts = self.hosts();
        for fleet in self.fleet_agents() {
            if fleet.best_home == current_home {
                continue;
            }
            let Some(peer) = hosts.iter().copied().find(|h| h.place().home() == &fleet.best_home && h.connected())
            else {
                continue;
            };
            let Some(peer_id) = peer.stable_host_id() else {
                continue;
            };
            let peer_name = peer.computer_name().to_string();
            let remote_tier = super::routing::health_tier(&fleet.offer);
            if let Some(pos) = combined.iter().position(|(a, ..)| a.id.eq_ignore_ascii_case(&fleet.offer.id)) {
                let local_tier = super::routing::health_tier(&combined[pos].0);
                if local_tier == super::routing::HealthTier::Unavailable
                    && remote_tier != super::routing::HealthTier::Unavailable
                {
                    combined[pos] = (fleet.offer, Some(peer_id), Some(peer_name));
                }
            } else {
                combined.push((fleet.offer, Some(peer_id), Some(peer_name)));
            }
        }

        if combined.is_empty() {
            return Vec::new();
        }
        let main_agent = Self::main_agent(host);
        let only_provider = combined.len() == 1;
        let handles = provider_handles(combined.iter().map(|(a, ..)| (a.id.as_str(), a.name.as_str())));
        let mut offers: Vec<ProviderOffer> = combined
            .into_iter()
            .zip(handles)
            .map(|((agent, remote_host, remote_computer), h)| {
                let mut offer = ProviderOffer {
                    agent,
                    handle: h.handle,
                    aliases: h.aliases,
                    is_main: false,
                    only_provider,
                    preset_model: None,
                    remote_host,
                    remote_computer,
                };
                offer.is_main = offer.remote_host.is_none() && offer.runs(&main_agent);
                offer
            })
            .collect();
        if !only_provider {
            offers.sort_by_key(|p| {
                let signed_out = usize::from(p.agent.signed_in == Some(false));
                let same_as_main = usize::from(p.is_main);
                let is_remote = usize::from(p.remote_host.is_some());
                (signed_out, same_as_main, is_remote)
            });
        }
        offers
    }

    /// The agent the open session on `host` runs, or the one its next session would.
    fn main_agent(host: Host) -> String {
        host.open_session()
            .map(|s| s.agent)
            .filter(|a| !a.is_empty())
            .or_else(|| host.next_agent().filter(|a| !a.is_empty()))
            .or_else(|| host.settings().and_then(|s| s.taking))
            .unwrap_or_default()
    }

    /// Resolves a `@token` (canonical handle or alias) against `providers`.
    pub(crate) fn match_provider<'a>(token: &str, providers: &'a [ProviderOffer]) -> Option<&'a ProviderOffer> {
        let t = token.trim().trim_start_matches('@').to_ascii_lowercase();
        providers
            .iter()
            .find(|p| p.handle == t || p.agent.id.eq_ignore_ascii_case(&t) || p.aliases.iter().any(|a| a == &t))
    }

    /// The providers that can be asked now.
    pub(crate) fn askable_providers(&self) -> Vec<ProviderOffer> {
        let mut providers = self.providers();
        providers.retain(|provider| provider.agent.signed_in != Some(false));
        providers
    }

    /// What would go to another agent now, when anything can: a side chat asks no one else, and an
    /// archived session has nothing left to review.
    pub(crate) fn for_another(&self) -> Option<ForAnother> {
        let host = self.current();
        let open = host.open_session();
        let in_side_chat = open.as_ref().is_some_and(|session| session.role.is_some());
        if in_side_chat || !host.can_send() || self.askable_providers().is_empty() {
            return None;
        }
        if self.line_says_something() {
            return Some(ForAnother::Draft);
        }
        open.is_some_and(|session| !session.archived).then_some(ForAnother::Review)
    }

    /// Whether the Line holds anything to send but the name of who it is for.
    pub(crate) fn line_says_something(&self) -> bool {
        self.drafts.has_attached()
            || self.drafts.quotes().with(|quotes| !quotes.is_empty())
            || self.drafts.draft().with(|draft| {
                let said = self.said_to_provider(draft).map_or(draft.as_str(), |(_, said)| said);
                !said.trim().is_empty()
            })
    }

    /// The provider `text` is for, which it begins by naming.
    pub(crate) fn provider_named_first(&self, text: &str) -> Option<ProviderOffer> {
        self.said_to_provider(text).map(|(provider, _)| provider)
    }

    /// The provider `text` begins by naming, and what is said to it after.
    pub(crate) fn said_to_provider<'a>(&self, text: &'a str) -> Option<(ProviderOffer, &'a str)> {
        // Gathering the providers copies every agent and its options: only words that start with `@`
        // can name one, so the rest of what is typed skips it.
        if !text.trim_start().starts_with('@') {
            return None;
        }
        let providers = self.providers();
        let (named, said) = naming::leading_role(text, &Self::provider_tokens(&providers))?;
        Some((Self::match_provider(named, &providers)?.clone(), said))
    }

    fn provider_tokens(providers: &[ProviderOffer]) -> Vec<&str> {
        let mut tokens: Vec<&str> = Vec::new();
        for p in providers {
            tokens.push(p.handle.as_str());
            for alias in &p.aliases {
                if !tokens.contains(&alias.as_str()) {
                    tokens.push(alias.as_str());
                }
            }
        }
        tokens
    }

    /// Sends what the Line says to the computer it speaks to, routing leading `@provider` directly
    /// to its Right Stage sidecar and forwarding mid-sentence `@provider` mentions to Main.
    pub(crate) fn send(&self, text: String) {
        let mut host = self.current();
        if let Some((own, rest)) = OwnCommand::parse(&text) {
            return self.run_own(host, own, rest.trim(), &text);
        }
        if untracked(|| self.is_auto_routing()) {
            let requested = untracked(|| host.next_agent().or_else(|| self.synced_default_agent()));
            if let Some(target) = untracked(|| self.routed_host_for(requested.as_deref()))
                && target != host
            {
                let preferred = untracked(|| host.preferred());
                self.chat_on(&target);
                if let Some((prev_home, prev_session)) = untracked(|| self.drafts.speak_to(target.line_of())) {
                    self.flush_draft_for(&prev_home, &prev_session);
                }
                target.choose_agent(requested);
                for chosen in preferred {
                    self.drafts.prefer(&chosen.id, &chosen.value);
                }
                self.carry_sidecar_draft(host, target);
                host = target;
            }
        }
        let providers = untracked(|| self.providers());
        let tokens = Self::provider_tokens(&providers);
        if let Some((matched_token, body)) = naming::leading_role(&text, &tokens)
            && let Some(offer) = Self::match_provider(matched_token, &providers)
        {
            let body = body.to_owned();
            let draft_key = untracked(|| host.line_of());
            let draft = untracked(|| self.sidecar_draft_for(&offer.agent.id));
            self.sidecar_drafts.update(|map| {
                map.remove(&draft_key);
            });
            return self.ask_beside(host, text, offer, body, draft);
        }
        let mut mentioned_ids: Vec<String> = Vec::new();
        for token in naming::inline_roles(&text, &tokens) {
            if let Some(offer) = Self::match_provider(&token, &providers) {
                let encoded = match &offer.remote_host {
                    Some(host_id) => format!("{}@{}", offer.agent.id, host_id.0),
                    None => offer.agent.id.clone(),
                };
                if !mentioned_ids.contains(&encoded) {
                    mentioned_ids.push(encoded);
                }
            }
        }
        let (text, pointed) = untracked(|| self.with_sessions_named(&text, host));
        host.send_with_team(text, pointed, mentioned_ids);
    }

    /// Current inline New Session Team draft.
    pub(crate) fn team_draft(&self) -> crate::host::TeamDraft {
        self.shared.team_draft().get()
    }

    /// Whether inline Team mode is currently enabled for New Session composition (and supported by
    /// the target host).
    pub(crate) fn team_mode_enabled(&self) -> bool {
        self.shared.team_draft().with(|d| d.enabled) && self.current().supports_board()
    }

    pub(crate) fn set_team_mode(&self, enabled: bool) {
        self.shared.team_draft().update(|d| d.enabled = enabled);
    }

    pub(crate) fn next_team_member_uid(&self) -> u64 {
        self.team_next_uid.with(|next| {
            let id = *next;
            *next = next.saturating_add(1);
            id
        })
    }

    pub(crate) fn add_team_member(
        &self,
        mut spec: icebow_proto::TeamStartMember,
        model_name: Option<String>,
        effort_name: Option<String>,
    ) {
        let uid = self.next_team_member_uid();
        spec.worktree = untracked(|| self.current().can_branch());
        spec.focus.clear();
        self.shared.team_draft().update(|d| {
            d.enabled = true;
            d.members.push(crate::host::TeamDraftMember { uid, spec, model_name, effort_name });
        });
    }

    pub(crate) fn update_team_member(
        &self,
        uid: u64,
        spec: icebow_proto::TeamStartMember,
        model_name: Option<String>,
        effort_name: Option<String>,
    ) {
        self.shared.team_draft().update(|d| {
            if let Some(m) = d.members.iter_mut().find(|m| m.uid == uid) {
                m.spec.agent = spec.agent;
                m.spec.agent_name = spec.agent_name;
                m.spec.model = spec.model;
                m.model_name = model_name;
                m.spec.effort = spec.effort;
                m.effort_name = effort_name;
                m.spec.computer = spec.computer;
            }
        });
    }

    pub(crate) fn toggle_team_member_worktree(&self, uid: u64) {
        self.shared.team_draft().update(|d| {
            if let Some(m) = d.members.iter_mut().find(|m| m.uid == uid) {
                m.spec.worktree = !m.spec.worktree;
            }
        });
    }

    pub(crate) fn set_team_member_focus(&self, uid: u64, focus: String) {
        let bounded: String = focus.chars().take(icebow_proto::MAX_TASK_TITLE_CHARS).collect();
        self.shared.team_draft().update(|d| {
            if let Some(m) = d.members.iter_mut().find(|m| m.uid == uid) {
                m.spec.focus = bounded;
            }
        });
    }

    pub(crate) fn remove_team_member(&self, uid: u64) {
        self.shared.team_draft().update(|d| {
            d.members.retain(|m| m.uid != uid);
        });
    }

    /// Resolves the root `(Host, SessionId)` of the live team for the currently open session, if
    /// any — including when viewing a teammate session (`is_root == false`) or an archived lead.
    pub(crate) fn open_session_team_root(&self) -> Option<(Host, SessionId)> {
        let host = self.current();
        let open = host.open_session()?;
        let meta = open.team?;
        let root_host = match meta.root_host.as_ref() {
            Some(id) => self.host_by_id(id)?,
            None => host,
        };
        (root_host.supports_board() && super::order::leads_team(root_host, &meta.root))
            .then_some((root_host, meta.root))
    }

    /// Whether `session` on `host` is an eligible solo session that can start a team mid-session.
    pub(crate) fn can_start_team_for(&self, host: Host, session: &SessionSummary) -> bool {
        if !host.supports_board() || session.archived || session.role.is_some() {
            return false;
        }
        if session.team.as_ref().is_some_and(|t| !t.is_root) {
            return false;
        }
        !super::order::leads_team(host, &session.id)
    }

    /// Whether the currently open session can be started as a team (not archived, not a sidecar,
    /// not already a child of another team, not already leading a team, and its host supports
    /// Team boards).
    pub(crate) fn can_start_team_in_open_session(&self) -> Option<(Host, SessionId)> {
        let host = self.current();
        let open = host.open_session()?;
        self.can_start_team_for(host, &open).then_some((host, open.id))
    }

    /// Returns the open solo session if the user explicitly opened the Team setup panel on it.
    pub(crate) fn team_setup_target(&self) -> Option<(Host, SessionId)> {
        let (host, sid) = self.can_start_team_in_open_session()?;
        let key = (host.place().home().clone(), sid.clone());
        self.team_setup_for.with(|target| target.as_ref() == Some(&key)).then_some((host, sid))
    }

    pub(crate) fn clear_team_setup(&self) {
        if self.team_setup_for.with_untracked(Option::is_some) {
            self.team_setup_for.set(None);
        }
    }

    /// Opens the Team panel for the currently open session: showing its live team (for leads,
    /// teammates, or archived leads), or opening mid-session Team setup for an eligible solo
    /// session.
    pub(crate) fn open_team_panel(&self) {
        if untracked(|| self.open_session_team_root()).is_some() {
            batch(|| {
                self.clear_team_setup();
                self.stage.reveal(crate::stage::SurfaceId::team());
            });
            return;
        }
        let Some((host, sid)) = untracked(|| self.can_start_team_in_open_session()) else {
            return;
        };
        batch(|| {
            self.team_setup_for.set(Some((host.place().home().clone(), sid)));
            self.stage.reveal(crate::stage::SurfaceId::team());
        });
    }

    /// Opens `session` on `host` (if not already open) and launches the mid-session Team setup
    /// panel on it (used from the session row `⋯` / context menu).
    pub(crate) fn open_team_setup_for(&self, host: Host, session: &SessionId) {
        if !untracked(|| self.is_open(&host, session)) {
            self.open(host.place().home(), session);
        }
        self.open_team_panel();
    }

    /// Toggles the Team panel for the currently open session (live team or mid-session setup).
    pub(crate) fn toggle_team_panel(&self) {
        let team_id = crate::stage::SurfaceId::team();
        if untracked(|| self.stage.is_surface_visible(&team_id)) {
            self.stage.close_surface(&team_id);
            self.clear_team_setup();
        } else {
            self.open_team_panel();
        }
    }

    /// Promotes the currently open solo session into a team with optional explicit teammates.
    pub(crate) fn promote_open_session_to_team(&self, members: Vec<icebow_proto::TeamStartMember>) -> bool {
        let Some((host, sid)) = untracked(|| self.can_start_team_in_open_session()) else {
            return false;
        };
        host.promote_to_team(&sid, icebow_proto::TeamStart { members })
    }

    /// Sends what was said about the plan open on `host`, which sends its agent back to planning
    /// with it. It goes to that agent whatever it names: a plan is no other's to change.
    pub(crate) fn revise(&self, host: Host) {
        let (text, pointed) = untracked(|| self.with_sessions_named(&self.drafts.draft().get_untracked(), host));
        host.revise(text, pointed);
    }

    /// `text` as it goes to `host`, and the sessions named in it and in what the person said about
    /// each quote going with it. A legacy id that means a session on another computer is given that
    /// computer's name, in the quotes' replies too.
    pub(super) fn with_sessions_named(&self, text: &str, host: Host) -> (String, Vec<Pointed>) {
        let computers = self.computers();
        let open = host.open_session().map(|s| s.id);
        let own_home = host.place().home().clone();
        let qualified = |words: &str| {
            naming::qualify_sessions(words, &computers, |name| {
                let id = SessionId(name.id.clone());
                if !id.is_legacy() {
                    return None;
                }
                let (resolved, _) = self.resolve_session(&id, None, host, open.as_ref())?;
                let elsewhere = *resolved.place().home() != own_home;
                (elsewhere && (!resolved.elsewhere() || resolved.host_name().is_some()))
                    .then(|| resolved.called().to_string())
            })
        };
        let text = qualified(text);
        let quotes = self.drafts.quotes();
        let about = quotes.get_untracked();
        let named: Vec<Quote> =
            about.iter().map(|quote| Quote { words: quote.words.clone(), reply: qualified(&quote.reply) }).collect();
        let said = std::iter::once(text.as_str()).chain(named.iter().map(|quote| quote.reply.as_str()));
        let pointed = self.pointed_in(said, host);
        if named != about {
            quotes.set(named);
        }
        (text, pointed)
    }

    /// Runs one of Icebow's own commands, `asked` being what follows its name in `text`.
    fn run_own(&self, host: Host, own: OwnCommand, asked: &str, text: &str) {
        let Some(session) = untracked(|| host.open_session()) else {
            self.drafts.draft().set(text.to_owned());
            return host.say(match own {
                OwnCommand::Artifact => tr("app.desk_composer.open_a_session_to_view_its_artifacts"),
                OwnCommand::Btw => tr("app.desk_composer.open_a_session_to_ask_on_the_side"),
            });
        };
        if !own.fits(&session) {
            self.drafts.draft().set(text.to_owned());
            return host.say(tr("app.desk_composer.this_is_on_the_side_already"));
        }
        match own {
            OwnCommand::Artifact => {
                host.open_artifact(&session.id, (!asked.is_empty()).then(|| asked.to_owned()));
            }
            OwnCommand::Btw => self.ask_on_the_side(host, asked, text),
        }
    }

    /// Asks the open session's own agent `asked` in its sidecar, or with nothing to ask, shows the
    /// sidecar it has.
    fn ask_on_the_side(&self, host: Host, asked: &str, text: &str) {
        let main_agent = untracked(|| Self::main_agent(host));
        let providers = untracked(|| self.providers());
        let Some(offer) = providers.iter().find(|p| p.runs(&main_agent)) else {
            self.drafts.draft().set(text.to_owned());
            return host.say(tr("app.desk_composer.its_agent_cannot_be_asked_now"));
        };
        let bound = untracked(|| self.bound_to(host, offer));
        let brings = untracked(|| self.drafts.has_attached() || self.drafts.quotes().with(|quotes| !quotes.is_empty()));
        if asked.is_empty() && !brings {
            match bound {
                Some((parent, on, sidecar)) => self.open_sidecar_for_parent(host, &parent, &on, &sidecar),
                None => {
                    self.use_command(OwnCommand::Btw.name());
                    host.say(tr("app.desk_composer.say_what_to_ask_on_the_side"));
                }
            }
            return;
        }
        let mut draft = SidecarDraft::for_agent(&offer.agent.id);
        // A question on the side is about the conversation. A sidecar already open keeps its own way.
        if bound.is_none() {
            draft.context_mode = SidecarContextMode::RecentSummary;
        }
        self.ask_beside(host, text.to_owned(), offer, asked.to_owned(), draft);
    }

    /// The open session on `host`, and the sidecar `offer` already has there with the computer it
    /// runs on.
    fn bound_to(&self, host: Host, offer: &ProviderOffer) -> Option<(SessionId, Host, SessionId)> {
        let open = host.open_session()?;
        self.active_sidecar_for(host, &open.id, &offer.agent.id, &offer.handle, offer.remote_host.as_ref())
            .map(|bound| (open.id, bound.host, bound.session.id))
    }

    /// Asks `offer` for `body` in its Right Stage sidecar. `text` is all that was typed, which goes
    /// back to the Line if it cannot be sent.
    fn ask_beside(&self, host: Host, text: String, offer: &ProviderOffer, body: String, draft: SidecarDraft) {
        // On a blank New Session, route directly onto the peer when it can host this session
        // natively (`No project` or a matching checkout of every chosen project, without
        // host-local attachments pinned to another computer).
        if let Some(target_host_id) = &offer.remote_host
            && untracked(|| host.open_session().is_none())
            && let Some(target) = untracked(|| self.host_by_id(target_host_id))
        {
            let can_host_natively = untracked(|| {
                if self.remote_attachment_host().is_some_and(|h| h != *target.place().home()) {
                    return false;
                }
                if host.chose_none() {
                    return true;
                }
                let chosen = host.chosen_projects();
                let target_projects: Vec<_> = target.projects().into_iter().map(|(p, _)| p).collect();
                !chosen.is_empty()
                    && super::projects::matching_projects(&chosen, &target_projects).len() == chosen.len()
            });
            if can_host_natively {
                let branching_choice = untracked(|| host.can_branch().then(|| host.branching()));
                if untracked(|| host.chose_none()) {
                    self.chat_on(&target);
                } else {
                    self.work_on(&target);
                    if let Some(b) = branching_choice
                        && untracked(|| target.can_branch())
                    {
                        target.choose_branching(b);
                    }
                }
                if let Some((prev_home, prev_session)) = untracked(|| self.drafts.speak_to(target.line_of())) {
                    self.flush_draft_for(&prev_home, &prev_session);
                }
                target.consult_sidecar(
                    text,
                    &offer.agent.id,
                    &offer.handle,
                    &offer.agent.name,
                    body,
                    draft.model,
                    draft.effort,
                    SidecarAccess::Workspace,
                    draft.context_mode,
                    None,
                    None,
                    None,
                );
                return;
            }
        }
        let bound = untracked(|| self.bound_to(host, offer));
        if let Some((parent, on, sidecar)) = &bound {
            self.open_sidecar_for_parent(host, parent, on, sidecar);
        }
        host.consult_sidecar(
            text,
            &offer.agent.id,
            &offer.handle,
            &offer.agent.name,
            body,
            draft.model,
            draft.effort,
            SidecarAccess::Workspace,
            draft.context_mode,
            offer.remote_host.clone(),
            offer.remote_computer.clone().map(SharedString::from),
            bound.map(|(_, on, sidecar)| (on, sidecar)),
        );
    }

    /// Current inline sidecar overrides for `agent_id` scoped to the active composer target.
    pub(crate) fn sidecar_draft_for(&self, agent_id: &str) -> SidecarDraft {
        let host = self.current();
        let target = host.line_of();
        if let Some(draft) =
            self.sidecar_drafts.with(|map| map.get(&target).filter(|d| d.agent_id == agent_id).cloned())
        {
            return draft;
        }
        SidecarDraft::for_agent(agent_id)
    }

    /// Takes the inline sidecar overrides of the Line of `from` along to that of `to`, where what is
    /// written there is sent instead.
    pub(super) fn carry_sidecar_draft(&self, from: Host, to: Host) {
        let (from, to) = untracked(|| (from.line_of(), to.line_of()));
        if untracked(|| self.sidecar_drafts.with(|map| map.contains_key(&from))) {
            self.sidecar_drafts.update(|map| {
                if let Some(draft) = map.remove(&from) {
                    map.insert(to, draft);
                }
            });
        }
    }

    /// Updates inline sidecar overrides for `agent_id` scoped to the active composer target from
    /// the route bar or `@model` completion.
    pub(crate) fn update_sidecar_draft(&self, agent_id: &str, update: impl FnOnce(&mut SidecarDraft)) {
        let target = untracked(|| self.current().line_of());
        let mut next = untracked(|| self.sidecar_draft_for(agent_id));
        update(&mut next);
        self.sidecar_drafts.update(|map| {
            map.insert(target, next);
        });
    }

    /// The Line as it is now, for files to go to it also once another session is open.
    pub(crate) fn to_line(self) -> AttachTo {
        AttachTo::Line(untracked(|| self.current().line_of()))
    }

    fn attached_to(&self, to: &AttachTo) -> Vec<DraftAttachment> {
        untracked(|| match to {
            AttachTo::Line(_) => self.drafts.attached(),
            AttachTo::Reply(reply) => reply.attached(),
        })
    }

    fn attach(&self, to: &AttachTo, files: Vec<PathBuf>) {
        match to {
            AttachTo::Line(line) => self.drafts.attach_to(line, files),
            AttachTo::Reply(reply) => reply.attach(files.into_iter().map(DraftAttachment::Local)),
        }
    }

    pub(crate) fn attach_remote(&self, items: Vec<RemoteAttachment>) {
        let first_home = items.first().map(|item| item.host.clone());
        self.drafts.attach_remote(items);
        if let Some(home) = first_home
            && untracked(|| {
                let current = self.current();
                current.open_session().is_none() && current.chose_none() && current.place().home() != &home
            })
            && let Some(target) = untracked(|| self.hosts().into_iter().find(|h| h.place().home() == &home))
        {
            self.chat_on(&target);
        }
    }

    pub(crate) fn take_off(&self, from: &AttachTo, key: &str) {
        for item in self.attached_to(from).into_iter().filter(|thing| thing.key() == key) {
            match from {
                AttachTo::Line(_) => self.drafts.detach(&item),
                AttachTo::Reply(reply) => reply.detach(&item),
            }
            if let DraftAttachment::Local(file) = item {
                self.forget_pasted(&file);
            }
        }
    }

    fn forget_pasted(&self, file: &Path) {
        let folder = self.home.with(|home| home.join(PASTED));
        if let Some(made) = file.parent().filter(|made| made.parent() == Some(folder.as_path())) {
            files::forget(made);
        }
    }

    fn names_taken(&self, by: &AttachTo) -> Vec<String> {
        self.attached_to(by).iter().map(|item| item.name().to_string()).collect()
    }

    /// Attaches to `to` what was dropped on it or pasted in it.
    pub(crate) fn attach_given(&self, to: AttachTo, given: Given) {
        let Given { found, made, too_large } = given;
        self.attach(&to, found);
        if let Some(file) = too_large.first() {
            let name = pasted_name(file, &self.names_taken(&to));
            self.current()
                .say(tr_args_string("app.desk_composer.name_is_too_large_to_paste_attach_it_as", &[("name", &name)]));
        }
        self.keep(to, made);
    }

    fn keep(&self, to: AttachTo, made: Vec<PastedFile>) {
        if made.is_empty() {
            return;
        }
        let mut taken = self.names_taken(&to);
        let mut named = Vec::new();
        for file in made {
            let name = pasted_name(&file, &taken);
            taken.push(name.clone());
            named.push((name, file.data));
        }
        let (desk, folder) = (*self, self.home.with(|home| home.join(PASTED)));
        let keeps = async move {
            match off_thread(move || keep_pasted(&folder, named)).await {
                Some(Ok(files)) => desk.attach(&to, files),
                Some(Err(why)) => desk.current().say(why),
                None => desk.current().say(tr("app.desk_composer.what_was_added_could_not_be_kept_to_atta")),
            }
        };
        self.owner.run(|| drop(spawn(keeps)));
    }

    fn choose<A: Future<Output = Result<Vec<PathBuf>, String>> + 'static>(
        &self,
        to: AttachTo,
        asks: FileDialog,
        open: fn(FileDialog) -> A,
    ) {
        let desk = *self;
        let chooses = async move {
            match open(asks.button_label(tr_string("app.desk_composer.attach"))).await {
                Ok(files) => desk.attach(&to, files),
                Err(why) => desk
                    .current()
                    .say(tr_args_string("app.desk_composer.the_file_chooser_could_not_open_why", &[("why", &why)])),
            }
        };
        self.owner.run(|| drop(spawn(chooses)));
    }

    /// Opens the platform photo/video library picker and returns staged local file paths
    /// (shared by the chat composer and terminal file upload).
    pub(crate) async fn pick_gallery_paths(&self) -> Result<Option<Vec<PathBuf>>, String> {
        let folder = self.home.with(|home| home.join(PASTED));
        let look = self.prefs.look();
        choose_gallery(folder, Vec::new(), look).await
    }

    /// Has the browser ask for files, and gives where they are held.
    pub(crate) async fn pick_held(&self, taken: Vec<String>) -> Result<Vec<PathBuf>, String> {
        let folder = self.home.with(|home| home.join(PASTED));
        choose_held(folder, taken, "").await
    }

    pub(crate) fn choose_attachment(&self, to: AttachTo, kind: AttachKind) {
        match kind {
            AttachKind::Files if IN_BROWSER => {
                let desk = *self;
                let taken = self.names_taken(&to);
                let chooses = async move {
                    match desk.pick_held(taken).await {
                        Ok(files) => desk.attach(&to, files),
                        Err(why) => desk.current().say(why),
                    }
                };
                self.owner.run(|| drop(spawn(chooses)));
            }
            AttachKind::Files => self.choose(to, file_dialog().title("Attach files"), FileDialog::open_files),
            AttachKind::Folder => self.choose(to, file_dialog().title("Attach folders"), FileDialog::open_folders),
            AttachKind::Photos => {
                let desk = *self;
                let folder = self.home.with(|home| home.join(PASTED));
                let taken = self.names_taken(&to);
                let look = self.prefs.look();
                let chooses = async move {
                    match choose_gallery(folder, taken, look).await {
                        Ok(Some(files)) => desk.attach(&to, files),
                        Ok(None) => {}
                        Err(why) => desk.current().say(why),
                    }
                };
                self.owner.run(|| drop(spawn(chooses)));
            }
        }
    }

    pub(crate) fn set_asked(&self, asked: Option<Asked>) {
        if self.asked.get_untracked() != asked {
            self.asked.set(asked.clone());
            if let Some(Asked::Mention(typed)) = asked
                && let Some((prefix, sub_query)) = typed.split_once(':')
            {
                self.current().query_plugin_source(prefix, sub_query);
            }
        }
    }

    pub(crate) fn offers(&self) -> Vec<Offered> {
        let typed = match self.asked.get() {
            None => return Vec::new(),
            Some(Asked::Session(token)) => {
                let draft = self.drafts.draft().get();
                let offered = self.bare_session_offers(&draft, &token).into_iter();
                return offered.map(|listed| Offered::Session(Box::new(listed))).collect();
            }
            Some(Asked::Mention(typed)) => typed,
        };
        if let Some((prefix, sub_query)) = typed.split_once(':')
            && let Some(items) = self.current().read_plugin_source(prefix, sub_query)
        {
            return items.into_iter().take(OFFERED).map(Offered::SourceItem).collect();
        }
        let draft = self.drafts.draft().get();
        let asked = typed.to_lowercase();
        let providers = self.providers().into_iter().filter_map(|mut offer| {
            let (rank, preset_model) = provider_offer_rank(&offer, &asked)?;
            offer.preset_model = preset_model;
            Some((rank, Offered::Provider(Box::new(offer))))
        });
        let source_triggers = self
            .current()
            .settings()
            .into_iter()
            .flat_map(|s| s.plugins)
            .filter(|p| p.enabled)
            .flat_map(|p| p.sources)
            .filter_map(|src| Some((named_offer_rank(&src.prefix, &src.label, &asked)?, Offered::SourceTrigger(src))));
        let extras: Vec<(u8, Offered)> = providers.chain(source_triggers).collect();
        let sessions = self.sessions_matching(&draft, &format!("@{typed}"), &asked).into_iter();
        let files = self.current().found(&typed).into_iter();
        if asked.is_empty() {
            let mut ready_providers = Vec::new();
            let mut rest_extras = Vec::new();
            for (_, offered) in extras {
                match offered {
                    Offered::Provider(p) if p.is_main || p.agent.signed_in != Some(false) => {
                        ready_providers.push(Offered::Provider(p));
                    }
                    other => rest_extras.push(other),
                }
            }
            let files: Vec<Offered> = files.map(Offered::File).collect();
            let sessions: Vec<Offered> = sessions.map(|(_, listed)| Offered::Session(Box::new(listed))).collect();
            return pick_empty_at_offers(ready_providers, rest_extras, files, sessions, OFFERED);
        }
        let files: Vec<(u8, Offered)> = files.map(|file| (file.rank, Offered::File(file))).collect();
        let sessions: Vec<(u8, u8, Offered)> = sessions
            .map(|(rank, listed)| (session_offer_tier(&listed.session), rank, Offered::Session(Box::new(listed))))
            .collect();
        merge_non_empty_offers(extras, files, sessions, OFFERED)
    }

    /// The sessions to offer for what is `asked` in `draft`, a quote's reply: by id only, after an
    /// `@` as for a bare `w-`.
    pub(crate) fn session_offers(&self, draft: &str, asked: &Asked) -> Vec<Listed> {
        match asked {
            Asked::Session(token) => self.bare_session_offers(draft, token),
            Asked::Mention(typed) => {
                let sessions = self.sessions_matching(draft, &format!("@{typed}"), &typed.to_lowercase());
                sessions.into_iter().map(|(_, listed)| listed).take(OFFERED).collect()
            }
        }
    }

    /// Sessions a bare `w-<code>` being typed in `draft` may name: with only `w-` written, the ones
    /// working now and then the done ones not yet settled; once some of the code is written, any
    /// whose id starts with it, working ones first.
    fn bare_session_offers(&self, draft: &str, token: &str) -> Vec<Listed> {
        let asked = token.to_lowercase();
        let only_unsettled = asked == "w-";
        self.sessions_matching(draft, token, &asked)
            .into_iter()
            .map(|(_, listed)| listed)
            .filter(|listed| !only_unsettled || session_offer_tier(&listed.session) <= 1)
            .take(OFFERED)
            .collect()
    }

    /// The sessions `asked` (lowercased) names by id, with their match rank, that can still be
    /// pointed at from `draft`: not archived, not a sidecar, not the one open here, and not already
    /// named in `draft` outside the `token` being typed. Ordered by lifecycle tier (working -> done
    /// -> settled), then match rank (a whole id before the start of one), the current computer first
    /// when filtering by id, then most recently started.
    fn sessions_matching(&self, draft: &str, token: &str, asked: &str) -> Vec<(u8, Listed)> {
        let current_home = self.current().place().home().clone();
        let committed_draft = without_active_query(draft, token);
        let pointed = self.pointed_in([committed_draft.as_str()], self.current());
        let offered = |listed: &Listed| {
            let home = listed.host.place().home().clone();
            let taken = pointed.iter().any(|at| at.home == home && at.session == listed.session.id);
            let shown = !listed.session.archived
                && listed.session.role.is_none()
                && !self.is_open(&listed.host, &listed.session.id);
            if taken || !shown {
                return None;
            }
            session_mention_rank(&listed.session.id.0, asked)
        };
        let mut sessions: Vec<(u8, Listed)> =
            self.sessions().into_iter().filter_map(|listed| Some((offered(&listed)?, listed))).collect();
        sessions.sort_by_key(|(rank, listed)| {
            let tier = session_offer_tier(&listed.session);
            let elsewhere = !asked.is_empty() && listed.host.place().home() != &current_home;
            (tier, *rank, elsewhere, std::cmp::Reverse(super::begun(&listed.session)))
        });
        sessions
    }

    pub(crate) fn take(&self, offered: &Offered) {
        match offered {
            Offered::Provider(offer) => {
                if let Some((model_val, _)) = &offer.preset_model {
                    let val = model_val.clone();
                    self.update_sidecar_draft(&offer.agent.id, |d| d.model = Some(val));
                }
                self.write_in(&naming::role_written(&offer.handle));
            }
            Offered::SourceTrigger(src) => self.write_in(&format!("@{}:", src.prefix)),
            Offered::SourceItem(item) => self.write_in(&naming::source_written(&item.prefix, &item.id)),
            Offered::Session(listed) => self.point_at(listed),
            Offered::File(file) => self.write_in(&naming::file_written(&file.name, &file.path)),
        }
    }

    /// The computer name to qualify `offered` with when a legacy `w<n>` session runs on a
    /// different computer than the Line speaks to, or when an unqualified reference to its id
    /// would resolve to a different computer (e.g. picking an older local `w191` while another
    /// computer has a working `w191`). Globally unique `w-<6ch>` sessions stay unqualified unless
    /// an actual cross-host collision occurs.
    pub(crate) fn session_on(&self, offered: &Listed) -> Option<SharedString> {
        let current = self.current();
        let open = current.open_session().map(|s| s.id);
        let elsewhere = offered.host.place().home() != current.place().home();
        let needs_qualifier = (elsewhere && offered.session.id.is_legacy())
            || self
                .resolve_session(&offered.session.id, None, current, open.as_ref())
                .is_some_and(|(resolved, _)| resolved.place().home() != offered.host.place().home());
        needs_qualifier.then(|| untracked(|| offered.host.called()))
    }

    /// Names session `offered` in the draft by its id, and its computer's name when that is not the
    /// computer the Line speaks to.
    fn point_at(&self, offered: &Listed) {
        let on = self.session_on(offered);
        self.write_in(&naming::session_written(&offered.session.id.0, on.as_deref()));
    }

    /// The draft with `named` written where its `@` (or a bare `w-` being typed at its end) asks
    /// for something, or at its end.
    fn write_in(&self, named: &str) {
        let draft = self.drafts.draft().get_untracked();
        let draft = match self.asked.get_untracked() {
            Some(Asked::Session(token)) => draft.strip_suffix(token.as_str()).unwrap_or(&draft).to_owned(),
            _ => draft,
        };
        self.drafts.draft().set(written_in(&draft, named));
    }

    /// Every `/` command there is to use where the Line speaks: Icebow's own, the agent's and the
    /// plugins'.
    pub(crate) fn usable_commands(&self) -> Vec<AgentCommand> {
        let host = self.current();
        with_own(host.agent_commands(), host.open_session().as_ref())
    }

    /// The commands offered for what is typed after a `/`: the provider's own when the draft begins by
    /// naming one, as its sidecar is told what it is asked and nothing of Icebow's or the plugins'.
    pub(crate) fn commands(&self) -> Vec<AgentCommand> {
        let asked = self
            .drafts
            .draft()
            .with(|draft| command_asked(draft).map(|(before, typed)| (before.to_owned(), typed.to_lowercase())));
        let Some((before, asked)) = asked else { return Vec::new() };
        let usable = if before.is_empty() {
            self.usable_commands()
        } else {
            self.provider_named_first(&before).map(|offer| offer.agent.commands).unwrap_or_default()
        };
        let mut found: Vec<(u8, AgentCommand)> =
            usable.into_iter().filter_map(|command| Some((found_by(&command, &asked)?, command))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().map(|(_, command)| command).take(OFFERED).collect()
    }

    pub(crate) fn artifact_offers(&self) -> Vec<ArtifactFile> {
        let query = self.drafts.draft().with(|draft| artifact_asked(draft).map(str::to_owned));
        let Some(query) = query else { return Vec::new() };
        let host = self.current();
        let Some(session) = host.open_session() else { return Vec::new() };
        let all = host.artifacts_of(&session.id);
        if query.is_empty() {
            return all.into_iter().take(OFFERED).collect();
        }
        let mut ranked: Vec<(u8, ArtifactFile)> = all
            .into_iter()
            .filter_map(|artifact| Some((crate::host::artifact_match_rank(&artifact, &query)?, artifact)))
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, artifact)| artifact).take(OFFERED).collect()
    }

    pub(crate) fn open_offered_artifact(&self, path: &str) {
        let host = self.current();
        let Some(session) = untracked(|| host.open_session()) else { return };
        self.drafts.draft().set(String::new());
        self.offered.set(0);
        self.stage.open_file_in_stage(host, &session.id, path);
    }

    /// Whether the commands offered are for a provider named first, not for the open session.
    pub(crate) fn commands_are_for_provider(&self) -> bool {
        self.drafts.draft().with(|draft| command_asked(draft).is_some_and(|(before, _)| !before.is_empty()))
    }

    /// Writes the command `name` in the draft, after the provider it is for when that is named.
    pub(crate) fn use_command(&self, name: &str) {
        let draft = self.drafts.draft().get_untracked();
        let before = command_asked(&draft).map_or("", |(before, _)| before);
        self.drafts.draft().set(format!("{before}/{name} "));
        self.offered.set(0);
    }

    pub(crate) fn offered(&self) -> usize {
        self.offered.get()
    }

    pub(crate) fn reset_offered(&self) {
        self.offered.set(0);
    }

    pub(crate) fn step_offered(&self, by: isize) {
        let shown = untracked(|| self.commands().len().max(self.artifact_offers().len()).max(self.offers().len()));
        if shown > 0 {
            let at = self.offered.get_untracked() as isize + by;
            self.offered.set(at.rem_euclid(shown as isize) as usize);
        }
    }

    /// Takes the chosen offer as Return does: a command through `using`, anything pointed at through
    /// `take`. Whether there was one.
    pub(crate) fn take_offered(&self, using: impl FnOnce(&str), take: impl FnOnce(&Offered)) -> bool {
        let at = self.offered.get_untracked();
        let commands = untracked(|| self.commands());
        if let Some(command) = commands.get(at).or(commands.first()) {
            using(&command.name);
            return true;
        }
        let artifacts = untracked(|| self.artifact_offers());
        if let Some(artifact) = artifacts.get(at).or(artifacts.first()) {
            self.open_offered_artifact(&artifact.path);
            return true;
        }
        let offers = untracked(|| self.offers());
        offers.get(at).or(offers.first()).map(take).is_some()
    }
}
