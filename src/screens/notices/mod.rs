use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::OnceLock,
};

use icebow_proto::{
    HostId, SessionId, SessionState,
    notice::{self, News, Notice, Seen},
};
use nsh_core::{
    notifications::{Notification, NotificationPermission},
    platform::Lifecycle,
    prelude::*,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::{
    desk::{Desk, Listed},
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
#[cfg(target_os = "windows")]
mod toast;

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
/// its host's screen, or opened its host's Rex terminal inspector.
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
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
const ALLOW: &str = "app.screens_notices.allow_once";
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
const DENY: &str = "app.screens_notices.deny";
const BETWEEN: char = '\u{1f}';

pub(super) fn local_notice_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut raw = [0u8; 32];
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            unsafe extern "C" {
                fn arc4random_buf(buf: *mut std::ffi::c_void, nbytes: usize);
            }
            unsafe {
                arc4random_buf(raw.as_mut_ptr().cast(), raw.len());
            }
        }
        #[cfg(windows)]
        {
            const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
            #[link(name = "bcrypt")]
            unsafe extern "system" {
                fn BCryptGenRandom(
                    h_algorithm: *mut std::ffi::c_void,
                    pb_buffer: *mut u8,
                    cb_buffer: u32,
                    dw_flags: u32,
                ) -> i32;
            }
            let status = unsafe {
                BCryptGenRandom(
                    std::ptr::null_mut(),
                    raw.as_mut_ptr(),
                    raw.len() as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            assert_eq!(status, 0, "BCryptGenRandom failed: {status:#x}");
        }
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
        {
            use std::io::Read;
            let ok = std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut raw)).is_ok();
            if !ok {
                let nanos =
                    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
                let mut state =
                    nanos ^ (u64::from(std::process::id()).rotate_left(17)) ^ (&raw as *const _ as usize as u64);
                for chunk in raw.chunks_exact_mut(8) {
                    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                    let mut z = state;
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    z ^= z >> 31;
                    chunk.copy_from_slice(&z.to_le_bytes());
                }
            }
        }
        raw.iter().map(|b| format!("{b:02x}")).collect()
    })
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
    #[cfg(any(target_os = "windows", test))]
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
        log::warn!("notices: rejected unverified toast action");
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

fn ask(notice: &Notification, answers: &Answers) -> bool {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::ask(notice, answers);
    #[cfg(target_os = "android")]
    return android::ask(notice, answers);
    #[cfg(target_os = "windows")]
    return toast::ask(notice, answers);
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android", target_os = "windows")))]
    {
        let _ = (notice, answers);
        false
    }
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

fn answers(listed: &Listed, asked: notice::Answers) -> Answers {
    let (home, session) = listed.key();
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
    }
}

fn shown(notice: Notice, listed: &Listed) -> Notification {
    Notification::new(named(listed), notice.title, notice.body)
}

fn named(listed: &Listed) -> String {
    let (home, session) = listed.key();
    format!("session:{}:{}", session.0, home.display())
}

fn naming(id: &str) -> Option<(PathBuf, SessionId)> {
    let (session, home) = id.strip_prefix("session:")?.split_once(':')?;
    Some((PathBuf::from(home), SessionId(session.to_owned())))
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

fn show(notice: Notification, answers: Option<Answers>, show_tx: &UnboundedSender<(Notification, Option<Answers>)>) {
    drop(show_tx.send((notice, answers)));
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

type SessionKey = (PathBuf, SessionId);

fn parent_key(listed: &Listed, hosts: &[Host]) -> Option<SessionKey> {
    if let Some(role) = &listed.session.role {
        return crate::desk::order::resolve_sidecar_parent(&listed.key(), role, hosts);
    }
    let asker = listed.session.from.as_ref()?;
    let on = asker.on.trim();
    if on.is_empty() {
        return Some((listed.host.place().home().clone(), asker.session.clone()));
    }
    let host = hosts.iter().find(|host| host.answers_to(on))?;
    Some((host.place().home().clone(), asker.session.clone()))
}

fn sessions_with_running_children(
    sessions: &[Listed],
    hosts: &[Host],
) -> (HashMap<SessionKey, SessionKey>, HashSet<SessionKey>) {
    let mut parents = HashMap::new();
    for listed in sessions {
        if let Some(parent) = parent_key(listed, hosts) {
            parents.insert(listed.key(), parent);
        }
    }
    let mut busy_parents = HashSet::new();
    for listed in sessions {
        let active = !listed.session.archived
            && (matches!(listed.session.state, SessionState::Running | SessionState::Waiting)
                || listed.session.retrying()
                || notice::has_background_jobs(&listed.session));
        if !active {
            continue;
        }
        let mut cursor = listed.key();
        for _ in 0..32 {
            let Some(parent) = parents.get(&cursor).cloned() else { break };
            if !busy_parents.insert(parent.clone()) {
                break;
            }
            cursor = parent;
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
    // Deliver local notifications on a task owned by `watch` rather than inside an `effect`, so
    // subsequent reactive updates cannot cancel an in-flight `show_notification`.
    let (show_tx, mut show_rx) = tokio::sync::mpsc::unbounded_channel::<(Notification, Option<Answers>)>();
    spawn(async move {
        while let Some((notice, answers)) = show_rx.recv().await {
            if notification_permission().await == NotificationPermission::Default {
                request_notification_permission().await;
            }
            if answers.is_some_and(|answers| ask(&notice, &answers)) {
                continue;
            }
            show_notification(notice).await;
        }
    });
    let seen = stored(Seen::<(PathBuf, SessionId)>::default());
    let missed = stored(0_u32);
    let held_done = stored(HashMap::<(PathBuf, SessionId), u64>::new());
    let next_hold = stored(0_u64);
    let prefs = desk.prefs();
    let show_sessions = show_tx.clone();
    effect(move || {
        let sessions = desk.sessions();
        let away = lifecycle() != Lifecycle::Active;
        let notifying = untracked(|| prefs.notifications());
        let (parents, busy_parents) = untracked(|| {
            let hosts = desk.hosts();
            sessions_with_running_children(&sessions, &hosts)
        });
        let heard: Vec<(News, Notice, &Listed)> = seen.with(|seen| {
            sessions
                .iter()
                .filter_map(|listed| {
                    let key = listed.key();
                    let parent = parents.get(&key).cloned();
                    let (news, notice) =
                        seen.heard_with(key.clone(), &listed.session, parent, busy_parents.contains(&key))?;
                    Some((news, notice, listed))
                })
                .collect()
        });
        if !away {
            missed.replace(0);
            held_done.with(|held| held.clear());
        } else {
            held_done.with(|held| {
                held.retain(|key, _| {
                    !busy_parents.contains(key)
                        && sessions.iter().find(|listed| listed.key() == *key).is_some_and(|listed| {
                            !desk.is_muted(&listed.host, &listed.session.id)
                                && !notice::cancel_held_done(&listed.session)
                        })
                });
            });
        }
        for (news, notice, listed) in heard.into_iter().filter(|_| away) {
            let key = listed.key();
            held_done.with(|held| {
                held.remove(&key);
            });
            if desk.is_muted(&listed.host, &listed.session.id) {
                continue;
            }
            if news == News::Done && notice::should_hold_done(&listed.session) {
                let token = next_hold.with(|n| {
                    *n = n.wrapping_add(1);
                    *n
                });
                held_done.with(|held| {
                    held.insert(key.clone(), token);
                });
                let notification = shown(notice, listed);
                let host = listed.host;
                let session_id = listed.session.id.clone();
                let show_held = show_sessions.clone();
                spawn(async move {
                    timer(notice::DONE_HOLD).await;
                    let still_held = held_done.with(|held| {
                        if held.get(&key).copied() == Some(token) {
                            held.remove(&key);
                            true
                        } else {
                            false
                        }
                    });
                    if !still_held || untracked(|| lifecycle() == Lifecycle::Active) {
                        return;
                    }
                    if untracked(|| desk.is_muted(&host, &session_id)) {
                        return;
                    }
                    missed.with(|m| *m += 1);
                    let needing = untracked(|| {
                        desk.sessions()
                            .iter()
                            .filter(|l| {
                                !desk.is_muted(&l.host, &l.session.id) && l.session.state == SessionState::Waiting
                            })
                            .count() as u32
                    });
                    set_badge(needing + missed.get());
                    if untracked(|| prefs.notifications() && !host.pushes()) {
                        show(notification, None, &show_held);
                    }
                });
                continue;
            }
            if news != News::NeedsYou {
                missed.with(|missed| *missed += 1);
            }
            if !notifying || untracked(|| listed.host.pushes()) {
                continue;
            }
            let answers = notice.answers.clone().map(|asked| answers(listed, asked));
            show(shown(notice, listed), answers, &show_sessions);
        }
        let needing = sessions
            .iter()
            .filter(|listed| {
                !desk.is_muted(&listed.host, &listed.session.id) && listed.session.state == SessionState::Waiting
            })
            .count() as u32;
        set_badge(needing + missed.get());
    });
    let asked = stored(HashMap::<PathBuf, bool>::new());
    effect(move || {
        let away = lifecycle() != Lifecycle::Active;
        for host in desk.hosts().into_iter().filter(|host| host.elsewhere()) {
            let (home, asking) = (host.place().home().clone(), host.asking());
            let before = asked.with(|asked| asked.insert(home.clone(), asking)).unwrap_or(false);
            if asking && !before && away && !untracked(|| host.pushes() || !prefs.notifications()) {
                let name = untracked(|| host.host_name()).unwrap_or_else(|| "A computer".into());
                let at_computer = untracked(|| host.asking_at_computer());
                show(asking_notice(&name, &home, at_computer), None, &show_tx);
            }
        }
    });
    let (tell, mut heard) = heard();
    spawn(async move {
        while let Some(heard) = heard.recv().await {
            act(desk, heard, reveal);
        }
    });
    spawn(async move {
        loop {
            let pressed = next_notification_press().await;
            if let Some(heard) = answer_naming(&pressed) {
                drop(tell.send(heard));
            } else if let Some((home, session)) = naming(&pressed) {
                drop(tell.send(Heard::Open { of: Of::Home(home), session }));
            } else if let Some(home) = asking_naming(&pressed) {
                drop(tell.send(Heard::Look { of: Of::Home(home) }));
            }
        }
    });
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
}
