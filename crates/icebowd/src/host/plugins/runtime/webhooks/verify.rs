//! Constant-time webhook token matching, HMAC-SHA256 signature verification, and
//! `plugin.webhook` JSON payload construction. Runs strictly before starting any plugin process.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::hmac;
use serde_json::{Value, json};

use super::crypto::{InboxKeys, OpenedDelivery};
use crate::{
    host::plugins::manifest::{DeclaredWebhook, WebhookEncoding, WebhookVerify},
    machine::vault::{SecretRead, SecretVault},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VerifyOutcome<'a> {
    Accepted(&'a DeclaredWebhook),
    UnknownToken,
    MissingSecret { webhook_id: String, secret_key: String },
    SecretUnreadable { webhook_id: String, secret_key: String, reason: String },
    BadSignature { webhook_id: String },
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    // Compare HMAC-SHA256 digests under a fixed domain key via `ring::hmac::verify`, which
    // performs constant-time comparison internally without leaking slice lengths.
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"icebow-webhook-ct-eq/v1");
    let tag_a = hmac::sign(&key, a);
    hmac::verify(&key, b, tag_a.as_ref()).is_ok()
}

/// Finds the declared webhook matching `token` in constant time without early exit on match.
pub(crate) fn find_webhook_by_token<'a>(
    declared: &'a [DeclaredWebhook],
    keys: &InboxKeys,
    token: &str,
) -> Option<&'a DeclaredWebhook> {
    let mut matched: Option<&'a DeclaredWebhook> = None;
    for wh in declared {
        if let Some(expected) = keys.tokens.get(&wh.id)
            && constant_time_eq(expected.as_bytes(), token.as_bytes())
        {
            matched = Some(wh);
        }
    }
    matched
}

/// Verifies token ownership and (for `hmac-sha256`) the signature over the raw request body
/// in constant time before any plugin subprocess is started.
pub(crate) fn verify_delivery<'a>(
    plugin_id: &str,
    declared: &'a [DeclaredWebhook],
    keys: &InboxKeys,
    secrets: &SecretVault,
    opened: &OpenedDelivery,
) -> VerifyOutcome<'a> {
    let Some(webhook) = find_webhook_by_token(declared, keys, &opened.token) else {
        return VerifyOutcome::UnknownToken;
    };
    match &webhook.verify {
        WebhookVerify::Plugin => VerifyOutcome::Accepted(webhook),
        WebhookVerify::HmacSha256 { header, secret, encoding, prefix } => {
            let secret_val = match secrets.read_state(plugin_id, secret) {
                SecretRead::Present(val) if !val.is_empty() => val,
                SecretRead::Present(_) | SecretRead::Absent => {
                    return VerifyOutcome::MissingSecret { webhook_id: webhook.id.clone(), secret_key: secret.clone() };
                }
                SecretRead::Unreadable(reason) => {
                    return VerifyOutcome::SecretUnreadable {
                        webhook_id: webhook.id.clone(),
                        secret_key: secret.clone(),
                        reason,
                    };
                }
            };
            let Some(sig_header) = find_header(&opened.headers, header) else {
                return VerifyOutcome::BadSignature { webhook_id: webhook.id.clone() };
            };
            if verify_hmac_sha256(secret_val.as_bytes(), &opened.body, sig_header, *encoding, prefix) {
                VerifyOutcome::Accepted(webhook)
            } else {
                VerifyOutcome::BadSignature { webhook_id: webhook.id.clone() }
            }
        }
    }
}

fn find_header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(val) = headers.get(&lower) {
        return Some(val.as_str());
    }
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(&lower)).map(|(_, v)| v.as_str())
}

pub(crate) fn verify_hmac_sha256(
    secret: &[u8],
    raw_body: &[u8],
    header_value: &str,
    encoding: WebhookEncoding,
    prefix: &str,
) -> bool {
    let trimmed = header_value.trim();
    let Some(encoded) = trimmed.strip_prefix(prefix) else {
        return false;
    };
    let Some(given) = decode_signature(encoded.trim(), encoding) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    hmac::verify(&key, raw_body, &given).is_ok()
}

fn decode_signature(encoded: &str, encoding: WebhookEncoding) -> Option<[u8; 32]> {
    match encoding {
        WebhookEncoding::Hex => {
            if encoded.len() != 64 || !encoded.is_ascii() {
                return None;
            }
            let mut out = [0u8; 32];
            for (i, chunk) in encoded.as_bytes().as_chunks::<2>().0.iter().enumerate() {
                let s = std::str::from_utf8(chunk).ok()?;
                out[i] = u8::from_str_radix(s, 16).ok()?;
            }
            Some(out)
        }
        WebhookEncoding::Base64 => {
            let decoded = STANDARD.decode(encoded).ok()?;
            if decoded.len() != 32 {
                return None;
            }
            let mut out = [0u8; 32];
            out.copy_from_slice(&decoded);
            Some(out)
        }
    }
}

/// Formats `plugin.webhook` JSON params. UTF-8 bodies arrive as plain strings; non-UTF-8 bodies
/// arrive base64-encoded with `"body_encoding": "base64"`.
pub(crate) fn build_webhook_params(
    webhook_id: &str,
    delivery_id: &str,
    headers: &BTreeMap<String, String>,
    raw_body: &[u8],
    received_ms: u64,
) -> Value {
    match std::str::from_utf8(raw_body) {
        Ok(text) => json!({
            "id": webhook_id,
            "delivery": delivery_id,
            "headers": headers,
            "body": text,
            "received_ms": received_ms,
        }),
        Err(_) => json!({
            "id": webhook_id,
            "delivery": delivery_id,
            "headers": headers,
            "body": STANDARD.encode(raw_body),
            "body_encoding": "base64",
            "received_ms": received_ms,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_hmac(secret: &[u8], body: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
        hmac::sign(&key, body).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn verifies_github_linear_sentry_base64_missing_and_wrong_signatures() {
        let dir = tempfile_dir("wh-verify");
        let vault = SecretVault::open(&dir).unwrap();
        vault.set("demo", "WEBHOOK_SECRET", Some("s3cr3t")).unwrap();
        let keys = InboxKeys::generate(&["gh", "linear", "b64", "missing", "custom"]).unwrap();
        let body = b"{\"action\":\"opened\"}";

        let declared = vec![
            DeclaredWebhook {
                id: "gh".into(),
                label: "GitHub".into(),
                verify: WebhookVerify::HmacSha256 {
                    header: "X-Hub-Signature-256".into(),
                    secret: "WEBHOOK_SECRET".into(),
                    encoding: WebhookEncoding::Hex,
                    prefix: "sha256=".into(),
                },
            },
            DeclaredWebhook {
                id: "linear".into(),
                label: "Linear".into(),
                verify: WebhookVerify::HmacSha256 {
                    header: "Linear-Signature".into(),
                    secret: "WEBHOOK_SECRET".into(),
                    encoding: WebhookEncoding::Hex,
                    prefix: String::new(),
                },
            },
            DeclaredWebhook {
                id: "b64".into(),
                label: "Shopify".into(),
                verify: WebhookVerify::HmacSha256 {
                    header: "X-Shopify-Hmac-Sha256".into(),
                    secret: "WEBHOOK_SECRET".into(),
                    encoding: WebhookEncoding::Base64,
                    prefix: String::new(),
                },
            },
            DeclaredWebhook {
                id: "missing".into(),
                label: "Unconfigured".into(),
                verify: WebhookVerify::HmacSha256 {
                    header: "Sentry-Hook-Signature".into(),
                    secret: "UNSET_SECRET".into(),
                    encoding: WebhookEncoding::Hex,
                    prefix: String::new(),
                },
            },
            DeclaredWebhook { id: "custom".into(), label: "Custom".into(), verify: WebhookVerify::Plugin },
        ];

        // GitHub sha256=<hex>
        let gh_sig = format!("sha256={}", hex_hmac(b"s3cr3t", body));
        let opened = OpenedDelivery {
            token: keys.tokens["gh"].clone(),
            delivery: "d1".into(),
            received_ms: 1,
            headers: BTreeMap::from([("x-hub-signature-256".into(), gh_sig)]),
            body: body.to_vec(),
        };
        assert_eq!(verify_delivery("demo", &declared, &keys, &vault, &opened), VerifyOutcome::Accepted(&declared[0]));

        // Wrong signature
        let bad = OpenedDelivery {
            headers: BTreeMap::from([("x-hub-signature-256".into(), format!("sha256={}", "00".repeat(32)))]),
            ..opened.clone()
        };
        assert_eq!(
            verify_delivery("demo", &declared, &keys, &vault, &bad),
            VerifyOutcome::BadSignature { webhook_id: "gh".into() }
        );

        // Missing header
        let no_hdr = OpenedDelivery { headers: BTreeMap::new(), ..opened.clone() };
        assert_eq!(
            verify_delivery("demo", &declared, &keys, &vault, &no_hdr),
            VerifyOutcome::BadSignature { webhook_id: "gh".into() }
        );

        // Linear raw hex without prefix
        let linear = OpenedDelivery {
            token: keys.tokens["linear"].clone(),
            headers: BTreeMap::from([("linear-signature".into(), hex_hmac(b"s3cr3t", body))]),
            ..opened.clone()
        };
        assert_eq!(verify_delivery("demo", &declared, &keys, &vault, &linear), VerifyOutcome::Accepted(&declared[1]));

        // Base64 signature
        let b64_sig = STANDARD.encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, b"s3cr3t"), body).as_ref());
        let b64 = OpenedDelivery {
            token: keys.tokens["b64"].clone(),
            headers: BTreeMap::from([("x-shopify-hmac-sha256".into(), b64_sig)]),
            ..opened.clone()
        };
        assert_eq!(verify_delivery("demo", &declared, &keys, &vault, &b64), VerifyOutcome::Accepted(&declared[2]));

        // Missing secret refuses delivery before plugin starts
        let missing = OpenedDelivery { token: keys.tokens["missing"].clone(), ..opened.clone() };
        assert_eq!(
            verify_delivery("demo", &declared, &keys, &vault, &missing),
            VerifyOutcome::MissingSecret { webhook_id: "missing".into(), secret_key: "UNSET_SECRET".into() }
        );

        // Unknown token
        let unknown = OpenedDelivery { token: "wrong-token".into(), ..opened.clone() };
        assert_eq!(verify_delivery("demo", &declared, &keys, &vault, &unknown), VerifyOutcome::UnknownToken);

        // Plugin-verified passes without secret
        let custom = OpenedDelivery { token: keys.tokens["custom"].clone(), headers: BTreeMap::new(), ..opened };
        assert_eq!(verify_delivery("demo", &declared, &keys, &vault, &custom), VerifyOutcome::Accepted(&declared[4]));

        // UTF-8 vs non-UTF-8 body encoding
        let utf8_params = build_webhook_params("gh", "d1", &BTreeMap::new(), b"hello", 10);
        assert_eq!(utf8_params["body"], "hello");
        assert!(utf8_params.get("body_encoding").is_none());
        let bin_params = build_webhook_params("gh", "d2", &BTreeMap::new(), &[0xff, 0x00, 0xfe], 11);
        assert_eq!(bin_params["body_encoding"], "base64");
        assert_eq!(bin_params["body"], STANDARD.encode([0xff, 0x00, 0xfe]));

        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempfile_dir(prefix: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("icebow-{prefix}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
