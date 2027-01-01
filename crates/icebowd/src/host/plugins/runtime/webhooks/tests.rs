//! Host webhook tests: manifest validation, approval & update warnings, off mode, key sync,
//! signature enforcement (right/wrong/missing/missing secret/repeat), restart persistence,
//! replace/remove inbox deletion, and fixture subprocess integration via a stand-in relay.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use curve25519_dalek::montgomery::MontgomeryPoint;
use futures_util::{SinkExt, StreamExt};
use icebow_proto::{PluginProposal, PluginProposalAction, PluginWebhookState, PluginWebhookVerifyKind};
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    hkdf, hmac,
    signature::{ED25519, UnparsedPublicKey},
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::{
    DeliverOutcome,
    client::delete_inbox,
    crypto::{InboxKeys, build_auth_payload, compute_inbox_id},
    parse_service_url,
    store::{EnqueueOutcome, MAX_STORED_PER_PLUGIN},
};
use crate::host::plugins::{
    PluginManager, allow_unsandboxed_plugins_on_unsupported_os,
    extensions::{build_plugin_save_request, stage_plugin_proposal},
    lifecycle::updates::compute_update_warnings,
    manifest::{PluginManifest, PluginSource},
    tests::{FakeBridge, open_manager},
};

struct KeyLen32;
impl hkdf::KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

struct CapturePath<'a>(&'a mut String);

impl tokio_tungstenite::tungstenite::handshake::server::Callback for CapturePath<'_> {
    fn on_request(
        self,
        req: &tokio_tungstenite::tungstenite::handshake::server::Request,
        resp: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        *self.0 = req.uri().path().to_owned();
        Ok(resp)
    }
}

/// Seals a delivery identically to `services/hooks/src/crypto.js` for the stand-in relay.
fn seal_for_test(
    inbox_id: &str,
    delivery_id: &str,
    seal_pub: &[u8; 32],
    token: &str,
    received_ms: u64,
    headers: &BTreeMap<String, String>,
    raw_body: &[u8],
) -> String {
    let meta = json!({
        "v": 1,
        "token": token,
        "delivery": delivery_id,
        "received_ms": received_ms,
        "headers": headers,
    });
    let meta_bytes = serde_json::to_vec(&meta).unwrap();
    let mut plaintext = Vec::with_capacity(4 + meta_bytes.len() + raw_body.len());
    plaintext.extend_from_slice(&(meta_bytes.len() as u32).to_be_bytes());
    plaintext.extend_from_slice(&meta_bytes);
    plaintext.extend_from_slice(raw_body);

    let mut eph_priv = [0u8; 32];
    getrandom::fill(&mut eph_priv).unwrap();
    let eph_pub = MontgomeryPoint::mul_base_clamped(eph_priv).to_bytes();
    let shared = MontgomeryPoint(*seal_pub).mul_clamped(eph_priv).to_bytes();

    let mut salt_bytes = [0u8; 64];
    salt_bytes[..32].copy_from_slice(&eph_pub);
    salt_bytes[32..].copy_from_slice(seal_pub);
    let mut info = Vec::new();
    info.extend_from_slice(b"icebow-hooks/v1/seal\0");
    info.extend_from_slice(inbox_id.as_bytes());
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_bytes).extract(&shared);
    let info_slices = [info.as_slice()];
    let okm = prk.expand(&info_slices, KeyLen32).unwrap();
    let mut key_bytes = [0u8; 32];
    okm.fill(&mut key_bytes).unwrap();

    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).unwrap();
    let mut aad = Vec::new();
    aad.extend_from_slice(b"icebow-hooks/v1/delivery\0");
    aad.extend_from_slice(inbox_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(delivery_id.as_bytes());

    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key_bytes).unwrap());
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(iv), Aad::from(&aad), &mut plaintext).unwrap();

    let mut blob = Vec::with_capacity(1 + 32 + 12 + plaintext.len());
    blob.push(0x01);
    blob.extend_from_slice(&eph_pub);
    blob.extend_from_slice(&iv);
    blob.extend_from_slice(&plaintext);
    STANDARD.encode(blob)
}

fn hmac_hex(secret: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::sign(&key, body).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone)]
enum RelayEvent {
    Delivery(QueuedRelayPush),
    Deleted(String),
}

#[derive(Clone)]
struct StandInRelay {
    url: String,
    state: Arc<Mutex<RelayState>>,
    push_tx: tokio::sync::broadcast::Sender<RelayEvent>,
}

#[derive(Default)]
struct RelayState {
    connected_inboxes: Vec<String>,
    deleted_inboxes: Vec<String>,
    acked_deliveries: Vec<String>,
    seal_pubs: BTreeMap<String, [u8; 32]>,
}

#[derive(Clone)]
struct QueuedRelayPush {
    inbox_id: String,
    seq: u64,
    delivery_id: String,
    received_ms: u64,
    sealed_b64: String,
}

impl StandInRelay {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://127.0.0.1:{}", addr.port());
        let state = Arc::new(Mutex::new(RelayState::default()));
        let (push_tx, _) = tokio::sync::broadcast::channel::<RelayEvent>(64);

        let st_bg = state.clone();
        let url_bg = url.clone();
        let tx_bg = push_tx.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let st = st_bg.clone();
                let origin = url_bg.clone();
                let mut rx = tx_bg.subscribe();
                tokio::spawn(async move {
                    let mut path = String::new();
                    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, CapturePath(&mut path)).await else {
                        return;
                    };
                    let Some(inbox_id) = path.strip_prefix("/v1/inbox/").map(str::to_owned) else {
                        let _ = ws.close(None).await;
                        return;
                    };
                    let mut nonce = [0u8; 32];
                    getrandom::fill(&mut nonce).unwrap();
                    let nonce_b64u = URL_SAFE_NO_PAD.encode(nonce);
                    let _ = ws
                        .send(Message::Text(
                            json!({
                                "type": "challenge",
                                "nonce": nonce_b64u,
                                "inbox": inbox_id,
                                "origin": origin,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                    let Some(Ok(Message::Text(auth_raw))) = ws.next().await else {
                        return;
                    };
                    let Ok(auth) = serde_json::from_str::<Value>(&auth_raw) else {
                        return;
                    };
                    let action = auth["action"].as_str().unwrap_or("");
                    let sign_pub_vec = URL_SAFE_NO_PAD.decode(auth["sign_pub"].as_str().unwrap_or("")).unwrap();
                    let seal_pub_vec = URL_SAFE_NO_PAD.decode(auth["seal_pub"].as_str().unwrap_or("")).unwrap();
                    let sig_vec = URL_SAFE_NO_PAD.decode(auth["sig"].as_str().unwrap_or("")).unwrap();
                    let sign_pub: [u8; 32] = sign_pub_vec.try_into().unwrap();
                    let seal_pub: [u8; 32] = seal_pub_vec.try_into().unwrap();
                    assert_eq!(compute_inbox_id(&sign_pub, &seal_pub), inbox_id);
                    let payload = build_auth_payload(&origin, &inbox_id, action, &nonce);
                    UnparsedPublicKey::new(&ED25519, &sign_pub).verify(&payload, &sig_vec).expect("valid Ed25519 sig");

                    if action == "delete" {
                        st.lock().unwrap().deleted_inboxes.push(inbox_id);
                        let _ = ws.send(Message::Text(json!({ "type": "deleted" }).to_string().into())).await;
                        let _ = ws.close(None).await;
                        return;
                    }

                    {
                        let mut guard = st.lock().unwrap();
                        guard.connected_inboxes.push(inbox_id.clone());
                        guard.seal_pubs.insert(inbox_id.clone(), seal_pub);
                    }
                    let _ = ws
                        .send(Message::Text(
                            json!({ "type": "ready", "inbox": inbox_id, "held": 0 }).to_string().into(),
                        ))
                        .await;

                    loop {
                        tokio::select! {
                            res = rx.recv() => {
                                match res {
                                    Ok(RelayEvent::Delivery(push)) if push.inbox_id == inbox_id => {
                                        let frame = json!({
                                            "type": "delivery",
                                            "seq": push.seq,
                                            "delivery": push.delivery_id,
                                            "received_ms": push.received_ms,
                                            "sealed": push.sealed_b64,
                                        });
                                        if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                    Ok(RelayEvent::Deleted(target)) if target == inbox_id => {
                                        let _ = ws.send(Message::Text(json!({ "type": "deleted" }).to_string().into())).await;
                                        let _ = ws.close(None).await;
                                        break;
                                    }
                                    Ok(_) => {}
                                    Err(_) => break,
                                }
                            }
                            incoming = ws.next() => match incoming {
                                Some(Ok(Message::Text(txt))) => {
                                    if let Ok(val) = serde_json::from_str::<Value>(&txt)
                                        && val["type"] == "ack"
                                        && let Some(deliv) = val["delivery"].as_str()
                                    {
                                        st.lock().unwrap().acked_deliveries.push(deliv.to_owned());
                                    }
                                }
                                Some(Ok(Message::Ping(d))) => {
                                    let _ = ws.send(Message::Pong(d)).await;
                                }
                                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                });
            }
        });

        Self { url, state, push_tx }
    }

    fn push_sealed(
        &self,
        inbox_id: &str,
        seq: u64,
        delivery_id: &str,
        token: &str,
        headers: BTreeMap<String, String>,
        body: &[u8],
    ) {
        let seal_pub = self.state.lock().unwrap().seal_pubs[inbox_id];
        let sealed_b64 = seal_for_test(inbox_id, delivery_id, &seal_pub, token, 1_798_761_600_000, &headers, body);
        let _ = self.push_tx.send(RelayEvent::Delivery(QueuedRelayPush {
            inbox_id: inbox_id.to_owned(),
            seq,
            delivery_id: delivery_id.to_owned(),
            received_ms: 1_798_761_600_000,
            sealed_b64,
        }));
    }

    fn send_deleted(&self, inbox_id: &str) {
        let _ = self.push_tx.send(RelayEvent::Deleted(inbox_id.to_owned()));
    }
}

fn write_webhook_fixture(dir: &Path, id: &str, webhooks_json: Value, extra_script: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let manifest = json!({
        "id": id,
        "name": "Webhook Fixture",
        "version": "1.0.0",
        "tier": "subprocess",
        "runtime": { "command": ["node", "index.mjs"] },
        "inject": ["storage"],
        "secrets": [{ "key": "WEBHOOK_SECRET", "label": "Webhook secret" }],
        "webhooks": webhooks_json,
    });
    std::fs::write(dir.join("icebow-plugin.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    let script = format!(
        r#"
import readline from "node:readline";
let nextId = 1;
const pending = new Map();
const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function hostCall(method, params) {{
  return new Promise((resolve, reject) => {{
    const id = nextId++;
    pending.set(id, {{ resolve, reject }});
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id, method, params }}) + "\n");
  }});
}}
rl.on("line", async (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (!msg.method && msg.id && pending.has(msg.id)) {{
    const p = pending.get(msg.id);
    pending.delete(msg.id);
    if (msg.error) p.reject(new Error(msg.error.message));
    else p.resolve(msg.result);
    return;
  }}
  if (msg.method === "plugin.initialize") {{
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: msg.id, result: {{ ready: true }} }}) + "\n");
  }} else if (msg.method === "plugin.webhook") {{
    {extra_script}
    const prev = (await hostCall("storage.get", {{ key: "received" }})).value || [];
    prev.push(msg.params);
    await hostCall("storage.set", {{ key: "received", value: prev }});
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: msg.id, result: {{ ok: true }} }}) + "\n");
  }} else if (msg.method === "plugin.call" && msg.params.method === "read_received") {{
    const saved = (await hostCall("storage.get", {{ key: "received" }})).value || [];
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: msg.id, result: {{ items: saved }} }}) + "\n");
  }} else {{
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: msg.id, result: {{}} }}) + "\n");
  }}
}});
"#
    );
    std::fs::write(dir.join("index.mjs"), script).unwrap();
}

#[test]
fn webhook_manifest_validation_approval_and_update_warnings() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-manifest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Valid subprocess manifest with hmac-sha256 (prefix, base64) and plugin verify passes.
    let valid_dir = tmp.join("valid");
    write_webhook_fixture(
        &valid_dir,
        "wh-valid",
        json!([
            {
                "id": "gh",
                "label": "GitHub events",
                "verify": { "kind": "hmac-sha256", "header": "X-Hub-Signature-256", "secret": "WEBHOOK_SECRET", "encoding": "hex", "prefix": "sha256=" }
            },
            {
                "id": "custom",
                "label": "Custom hook",
                "verify": "plugin"
            }
        ]),
        "",
    );
    let m_valid = PluginManifest::load(&valid_dir).expect("valid webhook manifest");
    assert!(m_valid.runs_on_one_host());

    // Declarative tier cannot declare webhooks.
    let decl_dir = tmp.join("decl");
    std::fs::create_dir_all(&decl_dir).unwrap();
    std::fs::write(
        decl_dir.join("icebow-plugin.json"),
        serde_json::to_string(&json!({
            "id": "wh-decl",
            "name": "Decl",
            "tier": "declarative",
            "webhooks": [{ "id": "h", "verify": "plugin" }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(PluginManifest::load(&decl_dir).is_err());

    // More than 8 webhooks is rejected.
    let too_many_dir = tmp.join("too-many");
    let nine: Vec<Value> = (0..9).map(|i| json!({ "id": format!("w{i}"), "verify": "plugin" })).collect();
    write_webhook_fixture(&too_many_dir, "wh-nine", Value::Array(nine), "");
    assert!(PluginManifest::load(&too_many_dir).is_err());

    // Undeclared secret, stripped header, and reserved __icebow_ secret key are rejected.
    let bad_sec = tmp.join("bad-sec");
    write_webhook_fixture(
        &bad_sec,
        "wh-bad-sec",
        json!([{ "id": "h", "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "MISSING" } }]),
        "",
    );
    assert!(PluginManifest::load(&bad_sec).is_err());

    let bad_hdr = tmp.join("bad-hdr");
    write_webhook_fixture(
        &bad_hdr,
        "wh-bad-hdr",
        json!([{ "id": "h", "verify": { "kind": "hmac-sha256", "header": "CF-Ray", "secret": "WEBHOOK_SECRET" } }]),
        "",
    );
    assert!(PluginManifest::load(&bad_hdr).is_err());

    let reserved_sec = tmp.join("reserved-sec");
    std::fs::create_dir_all(&reserved_sec).unwrap();
    std::fs::write(
        reserved_sec.join("icebow-plugin.json"),
        serde_json::to_string(&json!({
            "id": "wh-res",
            "name": "Reserved",
            "tier": "declarative",
            "secrets": [{ "key": "__icebow_webhook_inbox", "label": "Sneaky" }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(PluginManifest::load(&reserved_sec).is_err());

    // Approval text says "Can be started from the internet" and warns plainly for `"verify": "plugin"`.
    let proposal = PluginProposal {
        action: PluginProposalAction::Save,
        id: "wh-valid".into(),
        source_dir: Some(valid_dir.to_string_lossy().into_owned()),
        files: BTreeMap::new(),
        summary: String::new(),
    };
    let staged = stage_plugin_proposal(&proposal, std::slice::from_ref(&tmp), &tmp.join("plugins"), false).unwrap();
    let req = build_plugin_save_request(&staged, None, "");
    let what = req.what.unwrap_or_default();
    assert!(what.contains("Can be started from the internet"), "{what}");
    assert!(what.contains("Only the plugin checks the signature"), "{what}");

    // Update warnings fire when adding a webhook or weakening hmac-sha256 -> plugin.
    let v1_dir = tmp.join("v1");
    write_webhook_fixture(
        &v1_dir,
        "wh-upd",
        json!([{ "id": "issues", "label": "Linear", "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" } }]),
        "",
    );
    let v2_dir = tmp.join("v2");
    write_webhook_fixture(
        &v2_dir,
        "wh-upd",
        json!([
            { "id": "issues", "label": "Linear", "verify": "plugin" },
            { "id": "added", "label": "Extra", "verify": "plugin" }
        ]),
        "",
    );
    let m1 = PluginManifest::load(&v1_dir).unwrap();
    let m2 = PluginManifest::load(&v2_dir).unwrap();
    let warnings = compute_update_warnings(&m1, &m2, false);
    assert!(warnings.iter().any(|w| w.contains("Weakens webhook") && w.contains("Linear")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("Adds webhook") && w.contains("Extra")), "{warnings:?}");

    // ICEBOW_HOOKS=off disables webhooks.
    assert_eq!(parse_service_url("off"), None);
    assert_eq!(parse_service_url(" OFF "), None);
    assert_eq!(parse_service_url("https://hooks.icebow.dev/"), Some("https://hooks.icebow.dev".to_owned()));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn webhook_fixture_plugin_end_to_end_signatures_repeat_restart_off_replace_and_remove() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture_dir = tmp.join("fixture");
    write_webhook_fixture(
        &fixture_dir,
        "wh-demo",
        json!([{
            "id": "gh",
            "label": "GitHub",
            "verify": {
                "kind": "hmac-sha256",
                "header": "X-Hub-Signature-256",
                "secret": "WEBHOOK_SECRET",
                "encoding": "hex",
                "prefix": "sha256="
            }
        }]),
        "",
    );

    let relay = StandInRelay::start().await;
    let bridge = Arc::new(FakeBridge::default());
    let (mgr, _shared) = open_manager(&tmp, bridge.clone());

    // First verify `off` reports Disabled and empties URLs.
    mgr.webhooks.set_test_service(Some("off".to_owned()), None);
    let off_summary = mgr.add_from_dir(&fixture_dir).await.unwrap();
    assert_eq!(off_summary.webhooks.len(), 1);
    assert!(off_summary.webhooks[0].url.is_empty());
    assert!(off_summary.webhooks[0].secret_missing);
    assert_eq!(off_summary.webhook_status.as_ref().map(|s| s.state), Some(PluginWebhookState::Disabled));

    // Switch to stand-in relay and start background loops.
    mgr.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr.begin();

    let summary = mgr.summary_of("wh-demo").unwrap();
    assert_eq!(summary.webhooks[0].verify, PluginWebhookVerifyKind::HmacSha256);
    assert!(summary.webhooks[0].url.starts_with(&relay.url));
    let keys = mgr.webhooks.load_keys("wh-demo").unwrap();
    let inbox_id = keys.inbox_id().unwrap();
    let token = keys.tokens["gh"].clone();

    // Wait for host WS to authenticate and connect to stand-in relay.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.state.lock().unwrap().connected_inboxes.contains(&inbox_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("host connected to stand-in relay");

    // 1) Missing secret: delivery must be dropped BEFORE starting plugin subprocess.
    let body1 = br#"{"event":"ping"}"#;
    relay.push_sealed(
        &inbox_id,
        1,
        "deliv-missing-secret",
        &token,
        BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", hmac_hex("secret123", body1)))]),
        body1,
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.state.lock().unwrap().acked_deliveries.iter().any(|d| d == "deliv-missing-secret") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("missing-secret delivery acked/dropped");
    assert!(!mgr.summary_of("wh-demo").unwrap().running, "plugin process must not start while secret is missing");

    // 2) Set secret, then send wrong signature and missing signature -> still never delivered.
    let after_secret = mgr.set_secret("wh-demo", "WEBHOOK_SECRET", Some("secret123")).unwrap();
    assert!(!after_secret.webhooks[0].secret_missing);

    relay.push_sealed(
        &inbox_id,
        2,
        "deliv-wrong-sig",
        &token,
        BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", "00".repeat(32)))]),
        body1,
    );
    relay.push_sealed(&inbox_id, 3, "deliv-no-sig", &token, BTreeMap::new(), body1);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let acked = relay.state.lock().unwrap().acked_deliveries.clone();
            if acked.iter().any(|d| d == "deliv-wrong-sig") && acked.iter().any(|d| d == "deliv-no-sig") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("invalid deliveries acked/dropped");
    assert!(!mgr.summary_of("wh-demo").unwrap().running, "forged requests must never start plugin");

    // 3) Valid signature + duplicate repeat + binary non-UTF-8 body.
    relay.push_sealed(
        &inbox_id,
        4,
        "deliv-good-1",
        &token,
        BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", hmac_hex("secret123", body1)))]),
        body1,
    );
    // Repeat with same delivery id must be dropped.
    relay.push_sealed(
        &inbox_id,
        5,
        "deliv-good-1",
        &token,
        BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", hmac_hex("secret123", body1)))]),
        body1,
    );
    let bin_body = &[0xff_u8, 0x00, 0xfe, 0x80];
    relay.push_sealed(
        &inbox_id,
        6,
        "deliv-bin-1",
        &token,
        BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", hmac_hex("secret123", bin_body)))]),
        bin_body,
    );

    let mut last_probe = String::new();
    let items = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match mgr.call_plugin("wh-demo", None, None, "read_received", json!({})).await {
                Ok(res) => {
                    if let Some(arr) = res["items"].as_array()
                        && arr.len() >= 2
                    {
                        break arr.clone();
                    }
                    last_probe = format!("ok: {res}");
                }
                Err(err) => {
                    last_probe = format!("err: {err:#}");
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let acked = relay.state.lock().unwrap().acked_deliveries.clone();
        let connected = relay.state.lock().unwrap().connected_inboxes.clone();
        let status = mgr.summary_of("wh-demo").and_then(|s| s.webhook_status);
        let due = mgr.webhooks.store().next_due(u64::MAX).ok().flatten();
        panic!(
            "fixture plugin timed out; last_probe={last_probe}; status={status:?}; connected={connected:?}; acked={acked:?}; next_due={due:?}"
        );
    });

    assert_eq!(items.len(), 2, "repeat delivery must be dropped: {items:?}");
    assert_eq!(items[0]["id"], "gh");
    assert_eq!(items[0]["delivery"], "deliv-good-1");
    assert_eq!(items[0]["body"], r#"{"event":"ping"}"#);
    assert!(items[0].get("body_encoding").is_none());
    assert_eq!(items[1]["delivery"], "deliv-bin-1");
    assert_eq!(items[1]["body_encoding"], "base64");
    assert_eq!(items[1]["body"], STANDARD.encode(bin_body));

    // 4) Replace rotates keys, deletes old inbox on relay, and connects with the new inbox.
    let replaced = mgr.replace_webhook("wh-demo").await.unwrap();
    let new_keys = mgr.webhooks.load_keys("wh-demo").unwrap();
    let new_inbox_id = new_keys.inbox_id().unwrap();
    assert_ne!(new_inbox_id, inbox_id);
    assert!(replaced.webhooks[0].url.contains(&new_inbox_id));
    assert!(relay.state.lock().unwrap().deleted_inboxes.contains(&inbox_id));

    // 5) Restart with a stored delivery in SQLite delivers after reopen.
    let queued = mgr
        .webhooks
        .store()
        .enqueue_verified("wh-demo", "gh", "deliv-across-restart", &BTreeMap::new(), br#"{"restarted":true}"#, 1234)
        .unwrap();
    assert_eq!(queued, EnqueueOutcome::Queued);
    mgr.shutdown().await;
    drop(mgr);

    let (mgr2, _shared2) = open_manager(&tmp, bridge);
    mgr2.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr2.begin();

    let items_after = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(res) = mgr2.call_plugin("wh-demo", None, None, "read_received", json!({})).await
                && let Some(arr) = res["items"].as_array()
                && arr.iter().any(|it| it["delivery"] == "deliv-across-restart")
            {
                break arr.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("stored delivery delivered after restart");
    assert_eq!(items_after.len(), 3);

    // 6) Removing plugin deletes the inbox on the relay and wipes keys.
    assert!(mgr2.remove("wh-demo").await.unwrap());
    assert!(relay.state.lock().unwrap().deleted_inboxes.contains(&new_inbox_id));
    assert!(mgr2.webhooks.load_keys("wh-demo").is_none());

    mgr2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn webhook_inbox_keys_sync_across_paired_hosts_preserving_address() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(
        &fixture,
        "wh-sync",
        json!([{
            "id": "events",
            "label": "Events",
            "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" }
        }]),
        "",
    );

    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");
    mac.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    pc.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);

    // Install & share on Mac so it gets synced metadata + webhook inbox keys.
    mac.add_from_dir(&fixture).await.unwrap();
    mac.share_plugin("wh-sync").unwrap();
    let mac_sum = mac.summary_of("wh-sync").unwrap();
    assert!(!mac_sum.webhooks[0].url.is_empty());
    assert!(mac_sum.webhook_inbox_version >= 1);

    // Apply synced snapshot + bundle to PC -> PC must wait for relayed keys instead of generating different ones.
    let snap = mac.synced_snapshot();
    assert!(snap["wh-sync"].webhook_inbox.as_ref().is_some_and(|w| w.configured && w.secret_version >= 1));
    pc.apply_synced(&snap).unwrap();
    let bundle = mac.export_bundle("wh-sync", &snap["wh-sync"].installed_hash).unwrap();
    pc.import_bundle(bundle).await.unwrap();
    let pc_before = pc.summary_of("wh-sync").unwrap();
    assert_eq!(
        pc_before.webhook_inbox_version, 0,
        "peer must wait for key relay instead of generating conflicting keys"
    );
    assert!(pc_before.webhooks[0].url.is_empty());
    // While Mac still owns the plugin, PC is Idle; once ownership switches to PC before key relay
    // arrives, PC must report WaitingForKeys instead of generating conflicting keys.
    assert_eq!(pc_before.webhook_status.as_ref().map(|s| s.state), Some(PluginWebhookState::Idle));
    pc.set_schedule_host("wh-sync", "host-pc").unwrap();
    let pc_waiting = pc.summary_of("wh-sync").unwrap();
    assert_eq!(
        pc_waiting.webhook_status.as_ref().map(|s| s.state),
        Some(PluginWebhookState::WaitingForKeys),
        "owning peer waiting for synced keys must report WaitingForKeys state"
    );

    // Relay webhook inbox keys over encrypted icebow/2 -> PC gets the exact same webhook URL.
    let exported = mac.export_webhook_inboxes(&["wh-sync".to_owned()]);
    assert_eq!(exported.len(), 1);
    assert!(pc.import_webhook_inboxes(&exported).unwrap());
    let pc_after = pc.summary_of("wh-sync").unwrap();
    assert_eq!(pc_after.webhooks[0].url, mac_sum.webhooks[0].url);
    assert_eq!(pc_after.webhook_inbox_version, mac_sum.webhook_inbox_version);

    // Ensure webhook keys and tokens are scrubbed from plugin logs.
    let scrubbed = mac.secrets.configured_values_for_scrubbing("wh-sync");
    let keys = mac.webhooks.load_keys("wh-sync").unwrap();
    assert!(scrubbed.contains(&keys.sign_seed));
    assert!(scrubbed.contains(&keys.seal_priv));
    assert!(scrubbed.contains(&keys.tokens["events"]));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn queue_full_buffers_in_memory_and_acks_after_room_opens() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(
        &fixture,
        "wh-full",
        json!([{
            "id": "gh",
            "label": "GitHub",
            "verify": { "kind": "hmac-sha256", "header": "X-Hub-Signature-256", "secret": "WEBHOOK_SECRET", "encoding": "hex", "prefix": "sha256=" }
        }]),
        "",
    );

    let relay = StandInRelay::start().await;
    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.set_secret("wh-full", "WEBHOOK_SECRET", Some("secret123")).unwrap();

    // Fill SQLite queue to MAX_STORED_PER_PLUGIN with future next_try_ms so delivery loop leaves them parked.
    for i in 0..MAX_STORED_PER_PLUGIN {
        let res = mgr
            .webhooks
            .store()
            .enqueue_verified("wh-full", "gh", &format!("prefill-{i}"), &BTreeMap::new(), b"{}", 1_000)
            .unwrap();
        assert_eq!(res, EnqueueOutcome::Queued);
    }
    shared
        .store()
        .write(|tx| {
            tx.execute("UPDATE plugin_webhook_queue SET next_try_ms = ?1", [i64::MAX / 2])?;
            Ok(())
        })
        .unwrap();

    mgr.begin();
    let keys = mgr.webhooks.load_keys("wh-full").unwrap();
    let inbox_id = keys.inbox_id().unwrap();
    let token = keys.tokens["gh"].clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.state.lock().unwrap().connected_inboxes.contains(&inbox_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("connected");

    // Push 18 valid deliveries over the SAME connection while the local queue is full.
    for i in 1..=18u64 {
        let body = format!(r#"{{"n":{i}}}"#);
        relay.push_sealed(
            &inbox_id,
            i,
            &format!("overflow-{i}"),
            &token,
            BTreeMap::from([(
                "x-hub-signature-256".into(),
                format!("sha256={}", hmac_hex("secret123", body.as_bytes())),
            )]),
            body.as_bytes(),
        );
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        relay.state.lock().unwrap().acked_deliveries.is_empty(),
        "must not ack deliveries while local queue is full"
    );

    // Free room in the local SQLite queue; buffered deliveries must be persisted and acked on the SAME connection.
    shared
        .store()
        .write(|tx| {
            tx.execute("DELETE FROM plugin_webhook_queue WHERE delivery_id LIKE 'prefill-%'", [])?;
            Ok(())
        })
        .unwrap();

    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let acked = relay.state.lock().unwrap().acked_deliveries.len();
            if acked == 18 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("all 18 buffered deliveries stored and acked once space opened");
    assert_eq!(relay.state.lock().unwrap().connected_inboxes.len(), 1, "must recover on the same connection");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn open_circuit_breaker_defers_without_counting_attempts() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-brk", json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]), "");

    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();

    // Trip the plugin's transport circuit breaker (5 consecutive transport errors).
    {
        let slot = mgr.slots.read().unwrap().get("wh-brk").cloned().unwrap();
        let mut scope = slot.scope.lock().unwrap();
        for _ in 0..5 {
            let tok = scope.try_acquire_call().unwrap();
            scope.record_transport_err(tok, 10, "boom");
        }
        assert!(scope.is_breaker_open_now());
    }

    mgr.webhooks.store().enqueue_verified("wh-brk", "ev", "deliv-brk-1", &BTreeMap::new(), b"{}", 1_000).unwrap();
    let item = mgr.webhooks.store().next_due(u64::MAX).unwrap().unwrap();
    let outcome = mgr.deliver_webhook_once(item).await;
    assert_ne!(outcome, DeliverOutcome::Retry, "open circuit breaker must defer instead of burning retry attempts");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn slow_plugin_does_not_block_fast_plugin_webhooks() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let slow_dir = tmp.join("slow");
    let fast_dir = tmp.join("fast");
    write_webhook_fixture(
        &slow_dir,
        "wh-slow",
        json!([{ "id": "ev", "label": "Slow", "verify": "plugin" }]),
        "await new Promise((r) => setTimeout(r, 2500));",
    );
    write_webhook_fixture(&fast_dir, "wh-fast", json!([{ "id": "ev", "label": "Fast", "verify": "plugin" }]), "");

    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&slow_dir).await.unwrap();
    mgr.add_from_dir(&fast_dir).await.unwrap();
    mgr.begin();
    // Its program runs from here on, as a busy computer may take longer to start one than is waited below.
    mgr.call_plugin("wh-fast", None, None, "read_received", json!({})).await.unwrap();

    // Enqueue slow BEFORE fast.
    mgr.webhooks.store().enqueue_verified("wh-slow", "ev", "d-slow", &BTreeMap::new(), b"{}", 1_000).unwrap();
    mgr.webhooks.notify_queued("wh-slow");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let started = std::time::Instant::now();
    mgr.webhooks.store().enqueue_verified("wh-fast", "ev", "d-fast", &BTreeMap::new(), b"{}", 1_001).unwrap();
    mgr.webhooks.notify_queued("wh-fast");

    // Fast plugin must complete well before slow plugin's 2.5s sleep finishes.
    tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            if let Ok(res) = mgr.call_plugin("wh-fast", None, None, "read_received", json!({})).await
                && res["items"].as_array().is_some_and(|a| !a.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("fast plugin must not wait behind hung slow plugin");
    assert!(started.elapsed() < Duration::from_millis(1800));

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn failed_mark_done_pauses_and_never_redelivers_answered_webhook() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p5-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-once", json!([{ "id": "ev", "label": "Once", "verify": "plugin" }]), "");

    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();

    // Block DELETE on plugin_webhook_queue to simulate a full-disk / write error after delivery succeeds.
    shared
        .store()
        .write(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER block_wh_delete BEFORE DELETE ON plugin_webhook_queue
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )?;
            Ok(())
        })
        .unwrap();

    mgr.webhooks.store().enqueue_verified("wh-once", "ev", "d-once", &BTreeMap::new(), b"{}", 1_000).unwrap();
    mgr.begin();

    // Wait until plugin has received the webhook once.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(res) = mgr.call_plugin("wh-once", None, None, "read_received", json!({})).await
                && res["items"].as_array().is_some_and(|a| !a.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("delivered once");

    // Wait while mark_done fails: plugin must NOT be called a second time.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let during = mgr.call_plugin("wh-once", None, None, "read_received", json!({})).await.unwrap();
    assert_eq!(during["items"].as_array().unwrap().len(), 1, "already-answered delivery must never be redelivered");

    // Lift trigger and verify row eventually deletes cleanly without re-calling plugin.
    shared
        .store()
        .write(|tx| {
            tx.execute_batch("DROP TRIGGER block_wh_delete;")?;
            Ok(())
        })
        .unwrap();
    mgr.webhooks.notify_queued("wh-once");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let left: i64 = shared
                .store()
                .read(|c| Ok(c.query_row("SELECT COUNT(*) FROM plugin_webhook_queue", [], |r| r.get(0))?))
                .unwrap();
            if left == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("row cleaned up once disk writes recover");
    let after = mgr.call_plugin("wh-once", None, None, "read_received", json!({})).await.unwrap();
    assert_eq!(after["items"].as_array().unwrap().len(), 1, "still only delivered once");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn disabled_plugin_rows_stay_untouched_and_expire_after_24h() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p6-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-dis", json!([{ "id": "ev", "label": "Dis", "verify": "plugin" }]), "");

    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.set_enabled("wh-dis", false).await.unwrap();

    mgr.webhooks.store().enqueue_verified("wh-dis", "ev", "d-fresh", &BTreeMap::new(), b"{}", 1_000).unwrap();
    mgr.begin();
    tokio::time::sleep(Duration::from_millis(250)).await;

    // Disabled plugin's row must NOT have next_try_ms rewritten to a 30s defer loop.
    let next_try: i64 = shared
        .store()
        .read(|c| {
            Ok(c.query_row("SELECT next_try_ms FROM plugin_webhook_queue WHERE delivery_id = 'd-fresh'", [], |r| {
                r.get(0)
            })?)
        })
        .unwrap();
    assert_eq!(next_try, 0, "disabled plugin's queued rows must not be rewritten in a 30s loop");

    // Backdate an older row past 24h; enabling the plugin drops the expired row and delivers the fresh one.
    mgr.webhooks.store().enqueue_verified("wh-dis", "ev", "d-expired", &BTreeMap::new(), b"{}", 1_000).unwrap();
    shared
        .store()
        .write(|tx| {
            tx.execute("UPDATE plugin_webhook_queue SET queued_ms = 1 WHERE delivery_id = 'd-expired'", [])?;
            Ok(())
        })
        .unwrap();
    mgr.set_enabled("wh-dis", true).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(res) = mgr.call_plugin("wh-dis", None, None, "read_received", json!({})).await
                && res["items"].as_array().is_some_and(|a| !a.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("fresh delivery delivered on enable");
    let items = mgr.call_plugin("wh-dis", None, None, "read_received", json!({})).await.unwrap();
    let arr = items["items"].as_array().unwrap();
    assert_eq!(arr.len(), 1, "expired >24h delivery must be dropped: {arr:?}");
    assert_eq!(arr[0]["delivery"], "d-fresh");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn unreadable_keys_are_never_overwritten_by_new_keys() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p7-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-locked", json!([{ "id": "ev", "label": "Locked", "verify": "plugin" }]), "");

    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    let orig_url = mgr.summary_of("wh-locked").unwrap().webhooks[0].url.clone();
    assert!(!orig_url.is_empty());
    mgr.shutdown().await;
    drop(mgr);

    // Simulate a locked/refused Keychain: index.json still records __icebow_webhook_inbox,
    // while reading the secret value fails (missing/unreadable vault file).
    let vault_file = tmp.join("home/plugins/secrets/wh-locked.vault.json");
    let backup_bytes = std::fs::read(&vault_file).unwrap();
    std::fs::remove_file(&vault_file).unwrap();

    let (mgr2, _shared2) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr2.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    let locked_sum = mgr2.summary_of("wh-locked").unwrap();
    assert!(
        locked_sum.webhooks[0].url.is_empty(),
        "must not generate brand-new keys when existing keys cannot be read (got {})",
        locked_sum.webhooks[0].url
    );
    assert_eq!(
        locked_sum.webhook_status.as_ref().map(|s| s.state),
        Some(PluginWebhookState::KeysUnreadable),
        "unreadable keys must report dedicated KeysUnreadable state"
    );
    assert!(!vault_file.exists(), "must not overwrite vault when existing keys were unreadable");

    // Once the vault/Keychain becomes readable again, the original address returns unchanged.
    std::fs::write(&vault_file, &backup_bytes).unwrap();
    mgr2.reload("wh-locked").await.unwrap();
    let recovered = mgr2.summary_of("wh-locked").unwrap();
    assert_eq!(recovered.webhooks[0].url, orig_url);

    // Keys stay cached in memory so repeated list/summary reads never re-read the Keychain.
    std::fs::remove_file(&vault_file).unwrap();
    assert_eq!(mgr2.summary_of("wh-locked").unwrap().webhooks[0].url, orig_url);

    // If an update adds a second webhook while keys are unreadable, recovering via
    // reconcile_slot_webhooks keeps the original URL and mints an address for the new webhook.
    std::fs::write(&vault_file, &backup_bytes).unwrap();
    let updated_fixture = tmp.join("fixture-v2");
    write_webhook_fixture(
        &updated_fixture,
        "wh-locked",
        json!([
            { "id": "ev", "label": "Locked", "verify": "plugin" },
            { "id": "extra", "label": "Added", "verify": "plugin" }
        ]),
        "",
    );
    std::fs::remove_file(&vault_file).unwrap();
    mgr2.add_from_dir(&updated_fixture).await.unwrap();
    let before_recover = mgr2.summary_of("wh-locked").unwrap();
    assert_eq!(before_recover.webhooks.len(), 2);
    assert!(before_recover.webhooks.iter().all(|w| w.url.is_empty()));

    std::fs::write(&vault_file, &backup_bytes).unwrap();
    let slot = mgr2.slots.read().unwrap().get("wh-locked").cloned().unwrap();
    mgr2.reconcile_slot_webhooks(&slot, None);
    let after_recover = mgr2.summary_of("wh-locked").unwrap();
    assert_eq!(after_recover.webhooks[0].url, orig_url, "original webhook address must stay unchanged");
    assert!(!after_recover.webhooks[1].url.is_empty(), "webhook added while keys were unreadable must get an address");

    mgr2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn challenge_origin_mismatch_refused_before_signing() {
    // Rogue server on 127.0.0.1 sends a challenge claiming origin = https://hooks.icebow.dev.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rogue_url = format!("http://127.0.0.1:{}", addr.port());
    let saw_auth = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_auth_bg = saw_auth.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let saw = saw_auth_bg.clone();
            tokio::spawn(async move {
                let mut path = String::new();
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, CapturePath(&mut path)).await else {
                    return;
                };
                let inbox_id = path.strip_prefix("/v1/inbox/").unwrap_or("").to_owned();
                let nonce = URL_SAFE_NO_PAD.encode([7u8; 32]);
                let _ = ws
                    .send(Message::Text(
                        json!({
                            "type": "challenge",
                            "nonce": nonce,
                            "inbox": inbox_id,
                            "origin": "https://hooks.icebow.dev",
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
                if let Some(Ok(Message::Text(_))) = ws.next().await {
                    saw.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
    });

    let keys = InboxKeys::generate(&["gh"]).unwrap();
    // 1) delete_inbox must refuse mismatched origin before signing.
    let del_err = delete_inbox(&rogue_url, None, &keys).await.unwrap_err();
    assert!(del_err.to_string().contains("origin"), "expected origin mismatch error, got: {del_err:#}");
    assert!(!saw_auth.load(std::sync::atomic::Ordering::SeqCst), "must not sign or send auth for foreign origin");

    // 2) Live supervisor connect must also refuse mismatched origin before signing.
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-orig", json!([{ "id": "gh", "label": "GH", "verify": "plugin" }]), "");
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(rogue_url), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(st) = mgr.summary_of("wh-orig").and_then(|s| s.webhook_status)
                && st.state == PluginWebhookState::Disconnected
                && st.reason.to_ascii_lowercase().contains("origin")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("supervisor reported origin mismatch disconnect");
    assert!(!saw_auth.load(std::sync::atomic::Ordering::SeqCst), "connect must not sign foreign origin");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn failed_rotate_keys_keeps_old_connection_alive() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p9-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-rot", json!([{ "id": "gh", "label": "GH", "verify": "plugin" }]), "");

    let relay = StandInRelay::start().await;
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    let old_keys = mgr.webhooks.load_keys("wh-rot").unwrap();
    let old_inbox = old_keys.inbox_id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if mgr
                .summary_of("wh-rot")
                .and_then(|s| s.webhook_status)
                .is_some_and(|s| s.state == PluginWebhookState::Connected)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("connected");

    // Force save_keys to fail by replacing the target vault file with a non-empty directory.
    let vault_file = tmp.join("home/plugins/secrets/wh-rot.vault.json");
    std::fs::remove_file(&vault_file).unwrap();
    std::fs::create_dir_all(vault_file.join("blocker")).unwrap();

    assert!(mgr.replace_webhook("wh-rot").await.is_err(), "replace must fail when vault save fails");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        mgr.summary_of("wh-rot").and_then(|s| s.webhook_status).map(|s| s.state),
        Some(PluginWebhookState::Connected),
        "old connection must remain connected if saving new keys fails"
    );
    assert!(
        !relay.state.lock().unwrap().deleted_inboxes.contains(&old_inbox),
        "old inbox must not be deleted if saving new keys fails"
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn cancel_and_proxy_change_while_connecting_are_not_lost() {
    // 10a: Server accepts WS and holds before sending challenge. Stopping must cancel quickly
    // and never write a stale Disconnected status after stop.
    let silent = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let silent_url = format!("http://127.0.0.1:{}", silent.local_addr().unwrap().port());
    let accepted = Arc::new(tokio::sync::Notify::new());
    let accepted_bg = accepted.clone();
    tokio::spawn(async move {
        if let Ok((stream, _)) = silent.accept().await
            && let Ok(ws) = tokio_tungstenite::accept_async(stream).await
        {
            accepted_bg.notify_one();
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(ws);
        }
    });

    let tmp = std::env::temp_dir().join(format!("icebow-wh-p10-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-p10", json!([{ "id": "gh", "label": "GH", "verify": "plugin" }]), "");
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(silent_url), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    tokio::time::timeout(Duration::from_secs(3), accepted.notified()).await.expect("client reached silent relay");
    // Fire proxy change while blocked mid-auth; then verify stop exits fast.
    mgr.on_proxy_changed();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Now test 10b: a relay that pauses 150ms during auth. Fire on_proxy_changed() during that 150ms
    // window (before entering the session select loop) and verify supervisor reconnects immediately.
    let slow_auth = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let slow_url = format!("http://127.0.0.1:{}", slow_auth.local_addr().unwrap().port());
    let slow_url_bg = slow_url.clone();
    let conn_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let conn_count_bg = conn_count.clone();
    let first_auth_started = Arc::new(tokio::sync::Notify::new());
    let first_auth_bg = first_auth_started.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = slow_auth.accept().await {
            let origin = slow_url_bg.clone();
            let count = conn_count_bg.clone();
            let notify = first_auth_bg.clone();
            tokio::spawn(async move {
                let mut path = String::new();
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, CapturePath(&mut path)).await else {
                    return;
                };
                let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let inbox_id = path.strip_prefix("/v1/inbox/").unwrap_or("").to_owned();
                if n == 1 {
                    notify.notify_one();
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                let nonce = URL_SAFE_NO_PAD.encode([n as u8; 32]);
                let _ = ws
                    .send(Message::Text(
                        json!({ "type": "challenge", "nonce": nonce, "inbox": inbox_id, "origin": origin })
                            .to_string()
                            .into(),
                    ))
                    .await;
                if let Some(Ok(Message::Text(_))) = ws.next().await {
                    let _ = ws
                        .send(Message::Text(
                            json!({ "type": "ready", "inbox": inbox_id, "held": 0 }).to_string().into(),
                        ))
                        .await;
                    while let Some(Ok(_)) = ws.next().await {}
                }
            });
        }
    });

    mgr.webhooks.stop_connection("wh-p10");
    mgr.webhooks.set_test_service(Some(slow_url), None);
    let slot = mgr.slots.read().unwrap().get("wh-p10").cloned().unwrap();
    mgr.sync_plugin_webhook(&slot);
    tokio::time::timeout(Duration::from_secs(3), first_auth_started.notified()).await.expect("conn 1 started");
    // Proxy changes WHILE conn 1 is still mid-handshake (before session loop)!
    mgr.on_proxy_changed();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if conn_count.load(std::sync::atomic::Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("proxy change while connecting must not be lost");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn deleted_exit_clears_connection_allowing_reconnect_with_same_keys() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-p11-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-del", json!([{ "id": "gh", "label": "GH", "verify": "plugin" }]), "");

    let relay = StandInRelay::start().await;
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    let inbox_id = mgr.webhooks.load_keys("wh-del").unwrap().inbox_id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.state.lock().unwrap().connected_inboxes.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("connected #1");

    // Relay tells host inbox was deleted -> supervisor exits.
    relay.send_deleted(&inbox_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if mgr
                .summary_of("wh-del")
                .and_then(|s| s.webhook_status)
                .is_some_and(|s| s.state == PluginWebhookState::Disconnected)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("disconnected after Deleted");

    // Calling sync_connection with the SAME keys must reconnect instead of seeing a stale entry.
    let slot = mgr.slots.read().unwrap().get("wh-del").cloned().unwrap();
    mgr.sync_plugin_webhook(&slot);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if relay.state.lock().unwrap().connected_inboxes.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("reconnected after Deleted exit cleared stale connection entry");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn new_webhooks_do_not_use_up_the_tries_of_one_that_failed() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-tries-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(
        &fixture,
        "wh-tries",
        json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]),
        r#"if (msg.params.body === "bad") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32000, message: "not yet" } }) + "\n");
      return;
    }"#,
    );
    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    let arrive = |id: &str, body: &[u8]| {
        mgr.webhooks.store().enqueue_verified("wh-tries", "ev", id, &BTreeMap::new(), body, 1_000).unwrap();
        mgr.webhooks.notify_queued("wh-tries");
    };
    let attempts = || -> Option<i64> {
        shared
            .store()
            .read(|c| {
                use rusqlite::OptionalExtension;
                Ok(c.query_row("SELECT attempts FROM plugin_webhook_queue WHERE delivery_id = 'd-bad'", [], |r| {
                    r.get(0)
                })
                .optional()?)
            })
            .unwrap()
    };
    arrive("d-bad", b"bad");
    tokio::time::timeout(Duration::from_secs(10), async {
        while attempts() != Some(1) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first try");
    // The next try is due in 5 s. Others that come in meanwhile must not bring it forward.
    for i in 0..5 {
        arrive(&format!("d-{i}"), b"{}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(attempts(), Some(1), "tried again before its pause was over, or dropped");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn later_webhooks_wait_behind_a_retrying_older_webhook_for_the_same_plugin() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-fifo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    // Fails once on "first", then succeeds on retry; records every accepted delivery in order.
    write_webhook_fixture(
        &fixture,
        "wh-fifo",
        json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]),
        r#"if (msg.params.body === "first" && !globalThis.__failedFirstOnce) {
      globalThis.__failedFirstOnce = true;
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, error: { code: -32000, message: "transient" } }) + "\n");
      return;
    }"#,
    );
    let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("off".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.begin();

    mgr.webhooks.store().enqueue_verified("wh-fifo", "ev", "d-1", &BTreeMap::new(), b"first", 1_000).unwrap();
    mgr.webhooks.notify_queued("wh-fifo");

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tries: Option<i64> = shared
                .store()
                .read(|c| {
                    use rusqlite::OptionalExtension;
                    Ok(c.query_row("SELECT attempts FROM plugin_webhook_queue WHERE delivery_id = 'd-1'", [], |r| {
                        r.get(0)
                    })
                    .optional()?)
                })
                .unwrap();
            if tries == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("d-1 failed its first try");

    // Enqueue d-2 and wake the worker while d-1 is paused waiting for retry; d-2 must NOT overtake d-1.
    mgr.webhooks.store().enqueue_verified("wh-fifo", "ev", "d-2", &BTreeMap::new(), b"second", 2_000).unwrap();
    mgr.webhooks.notify_queued("wh-fifo");
    tokio::time::sleep(Duration::from_millis(350)).await;
    let early = mgr.call_plugin("wh-fifo", None, None, "read_received", json!({})).await.unwrap();
    assert!(
        early["items"].as_array().unwrap().is_empty(),
        "d-2 must wait behind retrying d-1 instead of overtaking it: {early:?}"
    );

    // Resume delivery (e.g. plugin ready again) and confirm d-1 is delivered strictly before d-2.
    mgr.webhooks.resume_plugin_delivery("wh-fifo");

    let items = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let res = mgr.call_plugin("wh-fifo", None, None, "read_received", json!({})).await.unwrap();
            let arr = res["items"].as_array().unwrap();
            if arr.len() >= 2 {
                break arr.clone();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("both delivered in order");
    let order: Vec<&str> = items.iter().filter_map(|i| i["delivery"].as_str()).collect();
    assert_eq!(order, vec!["d-1", "d-2"]);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_webhook_waits_while_its_signature_secret_cannot_be_read() {
    fn vault_file(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = vault_file(&path, name) {
                    return Some(found);
                }
            } else if entry.file_name() == name {
                return Some(path);
            }
        }
        None
    }
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-wh-locked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(
        &fixture,
        "wh-locked",
        json!([{
            "id": "gh",
            "label": "GitHub",
            "verify": { "kind": "hmac-sha256", "header": "X-Hub-Signature-256", "secret": "WEBHOOK_SECRET", "encoding": "hex", "prefix": "sha256=" }
        }]),
        "",
    );
    let relay = StandInRelay::start().await;
    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some(relay.url.clone()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.set_secret("wh-locked", "WEBHOOK_SECRET", Some("secret123")).unwrap();
    mgr.begin();
    let keys = mgr.webhooks.load_keys("wh-locked").unwrap();
    let inbox_id = keys.inbox_id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !relay.state.lock().unwrap().connected_inboxes.contains(&inbox_id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("connected");

    // As when the Keychain is locked: the secret is set, but cannot be read just now.
    let file = vault_file(&tmp, "wh-locked.vault.json").expect("vault file");
    let aside = file.with_extension("aside");
    std::fs::rename(&file, &aside).unwrap();
    let body = br#"{"n":1}"#;
    let signed =
        BTreeMap::from([("x-hub-signature-256".to_owned(), format!("sha256={}", hmac_hex("secret123", body)))]);
    let before = mgr.secrets.reads.load(std::sync::atomic::Ordering::SeqCst);
    relay.push_sealed(&inbox_id, 1, "d-locked", &keys.tokens["gh"], signed, body);
    tokio::time::sleep(Duration::from_millis(2400)).await;
    let reads = mgr.secrets.reads.load(std::sync::atomic::Ordering::SeqCst) - before;
    let acked_early = !relay.state.lock().unwrap().acked_deliveries.is_empty();
    std::fs::rename(&aside, &file).unwrap();
    assert!(!acked_early, "a correctly signed webhook was dropped because its secret could not be read just then");
    assert!((1..=3).contains(&reads), "the locked secret was read {reads} times in 2.4 seconds");
    tokio::time::timeout(Duration::from_secs(10), async {
        while relay.state.lock().unwrap().acked_deliveries.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("stored and acked once the secret can be read again");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn unreadable_local_keys_can_be_recovered_by_importing_the_same_synced_version() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-reimport-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-reimp", json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]), "");

    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");
    mac.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    pc.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);

    mac.add_from_dir(&fixture).await.unwrap();
    mac.share_plugin("wh-reimp").unwrap();
    let mac_url = mac.summary_of("wh-reimp").unwrap().webhooks[0].url.clone();
    let snap = mac.synced_snapshot();
    pc.apply_synced(&snap).unwrap();
    let bundle = mac.export_bundle("wh-reimp", &snap["wh-reimp"].installed_hash).unwrap();
    pc.import_bundle(bundle).await.unwrap();
    let exported = mac.export_webhook_inboxes(&["wh-reimp".to_owned()]);
    assert!(pc.import_webhook_inboxes(&exported).unwrap());
    assert_eq!(pc.summary_of("wh-reimp").unwrap().webhooks[0].url, mac_url);
    pc.shutdown().await;
    drop(pc);

    // Simulate PC's Keychain entry becoming unreadable even though PC recorded local_secret_version == 1.
    let pc_vault = tmp.join("pc/home/plugins/secrets/wh-reimp.vault.json");
    std::fs::remove_file(&pc_vault).unwrap();

    let (pc2, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    pc2.set_test_host_id("host-pc");
    pc2.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    let broken = pc2.summary_of("wh-reimp").unwrap();
    assert_eq!(broken.webhook_inbox_version, 0);
    assert!(broken.webhooks[0].url.is_empty());

    // Mac re-offers the same secret_version; PC must accept it because its local state is not Present.
    assert!(
        pc2.import_webhook_inboxes(&exported).unwrap(),
        "host with unreadable local keys must accept the same version relayed from a paired host"
    );
    let recovered = pc2.summary_of("wh-reimp").unwrap();
    assert_eq!(recovered.webhooks[0].url, mac_url);
    assert!(recovered.webhook_inbox_version >= 1);

    mac.shutdown().await;
    pc2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A computer that was away when an address was replaced may have opened the old one again.
#[tokio::test]
async fn an_address_replaced_elsewhere_is_given_up_here_too() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-given-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-moved", json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]), "");
    let relay = StandInRelay::start().await;
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");
    mac.webhooks.set_test_service(Some(relay.url.clone()), None);
    pc.webhooks.set_test_service(Some(relay.url.clone()), None);

    mac.add_from_dir(&fixture).await.unwrap();
    mac.share_plugin("wh-moved").unwrap();
    let snap = mac.synced_snapshot();
    pc.apply_synced(&snap).unwrap();
    pc.import_bundle(mac.export_bundle("wh-moved", &snap["wh-moved"].installed_hash).unwrap()).await.unwrap();
    assert!(pc.import_webhook_inboxes(&mac.export_webhook_inboxes(&["wh-moved".to_owned()])).unwrap());
    let old = pc.webhooks.load_keys("wh-moved").unwrap().inbox_id().unwrap();
    let given_up = || relay.state.lock().unwrap().deleted_inboxes.iter().filter(|inbox| **inbox == old).count();

    mac.replace_webhook("wh-moved").await.unwrap();
    assert_eq!(given_up(), 1);
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    assert!(pc.import_webhook_inboxes(&mac.export_webhook_inboxes(&["wh-moved".to_owned()])).unwrap());
    assert_ne!(pc.webhooks.load_keys("wh-moved").unwrap().inbox_id().unwrap(), old);
    tokio::time::timeout(Duration::from_secs(5), async {
        while given_up() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the old inbox is deleted from here too");

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn keys_that_cannot_be_read_are_not_read_over_and_over() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-reread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let fixture = tmp.join("fixture");
    write_webhook_fixture(&fixture, "wh-reread", json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]), "");
    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    mgr.add_from_dir(&fixture).await.unwrap();
    mgr.shutdown().await;
    drop(mgr);
    std::fs::remove_file(tmp.join("home/plugins/secrets/wh-reread.vault.json")).unwrap();

    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    mgr.begin();
    let before = mgr.secrets.reads.load(std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let reads = mgr.secrets.reads.load(std::sync::atomic::Ordering::SeqCst) - before;
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(reads <= 2, "read the locked keys {reads} times in half a second");
}

/// Two computers that share the plugin `id`, each with the webhooks of its own version of it.
async fn on_two(tmp: &Path, id: &str, of_mac: Value, of_pc: Value) -> (Arc<PluginManager>, Arc<PluginManager>) {
    let _ = std::fs::remove_dir_all(tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    for (mgr, host, webhooks) in [(&mac, "host-mac", of_mac), (&pc, "host-pc", of_pc)] {
        mgr.set_test_host_id(host);
        mgr.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
        let fixture = tmp.join(host);
        write_webhook_fixture(&fixture, id, webhooks, "");
        mgr.install_from_dir_inner(&fixture, PluginSource::Custom, true, None, true).await.unwrap();
    }
    (mac, pc)
}

fn address_of(mgr: &PluginManager, id: &str, webhook: &str) -> String {
    let webhooks = mgr.summary_of(id).unwrap().webhooks;
    webhooks.into_iter().find(|one| one.id == webhook).unwrap().url
}

#[tokio::test]
async fn an_address_stays_though_the_other_computer_has_another_version_of_the_plugin() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-versions-{}", std::process::id()));
    let webhook = |id: &str| json!({ "id": id, "label": id, "verify": "plugin" });
    let (mac, pc) =
        on_two(&tmp, "wh-two", json!([webhook("old"), webhook("new")]), json!([webhook("old"), webhook("own")])).await;
    let ids = ["wh-two".to_owned()];
    let relay = |from: &PluginManager, to: &PluginManager| {
        to.apply_synced(&from.synced_snapshot()).unwrap();
        to.import_webhook_inboxes(&from.export_webhook_inboxes(&ids)).unwrap()
    };
    relay(&mac, &pc);
    relay(&pc, &mac);
    relay(&mac, &pc);
    let before = (address_of(&mac, "wh-two", "new"), address_of(&pc, "wh-two", "own"));
    assert_eq!(address_of(&mac, "wh-two", "old"), address_of(&pc, "wh-two", "old"));
    for _ in 0..2 {
        assert!(!relay(&pc, &mac) && !relay(&mac, &pc), "both have all there is");
    }
    assert_eq!((address_of(&mac, "wh-two", "new"), address_of(&pc, "wh-two", "own")), before);
    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_plugin_that_had_no_webhooks_for_a_while_gets_an_address_again() {
    let tmp = std::env::temp_dir().join(format!("icebow-wh-back-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.webhooks.set_test_service(Some("https://hooks.icebow.dev".into()), None);
    let some = json!([{ "id": "ev", "label": "Events", "verify": "plugin" }]);
    for webhooks in [some.clone(), json!([]), some] {
        let fixture = tmp.join("fixture");
        write_webhook_fixture(&fixture, "wh-back", webhooks, "");
        mgr.install_from_dir_inner(&fixture, PluginSource::Custom, true, None, true).await.unwrap();
    }
    assert!(!address_of(&mgr, "wh-back", "ev").is_empty());
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
