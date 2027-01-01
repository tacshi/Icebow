use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use icebow_proto::{
    HostId, PluginNoticeCommand, SessionId, SessionState, SessionSummary,
    notice::{self, News, Notice, Seen},
};
use nsh_core::{
    notifications::{Notification, NotificationPermission, NotificationPress},
    platform::Lifecycle,
    prelude::*,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

#[cfg(any(target_os = "windows", target_os = "linux"))]
use crate::i18n::tr_string;
use crate::{
    desk::{Desk, order::HostIndex, projects},
    host::Host,
};

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
mod answer;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(any(target_os = "ios", target_os = "android", test))]
mod push_token;

/// Hears what is done with notices, and on a phone the token pushes reach it by, from before the
/// app launches: what the system tells then reaches only what listened already.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
pub(crate) fn hear() {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    apple::hear();
    #[cfg(target_os = "ios")]
    push_token::hear();
    #[cfg(target_os = "android")]
    android::hear();
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Answers {
    home: PathBuf,
    session: SessionId,
    request: String,
    allow: String,
    deny: String,
}

/// The host a notice is of: by its folder here, for one this device showed, or by its id, for one
/// the host pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Of {
    Home(PathBuf),
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios", target_os = "android")), allow(dead_code))]
    Host(HostId),
}

impl Of {
    fn host(&self, desk: Desk) -> Option<Host> {
        desk.hosts().into_iter().find(|host| match self {
            Of::Home(home) => host.place().home() == home,
            Of::Host(id) => host.host_id().as_ref() == Some(id),
        })
    }
}

/// What the person did with a notice: opened its session, answered its request, opened it to see
/// its host's screen, opened its host's Rex terminal inspector, or just opened the app.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Open {
        of: Of,
        session: SessionId,
    },
    Choose {
        of: Of,
        session: SessionId,
        request: String,
        choice: String,
    },
    Look {
        of: Of,
    },
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios", target_os = "android")), allow(dead_code))]
    Rex {
        of: Of,
    },
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    LocalNotice(String),
    Reveal,
}

type PluginNoticeTargets = HashMap<String, Option<(PathBuf, SessionId)>>;

enum LocalNotice {
    Show(Box<Notification>, Option<Answers>),
    Close(String),
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux"))]
const ALLOW: &str = "app.screens_notices.allow_once";
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows", target_os = "linux"))]
const DENY: &str = "app.screens_notices.deny";
const BETWEEN: char = '\u{1f}';

/// What marks an answer as coming from a notice this app showed: random, and new each time it runs.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn local_notice_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).expect("the system gives random bytes");
        raw.iter().map(|b| format!("{b:02x}")).collect()
    })
}

/// A browser's notices have no buttons, so no answer is one's own: nothing matches an empty token.
#[cfg(target_arch = "wasm32")]
pub(super) fn local_notice_token() -> &'static str {
    ""
}

pub(super) fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl Answers {
    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    fn named(&self, choice: &str) -> String {
        let home = self.home.to_string_lossy();
        ["answer", local_notice_token(), choice, &self.request, &self.session.0, &home].join(&BETWEEN.to_string())
    }
}

fn answer_naming(id: &str) -> Option<Heard> {
    let mut parts = id.split(BETWEEN);
    if parts.next()? != "answer" {
        return None;
    }
    let token = parts.next()?;
    if !constant_time_eq_hex(token, local_notice_token()) {
        log::warn!("notices: rejected an unverified answer");
        return None;
    }
    let (choice, request, session, home) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let session = SessionId(session.to_owned());
    let (of, request, choice) = (Of::Home(PathBuf::from(home)), request.to_owned(), choice.to_owned());
    Some(Heard::Choose { of, session, request, choice })
}

/// Shows `notice` with the buttons that answer its request where Icebow hears them itself, and so
/// takes an answer without coming to the front. Hands it back where NSH is to show it, with NSH's
/// buttons where the system has any.
fn ask(notice: Notification, answers: &Answers) -> Option<Notification> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return (!apple::ask(&notice, answers)).then_some(notice);
    #[cfg(target_os = "android")]
    return (!android::ask(&notice, answers)).then_some(notice);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    return Some(
        notice
            .action(answers.named(&answers.allow), tr_string(ALLOW))
            .action(answers.named(&answers.deny), tr_string(DENY)),
    );
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        target_os = "windows",
        target_os = "linux"
    )))]
    {
        let _ = answers;
        Some(notice)
    }
}

fn show_plain(notice: Notification) -> Option<Notification> {
    #[cfg(target_os = "android")]
    return (!android::show(&notice)).then_some(notice);
    #[cfg(not(target_os = "android"))]
    Some(notice)
}

fn close_local_now(id: String) {
    #[cfg(target_os = "android")]
    android::close(&id);
    close_notification(id);
}

/// The picture `notice` shows beside its words, a PNG ([`shown`]).
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
fn picture(notice: &Notification) -> Option<&[u8]> {
    notice.icon.as_ref()?.data.as_ref().map(|picture| picture.bytes())
}

#[cfg(any(target_os = "android", test))]
fn android_pressed_heard(extras: &serde_json::Value) -> Option<Heard> {
    match icebow_proto::notice::Opens::read(extras) {
        Some(icebow_proto::notice::Opens::Session { host, session, .. }) => {
            return Some(Heard::Open { of: Of::Host(host), session });
        }
        Some(icebow_proto::notice::Opens::Screen { host }) => return Some(Heard::Look { of: Of::Host(host) }),
        Some(icebow_proto::notice::Opens::Rex { host }) => return Some(Heard::Rex { of: Of::Host(host) }),
        Some(icebow_proto::notice::Opens::App { .. }) => return Some(Heard::Reveal),
        None => {}
    }
    match extras.get("icebow_local_open").and_then(|v| v.as_str()) {
        Some("session") => {
            let home = extras.get("home").and_then(|v| v.as_str())?;
            let session = extras.get("session").and_then(|v| v.as_str())?;
            if !home.is_empty() && !session.is_empty() {
                return Some(Heard::Open { of: Of::Home(PathBuf::from(home)), session: SessionId(session.to_owned()) });
            }
        }
        Some("notice") => {
            let id = extras.get("icebow_local_id").and_then(|v| v.as_str())?;
            if !id.is_empty() {
                return Some(Heard::LocalNotice(id.to_owned()));
            }
        }
        _ => {}
    }
    None
}

fn resolve_heard(heard: Heard, plugin_targets: &Mutex<PluginNoticeTargets>) -> Option<Heard> {
    match heard {
        Heard::LocalNotice(id) => pressed(&NotificationPress::new(id, None), plugin_targets),
        other => Some(other),
    }
}

/// What the person did by pressing a notice NSH showed, or one of its buttons.
fn pressed(press: &NotificationPress, plugin_targets: &Mutex<PluginNoticeTargets>) -> Option<Heard> {
    if let Some(answer) = &press.action {
        return answer_naming(answer);
    }
    if let Some((home, session)) = naming(&press.id) {
        return Some(Heard::Open { of: Of::Home(home), session });
    }
    if let Some(home) = asking_naming(&press.id) {
        return Some(Heard::Look { of: Of::Home(home) });
    }
    if press.id.starts_with("plugin:") {
        return match plugin_targets.lock().unwrap_or_else(|e| e.into_inner()).get(&press.id).cloned() {
            Some(Some((home, session))) => Some(Heard::Open { of: Of::Home(home), session }),
            Some(None) | None => Some(Heard::Reveal),
        };
    }
    None
}

/// Where what the person does with notices comes in, and where to tell more of it.
fn heard() -> (UnboundedSender<Heard>, UnboundedReceiver<Heard>) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::heard();
    #[cfg(target_os = "android")]
    return android::heard();
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    tokio::sync::mpsc::unbounded_channel()
}

fn answers(home: PathBuf, session: SessionId, asked: notice::Answers) -> Answers {
    Answers { home, session, request: asked.request, allow: asked.allow, deny: asked.deny }
}

fn act(desk: Desk, heard: Heard, reveal: impl Fn()) {
    match heard {
        Heard::Open { of, session } => {
            if let Some(host) = of.host(desk) {
                desk.open(host.place().home(), &session);
                reveal();
            }
        }
        Heard::Choose { of, session, request, choice } => {
            if let Some(host) = of.host(desk) {
                host.choose(&session, &request, &choice);
            }
        }
        Heard::Look { of } => {
            if let Some(host) = of.host(desk) {
                desk.show(&host);
                super::looking::look_at(desk, host);
                reveal();
            }
        }
        Heard::Rex { of } => {
            if let Some(host) = of.host(desk) {
                desk.request_rex(Some(host));
                reveal();
            }
        }
        Heard::LocalNotice(_) => {}
        Heard::Reveal => reveal(),
    }
}

/// `notice` as the system shows it, with the logo of its session's project if that has one. Pressed,
/// it opens the session, or the screen of a computer elsewhere that is to be unlocked.
fn shown(news: News, notice: Notice, host: &Host, home: &std::path::Path, session: &SessionSummary) -> Notification {
    let projects = projects::of_session(session, &untracked(|| host.projects_added()));
    let logo = projects.into_iter().next().and_then(|project| project.logo);
    let id = if host.elsewhere() && notice::is_to_unlock(news, session) {
        asking_named(home)
    } else {
        named(home, &session.id)
    };
    Notification::new(id, notice.title, notice.body).icon(logo.unwrap_or_default())
}

fn named(home: &std::path::Path, session: &SessionId) -> String {
    format!("session:{}:{}", session.0, home.display())
}

fn naming(id: &str) -> Option<(PathBuf, SessionId)> {
    let (session, home) = id.strip_prefix("session:")?.split_once(':')?;
    Some((PathBuf::from(home), SessionId(session.to_owned())))
}

fn plugin_named(home: &std::path::Path, plugin: &str, id: &str) -> String {
    format!("plugin:{plugin}:{}:{id}:{}", id.len(), home.display())
}

fn asking_named(home: &std::path::Path) -> String {
    format!("screen:{}", home.display())
}

fn asking_naming(id: &str) -> Option<PathBuf> {
    id.strip_prefix("screen:").map(PathBuf::from)
}

fn asking_notice(name: &str, home: &std::path::Path, at_computer: bool) -> Notification {
    let words = notice::asking_for(name, at_computer);
    Notification::new(asking_named(home), words.title, words.body)
}

fn show(notice: Notification, answers: Option<Answers>, show_tx: &UnboundedSender<LocalNotice>) {
    drop(show_tx.send(LocalNotice::Show(Box::new(notice), answers)));
}

fn close_local(id: String, show_tx: &UnboundedSender<LocalNotice>) {
    drop(show_tx.send(LocalNotice::Close(id)));
}

/// Gives each host elsewhere the push token (APNs on iOS, FCM on Android) that reaches this
/// device, so that it pushes its news here while Icebow sleeps. The token is asked for once a host
/// is paired, while Icebow is in front, after leave to show notices. While the person has turned
/// notifications off, each host forgets the token instead, and is given it again once they turn
/// them back on.
#[cfg(any(target_os = "ios", target_os = "android"))]
fn push_here(desk: Desk) {
    let token = signal(None::<push_token::Token>);
    spawn(async move {
        let mut tokens = push_token::tokens();
        loop {
            let now = tokens.borrow_and_update().clone();
            token.set(now);
            if tokens.changed().await.is_err() {
                break;
            }
        }
    });
    let (permission_settled, asking_permission) = (stored(false), stored(false));
    let (token_asked, given) = (stored(false), stored(std::collections::HashSet::<(PathBuf, String, String)>::new()));
    let taken_back = stored(std::collections::HashSet::<PathBuf>::new());
    // Run permission prompts and push-token requests in a task owned by `push_here` rather than
    // inside `effect`: showing Android's runtime permission dialog pauses the Activity (changing
    // `lifecycle()`), which re-runs the effect and would otherwise cancel a task spawned inside it
    // before `push_token::ask()` ever runs.
    let (ask_tx, mut ask_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    spawn(async move {
        while ask_rx.recv().await.is_some() {
            #[cfg(target_os = "android")]
            {
                // On Android, FCM registration does not require `POST_NOTIFICATIONS`; start it
                // right away so the token is ready even while the system permission sheet is up.
                if !token_asked.replace(true) {
                    push_token::ask();
                }
            }
            if !permission_settled.get() {
                match notification_permission().await {
                    NotificationPermission::Default => {
                        request_notification_permission().await;
                        permission_settled.replace(true);
                    }
                    NotificationPermission::Granted | NotificationPermission::Denied => {
                        permission_settled.replace(true);
                    }
                    // On Android, `environment.notifications` is set once `nativeSetEnvironment`
                    // arrives; leave `permission_settled` false so we retry once ready.
                    NotificationPermission::Unavailable => {}
                }
            }
            #[cfg(not(target_os = "android"))]
            {
                if !token_asked.replace(true) {
                    push_token::ask();
                }
            }
            asking_permission.replace(false);
        }
    });
    let prefs = desk.prefs();
    effect(move || {
        let elsewhere: Vec<(Host, bool)> = desk
            .hosts()
            .into_iter()
            .filter(|host| host.elsewhere())
            .map(|host| {
                let connected = host.connected();
                let _ = host.settings();
                (host, connected)
            })
            .collect();
        if elsewhere.is_empty() {
            return;
        }
        for (host, connected) in &elsewhere {
            if !*connected {
                let home = host.place().home().clone();
                given.with(|given| given.retain(|(at, _, _)| *at != home));
            }
        }
        if !prefs.notifications() {
            given.with(|given| given.clear());
            for (host, connected) in elsewhere {
                if connected
                    && taken_back.with(|taken| taken.insert(host.place().home().clone()))
                    && !host.ask(icebow_proto::Call::Unpush {})
                {
                    taken_back.with(|taken| {
                        taken.remove(host.place().home());
                    });
                }
            }
            return;
        }
        taken_back.with(|taken| taken.clear());
        let have_token = token.get().is_some();
        if lifecycle() == Lifecycle::Active {
            if !permission_settled.get() && !asking_permission.replace(true) {
                let _ = ask_tx.send(());
            } else if !have_token {
                // Retry token registration on foreground if an earlier attempt failed (e.g. offline).
                push_token::ask();
            }
        }
        let Some(token) = token.get() else { return };
        for (host, connected) in elsewhere {
            if !connected {
                continue;
            }
            let Some(host_id) = host.host_id() else { continue };
            let key = (host.place().home().clone(), host_id.0.clone(), token.value.clone());
            if given.with(|given| !given.contains(&key)) {
                let derived = token.key.as_deref().and_then(|master| icebow_link::push_host_key(master, &host_id));
                let (value, sandbox, kind) = (token.value.clone(), token.sandbox, token.kind);
                if host.ask(icebow_proto::Call::Push { token: value, sandbox, key: derived, kind }) {
                    given.with(|given| {
                        given.insert(key);
                    });
                }
            }
        }
    });
}

type IndexedKey<'a> = (usize, &'a str);

fn resolve_parent_indexed<'a>(
    host_idx: usize,
    session: &'a SessionSummary,
    index: &HostIndex,
) -> Option<IndexedKey<'a>> {
    if let Some(role) = &session.role {
        let parent_host = index.resolve_sidecar_host(host_idx, role)?;
        return Some((parent_host, role.parent.0.as_str()));
    }
    let asker = session.from.as_ref()?;
    let parent_host = index.resolve_asker_host(host_idx, asker)?;
    Some((parent_host, asker.session.0.as_str()))
}

fn sessions_with_running_children<'a>(
    slices: &[(Host, &'a [SessionSummary])],
    index: &HostIndex,
) -> (HashMap<IndexedKey<'a>, IndexedKey<'a>>, HashSet<IndexedKey<'a>>) {
    let mut parents = HashMap::new();
    for (host_idx, (_, sessions)) in slices.iter().enumerate() {
        for session in *sessions {
            if let Some(parent) = resolve_parent_indexed(host_idx, session, index) {
                parents.insert((host_idx, session.id.0.as_str()), parent);
            }
        }
    }
    let mut busy_parents = HashSet::new();
    if parents.is_empty() {
        return (parents, busy_parents);
    }
    for (host_idx, (_, sessions)) in slices.iter().enumerate() {
        for session in *sessions {
            let active = !session.archived
                && (matches!(session.state, SessionState::Running | SessionState::Waiting)
                    || session.retrying()
                    || notice::has_background_jobs(session));
            if !active {
                continue;
            }
            let mut cursor = (host_idx, session.id.0.as_str());
            for _ in 0..32 {
                let Some(&parent) = parents.get(&cursor) else { break };
                if !busy_parents.insert(parent) {
                    break;
                }
                cursor = parent;
            }
        }
    }
    (parents, busy_parents)
}

pub(crate) fn watch(desk: Desk, reveal: impl Fn() + Copy + 'static) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    push_here(desk);
    #[cfg(target_os = "android")]
    effect(move || {
        android::set_foreground(lifecycle() == Lifecycle::Active);
    });
    // Deliver and clear local notifications in FIFO order on a task owned by `watch` rather than
    // inside an `effect`, so subsequent reactive updates cannot cancel an in-flight call.
    let (show_tx, mut show_rx) = tokio::sync::mpsc::unbounded_channel::<LocalNotice>();
    spawn(async move {
        while let Some(op) = show_rx.recv().await {
            match op {
                LocalNotice::Show(notice, answers) => {
                    if notification_permission().await == NotificationPermission::Default {
                        request_notification_permission().await;
                    }
                    let notice = *notice;
                    let left = match answers {
                        Some(answers) => ask(notice, &answers),
                        None => show_plain(notice),
                    };
                    if let Some(notice) = left {
                        show_notification(notice).await;
                    }
                }
                LocalNotice::Close(id) => close_local_now(id),
            }
        }
    });
    let plugin_targets = Arc::new(Mutex::new(PluginNoticeTargets::new()));
    let host_ids = stored(HashMap::<PathBuf, u32>::new());
    let seen = stored(Seen::<(u32, SessionId)>::default());
    let missed = stored(0_u32);
    let last_badge = stored(Cell::new(None::<u32>));
    let watch_owner = Owner::current();
    let held_done = stored(HashMap::<(PathBuf, SessionId), u64>::new());
    let next_hold = stored(0_u64);
    let prefs = desk.prefs();
    let show_sessions = show_tx.clone();
    let publish_badge = move |count: u32| {
        if last_badge.with(|cell| cell.replace(Some(count)) != Some(count)) {
            set_badge(count);
        }
    };
    effect(move || {
        let hosts = desk.hosts();
        let away = lifecycle() != Lifecycle::Active;
        let notifying = untracked(|| prefs.notifications());
        crate::host::with_all_sessions_structural(&hosts, |slices| {
            let (host_index, host_num_ids, parents, busy_parents) = untracked(|| {
                let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
                let index = HostIndex::new(&slice_hosts);
                let num_ids: Vec<u32> = host_ids.with(|map| {
                    (0..slice_hosts.len())
                        .map(|i| {
                            let home = index.home(i);
                            if let Some(&id) = map.get(home) {
                                id
                            } else {
                                let next = map.len() as u32;
                                map.insert(home.to_path_buf(), next);
                                next
                            }
                        })
                        .collect()
                });
                let (parents, busy_parents) = sessions_with_running_children(slices, &index);
                (index, num_ids, parents, busy_parents)
            });

            let mut heard: Vec<(News, Notice, usize, &SessionSummary)> = Vec::new();
            let mut needing = 0_u32;
            seen.with(|seen| {
                for (host_idx, (host, sessions)) in slices.iter().enumerate() {
                    let host_num = host_num_ids[host_idx];
                    for session in *sessions {
                        if session.state == SessionState::Waiting && !desk.is_muted(host, &session.id) {
                            needing += 1;
                        }
                        let idx_key = (host_idx, session.id.0.as_str());
                        let seen_key = (host_num, session.id.clone());
                        let parent_seen = parents
                            .get(&idx_key)
                            .map(|&(p_idx, p_sid)| (host_num_ids[p_idx], SessionId(p_sid.to_owned())));
                        if let Some((news, notice)) = seen.heard_with_ref(
                            &seen_key,
                            session,
                            parent_seen.as_ref(),
                            busy_parents.contains(&idx_key),
                        ) && away
                        {
                            heard.push((news, notice, host_idx, session));
                        }
                    }
                }
            });

            if !away {
                missed.replace(0);
                held_done.with(|held| {
                    if !held.is_empty() {
                        held.clear();
                    }
                });
            } else {
                held_done.with(|held| {
                    if !held.is_empty() {
                        held.retain(|key, _| {
                            let Some(h_idx) = host_index.index_of_home(&key.0) else {
                                return false;
                            };
                            if busy_parents.contains(&(h_idx, key.1.0.as_str())) {
                                return false;
                            }
                            let (host, sessions) = slices[h_idx];
                            sessions.iter().find(|s| s.id == key.1).is_some_and(|session| {
                                !desk.is_muted(&host, &session.id) && !notice::cancel_held_done(session)
                            })
                        });
                    }
                });
            }

            for (news, notice, host_idx, session) in heard {
                let host = host_index.host(host_idx);
                let home = host_index.home_buf(host_idx);
                let key = (home.clone(), session.id.clone());
                held_done.with(|held| {
                    held.remove(&key);
                });
                if desk.is_muted(&host, &session.id) {
                    continue;
                }
                if news == News::Done && notice::should_hold_done(session) {
                    let token = next_hold.with(|n| {
                        *n = n.wrapping_add(1);
                        *n
                    });
                    held_done.with(|held| {
                        held.insert(key.clone(), token);
                    });
                    let notification = shown(news, notice, &host, &home, session);
                    let session_id = session.id.clone();
                    let show_held = show_sessions.clone();
                    watch_owner.run(|| {
                        drop(spawn(async move {
                            timer(notice::DONE_HOLD).await;
                            let still_held = held_done
                                .try_with(|held| {
                                    if held.get(&key).copied() == Some(token) {
                                        held.remove(&key);
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if !still_held || untracked(|| lifecycle() == Lifecycle::Active) {
                                return;
                            }
                            if untracked(|| desk.is_muted(&host, &session_id)) {
                                return;
                            }
                            let _ = missed.try_with(|m| *m += 1);
                            let needing = untracked(|| {
                                let hosts = desk.hosts();
                                crate::host::with_all_sessions_structural(&hosts, |slices| {
                                    slices
                                        .iter()
                                        .map(|(h, list)| {
                                            list.iter()
                                                .filter(|s| {
                                                    s.state == SessionState::Waiting && !desk.is_muted(h, &s.id)
                                                })
                                                .count() as u32
                                        })
                                        .sum::<u32>()
                                })
                            });
                            if let Some(missed_now) = missed.try_with(|m| *m) {
                                publish_badge(needing + missed_now);
                            }
                            if untracked(|| prefs.notifications() && !host.pushes()) {
                                show(notification, None, &show_held);
                            }
                        }));
                    });
                    continue;
                }
                if news != News::NeedsYou {
                    missed.with(|missed| *missed += 1);
                }
                if !notifying || untracked(|| host.pushes()) {
                    continue;
                }
                let answers = notice.answers.clone().map(|asked| answers(home.clone(), session.id.clone(), asked));
                show(shown(news, notice, &host, &home, session), answers, &show_sessions);
            }
            publish_badge(needing + missed.get());
        });
    });
    let asked = stored(HashMap::<PathBuf, RemoteAskingKey>::new());
    let show_asking = show_tx.clone();
    effect(move || {
        let away = lifecycle() != Lifecycle::Active;
        for host in desk.hosts().into_iter().filter(|host| host.elsewhere()) {
            let home = host.place().home().clone();
            let asking = host.asking_state();
            let unpaired = matches!(host.link(), icebow_client::Link::Unpaired);
            let at_computer = host.asking_at_computer();
            let password = host.password_ask().map(|p| (p.window, p.says));
            let key = asking.filter(|&a| a).map(|_| RemoteAskingKey { at_computer, password });
            let can_notify = !untracked(|| host.pushes() || !prefs.notifications());
            let notify = asked
                .with(|notified| should_notify_remote_asking(notified, &home, asking, key, unpaired, away, can_notify));
            if notify {
                let name = untracked(|| host.host_name()).unwrap_or_else(|| "A computer".into());
                show(asking_notice(&name, &home, at_computer), None, &show_asking);
            }
        }
    });
    let show_plugins = show_tx;
    let targets_watch = Arc::clone(&plugin_targets);
    effect(move || {
        let away = untracked(|| lifecycle() != Lifecycle::Active);
        let notifying = untracked(|| prefs.notifications());
        for host in desk.hosts() {
            let commands = host.take_notices();
            if commands.is_empty() {
                continue;
            }
            let home = host.place().home().clone();
            let pushed_instead = away && untracked(|| host.pushes());
            for command in commands {
                match command {
                    PluginNoticeCommand::Post { plugin, id, title, body, session } => {
                        let local_id = plugin_named(&home, &plugin, &id);
                        let target = session.map(|sid| (home.clone(), sid));
                        targets_watch.lock().unwrap_or_else(|e| e.into_inner()).insert(local_id.clone(), target);
                        if notifying && !pushed_instead {
                            show(Notification::new(local_id, title, body), None, &show_plugins);
                        }
                    }
                    PluginNoticeCommand::Clear { plugin, id } => {
                        let local_id = plugin_named(&home, &plugin, &id);
                        targets_watch.lock().unwrap_or_else(|e| e.into_inner()).remove(&local_id);
                        close_local(local_id, &show_plugins);
                    }
                    PluginNoticeCommand::Unknown => {}
                }
            }
        }
    });
    let (tell, mut heard) = heard();
    let targets_heard = Arc::clone(&plugin_targets);
    spawn(async move {
        while let Some(heard) = heard.recv().await {
            if let Some(resolved) = resolve_heard(heard, &targets_heard) {
                act(desk, resolved, reveal);
            }
        }
    });
    let targets_press = Arc::clone(&plugin_targets);
    spawn(async move {
        loop {
            if let Some(heard) = pressed(&next_notification_press().await, &targets_press) {
                drop(tell.send(heard));
            }
        }
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemoteAskingKey {
    at_computer: bool,
    password: Option<(u64, String)>,
}

/// Decides whether a remote host's system prompt should emit a local notification now.
///
/// - Only marks the prompt notified once a notification is actually delivered, so a prompt that
///   starts in the foreground still notifies when switching away while it waits.
/// - Preserves the last notified prompt across transient disconnects (`asking == None`), clearing
///   only on authoritative dismissal (`Some(false)`) or unpair (`unpaired == true`), so reconnecting
///   while the same prompt is still active does not send a duplicate notification.
fn should_notify_remote_asking(
    notified: &mut HashMap<PathBuf, RemoteAskingKey>,
    home: &std::path::Path,
    asking: Option<bool>,
    key: Option<RemoteAskingKey>,
    unpaired: bool,
    away: bool,
    can_notify_locally: bool,
) -> bool {
    if unpaired {
        notified.remove(home);
        return false;
    }
    match asking {
        None => false,
        Some(false) => {
            notified.remove(home);
            false
        }
        Some(true) => {
            let key = key.unwrap_or(RemoteAskingKey { at_computer: false, password: None });
            if away && can_notify_locally && notified.get(home) != Some(&key) {
                notified.insert(home.to_path_buf(), key);
                true
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_from_a_notification_names_the_choice_the_request_the_session_and_its_host() {
        let answers = Answers {
            home: PathBuf::from("/Users/ada/.icebow/hosts/the studio: PC"),
            session: SessionId("w12".into()),
            request: "r1".into(),
            allow: "allow_once".into(),
            deny: "reject".into(),
        };
        let chosen = |choice: &str| Heard::Choose {
            of: Of::Home(answers.home.clone()),
            session: answers.session.clone(),
            request: answers.request.clone(),
            choice: choice.to_owned(),
        };
        assert_eq!(answer_naming(&answers.named(&answers.allow)), Some(chosen("allow_once")));
        assert_eq!(answer_naming(&answers.named(&answers.deny)), Some(chosen("reject")));
        assert_eq!(local_notice_token().len(), 64);
        assert!(answers.named(&answers.allow).contains(local_notice_token()));
        // Forged toast arguments without the per-process 256-bit token or with a wrong token must be rejected.
        let without_token =
            ["answer", "allow_once", "r1", "w12", "/Users/ada/.icebow/hosts/the studio: PC"].join(&BETWEEN.to_string());
        let wrong_token = [
            "answer",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "allow_once",
            "r1",
            "w12",
            "/Users/ada/.icebow/hosts/the studio: PC",
        ]
        .join(&BETWEEN.to_string());
        assert_eq!(answer_naming(&without_token), None);
        assert_eq!(answer_naming(&wrong_token), None);
        assert_eq!(answer_naming("session:w12:/Users/ada/.icebow"), None);

        // A notice's button answers; the notice itself opens its session, and never answers.
        let targets = Mutex::new(PluginNoticeTargets::new());
        let id = named(&answers.home, &answers.session);
        let button = |action: String| pressed(&NotificationPress::new(id.clone(), Some(action)), &targets);
        assert_eq!(button(answers.named("allow_once")), Some(chosen("allow_once")));
        assert_eq!(button(wrong_token), None);
        let open = Heard::Open { of: Of::Home(answers.home.clone()), session: answers.session.clone() };
        assert_eq!(pressed(&NotificationPress::new(id.clone(), None), &targets), Some(open));
        assert_eq!(pressed(&NotificationPress::new(answers.named("allow_once"), None), &targets), None);
    }

    #[test]
    fn plugin_notices_route_presses_to_session_or_app_and_update_on_replacement() {
        let home = PathBuf::from("/Users/ada/.icebow/hosts/studio");
        let id_a = plugin_named(&home, "linear", "eng-41");
        let id_b = plugin_named(&home, "linear", "eng-42");
        assert_ne!(id_a, id_b);
        assert_eq!(naming(&id_a), None);
        assert_eq!(asking_naming(&id_a), None);

        let targets = Mutex::new(PluginNoticeTargets::new());
        targets.lock().unwrap().insert(id_a.clone(), None);
        assert_eq!(pressed(&NotificationPress::new(id_a.clone(), None), &targets), Some(Heard::Reveal));

        // Replacing the same notice id with a session updates where pressing it opens.
        targets.lock().unwrap().insert(id_a.clone(), Some((home.clone(), SessionId("w7".into()))));
        assert_eq!(
            pressed(&NotificationPress::new(id_a, None), &targets),
            Some(Heard::Open { of: Of::Home(home), session: SessionId("w7".into()) })
        );

        // Unregistered plugin notice (e.g. after app restart) still brings the app to front.
        assert_eq!(pressed(&NotificationPress::new(id_b, None), &targets), Some(Heard::Reveal));
    }

    #[test]
    fn a_computer_asking_is_named_by_its_hosts_folder_and_not_taken_for_a_session() {
        let home = PathBuf::from("/Users/ada/.icebow/hosts/the studio: Mac");
        let id = asking_named(&home);
        assert_eq!(asking_naming(&id), Some(home));
        assert_eq!(naming(&id), None);
        assert_eq!(asking_naming("session:w12:/Users/ada/.icebow"), None);
    }

    #[test]
    fn a_notification_names_its_session_and_its_hosts_folder() {
        let home = "/Users/ada/.icebow/hosts/the studio: PC";
        assert_eq!(naming(&format!("session:w12:{home}")), Some((PathBuf::from(home), SessionId("w12".into()))));
        assert_eq!(naming("something else"), None);
    }

    #[test]
    fn remote_system_prompt_notifies_when_switching_away_after_starting_in_foreground() {
        let home = PathBuf::from("/Users/ada/.icebow/hosts/ROCKYPC");
        let mut notified = HashMap::new();
        let prompt = Some(RemoteAskingKey { at_computer: true, password: None });

        // Prompt arrives while Icebow is active in the foreground: no local notification yet,
        // and must NOT latch `notified`.
        assert!(!should_notify_remote_asking(&mut notified, &home, Some(true), prompt.clone(), false, false, true));

        // User switches away while the remote system prompt is still waiting: notify once.
        assert!(should_notify_remote_asking(&mut notified, &home, Some(true), prompt.clone(), false, true, true));

        // Re-evaluating while still asking & away must not duplicate the notification.
        assert!(!should_notify_remote_asking(&mut notified, &home, Some(true), prompt.clone(), false, true, true));

        // Authoritative dismissal clears the latch, so a new prompt notifies once again.
        assert!(!should_notify_remote_asking(&mut notified, &home, Some(false), None, false, true, true));
        assert!(should_notify_remote_asking(&mut notified, &home, Some(true), prompt, false, true, true));
    }

    #[test]
    fn remote_system_prompt_does_not_repeat_across_transient_disconnect_reconnect() {
        let home = PathBuf::from("/Users/ada/.icebow/hosts/ROCKYPC");
        let mut notified = HashMap::new();
        let prompt = Some(RemoteAskingKey { at_computer: true, password: None });

        // Initial prompt while away notifies once.
        assert!(should_notify_remote_asking(&mut notified, &home, Some(true), prompt.clone(), false, true, true));

        // Transient disconnect clears `host.asking` to `None` (unknown) — must preserve latch.
        assert!(!should_notify_remote_asking(&mut notified, &home, None, None, false, true, true));

        // Reconnect reports the SAME active prompt again: must NOT duplicate the notification!
        assert!(!should_notify_remote_asking(&mut notified, &home, Some(true), prompt.clone(), false, true, true));

        // A distinct password prompt window on the host DOES notify once.
        let other = Some(RemoteAskingKey { at_computer: false, password: Some((42, "Touch ID".into())) });
        assert!(should_notify_remote_asking(&mut notified, &home, Some(true), other, false, true, true));

        // Unpairing always clears the latch.
        assert!(!should_notify_remote_asking(&mut notified, &home, None, None, true, true, true));
        assert!(should_notify_remote_asking(&mut notified, &home, Some(true), prompt, false, true, true));
    }

    #[test]
    fn android_plain_local_notices_route_session_screen_and_plugin_presses() {
        use serde_json::json;

        let home = PathBuf::from("/Users/ada/.icebow/hosts/studio");
        let targets = Mutex::new(PluginNoticeTargets::new());
        let plugin_session_id = plugin_named(&home, "linear", "eng-41");
        let plugin_app_id = plugin_named(&home, "linear", "eng-42");
        targets.lock().unwrap().insert(plugin_session_id.clone(), Some((home.clone(), SessionId("w7".into()))));
        targets.lock().unwrap().insert(plugin_app_id.clone(), None);

        let session_id = named(&home, &SessionId("w12".into()));
        let resolved_session = android_pressed_heard(&json!({
            "icebow_local_open": "notice",
            "icebow_local_id": session_id,
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(
            resolved_session,
            Some(Heard::Open { of: Of::Home(home.clone()), session: SessionId("w12".into()) })
        );

        let screen_id = asking_named(&home);
        let resolved_screen = android_pressed_heard(&json!({
            "icebow_local_open": "notice",
            "icebow_local_id": screen_id,
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(resolved_screen, Some(Heard::Look { of: Of::Home(home.clone()) }));

        let resolved_plugin_session = android_pressed_heard(&json!({
            "icebow_local_open": "notice",
            "icebow_local_id": plugin_session_id,
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(
            resolved_plugin_session,
            Some(Heard::Open { of: Of::Home(home.clone()), session: SessionId("w7".into()) })
        );

        let resolved_plugin_app = android_pressed_heard(&json!({
            "icebow_local_open": "notice",
            "icebow_local_id": plugin_app_id,
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(resolved_plugin_app, Some(Heard::Reveal));

        let resolved_unregistered = android_pressed_heard(&json!({
            "icebow_local_open": "notice",
            "icebow_local_id": plugin_named(&home, "linear", "eng-99"),
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(resolved_unregistered, Some(Heard::Reveal));

        let resolved_local_ask = android_pressed_heard(&json!({
            "icebow_local_open": "session",
            "home": home.to_string_lossy(),
            "session": "w12",
        }))
        .and_then(|h| resolve_heard(h, &targets));
        assert_eq!(
            resolved_local_ask,
            Some(Heard::Open { of: Of::Home(home.clone()), session: SessionId("w12".into()) })
        );

        let host = HostId("h1".into());
        assert_eq!(
            android_pressed_heard(&json!({ "opens": "session", "host": "h1", "session": "w8" })),
            Some(Heard::Open { of: Of::Host(host.clone()), session: SessionId("w8".into()) })
        );
        assert_eq!(
            android_pressed_heard(&json!({ "opens": "screen", "host": "h1" })),
            Some(Heard::Look { of: Of::Host(host.clone()) })
        );
        assert_eq!(
            android_pressed_heard(&json!({ "opens": "rex", "host": "h1" })),
            Some(Heard::Rex { of: Of::Host(host) })
        );
        assert_eq!(android_pressed_heard(&json!({ "opens": "app", "host": "h1" })), Some(Heard::Reveal));
    }
}
