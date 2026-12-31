// Cryptographic primitives for Icebow's webhook relay (Web Crypto only).
//
// Inbox identities are derived from the host's public keys:
//   inbox_id   = base64url(SHA-256("icebow-hooks/v1/inbox\0" || sign_pub || seal_pub)[0..24])
//   token_hash = base64url(SHA-256("icebow-hooks/v1/token\0" || inbox_id || "\0" || token))
//
// Auth challenges bind the Ed25519 signature to the service origin, inbox, action, and fresh nonce:
//   "icebow-hooks/v1/auth\0" || origin || "\0" || inbox_id || "\0" || action || "\0" || nonce[32]
//
// Sealing uses ephemeral X25519 + HKDF-SHA256 + AES-256-GCM:
//   blob = 0x01 || eph_pub[32] || nonce[12] || aes_gcm_ciphertext_and_tag

const encoder = new TextEncoder();

export const SEAL_VERSION = 0x01;
export const INBOX_ID_RE = /^[A-Za-z0-9_-]{32}$/;
export const TOKEN_RE = /^[A-Za-z0-9_-]{32}$/;
export const TOKEN_HASH_RE = /^[A-Za-z0-9_-]{43}$/;
export const PUBKEY_RE = /^[A-Za-z0-9_-]{43}$/;
export const SIG_RE = /^[A-Za-z0-9_-]{86}$/;
export const NONCE_RE = /^[A-Za-z0-9_-]{43}$/;

export function utf8(text) {
  return encoder.encode(text);
}

export function concatBytes(...parts) {
  let total = 0;
  for (const part of parts) total += part.byteLength;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.byteLength;
  }
  return out;
}

export function toBase64(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  // Chunk to avoid call-stack limits on 256 KB bodies.
  const chunkSize = 0x8000;
  const chunks = [];
  for (let i = 0; i < view.length; i += chunkSize) {
    chunks.push(String.fromCharCode(...view.subarray(i, i + chunkSize)));
  }
  return btoa(chunks.join(""));
}

export function toBase64Url(bytes) {
  return toBase64(bytes).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function fromBase64Url(text) {
  if (typeof text !== "string" || !/^[A-Za-z0-9_-]*$/.test(text)) return null;
  if (text.length % 4 === 1) return null;
  const padded = text.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (text.length % 4)) % 4);
  try {
    const binary = atob(padded);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

export function constantTimeEqualBytes(a, b) {
  if (!(a instanceof Uint8Array) || !(b instanceof Uint8Array) || a.byteLength !== b.byteLength) {
    return false;
  }
  if (typeof crypto.subtle.timingSafeEqual === "function") {
    return crypto.subtle.timingSafeEqual(a, b);
  }
  let diff = 0;
  for (let i = 0; i < a.byteLength; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

export function constantTimeEqualStrings(a, b) {
  if (typeof a !== "string" || typeof b !== "string") return false;
  const ba = utf8(a);
  const bb = utf8(b);
  return constantTimeEqualBytes(ba, bb);
}

export function constantTimeIncludes(list, target) {
  if (!Array.isArray(list) || typeof target !== "string") return false;
  const targetBytes = utf8(target);
  let matched = 0;
  for (const item of list) {
    if (typeof item !== "string") continue;
    const itemBytes = utf8(item);
    if (itemBytes.byteLength === targetBytes.byteLength && constantTimeEqualBytes(itemBytes, targetBytes)) {
      matched = 1;
    }
  }
  return matched === 1;
}

export function randomBytes(len) {
  const out = new Uint8Array(len);
  crypto.getRandomValues(out);
  return out;
}

export function randomDeliveryId() {
  return toBase64Url(randomBytes(16));
}

export async function computeInboxId(signPub, sealPub) {
  if (signPub.byteLength !== 32 || sealPub.byteLength !== 32) {
    throw new Error("public keys must be 32 bytes");
  }
  const input = concatBytes(utf8("icebow-hooks/v1/inbox\0"), signPub, sealPub);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
  return toBase64Url(digest.subarray(0, 24));
}

export async function computeTokenHash(inboxId, token) {
  const input = concatBytes(utf8("icebow-hooks/v1/token\0"), utf8(inboxId), new Uint8Array([0]), utf8(token));
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", input));
  return toBase64Url(digest);
}

export function buildAuthPayload(origin, inboxId, action, nonce) {
  if (!(nonce instanceof Uint8Array) || nonce.byteLength !== 32) {
    throw new Error("auth nonce must be 32 bytes");
  }
  return concatBytes(
    utf8("icebow-hooks/v1/auth\0"),
    utf8(origin),
    new Uint8Array([0]),
    utf8(inboxId),
    new Uint8Array([0]),
    utf8(action),
    new Uint8Array([0]),
    nonce,
  );
}

export async function verifyEd25519(signPubBytes, message, signature) {
  if (signPubBytes.byteLength !== 32 || signature.byteLength !== 64) return false;
  try {
    const key = await crypto.subtle.importKey("raw", signPubBytes, { name: "Ed25519" }, false, ["verify"]);
    return await crypto.subtle.verify({ name: "Ed25519" }, key, signature, message);
  } catch {
    return false;
  }
}

export function encodeSealedPlaintext(meta, bodyBytes) {
  const metaBytes = utf8(JSON.stringify(meta));
  const body = bodyBytes instanceof Uint8Array ? bodyBytes : new Uint8Array(bodyBytes);
  const framed = new Uint8Array(4 + metaBytes.byteLength + body.byteLength);
  new DataView(framed.buffer).setUint32(0, metaBytes.byteLength, false);
  framed.set(metaBytes, 4);
  framed.set(body, 4 + metaBytes.byteLength);
  return framed;
}

export function isAllZero(bytes) {
  let acc = 0;
  for (let i = 0; i < bytes.byteLength; i++) acc |= bytes[i];
  return acc === 0;
}

/**
 * Seals `plaintext` for `sealPubBytes` (32-byte X25519 public key), bound to `inboxId` and `deliveryId`.
 * Optional `ephemeral` ({ privateKey, publicKeyBytes }) and `nonce` (12 bytes) allow deterministic vectors.
 */
export async function sealBytes({ inboxId, deliveryId, sealPubBytes, plaintext, ephemeral, nonce }) {
  if (sealPubBytes.byteLength !== 32) throw new Error("seal public key must be 32 bytes");
  const recipientKey = await crypto.subtle.importKey("raw", sealPubBytes, { name: "X25519" }, false, []);

  let ephPrivateKey;
  let ephPubBytes;
  if (ephemeral) {
    ephPrivateKey = ephemeral.privateKey;
    ephPubBytes = ephemeral.publicKeyBytes;
  } else {
    const pair = await crypto.subtle.generateKey({ name: "X25519" }, false, ["deriveBits"]);
    ephPrivateKey = pair.privateKey;
    ephPubBytes = new Uint8Array(await crypto.subtle.exportKey("raw", pair.publicKey));
  }
  if (ephPubBytes.byteLength !== 32) throw new Error("ephemeral public key must be 32 bytes");

  const shared = new Uint8Array(
    await crypto.subtle.deriveBits({ name: "X25519", public: recipientKey }, ephPrivateKey, 256),
  );
  if (shared.byteLength !== 32 || isAllZero(shared)) {
    throw new Error("invalid X25519 shared secret");
  }

  const hkdfKey = await crypto.subtle.importKey("raw", shared, "HKDF", false, ["deriveKey"]);
  const salt = concatBytes(ephPubBytes, sealPubBytes);
  const info = concatBytes(utf8("icebow-hooks/v1/seal\0"), utf8(inboxId));
  const aesKey = await crypto.subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt, info },
    hkdfKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt"],
  );

  const iv = nonce ?? randomBytes(12);
  if (iv.byteLength !== 12) throw new Error("AES-GCM nonce must be 12 bytes");
  const aad = concatBytes(utf8("icebow-hooks/v1/delivery\0"), utf8(inboxId), new Uint8Array([0]), utf8(deliveryId));
  const ciphertext = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, aesKey, plaintext),
  );

  return concatBytes(new Uint8Array([SEAL_VERSION]), ephPubBytes, iv, ciphertext);
}

export async function authorizedBearer(request, expected) {
  if (typeof expected !== "string") return false;
  const cleanExpected = expected.trim();
  if (!cleanExpected) return false;
  const header = request.headers.get("authorization") ?? "";
  const match = header.match(/^bearer\s+(.+)$/i);
  if (!match) return false;
  const cleanGiven = match[1].trim();
  if (!cleanGiven) return false;
  const [digestA, digestB] = await Promise.all([
    crypto.subtle.digest("SHA-256", utf8(cleanGiven)),
    crypto.subtle.digest("SHA-256", utf8(cleanExpected)),
  ]);
  return constantTimeEqualBytes(new Uint8Array(digestA), new Uint8Array(digestB));
}
