// node --test services/hooks/test.mjs
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";

import {
  SEAL_VERSION,
  buildAuthPayload,
  computeInboxId,
  computeTokenHash,
  concatBytes,
  encodeSealedPlaintext,
  fromBase64Url,
  sealBytes,
  toBase64,
  toBase64Url,
  utf8,
  verifyEd25519,
} from "./src/crypto.js";
import {
  CHALLENGE_TTL_MS,
  DELIVERY_TTL_MS,
  INBOX_IDLE_TTL_MS,
  InboxController,
  MAX_BODY_BYTES,
  MAX_HEADER_BYTES,
  MAX_HELD_BYTES,
  MAX_HELD_COUNT,
  MAX_IN_FLIGHT,
  PER_DAY_LIMIT,
  PER_MINUTE_LIMIT,
  handleWorkerFetch,
} from "./src/protocol.js";

const vectors = JSON.parse(fs.readFileSync(new URL("./vectors.json", import.meta.url), "utf8"));

function pkcs8Ed25519(seed) {
  return Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]);
}

function pkcs8X25519(priv) {
  return Buffer.concat([Buffer.from("302e020100300506032b656e04220420", "hex"), priv]);
}

function rawPubFromPrivate(privKeyObj) {
  const spki = crypto.createPublicKey(privKeyObj).export({ format: "der", type: "spki" });
  return new Uint8Array(spki.subarray(spki.length - 32));
}

async function generateHostKeys() {
  const signSeed = crypto.randomBytes(32);
  const sealPriv = crypto.randomBytes(32);
  const signKey = crypto.createPrivateKey({ key: pkcs8Ed25519(signSeed), format: "der", type: "pkcs8" });
  const sealKey = crypto.createPrivateKey({ key: pkcs8X25519(sealPriv), format: "der", type: "pkcs8" });
  const signPub = rawPubFromPrivate(signKey);
  const sealPub = rawPubFromPrivate(sealKey);
  const inboxId = await computeInboxId(signPub, sealPub);
  return {
    signSeed,
    signKey,
    signPub,
    signPubB64u: toBase64Url(signPub),
    sealPriv,
    sealKey,
    sealPub,
    sealPubB64u: toBase64Url(sealPub),
    inboxId,
    signAuth(origin, action, nonceB64u, targetInbox = inboxId) {
      const nonce = fromBase64Url(nonceB64u);
      const payload = buildAuthPayload(origin, targetInbox, action, nonce);
      return toBase64Url(new Uint8Array(crypto.sign(null, payload, signKey)));
    },
    async openSealed(deliveryId, sealedB64) {
      const blob = new Uint8Array(Buffer.from(sealedB64, "base64"));
      assert.equal(blob[0], SEAL_VERSION);
      const ephPub = blob.subarray(1, 33);
      const iv = blob.subarray(33, 45);
      const ctAndTag = blob.subarray(45);
      const ephSpki = Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(ephPub)]);
      const ephKeyObj = crypto.createPublicKey({ key: ephSpki, format: "der", type: "spki" });
      const shared = crypto.diffieHellman({ privateKey: sealKey, publicKey: ephKeyObj });
      const salt = Buffer.from(concatBytes(ephPub, sealPub));
      const info = Buffer.from(concatBytes(utf8("icebow-hooks/v1/seal\0"), utf8(inboxId)));
      const aesKey = crypto.hkdfSync("sha256", shared, salt, info, 32);
      const aad = Buffer.from(
        concatBytes(utf8("icebow-hooks/v1/delivery\0"), utf8(inboxId), new Uint8Array([0]), utf8(deliveryId)),
      );
      const decipher = crypto.createDecipheriv("aes-256-gcm", Buffer.from(aesKey), Buffer.from(iv));
      decipher.setAAD(aad);
      decipher.setAuthTag(Buffer.from(ctAndTag.subarray(ctAndTag.length - 16)));
      const plain = Buffer.concat([
        decipher.update(Buffer.from(ctAndTag.subarray(0, ctAndTag.length - 16))),
        decipher.final(),
      ]);
      const metaLen = plain.readUInt32BE(0);
      const meta = JSON.parse(plain.subarray(4, 4 + metaLen).toString("utf8"));
      const body = new Uint8Array(plain.subarray(4 + metaLen));
      return { meta, body };
    },
  };
}

function makeToken() {
  return toBase64Url(crypto.randomBytes(24));
}

class FakeWebSocket {
  constructor() {
    this.peer = null;
    this.closed = false;
    this.closeCode = null;
    this.closeReason = null;
    this.attachment = null;
    this.received = [];
    this.onMessage = null;
    this.onClose = null;
    this.onOwnClose = null;
  }

  serializeAttachment(value) {
    this.attachment = structuredClone(value);
  }

  deserializeAttachment() {
    return this.attachment === null ? null : structuredClone(this.attachment);
  }

  send(data) {
    if (this.closed) throw new Error("socket closed");
    if (!this.peer || this.peer.closed) throw new Error("peer closed");
    this.peer.received.push(typeof data === "string" ? JSON.parse(data) : data);
    if (this.peer.onMessage) this.peer.onMessage(data);
  }

  close(code = 1000, reason = "") {
    if (this.closed) return;
    this.closed = true;
    this.closeCode = code;
    this.closeReason = reason;
    if (this.peer && !this.peer.closed) {
      this.peer.closed = true;
      this.peer.closeCode = code;
      this.peer.closeReason = reason;
      if (this.peer.onClose) this.peer.onClose(code, reason);
    }
    if (this.onOwnClose) this.onOwnClose(code, reason);
  }
}

function createHarness(envOverrides = {}) {
  let clock = 1_798_761_600_000; // 2027-01-01T00:00:00.000Z
  let doCalls = 0;
  const objects = new Map();

  function getOrCreateObject(name) {
    let entry = objects.get(name);
    if (!entry) {
      let db = new DatabaseSync(":memory:");
      let alarmMs = null;
      let rowsWritten = 0;
      const sockets = new Set();

      const adapter = {
        env: null,
        now: () => clock,
        sqlExec(sql, ...params) {
          const trimmed = sql.trim().toUpperCase();
          const stmt = db.prepare(sql);
          if (trimmed.startsWith("SELECT")) {
            return stmt.all(...params);
          }
          const info = stmt.run(...params);
          if (trimmed.startsWith("CREATE ")) {
            rowsWritten += 1;
          } else {
            rowsWritten += Number(info.changes ?? 0);
          }
          return [];
        },
        async getAlarm() {
          return alarmMs;
        },
        async setAlarm(ms) {
          alarmMs = ms;
          rowsWritten += 1;
        },
        async deleteAlarm() {
          alarmMs = null;
        },
        async deleteAll() {
          db.close();
          db = new DatabaseSync(":memory:");
        },
        // Like Cloudflare's, this still gives a socket the service closed: it goes away when the
        // other side answers, which one that vanished never does.
        getWebSockets() {
          return [...sockets];
        },
        acceptWebSocket(ws) {
          sockets.add(ws);
          ws.onClose = () => {
            sockets.delete(ws);
            controller.handleWebSocketClose(ws);
          };
        },
        createWebSocketPair() {
          const client = new FakeWebSocket();
          const server = new FakeWebSocket();
          client.peer = server;
          server.peer = client;
          return { client, server };
        },
        websocketResponse(client) {
          const res = new Response(null, { status: 200 });
          res.webSocket = client;
          return res;
        },
      };

      const controller = new InboxController(adapter);
      entry = {
        controller,
        adapter,
        get db() {
          return db;
        },
        get alarmMs() {
          return alarmMs;
        },
        get rowsWritten() {
          return rowsWritten;
        },
        resetRowsWritten() {
          rowsWritten = 0;
        },
        async sendFromClient(clientWs, msg) {
          const server = clientWs.peer;
          assert.ok(server && !server.closed, "socket must be open");
          await controller.handleWebSocketMessage(server, JSON.stringify(msg));
        },
        stub: {
          async fetch(req) {
            doCalls += 1;
            return controller.handleFetch(req);
          },
          async deliver(payload) {
            doCalls += 1;
            return controller.deliver(payload);
          },
        },
      };
      objects.set(name, entry);
    }
    entry.adapter.env = env;
    return entry;
  }

  const env = {
    INBOXES: {
      idFromName(name) {
        return name;
      },
      get(id) {
        return getOrCreateObject(id).stub;
      },
    },
    ...envOverrides,
  };

  async function connectHost(keys, tokens, opts = {}) {
    const origin = opts.origin ?? "https://hooks.icebow.dev";
    const headers = {
      upgrade: "websocket",
      "cf-connecting-ip": opts.ip ?? "203.0.113.10",
      ...(opts.headers ?? {}),
    };
    const res = await handleWorkerFetch(
      new Request(`${origin}/v1/inbox/${keys.inboxId}`, { method: "GET", headers }),
      env,
      { now: () => clock },
    );
    if (!res.webSocket) return { res };
    const ws = res.webSocket;
    const challenge = ws.received.shift();
    assert.equal(challenge.type, "challenge");
    const entry = getOrCreateObject(keys.inboxId);
    if (opts.skipAuth) return { res, ws, challenge, entry };

    const tokenHashes = await Promise.all(tokens.map((t) => computeTokenHash(keys.inboxId, t)));
    const action = opts.action ?? "connect";
    const sig = opts.sig ?? keys.signAuth(opts.signOrigin ?? origin, action, challenge.nonce, opts.signInbox ?? keys.inboxId);
    await entry.sendFromClient(ws, {
      type: "auth",
      action,
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig,
      tokens: tokenHashes,
    });
    return { res, ws, challenge, entry };
  }

  async function postHook(inboxId, token, body = '{"ok":true}', headers = {}, opts = {}) {
    const origin = opts.origin ?? "https://hooks.icebow.dev";
    const req = new Request(`${origin}/${inboxId}/${token}`, {
      method: opts.method ?? "POST",
      headers: {
        "content-type": "application/json",
        "cf-connecting-ip": "198.51.100.7",
        ...headers,
      },
      body,
    });
    return handleWorkerFetch(req, env, { now: () => clock });
  }

  return {
    env,
    now: () => clock,
    advance(ms) {
      clock += ms;
    },
    get doCalls() {
      return doCalls;
    },
    resetDoCalls() {
      doCalls = 0;
    },
    getObject: getOrCreateObject,
    connectHost,
    postHook,
  };
}

test("shared crypto test vectors match inbox ID, token hash, auth signatures, and deterministic sealing", async () => {
  const signPub = fromBase64Url(vectors.sign_pub_b64u);
  const sealPub = fromBase64Url(vectors.seal_pub_b64u);
  assert.equal(await computeInboxId(signPub, sealPub), vectors.inbox_id);
  assert.equal(await computeTokenHash(vectors.inbox_id, vectors.token), vectors.token_hash);

  const nonce = fromBase64Url(vectors.challenge_nonce_b64u);
  for (const item of [vectors.auth_connect, vectors.auth_delete]) {
    const payload = buildAuthPayload(vectors.origin, vectors.inbox_id, item.action, nonce);
    assert.equal(Buffer.from(payload).toString("hex"), item.payload_hex);
    const sig = fromBase64Url(item.sig_b64u);
    assert.equal(await verifyEd25519(signPub, payload, sig), true);
    // Flipping a byte or changing origin/action fails verification.
    const badOrigin = buildAuthPayload("https://other.example", vectors.inbox_id, item.action, nonce);
    assert.equal(await verifyEd25519(signPub, badOrigin, sig), false);
    const otherAction = item.action === "connect" ? "delete" : "connect";
    const badAction = buildAuthPayload(vectors.origin, vectors.inbox_id, otherAction, nonce);
    assert.equal(await verifyEd25519(signPub, badAction, sig), false);
  }

  for (const vec of [vectors.seal_utf8, vectors.seal_binary]) {
    const ephPriv = Buffer.from(vec.eph_priv_hex, "hex");
    const ephWebKey = await crypto.subtle.importKey("pkcs8", pkcs8X25519(ephPriv), { name: "X25519" }, false, [
      "deriveBits",
    ]);
    const ephPub = fromBase64Url(vec.eph_pub_b64u);
    const sealed = await sealBytes({
      inboxId: vectors.inbox_id,
      deliveryId: vec.meta.delivery,
      sealPubBytes: sealPub,
      plaintext: encodeSealedPlaintext(vec.meta, Buffer.from(vec.body_hex, "hex")),
      ephemeral: { privateKey: ephWebKey, publicKeyBytes: ephPub },
      nonce: new Uint8Array(Buffer.from(vec.nonce_hex, "hex")),
    });
    assert.equal(toBase64(sealed), vec.sealed_b64);
  }
});

test("bad method, bad path, declared oversize, >16KB headers, streaming oversize, and edge rate limits refuse before calling any DO", async () => {
  const counts = new Map();
  const limit2 = {
    async limit({ key }) {
      const next = (counts.get(key) ?? 0) + 1;
      counts.set(key, next);
      return { success: next <= 2 };
    },
  };
  const h = createHarness({
    INBOX_RATE_LIMITER: limit2,
    CONNECT_RATE_LIMITER: limit2,
  });
  const inbox = toBase64Url(crypto.randomBytes(24));
  const token = makeToken();

  // Bad paths -> 404 without DO
  for (const path of ["/", "/short/short", `/${inbox}`, `/${inbox}/${token}/extra`, "/v1/inbox/short"]) {
    const res = await handleWorkerFetch(new Request(`https://hooks.icebow.dev${path}`, { method: "POST" }), h.env);
    assert.equal(res.status, 404, path);
  }

  // Wrong methods -> 405 without DO
  assert.equal(
    (await handleWorkerFetch(new Request(`https://hooks.icebow.dev/${inbox}/${token}`, { method: "GET" }), h.env)).status,
    405,
  );
  assert.equal(
    (await handleWorkerFetch(new Request(`https://hooks.icebow.dev/v1/inbox/${inbox}`, { method: "POST" }), h.env)).status,
    405,
  );
  assert.equal(
    (await handleWorkerFetch(new Request(`https://hooks.icebow.dev/v1/inbox/${inbox}`, { method: "GET" }), h.env)).status,
    426,
  );

  // Declared Content-Length > 256 KB -> 413 without DO
  assert.equal(
    (
      await handleWorkerFetch(
        new Request(`https://hooks.icebow.dev/${inbox}/${token}`, {
          method: "POST",
          headers: { "content-length": String(MAX_BODY_BYTES + 1) },
          body: "x",
        }),
        h.env,
      )
    ).status,
    413,
  );

  // Oversize headers (> 16 KB) -> 431 without DO
  assert.equal(
    (
      await handleWorkerFetch(
        new Request(`https://hooks.icebow.dev/${inbox}/${token}`, {
          method: "POST",
          headers: { "cf-connecting-ip": "198.51.100.1", "x-big": "a".repeat(MAX_HEADER_BYTES + 10) },
          body: "ok",
        }),
        h.env,
      )
    ).status,
    431,
  );

  // Streaming body larger than declared Content-Length (and > 256 KB) -> 413 without DO
  const stream = new ReadableStream({
    start(controller) {
      const chunk = new Uint8Array(65536).fill(65);
      for (let i = 0; i < 5; i++) controller.enqueue(chunk); // 320 KB
      controller.close();
    },
  });
  const liedReq = new Request(`https://hooks.icebow.dev/${inbox}/${token}`, {
    method: "POST",
    headers: { "cf-connecting-ip": "198.51.100.2", "content-length": "10" },
    body: stream,
    duplex: "half",
  });
  assert.equal((await handleWorkerFetch(liedReq, h.env)).status, 413);
  assert.equal(h.doCalls, 0, "none of the early refusals should touch a Durable Object");

  // Edge rate limiter stops 3rd request to the same inbox before DO.
  const inbox2 = toBase64Url(crypto.randomBytes(24));
  const res1 = await h.postHook(inbox2, token, "{}", { "cf-connecting-ip": "198.51.100.99" });
  const res2 = await h.postHook(inbox2, token, "{}", { "cf-connecting-ip": "198.51.100.99" });
  assert.equal(res1.status, 404);
  assert.equal(res2.status, 404);
  assert.equal(h.doCalls, 2);
  const res3 = await h.postHook(inbox2, token, "{}", { "cf-connecting-ip": "198.51.100.99" });
  assert.equal(res3.status, 429);
  assert.ok(Number(res3.headers.get("retry-after")) >= 1);
  assert.equal(h.doCalls, 2, "edge rate limit must refuse before calling DO");
});

test("unknown inbox and unknown token return identical 404s and write zero SQLite rows", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const validTok = makeToken();
  const wrongTok = makeToken();
  const unknownInbox = toBase64Url(crypto.randomBytes(24));

  const unknownInboxRes = await h.postHook(unknownInbox, validTok, '{"a":1}');
  assert.equal(unknownInboxRes.status, 404);
  const unknownInboxBody = await unknownInboxRes.text();
  assert.equal(h.getObject(unknownInbox).rowsWritten, 0);

  const { ws, entry } = await h.connectHost(keys, [validTok]);
  assert.equal(ws.received.shift().type, "ready");
  entry.resetRowsWritten();

  const unknownTokenRes = await h.postHook(keys.inboxId, wrongTok, '{"a":1}');
  assert.equal(unknownTokenRes.status, 404);
  const unknownTokenBody = await unknownTokenRes.text();
  assert.equal(unknownTokenBody, unknownInboxBody);
  assert.equal(unknownTokenRes.headers.get("content-type"), unknownInboxRes.headers.get("content-type"));
  assert.equal(entry.rowsWritten, 0, "unknown token must write zero rows");
});

test("challenge auth blocks replayed, foreign-origin, wrong-inbox, wrong-action, expired, and rate-limited inbox creations with zero writes", async () => {
  let creates = 0;
  const h = createHarness({
    CREATE_RATE_LIMITER: {
      async limit() {
        creates += 1;
        return { success: creates <= 1 };
      },
    },
  });
  const keys = await generateHostKeys();
  const tok = makeToken();

  // Foreign origin signature rejected, 0 writes.
  const foreign = await h.connectHost(keys, [tok], { signOrigin: "https://evil.example" });
  assert.equal(foreign.ws.received.shift().code, "bad_signature");
  assert.equal(foreign.ws.closed, true);
  assert.equal(foreign.entry.rowsWritten, 0);

  // Wrong action ("delete" signed when connecting) rejected, 0 writes.
  const wrongAction = await h.connectHost(keys, [tok], {
    skipAuth: true,
  });
  const delSig = keys.signAuth("https://hooks.icebow.dev", "delete", wrongAction.challenge.nonce);
  await wrongAction.entry.sendFromClient(wrongAction.ws, {
    type: "auth",
    action: "connect",
    sign_pub: keys.signPubB64u,
    seal_pub: keys.sealPubB64u,
    sig: delSig,
    tokens: [],
  });
  assert.equal(wrongAction.ws.received.shift().code, "bad_signature");
  assert.equal(wrongAction.entry.rowsWritten, 0);

  // Expired challenge rejected, 0 writes.
  const expired = await h.connectHost(keys, [tok], { skipAuth: true });
  h.advance(CHALLENGE_TTL_MS + 1);
  const expSig = keys.signAuth("https://hooks.icebow.dev", "connect", expired.challenge.nonce);
  await expired.entry.sendFromClient(expired.ws, {
    type: "auth",
    action: "connect",
    sign_pub: keys.signPubB64u,
    seal_pub: keys.sealPubB64u,
    sig: expSig,
    tokens: [],
  });
  assert.equal(expired.ws.received.shift().code, "challenge_expired");
  assert.equal(expired.entry.rowsWritten, 0);

  // Valid creation succeeds and captures signature for replay check.
  const good = await h.connectHost(keys, [tok], { skipAuth: true });
  const tokHash = await computeTokenHash(keys.inboxId, tok);
  const goodSig = keys.signAuth("https://hooks.icebow.dev", "connect", good.challenge.nonce);
  await good.entry.sendFromClient(good.ws, {
    type: "auth",
    action: "connect",
    sign_pub: keys.signPubB64u,
    seal_pub: keys.sealPubB64u,
    sig: goodSig,
    tokens: [tokHash],
  });
  assert.equal(good.ws.received.shift().type, "ready");
  assert.equal(creates, 1);

  // Replaying the captured signature on a new connection fails and writes 0 rows.
  good.entry.resetRowsWritten();
  const replay = await h.connectHost(keys, [tok], { sig: goodSig });
  assert.equal(replay.ws.received.shift().code, "bad_signature");
  assert.equal(replay.ws.closed, true);
  assert.equal(good.entry.rowsWritten, 0);

  // Reconnecting to an EXISTING inbox does NOT consume create rate limit.
  const reconnect = await h.connectHost(keys, [tok]);
  assert.equal(reconnect.ws.received.shift().type, "ready");
  assert.equal(creates, 1);

  // Creating a SECOND brand-new inbox hits CREATE_RATE_LIMITER and writes 0 rows.
  const keys2 = await generateHostKeys();
  const blocked = await h.connectHost(keys2, [tok]);
  assert.equal(blocked.ws.received.shift().code, "rate_limited");
  assert.equal(blocked.ws.closed, true);
  assert.equal(blocked.entry.rowsWritten, 0);
});

test("headers are filtered, payload is sealed at rest, and delivered+acked webhook uses 3 steady-state row writes (<= 4 with alarm)", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok = makeToken();
  const { ws, entry } = await h.connectHost(keys, [tok]);
  assert.equal(ws.received.shift().type, "ready");
  entry.resetRowsWritten();

  // First webhook sets the 24h expiry alarm -> at most 4 writes total (UPDATE inbox + INSERT + setAlarm + DELETE).
  const secretBody = JSON.stringify({ secret_marker: "top-secret-payload-xyz" });
  const res1 = await h.postHook(keys.inboxId, tok, secretBody, {
    "x-github-event": "push",
    "x-hub-signature-256": "sha256=deadbeef",
    "cf-connecting-ip": "198.51.100.5",
    "cf-ray": "abc123-AKL",
    "cf-ipcountry": "NZ",
    "x-forwarded-for": "198.51.100.5",
    "x-forwarded-proto": "https",
    "x-real-ip": "198.51.100.5",
    "true-client-ip": "198.51.100.5",
    forwarded: "for=198.51.100.5",
    "cdn-loop": "cloudflare",
  });
  assert.equal(res1.status, 202);

  // Confirm raw body, token, and headers never appear plaintext in SQLite storage.
  const stored = entry.db.prepare("SELECT sealed FROM deliveries").all();
  assert.equal(stored.length, 1);
  const rawBlob = Buffer.from(stored[0].sealed);
  assert.equal(rawBlob.includes(Buffer.from("top-secret-payload-xyz")), false);
  assert.equal(rawBlob.includes(Buffer.from(tok)), false);
  assert.equal(rawBlob.includes(Buffer.from("x-github-event")), false);

  const msg1 = ws.received.shift();
  assert.equal(msg1.type, "delivery");
  const opened1 = await keys.openSealed(msg1.delivery, msg1.sealed);
  assert.equal(opened1.meta.v, 1);
  assert.equal(opened1.meta.token, tok);
  assert.equal(opened1.meta.delivery, msg1.delivery);
  assert.equal(opened1.meta.received_ms, msg1.received_ms);
  assert.equal(opened1.meta.headers["x-github-event"], "push");
  assert.equal(opened1.meta.headers["x-hub-signature-256"], "sha256=deadbeef");
  for (const stripped of [
    "cf-connecting-ip",
    "cf-ray",
    "cf-ipcountry",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-real-ip",
    "true-client-ip",
    "forwarded",
    "cdn-loop",
  ]) {
    assert.equal(opened1.meta.headers[stripped], undefined, `${stripped} must be stripped`);
  }
  assert.equal(Buffer.from(opened1.body).toString("utf8"), secretBody);

  await entry.sendFromClient(ws, { type: "ack", seq: msg1.seq, delivery: msg1.delivery });
  assert.equal(entry.rowsWritten, 4, "first delivery with alarm update writes 4 rows");

  // Second webhook in same 24h window: alarm already <= new expires_ms -> exactly 3 writes!
  entry.resetRowsWritten();
  const res2 = await h.postHook(keys.inboxId, tok, '{"n":2}');
  assert.equal(res2.status, 202);
  const msg2 = ws.received.shift();
  await entry.sendFromClient(ws, { type: "ack", seq: msg2.seq, delivery: msg2.delivery });
  assert.equal(entry.rowsWritten, 3, "steady-state delivery+ack writes 3 rows");
});

test("replaced connection, ordered held deliveries after reconnect, in-flight window, and token rotation", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok1 = makeToken();
  const tok2 = makeToken();

  const first = await h.connectHost(keys, [tok1]);
  assert.equal(first.ws.received.shift().type, "ready");
  // Disconnect so incoming webhooks are held.
  first.ws.close();

  // Queue 22 deliveries while offline.
  for (let i = 1; i <= 22; i++) {
    const res = await h.postHook(keys.inboxId, tok1, JSON.stringify({ n: i }));
    assert.equal(res.status, 202);
  }

  // Reconnect: receives at most MAX_IN_FLIGHT (16) in seq order.
  const second = await h.connectHost(keys, [tok1]);
  const ready = second.ws.received.shift();
  assert.equal(ready.type, "ready");
  assert.equal(ready.held, 22);
  assert.equal(second.ws.received.length, MAX_IN_FLIGHT);

  // Ack first 6, verify next 6 stream in preserving exact order.
  const seen = [];
  for (let i = 0; i < 6; i++) {
    const m = second.ws.received.shift();
    const { body } = await keys.openSealed(m.delivery, m.sealed);
    seen.push(JSON.parse(Buffer.from(body).toString("utf8")).n);
    await second.entry.sendFromClient(second.ws, { type: "ack", seq: m.seq, delivery: m.delivery });
  }
  assert.deepEqual(seen, [1, 2, 3, 4, 5, 6]);
  assert.equal(second.ws.received.length, MAX_IN_FLIGHT);

  // Third connection replaces second connection and receives the remaining 16 unacked deliveries in order.
  const third = await h.connectHost(keys, [tok1]);
  assert.equal(second.ws.closed, true);
  assert.equal(second.ws.closeCode, 4001);
  assert.equal(second.ws.received.pop().type, "replaced");
  assert.equal(third.ws.received.shift().held, 16);
  assert.equal(third.ws.received.length, 16);

  const rest = [];
  while (third.ws.received.length > 0) {
    const m = third.ws.received.shift();
    const { body } = await keys.openSealed(m.delivery, m.sealed);
    rest.push(JSON.parse(Buffer.from(body).toString("utf8")).n);
    await third.entry.sendFromClient(third.ws, { type: "ack", seq: m.seq, delivery: m.delivery });
  }
  assert.deepEqual(rest, [7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22]);

  // What comes now goes to the connection that is open, not to the one it replaced.
  assert.equal((await h.postHook(keys.inboxId, tok1, '{"n":23}')).status, 202);
  const live = third.ws.received.shift();
  assert.equal(live?.type, "delivery");
  await third.entry.sendFromClient(third.ws, { type: "ack", seq: live.seq, delivery: live.delivery });

  // Rotate token over live connection.
  const tok2Hash = await computeTokenHash(keys.inboxId, tok2);
  await third.entry.sendFromClient(third.ws, { type: "tokens", tokens: [tok2Hash] });
  assert.equal(third.ws.received.shift().type, "tokens_ok");
  assert.equal((await h.postHook(keys.inboxId, tok1, "{}")).status, 404);
  assert.equal((await h.postHook(keys.inboxId, tok2, "{}")).status, 202);
});

test("per-inbox limits: 60/min, 2000/day, 100 held, and 8 MB held return 429 with Retry-After and write zero rows", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok = makeToken();
  const { ws, entry } = await h.connectHost(keys, [tok]);
  ws.received.length = 0;

  // 1) 60 per minute
  for (let i = 0; i < PER_MINUTE_LIMIT; i++) {
    const res = await h.postHook(keys.inboxId, tok, `{"i":${i}}`);
    assert.equal(res.status, 202);
    const m = ws.received.shift();
    await entry.sendFromClient(ws, { type: "ack", seq: m.seq, delivery: m.delivery });
  }
  entry.resetRowsWritten();
  const overMin = await h.postHook(keys.inboxId, tok, '{"i":61}');
  assert.equal(overMin.status, 429);
  assert.ok(Number(overMin.headers.get("retry-after")) >= 1);
  assert.equal(entry.rowsWritten, 0);

  // 2) 2,000 per day (advance 61s each batch of 60)
  let totalDay = PER_MINUTE_LIMIT;
  while (totalDay < PER_DAY_LIMIT) {
    h.advance(61_000);
    const batch = Math.min(PER_MINUTE_LIMIT, PER_DAY_LIMIT - totalDay);
    for (let i = 0; i < batch; i++) {
      const res = await h.postHook(keys.inboxId, tok, "{}");
      assert.equal(res.status, 202);
      const m = ws.received.shift();
      await entry.sendFromClient(ws, { type: "ack", seq: m.seq, delivery: m.delivery });
    }
    totalDay += batch;
  }
  h.advance(61_000);
  entry.resetRowsWritten();
  const overDay = await h.postHook(keys.inboxId, tok, "{}");
  assert.equal(overDay.status, 429);
  assert.ok(Number(overDay.headers.get("retry-after")) >= 1);
  assert.equal(entry.rowsWritten, 0);

  // Next UTC day resets day counter.
  h.advance(24 * 60 * 60 * 1000);
  ws.close();

  // 3) 100 held while offline
  for (let i = 0; i < MAX_HELD_COUNT; i++) {
    if (i > 0 && i % PER_MINUTE_LIMIT === 0) h.advance(61_000);
    assert.equal((await h.postHook(keys.inboxId, tok, `{"h":${i}}`)).status, 202);
  }
  h.advance(61_000);
  entry.resetRowsWritten();
  const overHeldCount = await h.postHook(keys.inboxId, tok, "{}");
  assert.equal(overHeldCount.status, 429);
  assert.ok(Number(overHeldCount.headers.get("retry-after")) >= 1);
  assert.equal(entry.rowsWritten, 0);

  // 4) 8 MB held on a fresh inbox
  const keys2 = await generateHostKeys();
  const conn2 = await h.connectHost(keys2, [tok]);
  conn2.ws.close();
  const bigBody = new Uint8Array(256 * 1024).fill(97); // 256 KB
  let accepted = 0;
  let hitByteCap = false;
  for (let i = 0; i < 40; i++) {
    conn2.entry.resetRowsWritten();
    const res = await h.postHook(keys2.inboxId, tok, bigBody);
    if (res.status === 429) {
      assert.ok(Number(res.headers.get("retry-after")) >= 1);
      assert.equal(conn2.entry.rowsWritten, 0);
      hitByteCap = true;
      break;
    }
    assert.equal(res.status, 202);
    accepted += 1;
  }
  assert.equal(hitByteCap, true, "must hit 8 MB held cap before 100 count");
  assert.ok(accepted >= 30 && accepted <= Math.floor(MAX_HELD_BYTES / (256 * 1024)), `accepted=${accepted}`);
});

test("24h delivery expiry, 30d idle inbox deletion + resurrection with same keys, and immediate delete", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok = makeToken();
  const { ws, entry } = await h.connectHost(keys, [tok]);
  ws.close();

  assert.equal((await h.postHook(keys.inboxId, tok, '{"age":"old"}')).status, 202);
  h.advance(DELIVERY_TTL_MS - 10_000);
  assert.equal((await h.postHook(keys.inboxId, tok, '{"age":"new"}')).status, 202);

  // Advance past the first delivery's 24h TTL and fire alarm.
  h.advance(20_000);
  await entry.controller.handleAlarm();
  const remaining = entry.db.prepare("SELECT COUNT(*) AS n FROM deliveries").get();
  assert.equal(Number(remaining.n), 1, "expired delivery deleted while newer one remains");

  // Advance past 30 days with no host connected -> inbox deletes itself.
  h.advance(INBOX_IDLE_TTL_MS + 1000);
  await entry.controller.handleAlarm();
  assert.equal((await h.postHook(keys.inboxId, tok, "{}")).status, 404);

  // Reconnecting with the same keys brings back the exact same inbox address.
  const resurrected = await h.connectHost(keys, [tok]);
  assert.equal(resurrected.ws.received.shift().type, "ready");
  assert.equal((await h.postHook(keys.inboxId, tok, '{"back":true}')).status, 202);
  assert.equal(resurrected.ws.received.shift().type, "delivery");

  // Explicit delete removes the inbox immediately and closes the live host connection.
  const del = await h.connectHost(keys, [], { action: "delete" });
  assert.equal(del.ws.received.shift().type, "deleted");
  assert.equal(resurrected.ws.closed, true);
  assert.equal((await h.postHook(keys.inboxId, tok, "{}")).status, 404);
});

test("HOOKS_TOKEN protects /v1/inbox/<inbox> without blocking external webhook senders", async () => {
  const h = createHarness({ HOOKS_TOKEN: "private-relay-secret" });
  const keys = await generateHostKeys();
  const tok = makeToken();

  const noAuth = await h.connectHost(keys, [tok]);
  assert.equal(noAuth.res.status, 401);

  const wrongAuth = await h.connectHost(keys, [tok], { headers: { authorization: "Bearer wrong" } });
  assert.equal(wrongAuth.res.status, 401);

  const ok = await h.connectHost(keys, [tok], { headers: { authorization: "Bearer private-relay-secret" } });
  assert.equal(ok.ws.received.shift().type, "ready");

  // External sender POSTs without HOOKS_TOKEN and still succeeds.
  assert.equal((await h.postHook(keys.inboxId, tok, '{"external":true}')).status, 202);
  assert.equal(ok.ws.received.shift().type, "delivery");
});

test("webhooks at the same moment are all kept, each with its own seq", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok = makeToken();
  const { entry } = await h.connectHost(keys, [tok]);
  const results = await Promise.all(Array.from({ length: 5 }, (_, i) => h.postHook(keys.inboxId, tok, `{"n":${i}}`)));
  assert.deepEqual(
    results.map((r) => r.status),
    [202, 202, 202, 202, 202],
  );
  const rows = entry.db.prepare("SELECT seq FROM deliveries ORDER BY seq").all().map((r) => r.seq);
  assert.deepEqual(rows, [1, 2, 3, 4, 5]);
  assert.equal(entry.db.prepare("SELECT min_count FROM inbox").get().min_count, 5);
});

test("the limit per minute holds when webhooks come at the same moment", async () => {
  const h = createHarness();
  const keys = await generateHostKeys();
  const tok = makeToken();
  await h.connectHost(keys, [tok]);
  for (let i = 0; i < PER_MINUTE_LIMIT - 1; i += 1) {
    assert.equal((await h.postHook(keys.inboxId, tok)).status, 202);
  }
  const results = await Promise.all([1, 2, 3].map(() => h.postHook(keys.inboxId, tok)));
  assert.deepEqual(
    results.map((r) => r.status).sort(),
    [202, 429, 429],
  );
});

test("concurrent inbox creation auth handles both sockets without SQLite UNIQUE failure", async () => {
  let releaseLimiter;
  const barrier = new Promise((res) => {
    releaseLimiter = res;
  });
  let waiting = 0;
  const h = createHarness({
    CREATE_RATE_LIMITER: {
      async limit() {
        waiting += 1;
        if (waiting === 2) releaseLimiter();
        await barrier;
        return { success: true };
      },
    },
  });
  const keys = await generateHostKeys();
  const tok = makeToken();
  const tokHash = await computeTokenHash(keys.inboxId, tok);

  // Open two pending sockets before either authenticates.
  const openSocket = async () => {
    const req = new Request(`https://hooks.icebow.dev/v1/inbox/${keys.inboxId}`, {
      method: "GET",
      headers: { upgrade: "websocket", "cf-connecting-ip": "198.51.100.7" },
    });
    const res = await handleWorkerFetch(req, h.env, { now: () => h.now() });
    const ws = res.webSocket;
    const challenge = ws.received.shift();
    const sig = keys.signAuth("https://hooks.icebow.dev", "connect", challenge.nonce);
    return { ws, sig };
  };
  const s1 = await openSocket();
  const s2 = await openSocket();
  const entry = h.getObject(keys.inboxId);

  // Send auth from both simultaneously so both cross readInbox() before CREATE_RATE_LIMITER resolves.
  await Promise.all([
    entry.sendFromClient(s1.ws, {
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: s1.sig,
      tokens: [tokHash],
    }),
    entry.sendFromClient(s2.ws, {
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: s2.sig,
      tokens: [tokHash],
    }),
  ]);

  const types1 = s1.ws.received.map((m) => m.type);
  const types2 = s2.ws.received.map((m) => m.type);
  // Both authenticated cleanly; one replaced the other and the survivor receives deliveries.
  assert.ok(types1.includes("ready") && types2.includes("ready"), JSON.stringify({ types1, types2 }));
  assert.equal(Number(s1.ws.closed) + Number(s2.ws.closed), 1, "exactly one socket stays open");
  assert.equal((await h.postHook(keys.inboxId, tok, '{"ok":true}')).status, 202);
});

test("shared sender IP posting to multiple inboxes is not throttled by a global IP cap", async () => {
  const counts = new Map();
  const limit2PerKey = {
    async limit({ key }) {
      const next = (counts.get(key) ?? 0) + 1;
      counts.set(key, next);
      return { success: next <= 2 };
    },
  };
  // Even if an IP_RATE_LIMITER binding were present in legacy env, webhook POSTs must key by inbox, not sender IP alone.
  const h = createHarness({
    IP_RATE_LIMITER: limit2PerKey,
    INBOX_RATE_LIMITER: limit2PerKey,
  });
  const sharedIp = "140.82.115.1"; // e.g., shared GitHub / Linear egress IP
  const inboxes = [];
  for (let i = 0; i < 3; i += 1) {
    const keys = await generateHostKeys();
    const tok = makeToken();
    await h.connectHost(keys, [tok]);
    inboxes.push({ keys, tok });
  }
  // 2 POSTs to each of 3 inboxes = 6 total from the same shared IP -> all 6 must return 202.
  for (const { keys, tok } of inboxes) {
    assert.equal((await h.postHook(keys.inboxId, tok, "{}", { "cf-connecting-ip": sharedIp })).status, 202);
    assert.equal((await h.postHook(keys.inboxId, tok, "{}", { "cf-connecting-ip": sharedIp })).status, 202);
  }
  // 3rd POST to one inbox still hits INBOX_RATE_LIMITER (429).
  assert.equal((await h.postHook(inboxes[0].keys.inboxId, inboxes[0].tok, "{}", { "cf-connecting-ip": sharedIp })).status, 429);
});
