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

test("opens: rex is preserved in the sanitized outgoing APNs payload", async () => {
  const rexTok = "11".repeat(32);
  const sent = apns(200);
  const rexPayload = {
    aps: { alert: { title: "Rex", body: "Ready" } },
    opens: "rex",
    host: "h1",
    sealed: "c2VhbGVk",
  };
  const req = new Request("https://push.test/v1/push", {
    method: "POST",
    headers: { "cf-connecting-ip": "198.51.100.10" },
    body: JSON.stringify({ token: rexTok, sandbox: true, payload: rexPayload }),
  });
  const res = await service.fetch(req, env);
  assert.equal(res.status, 200);
  assert.equal(JSON.parse(sent[0].init.body).opens, "rex");
});

test("403 JWT invalidation only clears matching provider-token failures without clobbering newer JWTs", async () => {
  const tok1 = "21".repeat(32);
  const tok2 = "22".repeat(32);
  const ipHeaders = { "cf-connecting-ip": "198.51.100.20" };

  // Seed a cached token for `env`.
  const seeded = apns(200);
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok1, sandbox: true, payload }),
    }),
    env,
  );
  const initialAuth = seeded[0].init.headers.authorization;

  // Non-provider-token 403 reason must not invalidate the cached JWT.
  apns(403, "BadCertificateEnvironment");
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok1, sandbox: true, payload }),
    }),
    env,
  );
  const afterNonToken403 = apns(200);
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok1, sandbox: true, payload }),
    }),
    env,
  );
  assert.equal(afterNonToken403[0].init.headers.authorization, initialAuth);

  // Concurrent stale 403 returning after a newer token was minted must not clobber the newer token.
  const pairNew = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const pkcs8New = Buffer.from(await crypto.subtle.exportKey("pkcs8", pairNew.privateKey)).toString("base64");
  const newerEnv = {
    ...env,
    APNS_KEY_ID: "KEY9999999",
    APNS_KEY: `-----BEGIN PRIVATE KEY-----\n${pkcs8New}\n-----END PRIVATE KEY-----\n`,
  };

  let releaseStale403;
  const stale403Gate = new Promise((resolve) => {
    releaseStale403 = resolve;
  });
  let firstCall = true;
  const observedAuths = [];
  globalThis.fetch = async (_url, init) => {
    observedAuths.push(init.headers.authorization);
    if (firstCall) {
      firstCall = false;
      await stale403Gate;
      return Response.json({ reason: "ExpiredProviderToken" }, { status: 403 });
    }
    return new Response(null, { status: 200 });
  };

  const stalePromise = service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok1, sandbox: true, payload }),
    }),
    env,
  );
  // Wait a microtask so stalePromise enters fetch() with initialAuth, then mint newerEnv's JWT.
  await new Promise((r) => setTimeout(r, 10));
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok2, sandbox: true, payload }),
    }),
    newerEnv,
  );
  const newerAuth = observedAuths[1];
  assert.notEqual(newerAuth, initialAuth);

  // Let the stale 403 complete; it must NOT clear `newerAuth`.
  releaseStale403();
  const staleRes = await stalePromise;
  assert.deepEqual(await staleRes.json(), { status: 403, reason: "ExpiredProviderToken", gone: false });

  const afterRace = apns(200);
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tok2, sandbox: true, payload }),
    }),
    newerEnv,
  );
  assert.equal(afterRace[0].init.headers.authorization, newerAuth);
});

test("empty or whitespace PUSH_TOKEN fails closed and trimmed bearer tokens validate safely", async () => {
  const tokAuth = "33".repeat(32);
  const sent = apns(200);
  for (const blank of ["", "   ", "\t\n "]) {
    const blankEnv = { ...env, PUSH_TOKEN: blank };
    const unauth = await service.fetch(post({ token: tokAuth, sandbox: true, payload }), blankEnv);
    assert.equal(unauth.status, 401);
    const spaceBearer = new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { authorization: `Bearer ${blank}` },
      body: JSON.stringify({ token: tokAuth, sandbox: true, payload }),
    });
    assert.equal((await service.fetch(spaceBearer, blankEnv)).status, 401);
  }
  assert.equal(sent.length, 0);

  const paddedEnv = { ...env, PUSH_TOKEN: "  padded-secret-token\n" };
  const okReq = new Request("https://push.test/v1/push", {
    method: "POST",
    headers: {
      authorization: "Bearer   padded-secret-token  ",
      "cf-connecting-ip": "198.51.100.30",
    },
    body: JSON.stringify({ token: tokAuth, sandbox: true, payload }),
  });
  assert.equal((await service.fetch(okReq, paddedEnv)).status, 200);
  assert.equal(sent.length, 1);
});

test("outgoing 4096-byte APNs cap and sealed base64 format are enforced before APNs delivery", async () => {
  const tokCap = "44".repeat(32);
  const sent = apns(200);

  // Incoming JSON is ~4023 bytes (< 4096), but sanitized outgoing JSON adds alert/sound/mutable-content (> 4096).
  const sneakyOversize = { aps: {}, sealed: "A".repeat(4000) };
  assert.ok(new TextEncoder().encode(JSON.stringify(sneakyOversize)).length <= 4096);
  const overRes = await service.fetch(post({ token: tokCap, sandbox: true, payload: sneakyOversize }), env);
  assert.equal(overRes.status, 400);

  // Malformed or empty `sealed` values are rejected.
  for (const badSealed of ["", "not-base64!", "abc", 123]) {
    const res = await service.fetch(
      post({ token: tokCap, sandbox: true, payload: { aps: {}, sealed: badSealed } }),
      env,
    );
    assert.equal(res.status, 400);
  }
  assert.equal(sent.length, 0);
});

test("RATE_LIMITER enforces separate per-IP and per-token keys", async () => {
  apns(200);
  const counts = new Map();
  const limitedEnv = {
    ...env,
    RATE_LIMITER: {
      async limit({ key }) {
        const next = (counts.get(key) ?? 0) + 1;
        counts.set(key, next);
        return { success: next <= 2 };
      },
    },
  };

  // Same IP rotating random tokens still trips `ip:...` on the 3rd call.
  for (let i = 1; i <= 3; i++) {
    const randTok = i.toString(16).padStart(2, "0").repeat(32);
    const res = await service.fetch(
      new Request("https://push.test/v1/push", {
        method: "POST",
        headers: { "cf-connecting-ip": "198.51.100.40" },
        body: JSON.stringify({ token: randTok, sandbox: true, payload }),
      }),
      limitedEnv,
    );
    assert.equal(res.status, i <= 2 ? 200 : 429);
  }

  // Distinct IPs targeting the same device token still trip `tok:...` on the 3rd call.
  const sharedTok = "55".repeat(32);
  for (let i = 1; i <= 3; i++) {
    const res = await service.fetch(
      new Request("https://push.test/v1/push", {
        method: "POST",
        headers: { "cf-connecting-ip": `198.51.100.${50 + i}` },
        body: JSON.stringify({ token: sharedTok, sandbox: true, payload }),
      }),
      limitedEnv,
    );
    assert.equal(res.status, i <= 2 ? 200 : 429);
  }
});
