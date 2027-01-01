//! Notices this host pushes to phones, where Icebow sleeps between looks: a session that needs the
//! person, ends its turn, has its CI fail or its pull request offer something, and this computer's
//! system asking to allow something. A phone gives the host the token Apple's APNs or Google's FCM
//! reaches it by (`devices.push`); each notice goes to Icebow's push service (services/push), which
//! passes it on to APNs or FCM, as only the service holds Icebow's signing credentials. Neither
//! reads what a notice says: it is sealed with a key the phone gave with its token, and opened on
//! the phone by Icebow's notice extension (packaging/ios/notices on iOS, packaging/android/notices
//! on Android); what goes in the clear is the host and session it opens.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{
    Bytes, DeviceId, Event, HostId, ProxySettings, PushKind, SessionId, SessionState, SessionSummary, THIS_COMPUTER,
    notice::{self, News, Notice, Opens, Seen},
};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    hmac,
};
use rusqlite::params;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    host::shared::{Change, Settings, Shared, Tallied, Tally},
    machine::screen::Prompts,
};

/// Icebow's push service, which `ICEBOW_PUSH` replaces, or turns off with `off`.
const SERVICE: &str = "https://push.icebow.dev/v1/push";
const SENDING: Duration = Duration::from_secs(20);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// How long a notice is kept for a push service that says when it takes more. Later, it is no news.
const LONGEST_KEPT: Duration = Duration::from_mins(2);
/// What Apple shows of a notice, and what a phone shows of one it cannot open.
const SEALED: [&str; 2] = ["Icebow", "A session has news."];

/// Where this host's notices go: the push service it hands them to, unless it pushes none.
pub(in crate::host) fn service() -> Option<String> {
    let named = std::env::var("ICEBOW_PUSH").unwrap_or_else(|_| SERVICE.to_owned());
    Some(named.trim().to_owned()).filter(|named| !named.is_empty() && named != "off")
}

/// The bearer token a push service of the person's own asks hosts for (its `PUSH_TOKEN`), named by
/// `ICEBOW_PUSH_TOKEN`. Icebow's public service asks none: every host would hold it, so it would
/// keep nobody out.
fn service_token() -> Option<String> {
    std::env::var("ICEBOW_PUSH_TOKEN").ok().map(|token| token.trim().to_owned()).filter(|token| !token.is_empty())
}

pub(in crate::host) struct Pushes {
    shared: Arc<Shared>,
    service: Option<String>,
    token: Option<String>,
    http: Mutex<Option<(ProxySettings, reqwest::Client)>>,
    done_hold: Duration,
    active_errands: Tally,
}

impl Pushes {
    pub(in crate::host) fn new(shared: Arc<Shared>, service: Option<String>) -> Arc<Self> {
        let active_proxy = icebow_link::proxy();
        let (service, http) = match service {
            Some(url) => match client() {
                Ok(client) => (Some(url), Some((active_proxy, client))),
                Err(why) => {
                    crate::host_log!("notices will not be pushed to phones: {why:#}");
                    (None, None)
                }
            },
            None => (None, None),
        };
        Arc::new(Self {
            shared,
            service,
            token: service_token(),
            http: Mutex::new(http),
            done_hold: notice::DONE_HOLD,
            active_errands: Tally::default(),
        })
    }

    #[cfg(test)]
    fn with_done_hold(shared: Arc<Shared>, service: Option<String>, done_hold: Duration) -> Arc<Self> {
        let active_proxy = icebow_link::proxy();
        let http = service.as_ref().and_then(|_| client().ok().map(|c| (active_proxy, c)));
        Arc::new(Self {
            shared,
            service,
            token: None,
            http: Mutex::new(http),
            done_hold,
            active_errands: Tally::default(),
        })
    }

    pub(in crate::host) fn track_errand(&self, parent: &SessionId) -> Tallied {
        self.active_errands.hold(parent)
    }

    fn has_active_errands(&self, parent: &SessionId) -> bool {
        self.active_errands.of(parent) > 0
    }

    /// The session on this computer that `session` is beside, or that asked for it.
    pub(in crate::host) fn parent_of(&self, session: &SessionSummary) -> Option<SessionId> {
        if let Some(role) = &session.role {
            return Some(role.parent.clone());
        }
        if let Some(asker) = &session.from {
            let on = asker.on.trim();
            let own = Settings::host_name(&self.shared);
            let same_host = on.is_empty()
                || own.as_deref().is_some_and(|name| on.eq_ignore_ascii_case(name.trim()))
                || self.shared.store().children(&asker.session).ok().is_some_and(|kids| {
                    kids.iter().any(|(host, child)| host.0 == THIS_COMPUTER && *child == session.id)
                });
            if same_host {
                return Some(asker.session.clone());
            }
        }
        None
    }

    fn has_running_children(&self, parent: &SessionId) -> bool {
        if self.has_active_errands(parent) {
            return true;
        }
        let store = self.shared.store();
        let mut visited = HashSet::from([parent.clone()]);
        let mut queue = vec![parent.clone()];
        while let Some(cursor) = queue.pop() {
            let local_children = store
                .children(&cursor)
                .unwrap_or_default()
                .into_iter()
                .filter(|(host, _)| host.0 == THIS_COMPUTER)
                .map(|(_, child)| child);
            let role_children = store.role_children(&cursor).unwrap_or_default();
            for child in local_children.chain(role_children) {
                if !visited.insert(child.clone()) {
                    continue;
                }
                if let Ok(Some(summary)) = store.summary(&child)
                    && !summary.archived
                {
                    if matches!(summary.state, SessionState::Running | SessionState::Waiting)
                        || summary.retrying()
                        || notice::has_background_jobs(&summary)
                    {
                        return true;
                    }
                    queue.push(child);
                }
            }
        }
        false
    }

    fn http_client(&self) -> Option<reqwest::Client> {
        let wanted = icebow_link::proxy();
        let mut cache = self.http.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_proxy, client)) = cache.as_ref()
            && *cached_proxy == wanted
        {
            return Some(client.clone());
        }
        match client() {
            Ok(fresh) => {
                *cache = Some((wanted, fresh.clone()));
                Some(fresh)
            }
            Err(why) => {
                crate::host_log!("could not rebuild push HTTP client: {why:#}");
                cache.as_ref().map(|(_, c)| c.clone())
            }
        }
    }

    /// Keeps the push token `device` gave, with the key it seals its notices with, in place of
    /// what it gave before, and says whether this host pushes to it.
    pub(in crate::host) fn keep(
        &self,
        device: &DeviceId,
        token: &str,
        sandbox: bool,
        key: Option<&str>,
        kind: PushKind,
    ) -> Result<bool> {
        let hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
        let valid_token = match kind {
            PushKind::Apns => (64..=200).contains(&token.len()) && hex(token),
            PushKind::Fcm => {
                (40..=512).contains(&token.len())
                    && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.'))
            }
        };
        if !valid_token {
            bail!("That is not a push token.");
        }
        if key.is_some_and(|key| key.len() != 64 || !hex(key)) {
            bail!("That is not a key to seal notices with.");
        }
        if self.service.is_none() {
            return Ok(false);
        }
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let kind_str = kind.as_str();
        self.shared.store().write(|tx| {
            tx.execute("DELETE FROM push_tokens WHERE token = ?1 AND device != ?2", params![token, device.0])?;
            tx.execute(
                "INSERT INTO push_tokens (device, token, sandbox, key, kind, given_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (device) DO UPDATE SET token = ?2, sandbox = ?3, key = ?4, kind = ?5, given_ms = ?6",
                params![device.0, token, sandbox, key, kind_str, now],
            )?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Forgets the push token `device` gave, so nothing is pushed to it until it gives one again.
    pub(in crate::host) fn drop_token(&self, device: &DeviceId) -> Result<()> {
        if self.service.is_none() {
            return Ok(());
        }
        self.shared.store().write(|tx| {
            tx.execute("DELETE FROM push_tokens WHERE device = ?1", [&device.0])?;
            Ok(())
        })
    }

    /// Pushes this host's news from now on: what its sessions come to, and what its system asks, which
    /// `prompts` tells.
    pub(in crate::host) fn watch(self: &Arc<Self>, prompts: Arc<Prompts>) {
        if self.service.is_none() {
            return;
        }
        let mut changes = self.shared.listen();
        let mut told = Told::new(self.clone(), prompts);
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(Change::Shell(Event::Session { session, .. })) => told.of_session(&session),
                    Ok(Change::Shell(Event::Gone { id, .. })) => told.forget(&id),
                    Ok(Change::Asking) => told.of_prompt(),
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        // What still waits to be heard is older than how things stand by now.
                        changes = changes.resubscribe();
                        told.of_sessions_missed();
                        told.of_prompt();
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// The sessions there are now.
    fn sessions(&self) -> Option<Vec<SessionSummary>> {
        match self.shared.store().snapshot() {
            Ok(Event::Snapshot { sessions, .. }) => Some(sessions),
            _ => None,
        }
    }

    fn standing_of(&self, sessions: &[SessionSummary]) -> Seen<SessionId> {
        let mut seen = Seen::default();
        for session in sessions {
            seen.heard_with(session.id.clone(), session, self.parent_of(session), false);
        }
        seen
    }

    /// Pushes a phone notification for a blocked Rex pane. When `linked_session` is present,
    /// tapping opens that Icebow session; otherwise it uses `Opens::Rex` so tapping opens the Rex
    /// inspector directly even on iOS cold launch before host settings load.
    pub(in crate::host) fn push_rex_blocked(
        self: &Arc<Self>,
        notice: Notice,
        linked_session: Option<SessionId>,
        collapse_key: Option<&str>,
    ) {
        self.tell_with_collapse(
            notice,
            move |host| match linked_session {
                Some(session) => Opens::Session { host, session, answers: None },
                None => Opens::Rex { host },
            },
            collapse_key.map_or(Collapse::Default, |k| Collapse::Literal(k.to_owned())),
        );
    }

    /// Pushes a plugin notice to phones, sealed as usual, with a per-phone HMAC-SHA256 collapse
    /// key under the phone's push key so a second post with the same `id` replaces the first
    /// without exposing the plugin or notice id to the push service, Apple, or Google.
    pub(in crate::host) fn push_plugin_notice(
        self: &Arc<Self>,
        plugin: &str,
        notice_id: &str,
        notice: Notice,
        session: Option<SessionId>,
    ) {
        self.tell_with_collapse(
            notice,
            move |host| match session {
                Some(session) => Opens::Session { host, session, answers: None },
                None => Opens::App { host },
            },
            Collapse::Plugin { plugin: plugin.to_owned(), notice_id: notice_id.to_owned() },
        );
    }

    /// Pushes `notice`, which opens what `opens` names of this host, to every phone that gave a
    /// token, sealed for each with its key.
    fn tell(self: &Arc<Self>, notice: Notice, opens: impl FnOnce(HostId) -> Opens) {
        self.tell_with_collapse(notice, opens, Collapse::Default);
    }

    fn tell_with_collapse(
        self: &Arc<Self>,
        notice: Notice,
        opens: impl FnOnce(HostId) -> Opens,
        collapse_mode: Collapse,
    ) {
        let (Some(url), Some(client), Some(host)) =
            (self.service.clone(), self.http_client(), icebow_link::own_host(self.shared.home()))
        else {
            return;
        };
        let phones = match self.phones() {
            Ok(phones) => phones,
            Err(why) => {
                crate::host_log!("the phones to push a notice to were not found: {why:#}");
                return;
            }
        };
        if phones.is_empty() {
            return;
        }
        let opens = opens(host);
        for Phone { token, sandbox, key, kind } in phones {
            let collapse = collapse_mode.for_phone(&opens, key.as_ref());
            let wire = match kind {
                PushKind::Apns => {
                    let payload = payload(&notice, &opens, key.as_ref());
                    json!({ "token": token, "sandbox": sandbox, "payload": payload, "collapse": collapse })
                }
                PushKind::Fcm => {
                    let payload = fcm_payload(&notice, &opens, key.as_ref());
                    json!({ "kind": "fcm", "token": token, "payload": payload, "collapse": collapse })
                }
            };
            let (pushes, client, url, bearer) = (self.clone(), client.clone(), url.clone(), self.token.clone());
            // On its own, as the service may have one phone wait and not another.
            tokio::spawn(async move {
                match post(&client, &url, bearer.as_deref(), &wire).await {
                    Ok(answer) if answer["gone"] == true => pushes.forget(&token),
                    Ok(answer) if answer["status"] != 200 => {
                        let provider = match kind {
                            PushKind::Apns => "Apple",
                            PushKind::Fcm => "Firebase",
                        };
                        crate::host_log!("{provider} did not take a notice: {} {}", answer["status"], answer["reason"]);
                    }
                    Ok(_) => {}
                    Err(why) => crate::host_log!("a notice was not pushed: {why:#}"),
                }
            });
        }
    }

    /// The phones of the devices this host still trusts.
    fn phones(&self) -> Result<Vec<Phone>> {
        self.shared.store().read(|db| {
            let mut given = db.prepare(
                "SELECT p.token, p.sandbox, p.key, p.kind FROM push_tokens p JOIN devices d ON d.id = p.device",
            )?;
            let phones = given.query_map([], |r| {
                let key: Option<String> = r.get(2)?;
                let kind: String = r.get(3)?;
                Ok(Phone {
                    token: r.get(0)?,
                    sandbox: r.get(1)?,
                    key: key.as_deref().and_then(key_of),
                    kind: PushKind::parse(&kind),
                })
            })?;
            Ok(phones.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Forgets a token Apple will not deliver to again, as of an app removed from its phone.
    fn forget(&self, token: &str) {
        let dropped = self.shared.store().write(|tx| {
            tx.execute("DELETE FROM push_tokens WHERE token = ?1", [token])?;
            Ok(())
        });
        if let Err(why) = dropped {
            crate::host_log!("a phone's push token that no longer works was not forgotten: {why:#}");
        }
    }
}

/// What phones know by the notices pushed to them, so that news is told of once.
struct Told {
    pushes: Arc<Pushes>,
    seen: Seen<SessionId>,
    /// The sessions that `seen` tells of.
    known: HashSet<SessionId>,
    /// Turns that ended and may go on by themselves at once, told of a little later.
    held: HashMap<SessionId, tokio::task::AbortHandle>,
    prompts: Arc<Prompts>,
    /// Which of `prompts` they were told of last.
    prompt: u64,
}

impl Told {
    /// What each session comes to from now on is news against how it stands.
    fn new(pushes: Arc<Pushes>, prompts: Arc<Prompts>) -> Self {
        let sessions = pushes.sessions().unwrap_or_default();
        let seen = pushes.standing_of(&sessions);
        let known = sessions.into_iter().map(|session| session.id).collect();
        Self { pushes, seen, known, held: HashMap::new(), prompts, prompt: 0 }
    }

    fn of_session(&mut self, session: &SessionSummary) {
        if notice::cancel_held_done(session) {
            self.let_go(&session.id);
        }
        let parent = self.pushes.parent_of(session);
        let has_external_child = self.pushes.has_active_errands(&session.id);
        self.known.insert(session.id.clone());
        let heard = self.seen.heard_with(session.id.clone(), session, parent, has_external_child);
        if session.archived {
            return;
        }
        if matches!(session.state, SessionState::Running | SessionState::Waiting)
            || session.retrying()
            || notice::has_background_jobs(session)
        {
            for ancestor in self.seen.ancestors(&session.id) {
                self.let_go(&ancestor);
            }
        }
        let Some((news, notice)) = heard else { return };
        self.let_go(&session.id);
        if news == News::Done && notice::should_hold_done(session) {
            return self.hold(session.id.clone(), notice);
        }
        let (unlocks, session) = (notice::is_to_unlock(news, session), session.id.clone());
        self.pushes.tell(notice, |host| match unlocks {
            // The computer is unlocked where its screen shows.
            true => Opens::Screen { host },
            false => Opens::Session { host, session, answers: None },
        });
    }

    /// Tells of the end of a turn once it has lasted a while.
    fn hold(&mut self, session: SessionId, notice: Notice) {
        let (pushes, id) = (self.pushes.clone(), session.clone());
        let holds = tokio::spawn(async move {
            tokio::time::sleep(pushes.done_hold).await;
            let latest = || pushes.shared.store().summary(&id).ok().flatten();
            if !pushes.has_running_children(&id) && latest().is_none_or(|latest| !notice::cancel_held_done(&latest)) {
                pushes.tell(notice, |host| Opens::Session { host, session: id, answers: None });
            }
        });
        self.held.insert(session, holds.abort_handle());
    }

    fn let_go(&mut self, session: &SessionId) {
        if let Some(held) = self.held.remove(session) {
            held.abort();
        }
    }

    fn forget(&mut self, session: &SessionId) {
        self.known.remove(session);
        self.seen.forget(session);
        self.let_go(session);
    }

    /// Tells of what sessions came to in changes this was too slow to hear of.
    fn of_sessions_missed(&mut self) {
        let Some(mut sessions) = self.pushes.sessions() else { return };
        let standing = self.pushes.standing_of(&sessions);
        // A turn that ended is no news while a session beneath it still works, so those come first.
        sessions.sort_by_cached_key(|session| std::cmp::Reverse(standing.ancestors(&session.id).len()));
        for session in &sessions {
            self.of_session(session);
        }
        let mut gone = self.known.clone();
        for session in &sessions {
            gone.remove(&session.id);
        }
        for session in gone {
            self.forget(&session);
        }
    }

    /// Tells of what the system asks now, unless they were told of that very prompt.
    fn of_prompt(&mut self) {
        let (asking, prompt) = self.prompts.now();
        if !asking.is_asking() || std::mem::replace(&mut self.prompt, prompt) == prompt {
            return;
        }
        let name = Settings::host_name(&self.pushes.shared).unwrap_or_else(|| "Your computer".to_owned());
        self.pushes.tell(notice::asking_for(&name, asking.at_computer()), |host| Opens::Screen { host });
    }
}

/// A phone this host pushes to: the token APNs or FCM reaches it by, whether an APNs token is one
/// of Apple's sandbox, the key it opens what its notices say with, when it gave one, and its push
/// transport kind.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Phone {
    token: String,
    sandbox: bool,
    key: Option<[u8; 32]>,
    kind: PushKind,
}

fn key_of(hex: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    for (at, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(key)
}

const MAX_ANSWERS_BYTES: usize = 512;

fn aad_of(opens: &Opens) -> String {
    match opens {
        Opens::Session { host, session, .. } => format!("session:{}:{}", host.0, session.0),
        Opens::Screen { host } => format!("screen:{}", host.0),
        Opens::Rex { host } => format!("rex:{}", host.0),
        Opens::App { host } => format!("app:{}", host.0),
    }
}

/// What goes to Apple of `notice`: what it opens for the phone when pressed, and, sealed with the
/// phone's key and bound to the routing envelope via AEAD AAD, what it says and the answers its
/// buttons give.
fn payload(notice: &Notice, opens: &Opens, key: Option<&[u8; 32]>) -> Value {
    let mut payload = serde_json::to_value(opens).unwrap_or_else(|_| json!({}));
    payload["aps"] = json!({
        "alert": { "title": SEALED[0], "body": SEALED[1] },
        "sound": "default",
        "thread-id": "icebow",
    });
    let aad = aad_of(opens);
    if let Some(sealed) = key.and_then(|key| seal(key, aad.as_bytes(), &told(notice))) {
        payload["aps"]["mutable-content"] = json!(1);
        payload["sealed"] = json!(sealed);
    }
    payload
}

/// What goes to Firebase Cloud Messaging of `notice`: routing fields (`opens`, `host`, optional
/// `session`), notification thread grouping (`thread`), and the exact same AEAD-sealed payload
/// Android opens locally in `PushReceiver`.
fn fcm_payload(notice: &Notice, opens: &Opens, key: Option<&[u8; 32]>) -> Value {
    let mut payload = serde_json::to_value(opens).unwrap_or_else(|_| json!({}));
    payload["thread"] = json!("icebow");
    let aad = aad_of(opens);
    if let Some(sealed) = key.and_then(|key| seal(key, aad.as_bytes(), &told(notice))) {
        payload["sealed"] = json!(sealed);
    }
    payload
}

/// What a notice says, for its phone alone, including an authenticated Unix-second `iat`
/// timestamp so iOS and Android reject replayed push payloads outside the 15-minute window.
fn told(notice: &Notice) -> Value {
    let iat = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut told = json!({ "title": notice.title, "body": notice.body, "iat": iat });
    if let Some(answers) = &notice.answers
        && answers.request.len().saturating_add(answers.allow.len()).saturating_add(answers.deny.len())
            <= MAX_ANSWERS_BYTES
    {
        told["category"] = json!(notice::ANSWERED_HERE);
        told["request"] = json!(answers.request);
        told["allow"] = json!(answers.allow);
        told["deny"] = json!(answers.deny);
    }
    told
}

/// `told`, sealed with `key` by ChaCha20-Poly1305 authenticating `aad`: the nonce, then what it
/// says and its tag, in base64, as CryptoKit opens a sealed box.
fn seal(key: &[u8; 32], aad: &[u8], told: &Value) -> Option<String> {
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).ok()?);
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).ok()?;
    let mut sealed = serde_json::to_vec(told).ok()?;
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut sealed).ok()?;
    Some(Bytes([nonce.as_slice(), &sealed].concat()).base64())
}

/// How a pushed notice's collapse identifier is chosen for each phone.
enum Collapse {
    Default,
    Literal(String),
    Plugin { plugin: String, notice_id: String },
}

impl Collapse {
    fn for_phone(&self, opens: &Opens, key: Option<&[u8; 32]>) -> String {
        match self {
            Self::Default => collapse(opens),
            Self::Literal(custom) => {
                let (host, _) = of(opens);
                let h_short: String = host.0.chars().take(16).collect();
                format!("{custom}@{h_short}").chars().take(64).collect()
            }
            Self::Plugin { plugin, notice_id } => plugin_collapse(plugin, notice_id, opens, key),
        }
    }
}

/// Computes an opaque, 64-byte hex collapse identifier for a plugin notice using HMAC-SHA256 keyed
/// with the phone's push key. Without a key, falls back to the target's default collapse key so
/// neither the plugin id nor the notice id is sent in the clear.
fn plugin_collapse(plugin: &str, notice_id: &str, opens: &Opens, key: Option<&[u8; 32]>) -> String {
    let Some(key) = key else {
        return collapse(opens);
    };
    let (host, _) = of(opens);
    let hmac_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut ctx = hmac::Context::with_key(&hmac_key);
    ctx.update(b"icebow-plugin-collapse-v1");
    for part in [host.0.as_bytes(), plugin.as_bytes(), notice_id.as_bytes()] {
        ctx.update(&(part.len() as u32).to_be_bytes());
        ctx.update(part);
    }
    let tag = ctx.sign();
    let mut hex = String::with_capacity(64);
    for byte in tag.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// What a later notice of the same session, or screen, of this host replaces this one by.
fn collapse(opens: &Opens) -> String {
    let (host, of) = of(opens);
    let host: String = host.0.chars().take(16).collect();
    format!("{of}@{host}").chars().take(64).collect()
}

/// The host a push opens, and what of it: a session, its screen, its Rex inspector, or the app.
fn of(opens: &Opens) -> (&HostId, &str) {
    match opens {
        Opens::Session { host, session, .. } => (host, session.0.as_str()),
        Opens::Screen { host } => (host, "screen"),
        Opens::Rex { host } => (host, "rex"),
        Opens::App { host } => (host, "app"),
    }
}

fn client_with_timeout(timeout: Duration) -> Result<reqwest::Client> {
    crate::http::client(timeout)
}

fn client() -> Result<reqwest::Client> {
    client_with_timeout(SENDING)
}

fn is_transient(err: &reqwest::Error) -> bool {
    err.is_timeout()
        || err.is_connect()
        || err.is_request()
        || err.is_body()
        || err.status().is_some_and(|status| passes(status.as_u16()))
}

/// Whether what an answer with `status` refuses may be taken a moment later.
fn passes(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

/// Whether Apple or Google, whose `answer` Icebow's push service passes on, may take it a moment later.
fn takes_it_later(answer: &Value) -> bool {
    answer["status"].as_u64().and_then(|status| u16::try_from(status).ok()).is_some_and(passes)
}

/// Why the push service did not take a notice, and after how long it may, if it says so.
#[derive(Debug)]
struct Refused {
    why: reqwest::Error,
    after: Option<Duration>,
}

impl From<reqwest::Error> for Refused {
    fn from(why: reqwest::Error) -> Self {
        Self { why, after: None }
    }
}

/// How long an answer with these `headers` has one wait before the next try: seconds, or a date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let after = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = after.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(after).ok()?;
    Some(date.signed_duration_since(chrono::Utc::now()).to_std().unwrap_or_default())
}

async fn post_once(
    client: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    notice: &Value,
) -> std::result::Result<Value, Refused> {
    let mut request = client.post(url).json(notice);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    let response = request.send().await?;
    let after = retry_after(response.headers());
    let taken = response.error_for_status().map_err(|why| Refused { why, after })?;
    Ok(taken.json().await?)
}

async fn post_with_retry(
    client: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    notice: &Value,
    delays: &[Duration],
) -> Result<Value> {
    let mut delays = delays.iter();
    loop {
        let (passes, after, answer) = match post_once(client, url, bearer, notice).await {
            Ok(answer) => (takes_it_later(&answer), None, Ok(answer)),
            Err(Refused { why, after }) => (is_transient(&why), after, Err(why.into())),
        };
        let wait = delays.next().filter(|_| passes).map(|delay| after.unwrap_or_default().max(*delay));
        let Some(wait) = wait.filter(|wait| *wait <= LONGEST_KEPT) else { return answer };
        tokio::time::sleep(wait).await;
    }
}

async fn post(client: &reqwest::Client, url: &str, bearer: Option<&str>, notice: &Value) -> Result<Value> {
    post_with_retry(client, url, bearer, notice, &RETRY_DELAYS).await
}

#[cfg(test)]
pub(in crate::host::devices) mod tests {
    use std::time::Instant;

    use icebow_proto::notice::Seen;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
    };

    use super::{super::pairing::Devices, *};
    use crate::machine::screen::Asking;

    fn summary(state: &str) -> icebow_proto::SessionSummary {
        let wire = json!({"id": "w7", "title": "Ship the push service", "state": state, "says": "Deployed it."});
        serde_json::from_value(wire).unwrap()
    }

    /// A push service on this machine that answers each notice `{"status": 200}` and hands it on.
    async fn service(gone: bool) -> (String, mpsc::UnboundedReceiver<Value>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        let (heard, hears) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut read = Vec::new();
                let body = loop {
                    let mut chunk = [0; 4096];
                    let got = stream.read(&mut chunk).await.unwrap();
                    read.extend_from_slice(&chunk[..got]);
                    let mut headers = [httparse::EMPTY_HEADER; 32];
                    let mut request = httparse::Request::new(&mut headers);
                    if let Ok(httparse::Status::Complete(at)) = request.parse(&read) {
                        let length = request.headers.iter().find(|h| h.name.eq_ignore_ascii_case("content-length"));
                        let length: usize = std::str::from_utf8(length.unwrap().value).unwrap().parse().unwrap();
                        if read.len() >= at + length {
                            break read[at..at + length].to_vec();
                        }
                    }
                };
                heard.send(serde_json::from_slice(&body).unwrap()).unwrap();
                let answer = json!({ "status": if gone { 410 } else { 200 }, "gone": gone }).to_string();
                let reply = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{answer}", answer.len());
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (url, hears)
    }

    #[cfg(test)]
    use std::path::Path;

    fn host(home: &Path) -> Arc<Shared> {
        let shared = Shared::open(home).unwrap();
        std::fs::write(home.join("host.key"), "07".repeat(32)).unwrap();
        shared
    }

    const KEY: [u8; 32] = [42; 32];

    /// What a phone with `key` reads of a payload's sealed part, as its notice extension opens it.
    fn try_open(key: &[u8; 32], payload: &Value) -> Option<Value> {
        let opens = Opens::read(payload)?;
        let aad = aad_of(&opens);
        let sealed: Bytes = serde_json::from_value(payload["sealed"].clone()).ok()?;
        if sealed.0.len() < 12 {
            return None;
        }
        let (nonce, said) = sealed.0.split_at(12);
        let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).ok()?);
        let mut said = said.to_vec();
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let opened = key.open_in_place(nonce, Aad::from(aad.as_bytes()), &mut said).ok()?;
        serde_json::from_slice(opened).ok()
    }

    fn opened(key: &[u8; 32], payload: &Value) -> Value {
        try_open(key, payload).unwrap()
    }

    pub(in crate::host::devices) fn open_sealed_push(key: &[u8; 32], payload: &Value) -> Value {
        opened(key, payload)
    }

    #[test]
    fn what_a_notice_says_goes_sealed_for_its_phone_and_only_what_it_opens_goes_in_the_clear() {
        let host = HostId("h".repeat(64));
        let mut seen = Seen::default();
        seen.heard("w7", &summary("running"));
        let (_, words) = seen.heard("w7", &summary("done")).unwrap();
        let opens = Opens::Session { host: host.clone(), session: SessionId("w7".into()), answers: None };
        let done = payload(&words, &opens, Some(&KEY));
        assert_eq!(done["aps"]["alert"], json!({"title": "Icebow", "body": "A session has news."}));
        assert_eq!(done["aps"]["mutable-content"], 1);
        let opened_done = opened(&KEY, &done);
        assert_eq!(opened_done["title"], "Ship the push service");
        assert_eq!(opened_done["body"], "Done \u{b7} Deployed it.");
        assert!(opened_done["iat"].as_u64().is_some_and(|ts| ts > 0), "sealed push must carry iat: {opened_done}");
        let mut spliced_host = done.clone();
        spliced_host["host"] = json!("other-host");
        assert!(try_open(&KEY, &spliced_host).is_none(), "splicing ciphertext onto another host must fail AAD");
        let mut spliced_session = done.clone();
        spliced_session["session"] = json!("w99");
        assert!(try_open(&KEY, &spliced_session).is_none(), "splicing ciphertext onto another session must fail AAD");
        assert_eq!(Opens::read(&done), Some(opens.clone()));
        assert!(!done.to_string().contains("Deployed"), "nothing it says is in the clear");
        assert_eq!(done["aps"]["thread-id"], "icebow");
        let unkeyed = payload(&words, &opens, None);
        assert_eq!(unkeyed["aps"]["alert"]["body"], "A session has news.");
        assert_eq!((unkeyed.get("sealed"), unkeyed["aps"].get("mutable-content")), (None, None));
        assert!(!unkeyed.to_string().contains("Deployed"), "a phone with no key is told only that there is news");
        let screen = Opens::Screen { host };
        assert_eq!(opened(&KEY, &payload(&notice::asking("Studio"), &screen, Some(&KEY)))["title"], "Studio is asking");
        assert_eq!(
            opened(&KEY, &payload(&notice::asking_for("Workstation", true), &screen, Some(&KEY)))["body"],
            "Its system asks to allow something, and keeps it for a person at the computer."
        );
        assert!(collapse(&screen).len() <= 64 && collapse(&screen).starts_with("screen@"));
    }

    #[test]
    fn a_notice_that_needs_the_person_seals_its_answers_and_the_buttons_that_give_them() {
        let asked = json!({"id": "r1", "title": "Run make test", "choices": [
            {"id": "once", "name": "Once", "kind": "allow_once"}, {"id": "no", "name": "No", "kind": "reject_once"}
        ]});
        let mut waiting = summary("waiting");
        waiting.request = Some(serde_json::from_value(asked).unwrap());
        let mut seen = Seen::default();
        seen.heard("w7", &summary("running"));
        let (_, words) = seen.heard("w7", &waiting).unwrap();
        let opens = Opens::Session { host: HostId("h1".into()), session: SessionId("w7".into()), answers: None };
        let asks = payload(&words, &opens, Some(&KEY));
        let told = opened(&KEY, &asks);
        assert_eq!(told["category"], notice::ANSWERED_HERE);
        assert_eq!(
            (told["request"].as_str(), told["allow"].as_str(), told["deny"].as_str()),
            (Some("r1"), Some("once"), Some("no"))
        );
        assert_eq!((asks["aps"].get("category"), asks.get("request")), (None, None), "none of it in the clear");
        let (_, done) = seen.heard("w7", &summary("done")).unwrap();
        assert_eq!(opened(&KEY, &payload(&done, &opens, Some(&KEY))).get("category"), None, "nothing to answer");
    }

    #[test]
    fn a_phone_gives_one_token_and_its_key_and_only_a_trusted_one_is_pushed_to() {
        let home = std::env::temp_dir().join(format!("icebow-pushes-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let pushes = Pushes::new(shared.clone(), Some("http://127.0.0.1:9/v1/push".into()));
        let (phone, ipad) = (DeviceId("phone".into()), DeviceId("ipad".into()));
        let (first, second, key) = ("ab".repeat(32), "cd".repeat(32), "2a".repeat(32));
        assert!(pushes.keep(&phone, "not hex", true, None, PushKind::Apns).is_err());
        assert!(pushes.keep(&phone, &first, true, Some("short"), PushKind::Apns).is_err());
        assert!(pushes.keep(&phone, &first, true, None, PushKind::Apns).unwrap());
        assert_eq!(pushes.phones().unwrap(), Vec::new(), "not pushed to before it is trusted");
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        Devices::new(shared.clone()).trust(&ipad, "iPad").unwrap();
        assert!(pushes.keep(&phone, &second, false, Some(&key), PushKind::Apns).unwrap());
        let keyed = Phone { token: second.clone(), sandbox: false, key: Some(KEY), kind: PushKind::Apns };
        assert_eq!(pushes.phones().unwrap(), vec![keyed.clone()]);
        assert!(pushes.keep(&ipad, &second, false, Some(&key), PushKind::Apns).unwrap());
        assert_eq!(pushes.phones().unwrap(), vec![keyed], "a token goes with its last device");
        pushes.forget(&second);
        assert_eq!(pushes.phones().unwrap(), Vec::new());
        let none = Pushes::new(shared, None);
        assert!(!none.keep(&phone, &first, true, None, PushKind::Apns).unwrap(), "a host that pushes none says so");
        drop(none);
        drop(pushes);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn held_pr_done_push_cancels_on_auto_wake_and_sends_when_clean() {
        let home = std::env::temp_dir().join(format!("icebow-pushed-hold-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::with_done_hold(shared.clone(), Some(url), Duration::from_millis(80));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        watched(&pushes);

        let pr_event = |state: &str, says: &str| {
            let summary: icebow_proto::SessionSummary = serde_json::from_value(json!({
                "id": "w9", "title": "Fix video jump", "state": state, "says": says,
                "pr_watch": { "number": 161, "url": "https://github.com/tacshi/Icebow/pull/161" }
            }))
            .unwrap();
            Change::Shell(Event::Session { seq: icebow_proto::Seq(1), session: Box::new(summary) })
        };

        // Turn 1 ends, then PR Watch immediately auto-wakes for conflicts -> no Done push.
        shared.tell(pr_event("running", ""));
        shared.tell(pr_event("done", "Opened PR #161."));
        tokio::time::sleep(Duration::from_millis(20)).await;
        shared.tell(pr_event("running", "Resolving merge conflicts."));
        assert!(
            tokio::time::timeout(Duration::from_millis(160), heard.recv()).await.is_err(),
            "auto-woke turn must cancel the held Done push"
        );

        // Turn 2 finishes cleanly with no conflicts -> Done push arrives after hold.
        shared.tell(pr_event("done", "Resolved conflicts and pushed."));
        let pushed = tokio::time::timeout(Duration::from_secs(2), heard.recv()).await.unwrap().unwrap();
        assert_eq!(opened(&KEY, &pushed["payload"])["body"], "Done \u{b7} Resolved conflicts and pushed.");
        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn done_push_is_suppressed_while_background_jobs_are_still_running() {
        let home = std::env::temp_dir().join(format!("icebow-pushed-bg-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        watched(&pushes);

        let event = |state: &str, says: &str, tasks: Value| {
            let summary: icebow_proto::SessionSummary = serde_json::from_value(json!({
                "id": "w185", "title": "Codebase review", "state": state, "says": says, "tasks": tasks
            }))
            .unwrap();
            Change::Shell(Event::Session { seq: icebow_proto::Seq(1), session: Box::new(summary) })
        };

        // Turn ends while two background jobs are still running -> no push.
        shared.tell(event("running", "", json!([])));
        shared.tell(event(
            "done",
            "Running checks and tests in the background.",
            json!([
                {"id": "bg-1", "name": "Formatting", "state": "running"},
                {"id": "bg-2", "name": "Targeted tests", "state": "running"}
            ]),
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(120), heard.recv()).await.is_err(),
            "must not push Done while background jobs are running"
        );

        // One job completes and the agent wakes up to report, while the other job still runs -> still no push.
        shared.tell(event(
            "running",
            "Formatting finished",
            json!([
                {"id": "bg-1", "name": "Formatting", "state": "completed"},
                {"id": "bg-2", "name": "Targeted tests", "state": "running"}
            ]),
        ));
        shared.tell(event(
            "done",
            "Formatting passed; tests are still running.",
            json!([
                {"id": "bg-1", "name": "Formatting", "state": "completed"},
                {"id": "bg-2", "name": "Targeted tests", "state": "running"}
            ]),
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(120), heard.recv()).await.is_err(),
            "must not push Done while another background job is still running"
        );

        // Second job completes, agent wakes up and finishes -> pushes Done with final summary.
        let all_done = json!([
            {"id": "bg-1", "name": "Formatting", "state": "completed"},
            {"id": "bg-2", "name": "Targeted tests", "state": "completed"}
        ]);
        shared.tell(event("done", "Formatting passed; tests are still running.", all_done.clone()));
        shared.tell(event("running", "Targeted tests finished", all_done.clone()));
        shared.tell(event("done", "All checks and tests passed.", all_done));
        let pushed = tokio::time::timeout(Duration::from_secs(2), heard.recv()).await.unwrap().unwrap();
        assert_eq!(opened(&KEY, &pushed["payload"])["body"], "Done \u{b7} All checks and tests passed.");

        // Monitor and daemon tasks do not suppress Done pushes.
        shared.tell(event("running", "", json!([])));
        shared.tell(event(
            "done",
            "Watching the deploy.",
            json!([
                {"id": "m1", "name": "Deploy watch", "kind": "monitor", "state": "running"},
                {"id": "d1", "name": "File watcher", "kind": "daemon", "state": "running"}
            ]),
        ));
        let pushed = tokio::time::timeout(Duration::from_secs(2), heard.recv()).await.unwrap().unwrap();
        assert_eq!(opened(&KEY, &pushed["payload"])["body"], "Done \u{b7} Watching the deploy.");

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn parent_done_push_is_suppressed_while_child_sessions_or_errands_are_running() {
        let home = std::env::temp_dir().join(format!("icebow-pushed-children-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        watched(&pushes);

        let send = |wire: Value| {
            let summary: icebow_proto::SessionSummary = serde_json::from_value(wire).unwrap();
            shared.tell(Change::Shell(Event::Session { seq: icebow_proto::Seq(1), session: Box::new(summary) }));
        };

        // Role sidecar child w2 is running -> parent w1 Done push is suppressed.
        send(json!({"id": "w1", "title": "Main task", "state": "running", "says": ""}));
        send(json!({
            "id": "w2", "title": "Reviewer", "state": "running", "says": "",
            "role": {"handle": "reviewer", "label": "Reviewer", "parent": "w1", "access": "read_only"}
        }));
        send(json!({"id": "w1", "title": "Main task", "state": "done", "says": "Waiting on review."}));
        assert!(
            tokio::time::timeout(Duration::from_millis(120), heard.recv()).await.is_err(),
            "parent must not push Done while role sidecar child is running"
        );

        // Role sidecar finishes -> child pushes its own Done; next parent Done now pushes.
        send(json!({
            "id": "w2", "title": "Reviewer", "state": "done", "says": "Looks good.",
            "role": {"handle": "reviewer", "label": "Reviewer", "parent": "w1", "access": "read_only"}
        }));
        let child_push = tokio::time::timeout(Duration::from_secs(2), heard.recv()).await.unwrap().unwrap();
        assert_eq!(child_push["payload"]["session"].as_str(), Some("w2"));

        // Active remote errand tracked via track_errand suppresses parent Done until dropped.
        let errand = pushes.track_errand(&SessionId("w1".into()));
        send(json!({"id": "w1", "title": "Main task", "state": "running", "says": ""}));
        send(json!({"id": "w1", "title": "Main task", "state": "done", "says": "Delegated remotely."}));
        assert!(
            tokio::time::timeout(Duration::from_millis(120), heard.recv()).await.is_err(),
            "parent must not push Done while remote errand is active"
        );
        drop(errand);

        send(json!({"id": "w1", "title": "Main task", "state": "running", "says": ""}));
        send(json!({"id": "w1", "title": "Main task", "state": "done", "says": "All finished."}));
        let parent_push = tokio::time::timeout(Duration::from_secs(2), heard.recv()).await.unwrap().unwrap();
        assert_eq!(parent_push["payload"]["session"].as_str(), Some("w1"));
        assert_eq!(opened(&KEY, &parent_push["payload"])["body"], "Done \u{b7} All finished.");

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_session_that_ends_its_turn_is_pushed_to_the_phone_and_a_dead_token_is_forgotten() {
        let home = std::env::temp_dir().join(format!("icebow-pushed-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(true).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        watched(&pushes);
        let event = |state: &str| {
            Change::Shell(Event::Session { seq: icebow_proto::Seq(1), session: Box::new(summary(state)) })
        };
        shared.tell(event("running"));
        shared.tell(event("done"));
        let pushed = tokio::time::timeout(Duration::from_secs(10), heard.recv()).await.unwrap().unwrap();
        assert_eq!(
            (pushed["token"].as_str(), pushed["sandbox"].as_bool()),
            (Some("ab".repeat(32).as_str()), Some(true))
        );
        assert_eq!(opened(&KEY, &pushed["payload"])["body"], "Done \u{b7} Deployed it.");
        assert_eq!(
            (pushed["payload"]["opens"].as_str(), pushed["payload"]["session"].as_str()),
            (Some("session"), Some("w7"))
        );
        assert!(pushed["collapse"].as_str().is_some_and(|collapse| collapse.starts_with("w7@")));
        for _ in 0..100 {
            if pushes.phones().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pushes.phones().unwrap(), Vec::new(), "Apple said the token is gone");
        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn transient_push_timeout_and_server_error_are_retried() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0; 1024];
                    let _ = stream.read(&mut buf).await;
                    match n {
                        // First attempt: stall longer than client timeout to trigger timeout retry.
                        0 => tokio::time::sleep(Duration::from_millis(250)).await,
                        // Second attempt: 503 Service Unavailable.
                        1 => {
                            let _ = stream
                                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                        // Third attempt: 200 OK.
                        _ => {
                            let body = r#"{"status":200}"#;
                            let reply = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(reply.as_bytes()).await;
                        }
                    }
                });
            }
        });

        let fast_client = client_with_timeout(Duration::from_millis(80)).unwrap();
        let delays = [Duration::from_millis(10), Duration::from_millis(10)];
        let answer = post_with_retry(&fast_client, &url, None, &json!({"ok": true}), &delays).await.unwrap();
        assert_eq!(answer["status"], 200);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn non_transient_push_client_error_is_not_retried() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = attempts.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;
            }
        });

        let fast_client = client_with_timeout(Duration::from_millis(200)).unwrap();
        let delays = [Duration::from_millis(10), Duration::from_millis(10)];
        assert!(post_with_retry(&fast_client, &url, None, &json!({"ok": true}), &delays).await.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_host_brings_its_own_services_token_only_when_it_has_one() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        let (heard, mut requests) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let _ = heard.send(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                let body = br#"{"status":200,"gone":false}"#;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body).await;
            }
        });

        let client = client().unwrap();
        post_once(&client, &url, Some("own-token"), &json!({"ok": true})).await.unwrap();
        assert!(requests.recv().await.unwrap().contains("authorization: bearer own-token"));
        post_once(&client, &url, None, &json!({"ok": true})).await.unwrap();
        assert!(!requests.recv().await.unwrap().contains("authorization"));
    }

    #[tokio::test]
    async fn system_asking_pushes_distinguish_remote_and_at_computer_prompts() {
        let home = std::env::temp_dir().join(format!("icebow-pushed-asking-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        let prompts = watched(&pushes);

        asks(&pushes, &prompts, Asking::AtComputer);
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        let body = opened(&KEY, &pushed["payload"])["body"].as_str().unwrap().to_owned();
        assert!(body.contains("at the computer"), "{body}");
        assert_eq!(pushed["payload"]["opens"].as_str(), Some("screen"));

        asks(&pushes, &prompts, Asking::No);
        asks(&pushes, &prompts, Asking::Remote);
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        let body = opened(&KEY, &pushed["payload"])["body"].as_str().unwrap().to_owned();
        assert!(body.contains("answer from here"), "{body}");

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A host with a phone to push to, and what its push service hears.
    async fn with_phone(name: &str) -> (std::path::PathBuf, Arc<Pushes>, mpsc::UnboundedReceiver<Value>) {
        let home = std::env::temp_dir().join(format!("icebow-pushed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let (url, heard) = service(false).await;
        let pushes = Pushes::new(shared, Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        (home, pushes, heard)
    }

    /// Has `pushes` tell of its host's news, and returns what its system asks.
    fn watched(pushes: &Arc<Pushes>) -> Arc<Prompts> {
        let prompts = Arc::new(Prompts::default());
        pushes.watch(prompts.clone());
        prompts
    }

    /// The system of the host of `pushes` comes to ask `asking`.
    fn asks(pushes: &Pushes, prompts: &Prompts, asking: Asking) {
        assert!(prompts.note(asking));
        pushes.shared.tell(Change::Asking);
    }

    /// More changes at once than the one who listens can still be told of, as when agents stream.
    fn flood(shared: &Shared) {
        for _ in 0..600 {
            shared.tell(Change::Activity);
        }
    }

    #[tokio::test]
    async fn a_prompt_that_comes_up_among_more_changes_than_can_be_kept_is_pushed_once() {
        let (home, pushes, mut heard) = with_phone("prompt-lag").await;
        let prompts = watched(&pushes);
        tokio::task::yield_now().await;
        asks(&pushes, &prompts, Asking::AtComputer);
        flood(&pushes.shared);
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.expect("pushed").unwrap();
        assert_eq!(pushed["payload"]["opens"].as_str(), Some("screen"));
        flood(&pushes.shared);
        pushes.shared.tell(Change::Asking);
        let again = tokio::time::timeout(Duration::from_millis(300), heard.recv()).await;
        assert!(again.is_err(), "the same prompt calls them once: {again:?}");

        asks(&pushes, &prompts, Asking::No);
        asks(&pushes, &prompts, Asking::AtComputer);
        flood(&pushes.shared);
        let next = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await;
        next.expect("the next prompt is another, though nobody heard that the first one went").unwrap();
        drop(pushes);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_turn_that_ends_among_more_changes_than_can_be_kept_is_pushed() {
        use crate::store::Taken;

        let (home, pushes, mut heard) = with_phone("turn-lag").await;
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let begun = pushes.shared.store().start("Count the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, .. } = begun else { panic!("expected a session") };
        watched(&pushes);
        tokio::task::yield_now().await;
        let ended = pushes.shared.store().settle(&session.id, SessionState::Done, "Counted them.").unwrap();
        pushes.shared.tell(Change::Shell(ended.expect("it ran")));
        flood(&pushes.shared);
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.expect("pushed").unwrap();
        assert_eq!(pushed["payload"]["session"].as_str(), Some(session.id.0.as_str()));
        drop(pushes);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A message that was to go on with the session went with the changes nobody could keep, and then
    /// could not be sent.
    #[tokio::test]
    async fn a_turn_that_was_to_go_on_and_could_not_is_pushed_though_changes_were_missed() {
        use crate::store::Taken;

        let (home, pushes, mut heard) = with_phone("held-lag").await;
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let begun = pushes.shared.store().start("Count the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, .. } = begun else { panic!("expected a session") };
        let request = serde_json::from_value(json!({ "id": "r1", "title": "Go on?", "choices": [] }));
        pushes.shared.store().ask(&session.id, &request.unwrap(), "Go on?").unwrap().expect("it ran");
        watched(&pushes);
        tokio::task::yield_now().await;
        let sent = json!({ "session": session.id.0, "text": "Count them again" });
        let (held, _) = pushes.shared.store().hold(&session.id, "Count them again", sent).unwrap().unwrap();
        pushes.shared.store().settle(&session.id, SessionState::Done, "Counted them.").unwrap().expect("it waited");
        flood(&pushes.shared);
        let early = tokio::time::timeout(Duration::from_millis(300), heard.recv()).await;
        assert!(early.is_err(), "it goes on by itself: {early:?}");

        let failed = pushes.shared.store().held_error(&session.id, &json!({ "id": held }), None, "No agent.").unwrap();
        pushes.shared.tell(Change::Shell(failed.expect("it was held").1));
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.expect("pushed").unwrap();
        assert_eq!(pushed["payload"]["session"].as_str(), Some(session.id.0.as_str()));
        drop(pushes);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_notice_waits_as_long_as_the_push_service_asks_unless_it_is_no_news_by_then() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for (status, after) in [("429 Too Many Requests", "1"), ("200 OK", "0"), ("429 Too Many Requests", "3600")]
            {
                let (mut stream, _) = listener.accept().await.unwrap();
                let _ = stream.read(&mut [0; 4096]).await;
                let answer = r#"{"status":200,"gone":false}"#;
                let head = format!("HTTP/1.1 {status}\r\nRetry-After: {after}\r\nContent-Length: {}", answer.len());
                let _ = stream.write_all(format!("{head}\r\nConnection: close\r\n\r\n{answer}").as_bytes()).await;
            }
        });
        let client = client().unwrap();
        let (delays, begun) = ([Duration::from_millis(1); 2], Instant::now());
        let taken = post_with_retry(&client, &url, None, &json!({}), &delays).await.unwrap();
        assert_eq!(taken["status"], 200);
        assert!(begun.elapsed() >= Duration::from_secs(1), "{:?}", begun.elapsed());
        let nothing = json!({});
        let late = post_with_retry(&client, &url, None, &nothing, &delays);
        let late = tokio::time::timeout(Duration::from_secs(5), late).await;
        assert!(late.expect("no wait for what is too late").is_err());
    }

    #[test]
    fn a_push_service_may_say_when_to_come_back_by_the_clock() {
        let after = |value: &str| retry_after(&HeaderMap::from_iter([(RETRY_AFTER, value.parse().unwrap())]));
        let date = (chrono::Utc::now() + chrono::TimeDelta::seconds(90)).to_rfc2822();
        assert!(after(&date).is_some_and(|wait| (80..=90).contains(&wait.as_secs())), "{date}");
        assert_eq!(after("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        assert_eq!((after(" 7 "), after("soon")), (Some(Duration::from_secs(7)), None));
    }

    #[tokio::test]
    async fn a_notice_apple_or_google_has_no_time_for_is_sent_again() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for status in [429, 503, 200, 400] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let _ = stream.read(&mut [0; 4096]).await;
                let answer = json!({ "status": status, "gone": false }).to_string();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len());
                let _ = stream.write_all(format!("{head}{answer}").as_bytes()).await;
            }
        });
        let client = client().unwrap();
        let delays = [Duration::from_millis(1); 2];
        let taken = post_with_retry(&client, &url, None, &json!({}), &delays).await.unwrap();
        assert_eq!(taken["status"], 200, "what Icebow\u{2019}s service passes on is no less passing than its own");
        let refused = post_with_retry(&client, &url, None, &json!({}), &delays).await.unwrap();
        assert_eq!(refused["status"], 400, "one they refuse is not sent again");
    }

    #[tokio::test]
    async fn a_request_to_unlock_the_computer_opens_its_screen() {
        use icebow_proto::{Request, Seq, UNLOCK_REQUEST};

        use crate::store::Taken;

        let home = std::env::temp_dir().join(format!("icebow-pushed-unlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        Devices::new(shared.clone()).trust(&phone, "iPhone").unwrap();
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let Event::Session { session, .. } =
            shared.store().start("Check the app", "Starting", &[], taken, None).unwrap()
        else {
            panic!("expected a session");
        };
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());
        watched(&pushes);

        let asks = |id: &str| {
            let mut asking = session.clone();
            asking.state = SessionState::Waiting;
            asking.request = Some(Request {
                id: id.to_owned(),
                title: "Unlock RockyMac to go on".into(),
                what: Some("The app is checked on the screen.".into()),
                choices: Vec::new(),
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            });
            Change::Shell(Event::Session { seq: Seq(1), session: asking })
        };
        shared.tell(asks(&format!("{UNLOCK_REQUEST}1")));
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        assert_eq!(pushed["payload"]["opens"].as_str(), Some("screen"));
        let told = opened(&KEY, &pushed["payload"]).to_string();
        assert!(told.contains("Unlock RockyMac to go on"), "{told}");

        shared.tell(asks("another"));
        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        assert!(matches!(Opens::read(&pushed["payload"]), Some(Opens::Session { .. })));

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn standing_with_delegated_session_does_not_deadlock() {
        use std::sync::mpsc as std_mpsc;

        use icebow_proto::Asker;

        use crate::store::Taken;

        let home = std::env::temp_dir().join(format!("icebow-pushed-standing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let asker = Asker {
            session: SessionId("w1".into()),
            title: "Parent".into(),
            on: String::new(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        };
        let child_id = {
            let mut store = shared.store();
            let _ = store
                .start("Parent", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
                .unwrap();
            let Event::Session { session, .. } = store
                .start(
                    "Helper",
                    "Starting",
                    &[],
                    Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 },
                    Some(&asker),
                )
                .unwrap()
            else {
                panic!("expected child session");
            };
            session.id
        };
        let pushes = Pushes::new(shared.clone(), None);
        let pushes_bg = pushes.clone();
        let (tx, rx) = std_mpsc::channel();
        let handle = std::thread::spawn(move || {
            let sessions = pushes_bg.sessions().unwrap();
            let _ = tx.send(pushes_bg.standing_of(&sessions));
        });
        let seen = rx.recv_timeout(Duration::from_secs(2)).expect("standing_of deadlocked on Shared::store()");
        handle.join().unwrap();
        assert_eq!(seen.ancestors(&child_id), vec![SessionId("w1".into())]);

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn rex_blocked_pane_pushes_sealed_notice_for_standalone_and_linked_sessions() {
        let home = std::env::temp_dir().join(format!("icebow-rex-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone-rex".into());
        shared
            .store()
            .write(|tx| {
                tx.execute("INSERT INTO devices (id, name, added_ms) VALUES (?1, 'iPhone', 1)", [&phone.0])?;
                Ok(())
            })
            .unwrap();

        let (url, mut hears) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"cd".repeat(32), true, Some(&"2a".repeat(32)), PushKind::Apns).unwrap());

        // Standalone blocked Rex pane -> Opens::Rex + custom per-block collapse key.
        let standalone = notice::rex_blocked(
            "Linux Box",
            Some("backend"),
            Some("claude"),
            Some("permission"),
            Some("Allow running cargo test?"),
            None,
        );
        pushes.push_rex_blocked(standalone, None, Some("rex-blk-1"));
        let msg = tokio::time::timeout(Duration::from_secs(3), hears.recv())
            .await
            .expect("timed out waiting for standalone rex push")
            .unwrap();
        assert!(msg["collapse"].as_str().unwrap().starts_with("rex-blk-1@"));
        assert_eq!(Opens::read(&msg["payload"]), Some(Opens::Rex { host: icebow_link::own_host(&home).unwrap() }));
        let opened_rex = opened(&KEY, &msg["payload"]);
        assert_eq!(opened_rex["title"], "Rex \u{00b7} Linux Box / backend");
        assert_eq!(opened_rex["body"], "Permission needed \u{00b7} claude: Allow running cargo test?");
        assert!(opened_rex["iat"].as_u64().is_some_and(|ts| ts > 0), "sealed push must carry iat: {opened_rex}");

        // Linked to an Icebow session -> Opens::Session so tapping opens that session directly.
        let linked = notice::rex_blocked(
            "Linux Box",
            Some("backend"),
            Some("codex"),
            Some("question"),
            None,
            Some("Pick 1 or 2"),
        );
        pushes.push_rex_blocked(linked, Some(SessionId("w42".into())), Some("rex-blk-2"));
        let msg2 = tokio::time::timeout(Duration::from_secs(3), hears.recv())
            .await
            .expect("timed out waiting for linked rex push")
            .unwrap();
        assert_eq!(
            Opens::read(&msg2["payload"]),
            Some(Opens::Session {
                host: icebow_link::own_host(&home).unwrap(),
                session: SessionId("w42".into()),
                answers: None,
            })
        );
        let opened_linked = opened(&KEY, &msg2["payload"]);
        assert_eq!(opened_linked["title"], "Rex \u{00b7} Linux Box / backend");
        assert_eq!(opened_linked["body"], "Question waiting \u{00b7} codex: Pick 1 or 2");
        assert!(opened_linked["iat"].as_u64().is_some_and(|ts| ts > 0), "sealed push must carry iat: {opened_linked}");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn android_fcm_tokens_validate_and_deliver_sealed_fcm_notices() {
        let home = std::env::temp_dir().join(format!("icebow-fcm-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let android = DeviceId("pixel-9".into());
        Devices::new(shared.clone()).trust(&android, "Pixel 9").unwrap();

        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));

        // Short or invalid-character FCM tokens are rejected.
        assert!(pushes.keep(&android, "short", false, None, PushKind::Fcm).is_err());
        assert!(pushes.keep(&android, &"bad token ".repeat(10), false, None, PushKind::Fcm).is_err());

        let fcm_token = format!("cAbCdEf1234567890_-:APA91b{}", "xY9_z-0".repeat(16));
        assert!(pushes.keep(&android, &fcm_token, false, Some(&"2a".repeat(32)), PushKind::Fcm).unwrap());
        assert_eq!(
            pushes.phones().unwrap(),
            vec![Phone { token: fcm_token.clone(), sandbox: false, key: Some(KEY), kind: PushKind::Fcm }]
        );

        watched(&pushes);
        let event = |state: &str| {
            Change::Shell(Event::Session { seq: icebow_proto::Seq(1), session: Box::new(summary(state)) })
        };
        shared.tell(event("running"));
        shared.tell(event("done"));

        let pushed = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        assert_eq!(pushed["kind"].as_str(), Some("fcm"));
        assert_eq!(pushed["token"].as_str(), Some(fcm_token.as_str()));
        assert!(pushed.get("sandbox").is_none());
        assert!(pushed["payload"].get("aps").is_none());
        assert_eq!(pushed["payload"]["opens"].as_str(), Some("session"));
        assert_eq!(pushed["payload"]["session"].as_str(), Some("w7"));
        assert_eq!(pushed["payload"]["thread"].as_str(), Some("icebow"));
        assert!(!pushed["payload"].to_string().contains("Deployed"), "FCM payload must stay sealed");
        assert_eq!(opened(&KEY, &pushed["payload"])["body"], "Done \u{b7} Deployed it.");

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn plugin_collapse_is_keyed_opaque_bounded_and_leaves_existing_collapse_keys_unchanged() {
        let host = HostId("0123456789abcdef0123456789abcdef".into());
        let other_key = [99u8; 32];

        // Existing session, screen, and Rex collapse keys remain byte-for-byte unchanged.
        let session = Opens::Session { host: host.clone(), session: SessionId("w7".into()), answers: None };
        let screen = Opens::Screen { host: host.clone() };
        let rex = Opens::Rex { host: host.clone() };
        let app = Opens::App { host: host.clone() };
        assert_eq!(Collapse::Default.for_phone(&session, Some(&KEY)), "w7@0123456789abcdef");
        assert_eq!(Collapse::Default.for_phone(&screen, Some(&KEY)), "screen@0123456789abcdef");
        assert_eq!(Collapse::Default.for_phone(&rex, Some(&KEY)), "rex@0123456789abcdef");
        assert_eq!(Collapse::Literal("rex-blk-1".into()).for_phone(&rex, Some(&KEY)), "rex-blk-1@0123456789abcdef");
        let long_rex = "r".repeat(60);
        assert_eq!(
            Collapse::Literal(long_rex.clone()).for_phone(&rex, Some(&KEY)),
            format!("{long_rex}@0123456789abcdef").chars().take(64).collect::<String>()
        );

        let is_valid = |k: &str| !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| (0x20..=0x7e).contains(&b));
        let k_app = plugin_collapse("linear", "eng-41", &app, Some(&KEY));
        let k_same_with_session = plugin_collapse("linear", "eng-41", &session, Some(&KEY));
        let k_other_id = plugin_collapse("linear", "eng-42", &app, Some(&KEY));
        let k_other_plugin = plugin_collapse("jira", "eng-41", &app, Some(&KEY));
        let k_other_phone = plugin_collapse("linear", "eng-41", &app, Some(&other_key));
        let k_boundary_a = plugin_collapse("a:b", "c", &app, Some(&KEY));
        let k_boundary_b = plugin_collapse("a", "b:c", &app, Some(&KEY));

        assert_eq!(k_app, k_same_with_session, "same plugin + id produces the same key on the same phone");
        assert_ne!(k_app, k_other_id, "another notice id gives another collapse key");
        assert_ne!(k_app, k_other_plugin, "another plugin gives another collapse key");
        assert_ne!(k_app, k_other_phone, "another phone key gives another collapse key");
        assert_ne!(k_boundary_a, k_boundary_b, "length-prefixed MAC prevents delimiter ambiguity");

        let shared_prefix = "a".repeat(80);
        let k_long_a = plugin_collapse("linear", &format!("{shared_prefix}-1"), &app, Some(&KEY));
        let k_long_b = plugin_collapse("linear", &format!("{shared_prefix}-2"), &app, Some(&KEY));
        assert_ne!(k_long_a, k_long_b, "long ids differing only at the end must not collide");

        for k in [&k_app, &k_other_id, &k_other_plugin, &k_other_phone, &k_long_a, &k_long_b] {
            assert!(is_valid(k), "collapse key must be <= 64 printable ASCII bytes: {k}");
            let lower = k.to_ascii_lowercase();
            assert!(!lower.contains("linear") && !lower.contains("eng-41") && !lower.contains("jira"), "{k}");
        }

        // Unkeyed phone falls back to the target's default collapse key and still leaks nothing.
        let unkeyed_app = plugin_collapse("linear", "eng-41", &app, None);
        let unkeyed_session = plugin_collapse("linear", "eng-41", &session, None);
        assert_eq!(unkeyed_app, "app@0123456789abcdef");
        assert_eq!(unkeyed_session, "w7@0123456789abcdef");
        assert!(is_valid(&unkeyed_app) && is_valid(&unkeyed_session));
    }

    #[tokio::test]
    async fn plugin_notice_push_seals_app_and_session_targets_and_degrades_safely_on_older_phones() {
        let home = std::env::temp_dir().join(format!("icebow-plugin-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let (apns_a, apns_b, fcm_a, apns_unkeyed) = (
            DeviceId("iphone-a".into()),
            DeviceId("iphone-b".into()),
            DeviceId("pixel-a".into()),
            DeviceId("iphone-unkeyed".into()),
        );
        let devices = Devices::new(shared.clone());
        devices.trust(&apns_a, "iPhone A").unwrap();
        devices.trust(&apns_b, "iPhone B").unwrap();
        devices.trust(&fcm_a, "Pixel A").unwrap();
        devices.trust(&apns_unkeyed, "Old iPhone").unwrap();

        let (url, mut heard) = service(false).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        let tok_a = "ab".repeat(32);
        let tok_b = "cd".repeat(32);
        let tok_unkeyed = "ef".repeat(32);
        let tok_fcm = format!("cAbCdEf1234567890_-:APA91b{}", "xY9_z-0".repeat(16));
        let key_a_hex = "2a".repeat(32);
        let key_b_hex = "63".repeat(32);
        assert!(pushes.keep(&apns_a, &tok_a, true, Some(&key_a_hex), PushKind::Apns).unwrap());
        assert!(pushes.keep(&apns_b, &tok_b, true, Some(&key_b_hex), PushKind::Apns).unwrap());
        assert!(pushes.keep(&fcm_a, &tok_fcm, false, Some(&key_a_hex), PushKind::Fcm).unwrap());
        assert!(pushes.keep(&apns_unkeyed, &tok_unkeyed, true, None, PushKind::Apns).unwrap());

        async fn recv_batch(heard: &mut mpsc::UnboundedReceiver<Value>) -> HashMap<String, Value> {
            let mut by_token = HashMap::new();
            for _ in 0..4 {
                let msg = tokio::time::timeout(Duration::from_secs(3), heard.recv()).await.unwrap().unwrap();
                let tok = msg["token"].as_str().unwrap().to_owned();
                by_token.insert(tok, msg);
            }
            by_token
        }
        let assert_opaque = |batch: &HashMap<String, Value>, forbidden: &[&str]| {
            for msg in batch.values() {
                let collapse = msg["collapse"].as_str().expect("collapse present");
                assert!(
                    !collapse.is_empty()
                        && collapse.len() <= 64
                        && collapse.bytes().all(|b| (0x20..=0x7e).contains(&b)),
                    "collapse must be <= 64 printable ASCII bytes: {collapse}"
                );
                let raw = msg.to_string().to_ascii_lowercase();
                for word in forbidden {
                    assert!(!raw.contains(&word.to_ascii_lowercase()), "wire JSON leaked `{word}`: {msg}");
                }
            }
        };

        let host_id = icebow_link::own_host(&home).unwrap();
        let words = notice::plugin_notice("Linear", "ENG-41 was assigned to you", "Priority: High");
        pushes.push_plugin_notice("linear", "eng-41", words, None);
        let batch1 = recv_batch(&mut heard).await;
        assert_opaque(&batch1, &["linear", "eng-41", "priority"]);

        let msg_apns_a = &batch1[&tok_a];
        let msg_apns_b = &batch1[&tok_b];
        let msg_fcm_a = &batch1[&tok_fcm];
        let msg_unkeyed = &batch1[&tok_unkeyed];

        assert_eq!(Opens::read(&msg_apns_a["payload"]), Some(Opens::App { host: host_id.clone() }));
        assert_eq!(msg_apns_a["payload"]["opens"].as_str(), Some("app"));
        assert_eq!(msg_fcm_a["kind"].as_str(), Some("fcm"));
        assert_eq!(Opens::read(&msg_fcm_a["payload"]), Some(Opens::App { host: host_id.clone() }));
        assert_eq!(msg_apns_a["collapse"], msg_fcm_a["collapse"], "same key yields same collapse across transports");
        assert_ne!(msg_apns_a["collapse"], msg_apns_b["collapse"], "different phone key yields different collapse");
        assert_eq!(msg_unkeyed["collapse"].as_str(), Some(collapse(&Opens::App { host: host_id.clone() }).as_str()));
        assert_eq!(msg_unkeyed["payload"].get("sealed"), None);

        for payload in [&msg_apns_a["payload"], &msg_fcm_a["payload"]] {
            let opened_app = opened(&KEY, payload);
            assert_eq!(opened_app["title"], "Linear \u{00b7} ENG-41 was assigned to you");
            assert_eq!(opened_app["body"], "Priority: High");
        }

        // Tampering with host fails `app:<host>` AAD authentication.
        let mut tampered = msg_apns_a["payload"].clone();
        tampered["host"] = json!("wrong-host");
        assert!(try_open(&KEY, &tampered).is_none());

        // Older phone (only recognizes session|screen|rex) and undeployed push service (strips
        // `opens: "app"`) both fail closed to generic "Icebow / A session has news." and open app.
        let legacy_aad = |p: &Value| -> Option<String> {
            match (p["opens"].as_str(), p["host"].as_str(), p["session"].as_str()) {
                (Some("session"), Some(h), Some(s)) => Some(format!("session:{h}:{s}")),
                (Some("screen"), Some(h), _) => Some(format!("screen:{h}")),
                (Some("rex"), Some(h), _) => Some(format!("rex:{h}")),
                _ => None,
            }
        };
        assert_eq!(legacy_aad(&msg_apns_a["payload"]), None, "older phone cannot derive AAD for opens=app");
        assert_eq!(msg_apns_a["payload"]["aps"]["alert"], json!({ "title": SEALED[0], "body": SEALED[1] }));

        let mut undeployed_service_output = msg_apns_a["payload"].clone();
        undeployed_service_output.as_object_mut().unwrap().remove("opens");
        assert_eq!(Opens::read(&undeployed_service_output), None, "undeployed service strips opens=app");
        assert!(try_open(&KEY, &undeployed_service_output).is_none());

        // Second post with same `id` and a `session` uses identical collapse key per keyed phone.
        let updated = notice::plugin_notice("Linear", "ENG-41 updated", "Session ready");
        pushes.push_plugin_notice("linear", "eng-41", updated, Some(SessionId("w9".into())));
        let batch2 = recv_batch(&mut heard).await;
        assert_opaque(&batch2, &["linear", "eng-41", "session ready"]);
        assert_eq!(batch2[&tok_a]["collapse"], msg_apns_a["collapse"], "same id replaces on APNs");
        assert_eq!(batch2[&tok_fcm]["collapse"], msg_fcm_a["collapse"], "same id replaces on FCM");
        assert_eq!(batch2[&tok_b]["collapse"], msg_apns_b["collapse"], "same id replaces on second phone");
        assert_eq!(
            Opens::read(&batch2[&tok_a]["payload"]),
            Some(Opens::Session { host: host_id.clone(), session: SessionId("w9".into()), answers: None })
        );
        assert_eq!(opened(&KEY, &batch2[&tok_a]["payload"])["title"], "Linear \u{00b7} ENG-41 updated");

        // Another notice id and another plugin each produce distinct collapse keys on both transports.
        let other_id_notice = notice::plugin_notice("Linear", "ENG-42 opened", "Details");
        pushes.push_plugin_notice("linear", "eng-42", other_id_notice, None);
        let batch3 = recv_batch(&mut heard).await;
        assert_opaque(&batch3, &["linear", "eng-42", "details"]);
        assert_ne!(batch3[&tok_a]["collapse"], msg_apns_a["collapse"]);
        assert_ne!(batch3[&tok_fcm]["collapse"], msg_fcm_a["collapse"]);

        let other_plugin_notice = notice::plugin_notice("Jira", "ENG-41 mirrored", "Details");
        pushes.push_plugin_notice("jira", "eng-41", other_plugin_notice, None);
        let batch4 = recv_batch(&mut heard).await;
        assert_opaque(&batch4, &["jira", "eng-41", "details"]);
        assert_ne!(batch4[&tok_a]["collapse"], msg_apns_a["collapse"]);
        assert_ne!(batch4[&tok_fcm]["collapse"], msg_fcm_a["collapse"]);

        drop(pushes);
        drop(shared);
        let _ = std::fs::remove_dir_all(&home);
    }
}
