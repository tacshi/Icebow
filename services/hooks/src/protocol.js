// Core routing, validation, and Durable Object inbox logic for Icebow's webhook relay.
// Never logs bodies, headers, tokens, or whole webhook URLs.

import {
  INBOX_ID_RE,
  NONCE_RE,
  PUBKEY_RE,
  SIG_RE,
  TOKEN_HASH_RE,
  TOKEN_RE,
  authorizedBearer,
  buildAuthPayload,
  computeInboxId,
  computeTokenHash,
  constantTimeEqualBytes,
  constantTimeEqualStrings,
  constantTimeIncludes,
  encodeSealedPlaintext,
  fromBase64Url,
  randomBytes,
  randomDeliveryId,
  sealBytes,
  toBase64,
  toBase64Url,
  utf8,
  verifyEd25519,
} from "./crypto.js";

export const MAX_BODY_BYTES = 256 * 1024;
export const MAX_HEADER_BYTES = 16 * 1024;
export const MAX_RAW_HEADER_BYTES = 24 * 1024;
export const MAX_TOKENS_PER_INBOX = 8;
export const PER_MINUTE_LIMIT = 60;
export const PER_DAY_LIMIT = 2000;
export const MAX_HELD_COUNT = 100;
export const MAX_HELD_BYTES = 8 * 1024 * 1024;
export const DELIVERY_TTL_MS = 24 * 60 * 60 * 1000;
export const INBOX_IDLE_TTL_MS = 30 * 24 * 60 * 60 * 1000;
export const CHALLENGE_TTL_MS = 10 * 1000;
export const MAX_IN_FLIGHT = 16;
export const MAX_PENDING_SOCKETS = 4;
export const MAX_WS_MESSAGE_BYTES = 16 * 1024;

const MINUTE_MS = 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;

const HOST_PATH_RE = /^\/v1\/inbox\/([A-Za-z0-9_-]{32})$/;
const HOOK_PATH_RE = /^\/([A-Za-z0-9_-]{32})\/([A-Za-z0-9_-]{32})$/;

const STRIPPED_HEADERS = new Set([
  "x-real-ip",
  "true-client-ip",
  "forwarded",
  "cdn-loop",
]);

function isStrippedHeader(lowerName) {
  return (
    lowerName.startsWith("cf-") ||
    lowerName.startsWith("x-forwarded-") ||
    STRIPPED_HEADERS.has(lowerName)
  );
}

/**
 * Strips Cloudflare-added and sender-IP headers and enforces the 16 KB header limit.
 * Returns `{ headers }` on success or `{ errorStatus: 431 }`.
 */
export function filterHeaders(requestHeaders) {
  const filtered = {};
  let rawBytes = 0;
  let filteredLineBytes = 0;
  for (const [rawName, value] of requestHeaders.entries()) {
    const name = rawName.toLowerCase();
    const lineBytes = utf8(name).byteLength + 2 + utf8(value).byteLength + 2;
    rawBytes += lineBytes;
    if (rawBytes > MAX_RAW_HEADER_BYTES) {
      return { errorStatus: 431 };
    }
    if (isStrippedHeader(name)) continue;
    filteredLineBytes += lineBytes;
    if (filteredLineBytes > MAX_HEADER_BYTES) {
      return { errorStatus: 431 };
    }
    filtered[name] = value;
  }
  if (utf8(JSON.stringify(filtered)).byteLength > MAX_HEADER_BYTES) {
    return { errorStatus: 431 };
  }
  return { headers: filtered };
}

/**
 * Reads a request body with a running byte limit, never trusting Content-Length alone.
 * Returns `{ body: Uint8Array }` or `{ errorStatus: 400 | 413 }`.
 */
export async function readBoundedBodyBytes(request, maxBytes = MAX_BODY_BYTES) {
  const declared = request.headers.get("content-length");
  if (declared !== null) {
    const trimmed = declared.trim();
    if (!/^\d+$/.test(trimmed)) return { errorStatus: 400 };
    const n = Number(trimmed);
    if (!Number.isSafeInteger(n) || n > maxBytes) return { errorStatus: 413 };
  }
  if (!request.body) return { body: new Uint8Array(0) };
  const reader = request.body.getReader();
  const chunks = [];
  let total = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    const chunk = value instanceof Uint8Array ? value : new Uint8Array(value);
    total += chunk.byteLength;
    if (total > maxBytes) {
      await reader.cancel().catch(() => {});
      return { errorStatus: 413 };
    }
    chunks.push(chunk);
  }
  const merged = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return { body: merged };
}

function clientIp(request) {
  const raw = request.headers.get("cf-connecting-ip") ?? "local";
  return raw.trim().toLowerCase() || "local";
}

function serviceOrigin(request, env) {
  if (typeof env?.PUBLIC_ORIGIN === "string" && env.PUBLIC_ORIGIN.trim()) {
    return env.PUBLIC_ORIGIN.trim().replace(/\/+$/, "").toLowerCase();
  }
  return new URL(request.url).origin.toLowerCase();
}

async function checkRateLimit(limiter, key) {
  if (!limiter || typeof limiter.limit !== "function") return true;
  const res = await limiter.limit({ key });
  return Boolean(res?.success);
}

function notFound() {
  return new Response("not found", { status: 404 });
}

function tooManyRequests(retryAfterSec = 60) {
  return new Response("too many requests", {
    status: 429,
    headers: { "retry-after": String(Math.max(1, Math.ceil(retryAfterSec))) },
  });
}

/**
 * Worker edge entrypoint: validates method, path shape, declared size, headers, streaming body,
 * and edge rate limits before calling any Durable Object.
 */
export async function handleWorkerFetch(request, env, options = {}) {
  const now = options.now ?? (() => Date.now());
  let url;
  try {
    url = new URL(request.url);
  } catch {
    return new Response("bad request", { status: 400 });
  }

  // Host control WebSocket: GET /v1/inbox/<inbox>
  const hostMatch = url.pathname.match(HOST_PATH_RE);
  if (hostMatch) {
    if (env?.HOOKS_TOKEN !== undefined && env?.HOOKS_TOKEN !== null) {
      if (!(await authorizedBearer(request, env.HOOKS_TOKEN))) {
        return new Response("unauthorized", { status: 401 });
      }
    }
    if (request.method !== "GET") {
      return new Response("method not allowed", { status: 405, headers: { allow: "GET" } });
    }
    const upgrade = request.headers.get("upgrade") ?? "";
    if (upgrade.toLowerCase() !== "websocket") {
      return new Response("upgrade required", { status: 426, headers: { upgrade: "websocket" } });
    }
    const ip = clientIp(request);
    if (!(await checkRateLimit(env?.CONNECT_RATE_LIMITER, `conn:${ip}`))) {
      return tooManyRequests(60);
    }
    const inboxId = hostMatch[1];
    const stub = env.INBOXES.get(env.INBOXES.idFromName(inboxId));
    const headers = new Headers();
    headers.set("upgrade", "websocket");
    headers.set("x-icebow-inbox", inboxId);
    headers.set("x-icebow-client-ip", ip);
    headers.set("x-icebow-origin", serviceOrigin(request, env));
    return stub.fetch(new Request("https://inbox.internal/connect", { method: "GET", headers }));
  }

  // Incoming webhook: POST /<inbox>/<token>
  const hookMatch = url.pathname.match(HOOK_PATH_RE);
  if (!hookMatch) {
    return notFound();
  }
  if (request.method !== "POST") {
    return new Response("method not allowed", { status: 405, headers: { allow: "POST" } });
  }

  // Refuse declared oversize bodies before rate limits or reading stream.
  const declared = request.headers.get("content-length");
  if (declared !== null) {
    const trimmed = declared.trim();
    if (!/^\d+$/.test(trimmed)) return new Response("bad request", { status: 400 });
    const n = Number(trimmed);
    if (!Number.isSafeInteger(n) || n > MAX_BODY_BYTES) {
      return new Response("payload too large", { status: 413 });
    }
  }

  const inboxId = hookMatch[1];
  const token = hookMatch[2];

  if (!(await checkRateLimit(env?.INBOX_RATE_LIMITER, `inbox:${inboxId}`))) {
    return tooManyRequests(60);
  }

  const filtered = filterHeaders(request.headers);
  if (filtered.errorStatus) {
    return new Response("request header fields too large", { status: filtered.errorStatus });
  }

  const read = await readBoundedBodyBytes(request, MAX_BODY_BYTES);
  if (read.errorStatus) {
    return new Response(read.errorStatus === 413 ? "payload too large" : "bad request", {
      status: read.errorStatus,
    });
  }

  const tokenHash = await computeTokenHash(inboxId, token);
  const stub = env.INBOXES.get(env.INBOXES.idFromName(inboxId));
  const result = await stub.deliver({
    inboxId,
    token,
    tokenHash,
    headers: filtered.headers,
    body: read.body,
    receivedMs: now(),
  });

  if (result.status === 202) {
    return new Response(null, { status: 202 });
  }
  if (result.status === 429) {
    return tooManyRequests(result.retryAfter ?? 60);
  }
  return notFound();
}

function asUint8Array(value) {
  if (value instanceof Uint8Array) return value;
  if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  return new Uint8Array(0);
}

function parseTokenHashes(raw) {
  if (!Array.isArray(raw) || raw.length > MAX_TOKENS_PER_INBOX) return null;
  const seen = new Set();
  const out = [];
  for (const item of raw) {
    if (typeof item !== "string" || !TOKEN_HASH_RE.test(item)) return null;
    if (!seen.has(item)) {
      seen.add(item);
      out.push(item);
    }
  }
  return out;
}

function utcDayStart(nowMs) {
  return Math.floor(nowMs / DAY_MS) * DAY_MS;
}

function safeSend(ws, payload) {
  try {
    ws.send(JSON.stringify(payload));
    return true;
  } catch {
    return false;
  }
}

/**
 * Closes a socket for good. `getWebSockets()` keeps giving it until the other side answers, which one
 * that vanished never does, so it's marked: nothing more is sent to it, and it takes no one's place.
 */
function safeClose(ws, code, reason) {
  try {
    ws.serializeAttachment({ state: "closed" });
    ws.close(code, reason);
  } catch {
    // Already closed.
  }
}

/**
 * Durable Object controller for one webhook inbox.
 *
 * SQLite row-write budget per delivered webhook:
 *   - deliver: UPDATE inbox (1) + INSERT deliveries (1) + conditional setAlarm (0 steady-state, 1 per 24h)
 *   - ack:     DELETE deliveries by primary key (1)
 *   Total = 3 rows written steady-state (at most 4 when scheduling a new expiry alarm).
 *
 * Refused requests, unknown inboxes, unknown tokens, and failed auth write 0 rows.
 */
export class InboxController {
  constructor(adapter) {
    this.adapter = adapter;
  }

  now() {
    return this.adapter.now();
  }

  hasInboxTable() {
    const rows = this.adapter.sqlExec(
      "SELECT 1 AS ok FROM sqlite_master WHERE type = 'table' AND name = 'inbox'",
    );
    return rows.length > 0;
  }

  readInbox() {
    if (!this.hasInboxTable()) return null;
    const rows = this.adapter.sqlExec(
      `SELECT inbox_id, sign_pub, seal_pub, tokens_json, next_seq, last_host_ms,
              min_window_start_ms, min_count, day_window_start_ms, day_count
       FROM inbox WHERE id = 1`,
    );
    if (rows.length === 0) return null;
    const row = rows[0];
    let tokens = [];
    try {
      const parsed = JSON.parse(row.tokens_json);
      if (Array.isArray(parsed)) tokens = parsed;
    } catch {
      tokens = [];
    }
    return {
      inboxId: String(row.inbox_id),
      signPub: asUint8Array(row.sign_pub),
      sealPub: asUint8Array(row.seal_pub),
      tokens,
      nextSeq: Number(row.next_seq),
      lastHostMs: Number(row.last_host_ms),
      minWindowStartMs: Number(row.min_window_start_ms),
      minCount: Number(row.min_count),
      dayWindowStartMs: Number(row.day_window_start_ms),
      dayCount: Number(row.day_count),
    };
  }

  ensureTables() {
    this.adapter.sqlExec(
      `CREATE TABLE IF NOT EXISTS inbox (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        inbox_id TEXT NOT NULL,
        sign_pub BLOB NOT NULL,
        seal_pub BLOB NOT NULL,
        tokens_json TEXT NOT NULL,
        next_seq INTEGER NOT NULL,
        last_host_ms INTEGER NOT NULL,
        min_window_start_ms INTEGER NOT NULL,
        min_count INTEGER NOT NULL,
        day_window_start_ms INTEGER NOT NULL,
        day_count INTEGER NOT NULL
      )`,
    );
    this.adapter.sqlExec(
      `CREATE TABLE IF NOT EXISTS deliveries (
        seq INTEGER PRIMARY KEY,
        delivery_id TEXT NOT NULL,
        received_ms INTEGER NOT NULL,
        expires_ms INTEGER NOT NULL,
        size INTEGER NOT NULL,
        sealed BLOB NOT NULL
      )`,
    );
  }

  async ensureAlarmAtMost(targetMs) {
    const current = await this.adapter.getAlarm();
    if (current === null || current === undefined || current > targetMs) {
      await this.adapter.setAlarm(targetMs);
    }
  }

  getAuthedSockets() {
    const authed = [];
    for (const ws of this.adapter.getWebSockets()) {
      const att = ws.deserializeAttachment();
      if (att && att.state === "authed") authed.push({ ws, att });
    }
    return authed;
  }

  handleFetch(request) {
    const upgrade = request.headers.get("upgrade") ?? "";
    if (upgrade.toLowerCase() !== "websocket") {
      return new Response("upgrade required", { status: 426 });
    }
    const inboxId = request.headers.get("x-icebow-inbox") ?? "";
    const clientIpHeader = request.headers.get("x-icebow-client-ip") ?? "local";
    const origin = request.headers.get("x-icebow-origin") ?? "";
    if (!INBOX_ID_RE.test(inboxId) || !origin) {
      return new Response("bad request", { status: 400 });
    }

    // Bound unauthenticated sockets without touching SQLite.
    const pending = [];
    for (const ws of this.adapter.getWebSockets()) {
      const att = ws.deserializeAttachment();
      if (att && att.state === "pending") pending.push({ ws, att });
    }
    while (pending.length >= MAX_PENDING_SOCKETS) {
      const oldest = pending.shift();
      safeClose(oldest.ws, 1008, "too many pending connections");
    }

    const { client, server } = this.adapter.createWebSocketPair();
    this.adapter.acceptWebSocket(server);
    const nonceBytes = randomBytes(32);
    const nonce = toBase64Url(nonceBytes);
    const nowMs = this.now();
    server.serializeAttachment({
      state: "pending",
      inboxId,
      origin,
      ip: clientIpHeader,
      nonce,
      expiresMs: nowMs + CHALLENGE_TTL_MS,
    });
    safeSend(server, { type: "challenge", nonce, inbox: inboxId, origin });
    return this.adapter.websocketResponse(client);
  }

  checkDeliverEligibility(inbox, inboxId, tokenHash, nowMs, payloadBytes) {
    if (!inbox || !constantTimeEqualStrings(inbox.inboxId, inboxId)) {
      return { ok: false, status: 404 };
    }
    if (!constantTimeIncludes(inbox.tokens, tokenHash)) {
      return { ok: false, status: 404 };
    }

    // Exact per-inbox rate limits: 60/minute and 2,000/day (UTC).
    let minStart = inbox.minWindowStartMs;
    let minCount = inbox.minCount;
    if (nowMs - minStart >= MINUTE_MS || minStart === 0) {
      minStart = nowMs;
      minCount = 0;
    }
    if (minCount >= PER_MINUTE_LIMIT) {
      const retryAfter = Math.max(1, Math.ceil((minStart + MINUTE_MS - nowMs) / 1000));
      return { ok: false, status: 429, retryAfter };
    }

    const dayStart = utcDayStart(nowMs);
    const dayCount = inbox.dayWindowStartMs === dayStart ? inbox.dayCount : 0;
    if (dayCount >= PER_DAY_LIMIT) {
      const retryAfter = Math.max(1, Math.ceil((dayStart + DAY_MS - nowMs) / 1000));
      return { ok: false, status: 429, retryAfter };
    }

    // Exact held caps: 100 held and 8 MB held (only unexpired rows count).
    const heldRow = this.adapter.sqlExec(
      `SELECT COUNT(*) AS cnt, COALESCE(SUM(size), 0) AS total_bytes, MIN(expires_ms) AS oldest_exp
       FROM deliveries WHERE expires_ms > ?`,
      nowMs,
    )[0];
    const heldCount = Number(heldRow?.cnt ?? 0);
    const heldBytes = Number(heldRow?.total_bytes ?? 0);
    const oldestExp =
      heldRow?.oldest_exp !== null && heldRow?.oldest_exp !== undefined ? Number(heldRow.oldest_exp) : null;

    if (heldCount >= MAX_HELD_COUNT || heldBytes + payloadBytes > MAX_HELD_BYTES) {
      const retryAfter =
        oldestExp !== null && oldestExp > nowMs
          ? Math.max(1, Math.min(60, Math.ceil((oldestExp - nowMs) / 1000)))
          : 60;
      return { ok: false, status: 429, retryAfter };
    }

    return { ok: true, minStart, minCount, dayStart, dayCount };
  }

  async deliver({ inboxId, token, tokenHash, headers, body, receivedMs }) {
    const nowMs = typeof receivedMs === "number" ? receivedMs : this.now();
    const bodyBytes = asUint8Array(body);

    // Cheap synchronous pre-check before paying WebCrypto sealing cost.
    const initialInbox = this.readInbox();
    const preCheck = this.checkDeliverEligibility(initialInbox, inboxId, tokenHash, nowMs, bodyBytes.byteLength);
    if (!preCheck.ok) {
      return preCheck.retryAfter ? { status: preCheck.status, retryAfter: preCheck.retryAfter } : { status: preCheck.status };
    }

    const deliveryId = randomDeliveryId();
    const plaintext = encodeSealedPlaintext(
      {
        v: 1,
        token,
        delivery: deliveryId,
        received_ms: nowMs,
        headers,
      },
      bodyBytes,
    );
    const sealed = await sealBytes({
      inboxId: initialInbox.inboxId,
      deliveryId,
      sealPubBytes: initialInbox.sealPub,
      plaintext,
    });

    // Re-read state after the async seal and perform all limit checks and SQLite writes
    // synchronously with no `await` in between so concurrent POSTs never collide on `seq` or caps.
    const fresh = this.readInbox();
    if (!fresh || !constantTimeEqualBytes(fresh.sealPub, initialInbox.sealPub)) {
      return { status: 404 };
    }
    const postCheck = this.checkDeliverEligibility(fresh, inboxId, tokenHash, nowMs, sealed.byteLength);
    if (!postCheck.ok) {
      return postCheck.retryAfter ? { status: postCheck.status, retryAfter: postCheck.retryAfter } : { status: postCheck.status };
    }

    const seq = fresh.nextSeq;
    const expiresMs = nowMs + DELIVERY_TTL_MS;

    // 2 SQLite row writes: UPDATE inbox + INSERT deliveries.
    this.adapter.sqlExec(
      `UPDATE inbox
       SET next_seq = ?, min_window_start_ms = ?, min_count = ?, day_window_start_ms = ?, day_count = ?
       WHERE id = 1`,
      seq + 1,
      postCheck.minStart,
      postCheck.minCount + 1,
      postCheck.dayStart,
      postCheck.dayCount + 1,
    );
    this.adapter.sqlExec(
      `INSERT INTO deliveries (seq, delivery_id, received_ms, expires_ms, size, sealed)
       VALUES (?, ?, ?, ?, ?, ?)`,
      seq,
      deliveryId,
      nowMs,
      expiresMs,
      sealed.byteLength,
      sealed,
    );

    // Push immediately to the live host socket if under the in-flight window.
    const authed = this.getAuthedSockets();
    if (authed.length > 0) {
      this.flushHeld(authed[0].ws, authed[0].att, nowMs);
    }

    // Amortized alarm write: only updates if no earlier alarm is scheduled.
    await this.ensureAlarmAtMost(expiresMs);

    return { status: 202 };
  }

  async handleWebSocketMessage(ws, rawMessage) {
    let text;
    if (typeof rawMessage === "string") {
      if (utf8(rawMessage).byteLength > MAX_WS_MESSAGE_BYTES) {
        safeClose(ws, 1009, "message too big");
        return;
      }
      text = rawMessage;
    } else {
      const bytes = asUint8Array(rawMessage);
      if (bytes.byteLength > MAX_WS_MESSAGE_BYTES) {
        safeClose(ws, 1009, "message too big");
        return;
      }
      text = new TextDecoder().decode(bytes);
    }

    let msg;
    try {
      msg = JSON.parse(text);
    } catch {
      safeClose(ws, 1003, "invalid json");
      return;
    }
    if (!msg || typeof msg !== "object" || Array.isArray(msg)) {
      safeClose(ws, 1003, "invalid message");
      return;
    }

    const att = ws.deserializeAttachment();
    if (!att) {
      safeClose(ws, 1008, "missing session");
      return;
    }

    if (att.state === "pending") {
      await this.handleAuth(ws, att, msg);
      return;
    }
    if (att.state !== "authed") {
      safeClose(ws, 1008, "invalid state");
      return;
    }

    if (msg.type === "ack") {
      this.handleAck(ws, att, msg);
      return;
    }
    if (msg.type === "tokens") {
      this.handleTokens(ws, att, msg);
      return;
    }
    safeSend(ws, { type: "error", code: "unknown_message" });
  }

  async handleAuth(ws, att, msg) {
    // Burn the challenge immediately so it can never be retried or replayed.
    ws.serializeAttachment({ state: "authenticating" });

    if (msg.type !== "auth") {
      safeClose(ws, 1008, "auth required");
      return;
    }
    const nowMs = this.now();
    if (nowMs > att.expiresMs) {
      safeSend(ws, { type: "error", code: "challenge_expired" });
      safeClose(ws, 4002, "challenge expired");
      return;
    }

    const action = msg.action === "delete" ? "delete" : msg.action === "connect" ? "connect" : null;
    if (!action) {
      safeClose(ws, 1008, "invalid action");
      return;
    }
    if (
      typeof msg.sign_pub !== "string" ||
      !PUBKEY_RE.test(msg.sign_pub) ||
      typeof msg.seal_pub !== "string" ||
      !PUBKEY_RE.test(msg.seal_pub) ||
      typeof msg.sig !== "string" ||
      !SIG_RE.test(msg.sig) ||
      typeof att.nonce !== "string" ||
      !NONCE_RE.test(att.nonce)
    ) {
      safeClose(ws, 1008, "invalid auth fields");
      return;
    }

    const signPub = fromBase64Url(msg.sign_pub);
    const sealPub = fromBase64Url(msg.seal_pub);
    const sig = fromBase64Url(msg.sig);
    const nonce = fromBase64Url(att.nonce);
    if (!signPub || signPub.byteLength !== 32 || !sealPub || sealPub.byteLength !== 32 || !sig || sig.byteLength !== 64 || !nonce || nonce.byteLength !== 32) {
      safeClose(ws, 1008, "invalid auth encoding");
      return;
    }

    const derivedInbox = await computeInboxId(signPub, sealPub);
    if (!constantTimeEqualStrings(derivedInbox, att.inboxId)) {
      safeSend(ws, { type: "error", code: "inbox_mismatch" });
      safeClose(ws, 4003, "inbox mismatch");
      return;
    }

    const payload = buildAuthPayload(att.origin, att.inboxId, action, nonce);
    const valid = await verifyEd25519(signPub, payload, sig);
    if (!valid) {
      safeSend(ws, { type: "error", code: "bad_signature" });
      safeClose(ws, 4003, "bad signature");
      return;
    }

    if (action === "delete") {
      for (const existing of this.getAuthedSockets()) {
        if (existing.ws !== ws) {
          safeSend(existing.ws, { type: "deleted" });
          safeClose(existing.ws, 1000, "deleted");
        }
      }
      if (this.hasInboxTable()) {
        await this.adapter.deleteAlarm();
        await this.adapter.deleteAll();
      }
      safeSend(ws, { type: "deleted" });
      safeClose(ws, 1000, "deleted");
      return;
    }

    // action === "connect"
    const tokens = parseTokenHashes(msg.tokens ?? []);
    if (!tokens) {
      safeSend(ws, { type: "error", code: "invalid_tokens" });
      safeClose(ws, 1008, "invalid tokens");
      return;
    }

    if (!this.readInbox()) {
      // Only enforce creation rate limit when creating a brand-new inbox.
      const allowed = await checkRateLimit(this.adapter.env?.CREATE_RATE_LIMITER, `create:${att.ip}`);
      if (!allowed) {
        safeSend(ws, { type: "error", code: "rate_limited", retry_after: 60 });
        safeClose(ws, 4029, "rate limited");
        return;
      }
    }

    // It may have gone while this waited, and must not take the place of a connection that is open.
    if (ws.deserializeAttachment()?.state !== "authenticating") return;

    // Re-read synchronously after any await above so concurrent inbox creations never collide on INSERT.
    const existing = this.readInbox();
    if (!existing) {
      this.ensureTables();
      this.adapter.sqlExec(
        `INSERT INTO inbox (
          id, inbox_id, sign_pub, seal_pub, tokens_json, next_seq, last_host_ms,
          min_window_start_ms, min_count, day_window_start_ms, day_count
        ) VALUES (1, ?, ?, ?, ?, 1, ?, 0, 0, ?, 0)`,
        att.inboxId,
        signPub,
        sealPub,
        JSON.stringify(tokens),
        nowMs,
        utcDayStart(nowMs),
      );
    } else {
      if (
        !constantTimeEqualBytes(existing.signPub, signPub) ||
        !constantTimeEqualBytes(existing.sealPub, sealPub)
      ) {
        safeClose(ws, 4003, "key mismatch");
        return;
      }
      // Replace any older connection for this inbox.
      for (const prev of this.getAuthedSockets()) {
        if (prev.ws !== ws) {
          safeSend(prev.ws, { type: "replaced" });
          safeClose(prev.ws, 4001, "replaced");
        }
      }
      this.adapter.sqlExec(
        "UPDATE inbox SET tokens_json = ?, last_host_ms = ? WHERE id = 1",
        JSON.stringify(tokens),
        nowMs,
      );
    }

    const nextAtt = { state: "authed", inboxId: att.inboxId, inFlight: [] };
    ws.serializeAttachment(nextAtt);

    const countRow = this.adapter.sqlExec(
      "SELECT COUNT(*) AS cnt FROM deliveries WHERE expires_ms > ?",
      nowMs,
    )[0];
    safeSend(ws, { type: "ready", inbox: att.inboxId, held: Number(countRow?.cnt ?? 0) });
    this.flushHeld(ws, nextAtt, nowMs);

    await this.ensureAlarmAtMost(nowMs + INBOX_IDLE_TTL_MS);
  }

  handleTokens(ws, att, msg) {
    const tokens = parseTokenHashes(msg.tokens);
    if (!tokens) {
      safeSend(ws, { type: "error", code: "invalid_tokens" });
      return;
    }
    if (!this.hasInboxTable()) {
      safeClose(ws, 1000, "deleted");
      return;
    }
    this.adapter.sqlExec(
      "UPDATE inbox SET tokens_json = ?, last_host_ms = ? WHERE id = 1",
      JSON.stringify(tokens),
      this.now(),
    );
    safeSend(ws, { type: "tokens_ok", count: tokens.length });
  }

  handleAck(ws, att, msg) {
    if (typeof msg.delivery !== "string" || !msg.delivery) return;
    if (!this.hasInboxTable()) return;

    const inFlight = Array.isArray(att.inFlight) ? att.inFlight : [];
    let matchedSeq = Number.isInteger(msg.seq) && msg.seq > 0 ? msg.seq : null;
    const remaining = [];
    for (const entry of inFlight) {
      if (Array.isArray(entry) && entry[1] === msg.delivery) {
        if (matchedSeq === null) matchedSeq = entry[0];
      } else {
        remaining.push(entry);
      }
    }
    att.inFlight = remaining;
    ws.serializeAttachment(att);

    // 1 SQLite row write: delete acknowledged delivery.
    if (matchedSeq !== null) {
      this.adapter.sqlExec(
        "DELETE FROM deliveries WHERE seq = ? AND delivery_id = ?",
        matchedSeq,
        msg.delivery,
      );
    } else {
      this.adapter.sqlExec("DELETE FROM deliveries WHERE delivery_id = ?", msg.delivery);
    }

    this.flushHeld(ws, att, this.now());
  }

  flushHeld(ws, att, nowMs) {
    if (!this.hasInboxTable()) return;
    const inFlight = Array.isArray(att.inFlight) ? att.inFlight : [];
    const slots = MAX_IN_FLIGHT - inFlight.length;
    if (slots <= 0) return;

    const sentSeqs = new Set(inFlight.map((entry) => entry[0]));
    const rows = this.adapter.sqlExec(
      `SELECT seq, delivery_id, received_ms, sealed
       FROM deliveries WHERE expires_ms > ?
       ORDER BY seq ASC LIMIT ?`,
      nowMs,
      MAX_IN_FLIGHT + inFlight.length,
    );

    let pushed = 0;
    for (const row of rows) {
      if (pushed >= slots) break;
      const seq = Number(row.seq);
      if (sentSeqs.has(seq)) continue;
      const deliveryId = String(row.delivery_id);
      const ok = safeSend(ws, {
        type: "delivery",
        seq,
        delivery: deliveryId,
        received_ms: Number(row.received_ms),
        sealed: toBase64(asUint8Array(row.sealed)),
      });
      if (!ok) break;
      inFlight.push([seq, deliveryId]);
      sentSeqs.add(seq);
      pushed += 1;
    }

    if (pushed > 0) {
      att.inFlight = inFlight;
      ws.serializeAttachment(att);
    }
  }

  handleWebSocketClose(ws, code = 1000, reason = "") {
    const att = ws.deserializeAttachment();
    const closeCode = code === 1000 || (code >= 3000 && code <= 4999) ? code : 1000;
    safeClose(ws, closeCode, typeof reason === "string" ? reason : "");
    if (!att || att.state !== "authed") return;
    const inbox = this.readInbox();
    if (!inbox) return;
    const nowMs = this.now();
    // Avoid an extra write on brief reconnects; keep the 30-day idle window accurate on long sessions.
    if (nowMs - inbox.lastHostMs >= DAY_MS) {
      this.adapter.sqlExec("UPDATE inbox SET last_host_ms = ? WHERE id = 1", nowMs);
    }
  }

  async handleAlarm() {
    const inbox = this.readInbox();
    if (!inbox) return;
    const nowMs = this.now();

    const expiredRow = this.adapter.sqlExec(
      "SELECT COUNT(*) AS cnt FROM deliveries WHERE expires_ms <= ?",
      nowMs,
    )[0];
    if (Number(expiredRow?.cnt ?? 0) > 0) {
      this.adapter.sqlExec("DELETE FROM deliveries WHERE expires_ms <= ?", nowMs);
    }

    const hasLiveHost = this.getAuthedSockets().length > 0;
    if (!hasLiveHost && nowMs - inbox.lastHostMs >= INBOX_IDLE_TTL_MS) {
      await this.adapter.deleteAlarm();
      await this.adapter.deleteAll();
      return;
    }

    let lastHostMs = inbox.lastHostMs;
    if (hasLiveHost && nowMs - lastHostMs >= DAY_MS) {
      lastHostMs = nowMs;
      this.adapter.sqlExec("UPDATE inbox SET last_host_ms = ? WHERE id = 1", lastHostMs);
    }

    const nextRow = this.adapter.sqlExec(
      "SELECT MIN(expires_ms) AS next_exp FROM deliveries",
    )[0];
    const nextDeliveryExp =
      nextRow?.next_exp !== null && nextRow?.next_exp !== undefined ? Number(nextRow.next_exp) : null;
    const idleExp = lastHostMs + INBOX_IDLE_TTL_MS;
    const nextAlarm = nextDeliveryExp !== null ? Math.min(nextDeliveryExp, idleExp) : idleExp;
    await this.adapter.setAlarm(Math.max(nowMs + 1000, nextAlarm));
  }
}
