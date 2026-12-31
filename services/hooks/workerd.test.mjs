// node --test services/hooks/workerd.test.mjs
// Exercises the real Cloudflare Worker + SQLite Durable Object inside workerd (via Miniflare).
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { Miniflare } from "miniflare";

import {
  SEAL_VERSION,
  buildAuthPayload,
  computeInboxId,
  computeTokenHash,
  concatBytes,
  fromBase64Url,
  toBase64Url,
  utf8,
} from "./src/crypto.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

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
    signPub,
    signPubB64u: toBase64Url(signPub),
    sealPub,
    sealPubB64u: toBase64Url(sealPub),
    inboxId,
    signAuth(origin, action, nonceB64u) {
      const payload = buildAuthPayload(origin, inboxId, action, fromBase64Url(nonceB64u));
      return toBase64Url(new Uint8Array(crypto.sign(null, payload, signKey)));
    },
    openSealed(deliveryId, sealedB64) {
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

function connectWs(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    const queue = [];
    const waiters = [];
    let closedInfo = null;
    const closeWaiters = [];

    ws.addEventListener("message", (event) => {
      const parsed = JSON.parse(typeof event.data === "string" ? event.data : Buffer.from(event.data).toString("utf8"));
      if (waiters.length > 0) {
        waiters.shift()(parsed);
      } else {
        queue.push(parsed);
      }
    });
    ws.addEventListener("close", (event) => {
      closedInfo = { code: event.code, reason: event.reason };
      while (closeWaiters.length > 0) closeWaiters.shift()(closedInfo);
    });
    ws.addEventListener("error", (err) => reject(err));
    ws.addEventListener("open", () => {
      resolve({
        ws,
        send(obj) {
          ws.send(JSON.stringify(obj));
        },
        nextMessage(timeoutMs = 5000) {
          if (queue.length > 0) return Promise.resolve(queue.shift());
          return new Promise((res, rej) => {
            const timer = setTimeout(() => rej(new Error("timed out waiting for WS message")), timeoutMs);
            waiters.push((msg) => {
              clearTimeout(timer);
              res(msg);
            });
          });
        },
        waitClose(label = "ws", timeoutMs = 5000) {
          if (closedInfo) return Promise.resolve(closedInfo);
          return new Promise((res, rej) => {
            const timer = setTimeout(() => rej(new Error(`timed out waiting for WS close (${label})`)), timeoutMs);
            closeWaiters.push((info) => {
              clearTimeout(timer);
              res(info);
            });
          });
        },
        close() {
          ws.close();
        },
      });
    });
  });
}

function sendRawChunkedOversize(port, pathStr, bodyBytes) {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, "127.0.0.1");
    let response = "";
    sock.on("data", (chunk) => {
      response += chunk.toString("latin1");
    });
    sock.on("end", () => resolve(response));
    sock.on("error", (err) => {
      if (response.startsWith("HTTP/")) resolve(response);
      else reject(err);
    });
    sock.on("connect", () => {
      const hexLen = bodyBytes.length.toString(16);
      sock.write(
        `POST ${pathStr} HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n`,
      );
      sock.write(`${hexLen}\r\n`);
      sock.write(bodyBytes);
      sock.write("\r\n0\r\n\r\n");
    });
  });
}

test("real workerd runs SQLite Durable Object hibernation, sealing, limits, reconnect, replacement, streaming oversize, and delete", async () => {
  const srcDir = path.join(__dirname, "src");
  const mf = new Miniflare({
    host: "127.0.0.1",
    port: 0,
    enableDevRegistry: false,
    workers: [
      {
        config: {
          name: "icebow-hooks",
          compatibilityDate: "2026-11-25",
          exports: {
            Inbox: { type: "durable-object", storage: "sqlite" },
          },
          env: {
            INBOXES: { type: "durable-object", worker: "icebow-hooks", exportName: "Inbox" },
            INBOX_RATE_LIMITER: { type: "rate-limit", namespace: "1004", simple: { limit: 60, period: 60 } },
            CONNECT_RATE_LIMITER: { type: "rate-limit", namespace: "1005", simple: { limit: 30, period: 60 } },
            CREATE_RATE_LIMITER: { type: "rate-limit", namespace: "1006", simple: { limit: 10, period: 60 } },
          },
          manifest: {
            mainModule: "index.js",
            modules: {
              "index.js": { type: "esm", contents: fs.readFileSync(path.join(srcDir, "index.js"), "utf8") },
              "protocol.js": { type: "esm", contents: fs.readFileSync(path.join(srcDir, "protocol.js"), "utf8") },
              "crypto.js": { type: "esm", contents: fs.readFileSync(path.join(srcDir, "crypto.js"), "utf8") },
            },
          },
        },
      },
    ],
  });

  try {
    const baseUrl = (await mf.ready).toString().replace(/\/$/, "");
    const parsedUrl = new URL(baseUrl);
    const wsBase = baseUrl.replace(/^http/, "ws");
    const keys = await generateHostKeys();
    const token = makeToken();
    const wrongToken = makeToken();
    const tokenHash = await computeTokenHash(keys.inboxId, token);

    // Unknown inbox returns 404.
    const unknownRes = await fetch(`${baseUrl}/${keys.inboxId}/${token}`, { method: "POST", body: "{}" });
    assert.equal(unknownRes.status, 404);
    const unknownText = await unknownRes.text();

    // Connect and authenticate host over real WebSocket (hibernation API).
    const conn1 = await connectWs(`${wsBase}/v1/inbox/${keys.inboxId}`);
    const ch1 = await conn1.nextMessage();
    assert.equal(ch1.type, "challenge");
    assert.equal(ch1.origin, baseUrl);
    const sig1 = keys.signAuth(ch1.origin, "connect", ch1.nonce);
    conn1.send({
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: sig1,
      tokens: [tokenHash],
    });
    const ready1 = await conn1.nextMessage();
    assert.equal(ready1.type, "ready");
    assert.equal(ready1.held, 0);

    // Unknown token returns identical 404.
    const badTokRes = await fetch(`${baseUrl}/${keys.inboxId}/${wrongToken}`, { method: "POST", body: "{}" });
    assert.equal(badTokRes.status, 404);
    assert.equal(await badTokRes.text(), unknownText);

    // Replayed signature on a fresh WS fails cleanly.
    const replay = await connectWs(`${wsBase}/v1/inbox/${keys.inboxId}`);
    await replay.nextMessage();
    replay.send({
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: sig1,
      tokens: [tokenHash],
    });
    const replayErr = await replay.nextMessage();
    assert.equal(replayErr.code, "bad_signature");
    await replay.waitClose("replay");

    // Deliver a live webhook, verify stripped headers + sealed open + ack.
    const bodyText = JSON.stringify({ event: "issue.create", id: 7 });
    const post1 = await fetch(`${baseUrl}/${keys.inboxId}/${token}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "linear-signature": "abcdef0123456789",
        "x-forwarded-for": "203.0.113.9",
        "x-real-ip": "203.0.113.9",
      },
      body: bodyText,
    });
    assert.equal(post1.status, 202);
    const deliv1 = await conn1.nextMessage();
    assert.equal(deliv1.type, "delivery");
    const opened1 = keys.openSealed(deliv1.delivery, deliv1.sealed);
    assert.equal(opened1.meta.token, token);
    assert.equal(opened1.meta.headers["linear-signature"], "abcdef0123456789");
    assert.equal(opened1.meta.headers["x-forwarded-for"], undefined);
    assert.equal(opened1.meta.headers["x-real-ip"], undefined);
    assert.equal(Buffer.from(opened1.body).toString("utf8"), bodyText);
    conn1.send({ type: "ack", seq: deliv1.seq, delivery: deliv1.delivery });

    // Chunked streaming body > 256 KB (no Content-Length) is rejected with 413.
    const oversizeRaw = await sendRawChunkedOversize(
      Number(parsedUrl.port),
      `/${keys.inboxId}/${token}`,
      Buffer.alloc(256 * 1024 + 64, 0x41),
    );
    assert.match(oversizeRaw, /^HTTP\/1\.1 413 /);

    // Disconnect host, queue two webhooks while offline, then reconnect and verify ordered delivery.
    conn1.close();
    await conn1.waitClose("conn1");

    assert.equal((await fetch(`${baseUrl}/${keys.inboxId}/${token}`, { method: "POST", body: "first" })).status, 202);
    assert.equal((await fetch(`${baseUrl}/${keys.inboxId}/${token}`, { method: "POST", body: "second" })).status, 202);

    const conn2 = await connectWs(`${wsBase}/v1/inbox/${keys.inboxId}`);
    const ch2 = await conn2.nextMessage();
    conn2.send({
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: keys.signAuth(ch2.origin, "connect", ch2.nonce),
      tokens: [tokenHash],
    });
    const ready2 = await conn2.nextMessage();
    assert.equal(ready2.type, "ready");
    assert.equal(ready2.held, 2);

    const dA = await conn2.nextMessage();
    const dB = await conn2.nextMessage();
    assert.equal(Buffer.from(keys.openSealed(dA.delivery, dA.sealed).body).toString("utf8"), "first");
    assert.equal(Buffer.from(keys.openSealed(dB.delivery, dB.sealed).body).toString("utf8"), "second");
    conn2.send({ type: "ack", seq: dA.seq, delivery: dA.delivery });

    // A third connection replaces conn2 and receives the still-unacked second delivery.
    const conn3 = await connectWs(`${wsBase}/v1/inbox/${keys.inboxId}`);
    const ch3 = await conn3.nextMessage();
    conn3.send({
      type: "auth",
      action: "connect",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: keys.signAuth(ch3.origin, "connect", ch3.nonce),
      tokens: [tokenHash],
    });
    const replacedMsg = await conn2.nextMessage();
    assert.equal(replacedMsg.type, "replaced");
    const close2 = await conn2.waitClose("conn2");
    assert.equal(close2.code, 4001);

    const ready3 = await conn3.nextMessage();
    assert.equal(ready3.held, 1);
    const dBRetry = await conn3.nextMessage();
    assert.equal(Buffer.from(keys.openSealed(dBRetry.delivery, dBRetry.sealed).body).toString("utf8"), "second");
    conn3.send({ type: "ack", seq: dBRetry.seq, delivery: dBRetry.delivery });

    // Delete inbox immediately over authenticated delete handshake.
    const delConn = await connectWs(`${wsBase}/v1/inbox/${keys.inboxId}`);
    const chDel = await delConn.nextMessage();
    delConn.send({
      type: "auth",
      action: "delete",
      sign_pub: keys.signPubB64u,
      seal_pub: keys.sealPubB64u,
      sig: keys.signAuth(chDel.origin, "delete", chDel.nonce),
    });
    assert.equal((await delConn.nextMessage()).type, "deleted");
    await delConn.waitClose("delConn");
    await conn3.waitClose("conn3");

    assert.equal((await fetch(`${baseUrl}/${keys.inboxId}/${token}`, { method: "POST", body: "{}" })).status, 404);

    // Real workerd 60/min rate limit returns 429 with Retry-After.
    const keys2 = await generateHostKeys();
    const tok2 = makeToken();
    const tok2Hash = await computeTokenHash(keys2.inboxId, tok2);
    const connBurst = await connectWs(`${wsBase}/v1/inbox/${keys2.inboxId}`);
    const chBurst = await connBurst.nextMessage();
    connBurst.send({
      type: "auth",
      action: "connect",
      sign_pub: keys2.signPubB64u,
      seal_pub: keys2.sealPubB64u,
      sig: keys2.signAuth(chBurst.origin, "connect", chBurst.nonce),
      tokens: [tok2Hash],
    });
    assert.equal((await connBurst.nextMessage()).type, "ready");
    let got429 = false;
    for (let i = 0; i < 65; i++) {
      const r = await fetch(`${baseUrl}/${keys2.inboxId}/${tok2}`, { method: "POST", body: `{"i":${i}}` });
      if (r.status === 429) {
        assert.ok(Number(r.headers.get("retry-after")) >= 1);
        got429 = true;
        break;
      }
      assert.equal(r.status, 202);
      const d = await connBurst.nextMessage();
      connBurst.send({ type: "ack", seq: d.seq, delivery: d.delivery });
    }
    assert.equal(got429, true, "real workerd must enforce 60/min limit with 429 + Retry-After");
    connBurst.close();
    await connBurst.waitClose("connBurst");
  } finally {
    await mf.dispose();
  }
});
