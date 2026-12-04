//! Notices this host pushes to phones, where Gannet sleeps between looks: a session that needs the
//! person, ends its turn, has its CI fail or its pull request offer something, and this computer's
//! system asking to allow something. A phone gives the host the token Apple's push service reaches
//! it by (`devices.push`); each notice goes to Gannet's push service (services/push), which passes
//! it on to Apple's, as only the service holds Gannet's key for that. Neither reads what a notice
//! says: it is sealed with a key the phone gave with its token, and opened on the phone by Gannet's
//! notice extension (packaging/ios/notices); what goes in the clear is the host and session it opens.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use anyhow::{Result, bail};
use gannet_proto::{
    Bytes, DeviceId, Event, HostId, SessionId,
    notice::{self, News, Notice, Opens, Seen},
};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use super::shared::{Change, Shared};

/// Gannet's push service, which `GANNET_PUSH` replaces, or turns off with `off`.
const SERVICE: &str = "https://gannet-push.capyvibe.app/v1/push";
const SENDING: Duration = Duration::from_secs(20);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// What Apple shows of a notice, and what a phone shows of one it cannot open.
const SEALED: [&str; 2] = ["Gannet", "A session has news."];

/// Where this host's notices go: the push service it hands them to, unless it pushes none.
pub(super) fn service() -> Option<String> {
    let named = std::env::var("GANNET_PUSH").unwrap_or_else(|_| SERVICE.to_owned());
    Some(named.trim().to_owned()).filter(|named| !named.is_empty() && named != "off")
}

pub(super) struct Pushes {
    shared: Arc<Shared>,
    service: Option<(String, reqwest::Client)>,
    done_hold: Duration,
}

impl Pushes {
    pub(super) fn new(shared: Arc<Shared>, service: Option<String>) -> Arc<Self> {
        let service = service.and_then(|url| match client() {
            Ok(client) => Some((url, client)),
            Err(why) => {
                crate::host_log!("notices will not be pushed to phones: {why:#}");
                None
            }
        });
        Arc::new(Self { shared, service, done_hold: notice::DONE_HOLD })
    }

    #[cfg(test)]
    fn with_done_hold(shared: Arc<Shared>, service: Option<String>, done_hold: Duration) -> Arc<Self> {
        let service = service.and_then(|url| client().ok().map(|c| (url, c)));
        Arc::new(Self { shared, service, done_hold })
    }

    /// Keeps the push token `device` gave, with the key it seals its notices with, in place of
    /// what it gave before, and says whether this host pushes to it.
    pub(super) fn keep(&self, device: &DeviceId, token: &str, sandbox: bool, key: Option<&str>) -> Result<bool> {
        let hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !(64..=200).contains(&token.len()) || !hex(token) {
            bail!("That is not a push token.");
        }
        if key.is_some_and(|key| key.len() != 64 || !hex(key)) {
            bail!("That is not a key to seal notices with.");
        }
        if self.service.is_none() {
            return Ok(false);
        }
        let db = open(self.shared.home())?;
        db.execute("DELETE FROM push_tokens WHERE token = ?1 AND device != ?2", params![token, device.0])?;
        db.execute(
            "INSERT INTO push_tokens (device, token, sandbox, key, given_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (device) DO UPDATE SET token = ?2, sandbox = ?3, key = ?4, given_ms = ?5",
            params![device.0, token, sandbox, key, now_ms()],
        )?;
        Ok(true)
    }

    /// Forgets the push token `device` gave, so nothing is pushed to it until it gives one again.
    pub(super) fn drop_token(&self, device: &DeviceId) -> Result<()> {
        if self.service.is_none() {
            return Ok(());
        }
        open(self.shared.home())?.execute("DELETE FROM push_tokens WHERE device = ?1", [&device.0])?;
        Ok(())
    }

    /// Pushes this host's news from now on: what its sessions come to, and its system asking.
    pub(super) fn watch(self: &Arc<Self>) {
        if self.service.is_none() {
            return;
        }
        let (pushes, mut changes) = (self.clone(), self.shared.listen());
        tokio::spawn(async move {
            let mut seen = pushes.standing();
            let mut held: HashMap<SessionId, tokio::task::AbortHandle> = HashMap::new();
            loop {
                match changes.recv().await {
                    Ok(Change::Shell(Event::Session { session, .. })) => {
                        if notice::cancel_held_done(&session)
                            && let Some(handle) = held.remove(&session.id)
                        {
                            handle.abort();
                        }
                        let heard = seen.heard(session.id.clone(), &session).filter(|_| !session.archived);
                        if let Some((news, notice)) = heard {
                            if let Some(handle) = held.remove(&session.id) {
                                handle.abort();
                            }
                            if news == News::Done && notice::should_hold_done(&session) {
                                let (pushes, session_id, hold) = (pushes.clone(), session.id.clone(), pushes.done_hold);
                                let handle = tokio::spawn(async move {
                                    tokio::time::sleep(hold).await;
                                    let still_clean = pushes
                                        .shared
                                        .store()
                                        .summary(&session_id)
                                        .ok()
                                        .flatten()
                                        .is_none_or(|latest| !notice::cancel_held_done(&latest));
                                    if still_clean {
                                        pushes.tell(notice, |host| Opens::Session {
                                            host,
                                            session: session_id,
                                            answers: None,
                                        });
                                    }
                                })
                                .abort_handle();
                                held.insert(session.id.clone(), handle);
                            } else {
                                let session = session.id.clone();
                                pushes.tell(notice, |host| Opens::Session { host, session, answers: None });
                            }
                        }
                    }
                    Ok(Change::Shell(Event::Gone { id, .. })) => {
                        seen.forget(&id);
                        if let Some(handle) = held.remove(&id) {
                            handle.abort();
                        }
                    }
                    Ok(Change::Asking(true)) => {
                        let name = pushes.shared.name().unwrap_or_else(|| "Your computer".to_owned());
                        pushes.tell(notice::asking(&name), |host| Opens::Screen { host });
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        for (_, handle) in held.drain() {
                            handle.abort();
                        }
                        seen = pushes.standing();
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// How each session stands now, which what it comes to later is news against.
    fn standing(&self) -> Seen<SessionId> {
        let mut seen = Seen::default();
        if let Ok(Event::Snapshot { sessions, .. }) = self.shared.store().snapshot() {
            for session in &sessions {
                seen.heard(session.id.clone(), session);
            }
        }
        seen
    }

    /// Pushes `notice`, which opens what `opens` names of this host, to every phone that gave a
    /// token, sealed for each with its key.
    fn tell(self: &Arc<Self>, notice: Notice, opens: impl FnOnce(HostId) -> Opens) {
        let (Some((url, client)), Some(host)) = (self.service.clone(), gannet_link::own_host(self.shared.home()))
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
        let collapse = collapse(&opens);
        let pushes = self.clone();
        tokio::spawn(async move {
            for Phone { token, sandbox, key } in phones {
                let payload = payload(&notice, &opens, key.as_ref());
                let notice = json!({ "token": token, "sandbox": sandbox, "payload": payload, "collapse": collapse });
                match post(&client, &url, &notice).await {
                    Ok(answer) if answer["gone"] == true => pushes.forget(&token),
                    Ok(answer) if answer["status"] != 200 => {
                        crate::host_log!("Apple did not take a notice: {} {}", answer["status"], answer["reason"]);
                    }
                    Ok(_) => {}
                    Err(why) => crate::host_log!("a notice was not pushed: {why:#}"),
                }
            }
        });
    }

    /// The phones of the devices this host still trusts.
    fn phones(&self) -> Result<Vec<Phone>> {
        let db = open(self.shared.home())?;
        let mut given =
            db.prepare("SELECT p.token, p.sandbox, p.key FROM push_tokens p JOIN devices d ON d.id = p.device")?;
        let phones = given.query_map([], |row| {
            let key: Option<String> = row.get(2)?;
            Ok(Phone { token: row.get(0)?, sandbox: row.get(1)?, key: key.as_deref().and_then(key_of) })
        })?;
        Ok(phones.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets a token Apple will not deliver to again, as of an app removed from its phone.
    fn forget(&self, token: &str) {
        let forgotten = open(self.shared.home()).and_then(|db| {
            db.execute("DELETE FROM push_tokens WHERE token = ?1", [token])?;
            Ok(())
        });
        if let Err(why) = forgotten {
            crate::host_log!("a phone's push token that no longer works was not forgotten: {why:#}");
        }
    }
}

/// A phone this host pushes to: the token Apple reaches it by, whether that is one of Apple's
/// sandbox, and the key it opens what its notices say with, when it gave one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Phone {
    token: String,
    sandbox: bool,
    key: Option<[u8; 32]>,
}

fn key_of(hex: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    for (at, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(key)
}

fn open(home: &Path) -> Result<Connection> {
    let db = Connection::open(home.join("state.sqlite"))?;
    db.pragma_update(None, "busy_timeout", 5000)?;
    db.execute(
        "CREATE TABLE IF NOT EXISTS push_tokens (device TEXT PRIMARY KEY, token TEXT NOT NULL,
           sandbox INTEGER NOT NULL, key TEXT, given_ms INTEGER NOT NULL)",
        [],
    )?;
    Ok(db)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// What goes to Apple of `notice`: what it opens for the phone when pressed, and, sealed with the
/// phone's key, what it says and the answers its buttons give.
fn payload(notice: &Notice, opens: &Opens, key: Option<&[u8; 32]>) -> Value {
    let mut payload = serde_json::to_value(opens).unwrap_or_else(|_| json!({}));
    let (host, of) = of(opens);
    payload["aps"] = json!({
        "alert": { "title": SEALED[0], "body": SEALED[1] },
        "sound": "default",
        "thread-id": format!("{of}@{}", host.0),
    });
    if let Some(sealed) = key.and_then(|key| seal(key, &told(notice))) {
        payload["aps"]["mutable-content"] = json!(1);
        payload["sealed"] = json!(sealed);
    }
    payload
}

/// What a notice says, for its phone alone.
fn told(notice: &Notice) -> Value {
    let mut told = json!({ "title": notice.title, "body": notice.body });
    if let Some(answers) = &notice.answers {
        told["category"] = json!(notice::ANSWERED_HERE);
        told["request"] = json!(answers.request);
        told["allow"] = json!(answers.allow);
        told["deny"] = json!(answers.deny);
    }
    told
}

/// `told`, sealed with `key` by ChaCha20-Poly1305: the nonce, then what it says and its tag, in
/// base64, as CryptoKit opens a sealed box.
fn seal(key: &[u8; 32], told: &Value) -> Option<String> {
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).ok()?);
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).ok()?;
    let mut sealed = serde_json::to_vec(told).ok()?;
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut sealed).ok()?;
    Some(Bytes([nonce.as_slice(), &sealed].concat()).base64())
}

/// What a later notice of the same session, or screen, of this host replaces this one by.
fn collapse(opens: &Opens) -> String {
    let (host, of) = of(opens);
    let host: String = host.0.chars().take(16).collect();
    format!("{of}@{host}").chars().take(64).collect()
}

/// The host a push opens, and what of it: a session, or its screen.
fn of(opens: &Opens) -> (&HostId, &str) {
    match opens {
        Opens::Session { host, session, .. } => (host, session.0.as_str()),
        Opens::Screen { host } => (host, "screen"),
    }
}

fn client_with_timeout(timeout: Duration) -> Result<reqwest::Client> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(reqwest::Client::builder().tls_backend_preconfigured(tls).timeout(timeout).build()?)
}

fn client() -> Result<reqwest::Client> {
    client_with_timeout(SENDING)
}

fn is_transient(err: &reqwest::Error) -> bool {
    err.is_timeout()
        || err.is_connect()
        || err.is_request()
        || err.is_body()
        || err.status().is_some_and(|status| status.is_server_error() || status.as_u16() == 429)
}

async fn post_once(client: &reqwest::Client, url: &str, notice: &Value) -> std::result::Result<Value, reqwest::Error> {
    client.post(url).json(notice).send().await?.error_for_status()?.json().await
}

async fn post_with_retry(client: &reqwest::Client, url: &str, notice: &Value, delays: &[Duration]) -> Result<Value> {
    let mut attempt = 0;
    loop {
        match post_once(client, url, notice).await {
            Ok(answer) => return Ok(answer),
            Err(err) if is_transient(&err) && attempt < delays.len() => {
                tokio::time::sleep(delays[attempt]).await;
                attempt += 1;
            }
            Err(err) => return Err(err.into()),
        }
    }
}

async fn post(client: &reqwest::Client, url: &str, notice: &Value) -> Result<Value> {
    post_with_retry(client, url, notice, &RETRY_DELAYS).await
}

#[cfg(test)]
mod tests {
    use gannet_proto::notice::Seen;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
    };

    use super::*;

    fn summary(state: &str) -> gannet_proto::SessionSummary {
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

    fn host(home: &Path) -> Arc<Shared> {
        let shared = Shared::open(home).unwrap();
        std::fs::write(home.join("host.key"), "07".repeat(32)).unwrap();
        shared
    }

    const KEY: [u8; 32] = [42; 32];

    /// What a phone with `key` reads of a payload's sealed part, as its notice extension opens it.
    fn opened(key: &[u8; 32], payload: &Value) -> Value {
        let sealed: Bytes = serde_json::from_value(payload["sealed"].clone()).unwrap();
        let (nonce, said) = sealed.0.split_at(12);
        let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).unwrap());
        let mut said = said.to_vec();
        let nonce = Nonce::try_assume_unique_for_key(nonce).unwrap();
        let opened = key.open_in_place(nonce, Aad::empty(), &mut said).unwrap();
        serde_json::from_slice(opened).unwrap()
    }

    #[test]
    fn what_a_notice_says_goes_sealed_for_its_phone_and_only_what_it_opens_goes_in_the_clear() {
        let host = HostId("h".repeat(64));
        let mut seen = Seen::default();
        seen.heard("w7", &summary("running"));
        let (_, words) = seen.heard("w7", &summary("done")).unwrap();
        let opens = Opens::Session { host: host.clone(), session: SessionId("w7".into()), answers: None };
        let done = payload(&words, &opens, Some(&KEY));
        assert_eq!(done["aps"]["alert"], json!({"title": "Gannet", "body": "A session has news."}));
        assert_eq!(done["aps"]["mutable-content"], 1);
        assert_eq!(opened(&KEY, &done), json!({"title": "Ship the push service", "body": "Done \u{b7} Deployed it."}));
        assert_eq!(Opens::read(&done), Some(opens.clone()));
        assert!(!done.to_string().contains("Deployed"), "nothing it says is in the clear");
        assert_eq!(done["aps"]["thread-id"], format!("w7@{}", host.0));
        let unkeyed = payload(&words, &opens, None);
        assert_eq!(unkeyed["aps"]["alert"]["body"], "A session has news.");
        assert_eq!((unkeyed.get("sealed"), unkeyed["aps"].get("mutable-content")), (None, None));
        assert!(!unkeyed.to_string().contains("Deployed"), "a phone with no key is told only that there is news");
        let screen = Opens::Screen { host };
        assert_eq!(opened(&KEY, &payload(&notice::asking("Studio"), &screen, Some(&KEY)))["title"], "Studio is asking");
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
        let home = std::env::temp_dir().join(format!("gannet-pushes-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let pushes = Pushes::new(shared.clone(), Some("http://127.0.0.1:9/v1/push".into()));
        let (phone, ipad) = (DeviceId("phone".into()), DeviceId("ipad".into()));
        let (first, second, key) = ("ab".repeat(32), "cd".repeat(32), "2a".repeat(32));
        assert!(pushes.keep(&phone, "not hex", true, None).is_err());
        assert!(pushes.keep(&phone, &first, true, Some("short")).is_err());
        assert!(pushes.keep(&phone, &first, true, None).unwrap());
        assert_eq!(pushes.phones().unwrap(), Vec::new(), "not pushed to before it is trusted");
        shared.store().trust(&phone, "iPhone").unwrap();
        shared.store().trust(&ipad, "iPad").unwrap();
        assert!(pushes.keep(&phone, &second, false, Some(&key)).unwrap());
        let keyed = Phone { token: second.clone(), sandbox: false, key: Some(KEY) };
        assert_eq!(pushes.phones().unwrap(), vec![keyed.clone()]);
        assert!(pushes.keep(&ipad, &second, false, Some(&key)).unwrap());
        assert_eq!(pushes.phones().unwrap(), vec![keyed], "a token goes with its last device");
        pushes.forget(&second);
        assert_eq!(pushes.phones().unwrap(), Vec::new());
        let none = Pushes::new(shared, None);
        assert!(!none.keep(&phone, &first, true, None).unwrap(), "a host that pushes none says so");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[tokio::test]
    async fn held_pr_done_push_cancels_on_auto_wake_and_sends_when_clean() {
        let home = std::env::temp_dir().join(format!("gannet-pushed-hold-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        shared.store().trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(false).await;
        let pushes = Pushes::with_done_hold(shared.clone(), Some(url), Duration::from_millis(80));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32))).unwrap());
        pushes.watch();

        let pr_event = |state: &str, says: &str| {
            let summary: gannet_proto::SessionSummary = serde_json::from_value(json!({
                "id": "w9", "title": "Fix video jump", "state": state, "says": says,
                "pr_watch": { "number": 161, "url": "https://github.com/tacshi/Gannet/pull/161" }
            }))
            .unwrap();
            Change::Shell(Event::Session { seq: gannet_proto::Seq(1), session: Box::new(summary) })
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
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[tokio::test]
    async fn a_session_that_ends_its_turn_is_pushed_to_the_phone_and_a_dead_token_is_forgotten() {
        let home = std::env::temp_dir().join(format!("gannet-pushed-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let shared = host(&home);
        let phone = DeviceId("phone".into());
        shared.store().trust(&phone, "iPhone").unwrap();
        let (url, mut heard) = service(true).await;
        let pushes = Pushes::new(shared.clone(), Some(url));
        assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32))).unwrap());
        pushes.watch();
        let event = |state: &str| {
            Change::Shell(Event::Session { seq: gannet_proto::Seq(1), session: Box::new(summary(state)) })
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
        std::fs::remove_dir_all(&home).unwrap();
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
        let answer = post_with_retry(&fast_client, &url, &json!({"ok": true}), &delays).await.unwrap();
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
        assert!(post_with_retry(&fast_client, &url, &json!({"ok": true}), &delays).await.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
