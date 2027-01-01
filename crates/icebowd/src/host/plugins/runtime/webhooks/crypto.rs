//! Key generation, inbox addressing, Ed25519 challenge signing, and X25519/AES-256-GCM
//! unsealing for Icebow webhooks. Matches `services/hooks/src/crypto.js` byte-for-byte.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use curve25519_dalek::montgomery::MontgomeryPoint;
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    digest::{SHA256, digest},
    hkdf,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};

use crate::host::plugins::triggers::DeclaredWebhook;

pub(crate) const WEBHOOK_INBOX_SECRET_KEY: &str = "__icebow_webhook_inbox";
const SEAL_VERSION: u8 = 0x01;
const MIN_SEALED_LEN: usize = 1 + 32 + 12 + 16;

/// Persisted inbox key material and per-webhook URL tokens for one plugin.
/// Stored as JSON inside `SecretVault` under [`WEBHOOK_INBOX_SECRET_KEY`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InboxKeys {
    #[serde(default = "default_v1")]
    pub(crate) v: u8,
    /// 32-byte Ed25519 signing seed, base64url no-pad.
    pub(crate) sign_seed: String,
    /// 32-byte X25519 private key scalar, base64url no-pad.
    pub(crate) seal_priv: String,
    /// Map from manifest `webhook.id` to its 32-char random URL token (24 random bytes, base64url).
    #[serde(default)]
    pub(crate) tokens: BTreeMap<String, String>,
}

fn default_v1() -> u8 {
    1
}

impl std::fmt::Debug for InboxKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboxKeys")
            .field("v", &self.v)
            .field("sign_seed", &"<redacted>")
            .field("seal_priv", &"<redacted>")
            .field("token_ids", &self.tokens.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Decrypted webhook delivery opened from the relay's sealed blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedDelivery {
    pub(crate) token: String,
    pub(crate) delivery: String,
    pub(crate) received_ms: u64,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: Vec<u8>,
}

#[derive(Deserialize)]
struct SealedMeta {
    v: u8,
    token: String,
    delivery: String,
    received_ms: u64,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|e| anyhow!("OS RNG failed: {e}"))?;
    Ok(out)
}

pub(crate) fn generate_token() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<24>()?))
}

impl InboxKeys {
    pub(crate) fn generate(webhook_ids: &[&str]) -> Result<Self> {
        let sign_seed = random_bytes::<32>()?;
        let seal_priv = random_bytes::<32>()?;
        let mut tokens = BTreeMap::new();
        for id in webhook_ids {
            tokens.insert((*id).to_owned(), generate_token()?);
        }
        Ok(Self {
            v: 1,
            sign_seed: URL_SAFE_NO_PAD.encode(sign_seed),
            seal_priv: URL_SAFE_NO_PAD.encode(seal_priv),
            tokens,
        })
    }

    pub(crate) fn parse_json(raw: &str) -> Result<Self> {
        let keys: Self = serde_json::from_str(raw).context("invalid webhook inbox key JSON")?;
        if keys.v != 1 {
            bail!("unsupported webhook inbox key version {}", keys.v);
        }
        let _ = keys.sign_seed_bytes()?;
        let _ = keys.seal_priv_bytes()?;
        for (id, tok) in &keys.tokens {
            if tok.len() != 32 || URL_SAFE_NO_PAD.decode(tok).is_err() {
                bail!("invalid webhook token for `{id}`");
            }
        }
        Ok(keys)
    }

    pub(crate) fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).context("could not serialize webhook inbox keys")
    }

    /// Individual secret substrings (private keys and URL tokens) to register with the vault for
    /// log scrubbing so the vault does not need to know the JSON shape of webhook keys.
    pub(crate) fn scrub_values(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(2 + self.tokens.len());
        out.push(self.sign_seed.clone());
        out.push(self.seal_priv.clone());
        out.extend(self.tokens.values().cloned());
        out
    }

    /// Makes a token for each of `webhook_ids` that has none yet, and gives whether any had none. Those
    /// of other webhooks stay: a paired computer with another version of the plugin may have them.
    pub(crate) fn add_webhook_ids(&mut self, webhook_ids: &[&str]) -> Result<bool> {
        let before = self.tokens.len();
        for id in webhook_ids {
            if !self.tokens.contains_key(*id) {
                self.tokens.insert((*id).to_owned(), generate_token()?);
            }
        }
        Ok(self.tokens.len() != before)
    }

    /// Adds the tokens that only `held` has, if it is the same inbox, and gives whether there were any.
    pub(crate) fn add_tokens_of(&mut self, held: &Self) -> bool {
        let before = self.tokens.len();
        if held.sign_seed == self.sign_seed {
            for (id, token) in &held.tokens {
                self.tokens.entry(id.clone()).or_insert_with(|| token.clone());
            }
        }
        self.tokens.len() != before
    }

    pub(crate) fn sign_seed_bytes(&self) -> Result<[u8; 32]> {
        decode_32(&self.sign_seed, "sign_seed")
    }

    pub(crate) fn seal_priv_bytes(&self) -> Result<[u8; 32]> {
        decode_32(&self.seal_priv, "seal_priv")
    }

    pub(crate) fn sign_pub_bytes(&self) -> Result<[u8; 32]> {
        let seed = self.sign_seed_bytes()?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| anyhow!("invalid Ed25519 seed for webhook inbox"))?;
        let mut out = [0u8; 32];
        out.copy_from_slice(pair.public_key().as_ref());
        Ok(out)
    }

    pub(crate) fn seal_pub_bytes(&self) -> Result<[u8; 32]> {
        let priv_bytes = self.seal_priv_bytes()?;
        Ok(MontgomeryPoint::mul_base_clamped(priv_bytes).to_bytes())
    }

    pub(crate) fn sign_pub_b64u(&self) -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(self.sign_pub_bytes()?))
    }

    pub(crate) fn seal_pub_b64u(&self) -> Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(self.seal_pub_bytes()?))
    }

    pub(crate) fn inbox_id(&self) -> Result<String> {
        Ok(compute_inbox_id(&self.sign_pub_bytes()?, &self.seal_pub_bytes()?))
    }

    /// What the relay knows the webhooks by that the plugin declares here.
    pub(crate) fn token_hashes(&self, declared: &[DeclaredWebhook]) -> Result<Vec<String>> {
        let inbox_id = self.inbox_id()?;
        let tokens = self.tokens.iter().filter(|(id, _)| declared.iter().any(|webhook| webhook.id == **id));
        Ok(tokens.map(|(_, token)| compute_token_hash(&inbox_id, token)).collect())
    }

    pub(crate) fn sign_auth(&self, origin: &str, action: &str, nonce_b64u: &str) -> Result<String> {
        let nonce = decode_32(nonce_b64u, "challenge nonce")?;
        let inbox_id = self.inbox_id()?;
        let payload = build_auth_payload(origin, &inbox_id, action, &nonce);
        let seed = self.sign_seed_bytes()?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| anyhow!("invalid Ed25519 seed for webhook inbox"))?;
        let sig = pair.sign(&payload);
        Ok(URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }

    pub(crate) fn open_sealed(&self, delivery_id: &str, sealed_blob: &[u8]) -> Result<OpenedDelivery> {
        let inbox_id = self.inbox_id()?;
        open_sealed_bytes(&inbox_id, delivery_id, &self.seal_priv_bytes()?, &self.seal_pub_bytes()?, sealed_blob)
    }
}

fn decode_32(b64u: &str, label: &str) -> Result<[u8; 32]> {
    let raw = URL_SAFE_NO_PAD.decode(b64u).with_context(|| format!("invalid base64url in {label}"))?;
    if raw.len() != 32 {
        bail!("{label} must be 32 bytes (got {})", raw.len());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Ok(out)
}

pub(crate) fn compute_inbox_id(sign_pub: &[u8; 32], seal_pub: &[u8; 32]) -> String {
    let mut input = Vec::with_capacity(22 + 32 + 32);
    input.extend_from_slice(b"icebow-hooks/v1/inbox\0");
    input.extend_from_slice(sign_pub);
    input.extend_from_slice(seal_pub);
    let hash = digest(&SHA256, &input);
    URL_SAFE_NO_PAD.encode(&hash.as_ref()[..24])
}

pub(crate) fn compute_token_hash(inbox_id: &str, token: &str) -> String {
    let mut input = Vec::with_capacity(22 + inbox_id.len() + 1 + token.len());
    input.extend_from_slice(b"icebow-hooks/v1/token\0");
    input.extend_from_slice(inbox_id.as_bytes());
    input.push(0);
    input.extend_from_slice(token.as_bytes());
    let hash = digest(&SHA256, &input);
    URL_SAFE_NO_PAD.encode(hash.as_ref())
}

pub(crate) fn build_auth_payload(origin: &str, inbox_id: &str, action: &str, nonce: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + origin.len() + inbox_id.len() + action.len() + 3 + 32);
    out.extend_from_slice(b"icebow-hooks/v1/auth\0");
    out.extend_from_slice(origin.as_bytes());
    out.push(0);
    out.extend_from_slice(inbox_id.as_bytes());
    out.push(0);
    out.extend_from_slice(action.as_bytes());
    out.push(0);
    out.extend_from_slice(nonce);
    out
}

struct Aes256KeyLen;

impl hkdf::KeyType for Aes256KeyLen {
    fn len(&self) -> usize {
        32
    }
}

pub(crate) fn open_sealed_bytes(
    inbox_id: &str,
    delivery_id: &str,
    seal_priv: &[u8; 32],
    seal_pub: &[u8; 32],
    sealed: &[u8],
) -> Result<OpenedDelivery> {
    if sealed.len() < MIN_SEALED_LEN {
        bail!("sealed webhook payload is truncated");
    }
    if sealed[0] != SEAL_VERSION {
        bail!("unsupported sealed webhook version {}", sealed[0]);
    }
    let mut eph_pub = [0u8; 32];
    eph_pub.copy_from_slice(&sealed[1..33]);
    let mut iv = [0u8; 12];
    iv.copy_from_slice(&sealed[33..45]);
    let mut buf = sealed[45..].to_vec();

    let shared = MontgomeryPoint(eph_pub).mul_clamped(*seal_priv).to_bytes();
    if shared.iter().all(|b| *b == 0) {
        bail!("rejected low-order X25519 ephemeral key");
    }

    let mut salt_bytes = [0u8; 64];
    salt_bytes[..32].copy_from_slice(&eph_pub);
    salt_bytes[32..].copy_from_slice(seal_pub);
    let mut info = Vec::with_capacity(21 + inbox_id.len());
    info.extend_from_slice(b"icebow-hooks/v1/seal\0");
    info.extend_from_slice(inbox_id.as_bytes());

    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt_bytes);
    let prk = salt.extract(&shared);
    let info_slices = [info.as_slice()];
    let okm = prk.expand(&info_slices, Aes256KeyLen).map_err(|_| anyhow!("HKDF expand failed"))?;
    let mut key_bytes = [0u8; 32];
    okm.fill(&mut key_bytes).map_err(|_| anyhow!("HKDF fill failed"))?;

    let mut aad_bytes = Vec::with_capacity(26 + inbox_id.len() + 1 + delivery_id.len());
    aad_bytes.extend_from_slice(b"icebow-hooks/v1/delivery\0");
    aad_bytes.extend_from_slice(inbox_id.as_bytes());
    aad_bytes.push(0);
    aad_bytes.extend_from_slice(delivery_id.as_bytes());

    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|_| anyhow!("AES key init failed"))?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(iv);
    let plaintext = key
        .open_in_place(nonce, Aad::from(&aad_bytes), &mut buf)
        .map_err(|_| anyhow!("sealed webhook authentication failed"))?;

    if plaintext.len() < 4 {
        bail!("sealed webhook plaintext is missing header length");
    }
    let meta_len = u32::from_be_bytes([plaintext[0], plaintext[1], plaintext[2], plaintext[3]]) as usize;
    if plaintext.len() < 4 + meta_len {
        bail!("sealed webhook metadata length exceeds payload");
    }
    let meta: SealedMeta =
        serde_json::from_slice(&plaintext[4..4 + meta_len]).context("invalid sealed webhook metadata JSON")?;
    if meta.v != 1 {
        bail!("unsupported sealed metadata version {}", meta.v);
    }
    if meta.delivery != delivery_id {
        bail!("sealed delivery id mismatch");
    }
    let body = plaintext[4 + meta_len..].to_vec();
    Ok(OpenedDelivery {
        token: meta.token,
        delivery: meta.delivery,
        received_ms: meta.received_ms,
        headers: meta.headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    fn decode_hex(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn matches_shared_js_crypto_vectors() {
        let raw = include_str!("../../../../../../../services/hooks/vectors.json");
        let v: serde_json::Value = serde_json::from_str(raw).expect("parse vectors.json");

        let sign_seed = decode_hex(v["sign_seed_hex"].as_str().unwrap());
        let seal_priv = decode_hex(v["seal_priv_hex"].as_str().unwrap());
        let token = v["token"].as_str().unwrap().to_owned();
        let keys = InboxKeys {
            v: 1,
            sign_seed: URL_SAFE_NO_PAD.encode(&sign_seed),
            seal_priv: URL_SAFE_NO_PAD.encode(&seal_priv),
            tokens: BTreeMap::from([("hook1".to_owned(), token.clone())]),
        };

        assert_eq!(keys.sign_pub_b64u().unwrap(), v["sign_pub_b64u"].as_str().unwrap());
        assert_eq!(keys.seal_pub_b64u().unwrap(), v["seal_pub_b64u"].as_str().unwrap());
        assert_eq!(keys.inbox_id().unwrap(), v["inbox_id"].as_str().unwrap());
        assert_eq!(compute_token_hash(&keys.inbox_id().unwrap(), &token), v["token_hash"].as_str().unwrap());

        let origin = v["origin"].as_str().unwrap();
        let nonce_b64u = v["challenge_nonce_b64u"].as_str().unwrap();
        for key_name in ["auth_connect", "auth_delete"] {
            let item = &v[key_name];
            let action = item["action"].as_str().unwrap();
            let nonce = decode_32(nonce_b64u, "nonce").unwrap();
            let payload = build_auth_payload(origin, &keys.inbox_id().unwrap(), action, &nonce);
            assert_eq!(payload, decode_hex(item["payload_hex"].as_str().unwrap()));
            let sig = keys.sign_auth(origin, action, nonce_b64u).unwrap();
            assert_eq!(sig, item["sig_b64u"].as_str().unwrap());
        }

        for seal_name in ["seal_utf8", "seal_binary"] {
            let item = &v[seal_name];
            let delivery_id = item["meta"]["delivery"].as_str().unwrap();
            let sealed = STANDARD.decode(item["sealed_b64"].as_str().unwrap()).unwrap();
            let opened = keys.open_sealed(delivery_id, &sealed).unwrap();
            assert_eq!(opened.token, token);
            assert_eq!(opened.delivery, delivery_id);
            assert_eq!(opened.received_ms, item["meta"]["received_ms"].as_u64().unwrap());
            assert_eq!(opened.body, decode_hex(item["body_hex"].as_str().unwrap()));

            // Tampered ciphertext, wrong delivery_id, or wrong inbox_id must fail.
            let mut tampered = sealed.clone();
            let last = tampered.len() - 1;
            tampered[last] ^= 0x01;
            assert!(keys.open_sealed(delivery_id, &tampered).is_err());
            assert!(keys.open_sealed("wrong_delivery", &sealed).is_err());
            assert!(
                open_sealed_bytes(
                    "wrong_inbox_00000000000000000000",
                    delivery_id,
                    &keys.seal_priv_bytes().unwrap(),
                    &keys.seal_pub_bytes().unwrap(),
                    &sealed,
                )
                .is_err()
            );
        }
    }
}
