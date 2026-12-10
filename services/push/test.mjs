// node --test services/push
import assert from "node:assert/strict";
import { test } from "node:test";

import service from "./src/index.js";

const token = "ab".repeat(32);
const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
const pkcs8 = Buffer.from(await crypto.subtle.exportKey("pkcs8", pair.privateKey)).toString("base64");
const env = {
  APNS_KEY: `-----BEGIN PRIVATE KEY-----\n${pkcs8}\n-----END PRIVATE KEY-----\n`,
  APNS_KEY_ID: "KEY1234567",
  APNS_TEAM_ID: "TEAM123456",
};
const payload = {
  aps: {
    alert: { title: "Logo roundness", body: "Done" },
    "thread-id": "w1@h1",
    "content-available": 1,
    badge: 99,
  },
  opens: "session",
  host: "h1",
  session: "w1",
  sealed: "c2VhbGVk",
  extra_spoofed: "dropped",
};
const expectedDelivered = {
  aps: {
    alert: { title: "Alton", body: "A session has news." },
    sound: "default",
    "thread-id": "w1@h1",
    "mutable-content": 1,
  },
  opens: "session",
  host: "h1",
  session: "w1",
  sealed: "c2VhbGVk",
};

function post(body, path = "/v1/push", method = "POST") {
  const init = method === "POST" ? { method, body: JSON.stringify(body) } : { method };
  return new Request(`https://push.test${path}`, init);
}

/** Stands in for APNs, answering every request with `status` and `reason`; returns what it was sent. */
function apns(status, reason) {
  const sent = [];
  globalThis.fetch = async (url, init) => {
    sent.push({ url, init });
    return reason ? Response.json({ reason }, { status }) : new Response(null, { status });
  };
  return sent;
}

test("a notice goes to the APNs server of its token's environment, signed with the service's key", async () => {
  const sent = apns(200);
  const answer = await service.fetch(post({ token, sandbox: true, payload, collapse: "w1@h1" }), env);
  assert.deepEqual(await answer.json(), { status: 200, gone: false });
  const [{ url, init }] = sent;
  assert.equal(url, `https://api.sandbox.push.apple.com/3/device/${token}`);
  assert.deepEqual(JSON.parse(init.body), expectedDelivered);
  assert.equal(init.headers["apns-topic"], "app.capyvibe.alton");
  assert.equal(init.headers["apns-push-type"], "alert");
  assert.equal(init.headers["apns-collapse-id"], "w1@h1");
  const [head, claims, signature] = init.headers.authorization.replace(/^bearer /, "").split(".");
  assert.deepEqual(JSON.parse(Buffer.from(head, "base64url")), { alg: "ES256", kid: "KEY1234567" });
  const issued = JSON.parse(Buffer.from(claims, "base64url"));
  assert.equal(issued.iss, "TEAM123456");
  assert.ok(Date.now() / 1000 - issued.iat < 40 * 60, "signed within the hour APNs allows");
  const signs = { name: "ECDSA", hash: "SHA-256" };
  const signedPart = new TextEncoder().encode(`${head}.${claims}`);
  assert.ok(await crypto.subtle.verify(signs, pair.publicKey, Buffer.from(signature, "base64url"), signedPart));

  const later = apns(200);
  await service.fetch(post({ token, sandbox: false, payload }), env);
  assert.equal(later[0].url, `https://api.push.apple.com/3/device/${token}`);
  assert.equal(later[0].init.headers["apns-collapse-id"], undefined);
  assert.equal(later[0].init.headers.authorization, init.headers.authorization, "one signed token per window");
});

test("a token APNs will not deliver to again is reported gone, and a passing refusal is not", async () => {
  for (const [status, reason, gone] of [
    [410, "Unregistered", true],
    [400, "BadDeviceToken", true],
    [400, "DeviceTokenNotForTopic", true],
    [429, "TooManyRequests", false],
    [403, "InvalidProviderToken", false],
  ]) {
    apns(status, reason);
    const answer = await service.fetch(post({ token, sandbox: true, payload }), env);
    assert.deepEqual(await answer.json(), { status, reason, gone }, reason);
  }
});

test("what is not a notice is refused before APNs hears of it", async () => {
  const sent = apns(200);
  const refused = [
    [post({ token: "not hex", sandbox: true, payload }), 400],
    [post({ token, payload }), 400],
    [post({ token, sandbox: true, payload: { alert: "no aps" } }), 400],
    [post({ token, sandbox: true, payload: { aps: null } }), 400],
    [post({ token, sandbox: true, payload: { aps: [] } }), 400],
    [post({ token, sandbox: true, payload: [] }), 400],
    [post({ token, sandbox: true, payload: { aps: { alert: "x".repeat(5000) } } }), 400],
    [post({ token, sandbox: true, payload: { aps: { alert: "hi", category: "app.capyvibe.alton.asks" } } }), 400],
    [post({ token, sandbox: true, payload: { aps: { alert: "hi" }, request: "r1", allow: "yes", deny: "yes" } }), 400],
    [post({ token, sandbox: true, payload: { aps: { alert: "hi" }, verified: "deadbeef" } }), 400],
    [new Request("https://push.test/v1/push", { method: "POST", body: "x".repeat(9000) }), 400],
    [post({ token, sandbox: true, payload, collapse: "c".repeat(65) }), 400],
    [post({ token, sandbox: true, payload, collapse: "bad\r\nheader" }), 400],
    [post(null), 400],
    [post({ token, sandbox: true, payload }, "/"), 404],
    [post(undefined, "/v1/push", "GET"), 405],
  ];
  for (const [request, status] of refused) {
    assert.equal((await service.fetch(request, env)).status, status);
  }
  assert.equal(sent.length, 0);
});

test("when PUSH_TOKEN is configured, requests must present a matching bearer token", async () => {
  const authed = { ...env, PUSH_TOKEN: "secret-push-token" };
  const sent = apns(200);
  assert.equal((await service.fetch(post({ token, sandbox: true, payload }), authed)).status, 401);
  const wrong = new Request("https://push.test/v1/push", {
    method: "POST",
    headers: { authorization: "Bearer wrong-token" },
    body: JSON.stringify({ token, sandbox: true, payload }),
  });
  assert.equal((await service.fetch(wrong, authed)).status, 401);
  assert.equal(sent.length, 0);
  const ok = new Request("https://push.test/v1/push", {
    method: "POST",
    headers: { authorization: "Bearer secret-push-token" },
    body: JSON.stringify({ token, sandbox: true, payload }),
  });
  assert.equal((await service.fetch(ok, authed)).status, 200);
  assert.equal(sent.length, 1);
});

test("rotating APNS_KEY with identical PEM footer mints a fresh JWT immediately", async () => {
  const pair2 = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const pkcs8_2 = Buffer.from(await crypto.subtle.exportKey("pkcs8", pair2.privateKey)).toString("base64");
  const rotatedEnv = {
    ...env,
    APNS_KEY: `-----BEGIN PRIVATE KEY-----\n${pkcs8_2}\n-----END PRIVATE KEY-----\n`,
  };
  const tokA = "cd".repeat(32);
  const tokB = "ef".repeat(32);
  const firstSent = apns(200);
  await service.fetch(post({ token: tokA, sandbox: true, payload }), env);
  const secondSent = apns(200);
  await service.fetch(post({ token: tokB, sandbox: true, payload }), rotatedEnv);
  assert.notEqual(secondSent[0].init.headers.authorization, firstSent[0].init.headers.authorization);
  const [head, claims, sig] = secondSent[0].init.headers.authorization.replace(/^bearer /, "").split(".");
  assert.ok(
    await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      pair2.publicKey,
      Buffer.from(sig, "base64url"),
      new TextEncoder().encode(`${head}.${claims}`),
    ),
  );
});
