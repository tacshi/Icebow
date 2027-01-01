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
    alert: { title: "Icebow", body: "A session has news." },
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
  assert.equal(init.headers["apns-topic"], "dev.icebow.app");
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
    [post({ token, sandbox: true, payload: { aps: { alert: "hi", category: "dev.icebow.app.asks" } } }), 400],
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

test("opens: rex and app are preserved while unknown opens targets are stripped in APNs and FCM", async () => {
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

  const appPayload = {
    aps: { alert: { title: "Linear", body: "Assigned" } },
    opens: "app",
    host: "h1",
    sealed: "c2VhbGVk",
  };
  const appRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.10" },
      body: JSON.stringify({ token: rexTok, sandbox: true, payload: appPayload }),
    }),
    env,
  );
  assert.equal(appRes.status, 200);
  assert.equal(JSON.parse(sent[1].init.body).opens, "app");

  const unknownPayload = {
    aps: { alert: { title: "Future", body: "Hi" } },
    opens: "future_target",
    host: "h1",
    sealed: "c2VhbGVk",
  };
  const unknownRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.10" },
      body: JSON.stringify({ token: rexTok, sandbox: true, payload: unknownPayload }),
    }),
    env,
  );
  assert.equal(unknownRes.status, 200);
  assert.equal(JSON.parse(sent[2].init.body).opens, undefined);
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

test("FCM notices mint a Google OAuth2 RS256 access token, sanitize data, and report dead tokens gone", async () => {
  const rsa = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const rsaPkcs8 = Buffer.from(await crypto.subtle.exportKey("pkcs8", rsa.privateKey)).toString("base64");
  const fcmEnv = {
    ...env,
    FCM_SERVICE_ACCOUNT: JSON.stringify({
      project_id: "icebow-android-test",
      client_email: "firebase-adminsdk@icebow-android-test.iam.gserviceaccount.com",
      private_key: `-----BEGIN PRIVATE KEY-----\n${rsaPkcs8}\n-----END PRIVATE KEY-----\n`,
    }),
  };
  const fcmToken = `cAbCdEf1234567890_-:APA91b${"xY9_z-0".repeat(16)}`;
  const fcmPayload = {
    opens: "session",
    host: "h1",
    session: "w7",
    thread: "w7@h1",
    sealed: "c2VhbGVk",
    spoofed: "dropped",
  };

  let oauthCalls = 0;
  const fcmCalls = [];
  let nextFcmResponse = { status: 200, body: { name: "projects/icebow-android-test/messages/1" } };
  globalThis.fetch = async (url, init) => {
    if (url === "https://oauth2.googleapis.com/token") {
      oauthCalls += 1;
      const params = new URLSearchParams(init.body);
      assert.equal(params.get("grant_type"), "urn:ietf:params:oauth:grant-type:jwt-bearer");
      const [head, claims, sig] = params.get("assertion").split(".");
      assert.deepEqual(JSON.parse(Buffer.from(head, "base64url")), { alg: "RS256", typ: "JWT" });
      const claimObj = JSON.parse(Buffer.from(claims, "base64url"));
      assert.equal(claimObj.iss, "firebase-adminsdk@icebow-android-test.iam.gserviceaccount.com");
      assert.equal(claimObj.scope, "https://www.googleapis.com/auth/firebase.messaging");
      assert.ok(
        await crypto.subtle.verify(
          { name: "RSASSA-PKCS1-v1_5" },
          rsa.publicKey,
          Buffer.from(sig, "base64url"),
          new TextEncoder().encode(`${head}.${claims}`),
        ),
      );
      return Response.json({ access_token: `ya29.test-token-${oauthCalls}`, expires_in: 3600 });
    }
    fcmCalls.push({ url, init });
    return Response.json(nextFcmResponse.body, { status: nextFcmResponse.status });
  };

  // Without FCM_SERVICE_ACCOUNT configured, FCM returns 503 while APNs stays unaffected.
  const unconfigured = await service.fetch(
    post({ kind: "fcm", token: fcmToken, payload: fcmPayload, collapse: "w7@h1" }),
    env,
  );
  assert.equal(unconfigured.status, 503);

  // Valid FCM send exchanges OAuth2 token once and sends sanitized data-only HIGH-priority message.
  const res1 = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload, collapse: "w7@h1" }),
    }),
    fcmEnv,
  );
  assert.deepEqual(await res1.json(), { status: 200, gone: false });
  assert.equal(oauthCalls, 1);
  assert.equal(fcmCalls[0].url, "https://fcm.googleapis.com/v1/projects/icebow-android-test/messages:send");
  assert.equal(fcmCalls[0].init.headers.authorization, "Bearer ya29.test-token-1");
  assert.deepEqual(JSON.parse(fcmCalls[0].init.body), {
    message: {
      token: fcmToken,
      data: { opens: "session", host: "h1", session: "w7", thread: "w7@h1", sealed: "c2VhbGVk", collapse: "w7@h1" },
      android: { priority: "HIGH", collapse_key: "w7@h1" },
    },
  });

  // Second FCM send reuses cached OAuth2 access token and reports UNREGISTERED as gone.
  nextFcmResponse = {
    status: 404,
    body: {
      error: {
        code: 404,
        status: "NOT_FOUND",
        message: "Requested entity was not found.",
        details: [{ "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", errorCode: "UNREGISTERED" }],
      },
    },
  };
  const res2 = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.equal(oauthCalls, 1, "reuses cached OAuth2 access token");
  assert.deepEqual(await res2.json(), { status: 404, reason: "UNREGISTERED", gone: true });

  // 401 from FCM invalidates cached OAuth2 access token so the next request mints a fresh one.
  nextFcmResponse = { status: 401, body: { error: { code: 401, status: "UNAUTHENTICATED" } } };
  const res3 = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.deepEqual(await res3.json(), { status: 401, reason: "UNAUTHENTICATED", gone: false });

  nextFcmResponse = { status: 200, body: { name: "projects/icebow-android-test/messages/2" } };
  const res4 = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.equal(oauthCalls, 2, "refreshes OAuth2 access token after 401");
  assert.deepEqual(await res4.json(), { status: 200, gone: false });

  // FCM preserves opens: "app" for plugin notices without a session, and drops unknown targets.
  const opaqueCollapse = "a".repeat(64);
  const fcmAppRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({
        kind: "fcm",
        token: fcmToken,
        payload: { opens: "app", host: "h1", sealed: "c2VhbGVk" },
        collapse: opaqueCollapse,
      }),
    }),
    fcmEnv,
  );
  assert.equal(fcmAppRes.status, 200);
  assert.deepEqual(JSON.parse(fcmCalls.at(-1).init.body).message.data, {
    opens: "app",
    host: "h1",
    sealed: "c2VhbGVk",
    collapse: opaqueCollapse,
  });

  const fcmUnknownRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.80" },
      body: JSON.stringify({
        kind: "fcm",
        token: fcmToken,
        payload: { opens: "future_target", host: "h1", sealed: "c2VhbGVk" },
      }),
    }),
    fcmEnv,
  );
  assert.equal(fcmUnknownRes.status, 200);
  assert.equal(JSON.parse(fcmCalls.at(-1).init.body).message.data.opens, undefined);

  // Unsealed interactive actions and bad FCM tokens are rejected before calling FCM.
  for (const bad of [
    { kind: "fcm", token: "short", payload: fcmPayload },
    { kind: "fcm", token: fcmToken, payload: { ...fcmPayload, request: "r1", allow: "yes", deny: "no" } },
    { kind: "fcm", token: fcmToken, payload: { ...fcmPayload, sealed: "not-base64!" } },
    { kind: "unknown", token: fcmToken, payload: fcmPayload },
  ]) {
    assert.equal((await service.fetch(post(bad), fcmEnv)).status, 400);
  }
});

test("unsealed APNs and FCM payloads strip routing targets and still set mutable-content", async () => {
  const unsealedTok = "77".repeat(32);
  const sent = apns(200);
  const unsealedPayload = {
    aps: { alert: { title: "Spoof", body: "Click" }, "thread-id": "w1@h1" },
    opens: "session",
    host: "h1",
    session: "w1",
  };
  const res = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: { "cf-connecting-ip": "198.51.100.90" },
      body: JSON.stringify({ token: unsealedTok, sandbox: true, payload: unsealedPayload }),
    }),
    env,
  );
  assert.equal(res.status, 200);
  assert.deepEqual(JSON.parse(sent[0].init.body), {
    aps: {
      alert: { title: "Icebow", body: "A session has news." },
      sound: "default",
      "mutable-content": 1,
    },
  });
});

test("B10: APNs 403 ExpiredProviderToken clears cached JWT, mints a fresh one, and resends once", async () => {
  const tokRetry = "88".repeat(32);
  const ipHeaders = { "cf-connecting-ip": "198.51.100.91" };

  // Seed a cached APNs JWT for `env`.
  const seeded = apns(200);
  await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tokRetry, sandbox: true, payload }),
    }),
    env,
  );
  const staleAuth = seeded[0].init.headers.authorization;

  // First APNs attempt returns 403 ExpiredProviderToken; retry with fresh JWT succeeds (200).
  const attempts = [];
  globalThis.fetch = async (url, init) => {
    attempts.push({ url, auth: init.headers.authorization });
    if (attempts.length === 1) {
      return Response.json({ reason: "ExpiredProviderToken" }, { status: 403 });
    }
    return new Response(null, { status: 200 });
  };

  const res = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tokRetry, sandbox: true, payload }),
    }),
    env,
  );
  assert.equal(res.status, 200);
  assert.deepEqual(await res.json(), { status: 200, gone: false });
  assert.equal(attempts.length, 2, "must resend once after ExpiredProviderToken");
  assert.equal(attempts[0].auth, staleAuth);
  assert.notEqual(attempts[1].auth, staleAuth, "retry must use a freshly signed JWT");

  // If the retry ALSO returns 403 ExpiredProviderToken, stop after one retry and keep {status, reason, gone}.
  const persistentAttempts = [];
  globalThis.fetch = async (_url, init) => {
    persistentAttempts.push(init.headers.authorization);
    return Response.json({ reason: "ExpiredProviderToken" }, { status: 403 });
  };
  const persistentRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ token: tokRetry, sandbox: true, payload }),
    }),
    env,
  );
  assert.equal(persistentAttempts.length, 2, "must retry at most once");
  assert.deepEqual(await persistentRes.json(), { status: 403, reason: "ExpiredProviderToken", gone: false });
});

test("B10: FCM 401 expired access token clears cache, mints a fresh OAuth2 token, and resends once", async () => {
  const rsa = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const rsaPkcs8 = Buffer.from(await crypto.subtle.exportKey("pkcs8", rsa.privateKey)).toString("base64");
  const fcmEnv = {
    ...env,
    FCM_SERVICE_ACCOUNT: JSON.stringify({
      project_id: "icebow-fcm-retry-test",
      client_email: "retry-test@icebow-fcm-retry-test.iam.gserviceaccount.com",
      private_key: `-----BEGIN PRIVATE KEY-----\n${rsaPkcs8}\n-----END PRIVATE KEY-----\n`,
    }),
  };
  const fcmToken = `cRetryToken1234567890_-:APA91b${"aB1_c-2".repeat(16)}`;
  const fcmPayload = { opens: "session", host: "h1", session: "w9", sealed: "c2VhbGVk" };
  const ipHeaders = { "cf-connecting-ip": "198.51.100.92" };

  let oauthCount = 0;
  const fcmAuths = [];
  globalThis.fetch = async (url, init) => {
    if (url === "https://oauth2.googleapis.com/token") {
      oauthCount += 1;
      return Response.json({ access_token: `ya29.retry-${oauthCount}`, expires_in: 3600 });
    }
    fcmAuths.push(init.headers.authorization);
    // First call succeeds to seed cache; second call gets 401; third (retry) succeeds!
    if (fcmAuths.length === 2) {
      return Response.json({ error: { code: 401, status: "UNAUTHENTICATED" } }, { status: 401 });
    }
    return Response.json({ name: `projects/icebow-fcm-retry-test/messages/${fcmAuths.length}` }, { status: 200 });
  };

  // Seed cache with ya29.retry-1.
  const seedRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.deepEqual(await seedRes.json(), { status: 200, gone: false });
  assert.equal(oauthCount, 1);

  // Next send hits 401 with ya29.retry-1, refreshes to ya29.retry-2, and succeeds on the same request.
  const retryRes = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.deepEqual(await retryRes.json(), { status: 200, gone: false });
  assert.equal(oauthCount, 2);
  assert.deepEqual(fcmAuths, ["Bearer ya29.retry-1", "Bearer ya29.retry-1", "Bearer ya29.retry-2"]);
});

test("B10 concurrent: second APNs 403 / FCM 401 arriving while refresh mint is inflight also retries and succeeds", async () => {
  // Part A: Concurrent FCM 401s while OAuth2 token exchange is inflight.
  const rsa = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const rsaPkcs8 = Buffer.from(await crypto.subtle.exportKey("pkcs8", rsa.privateKey)).toString("base64");
  const fcmEnv = {
    ...env,
    FCM_SERVICE_ACCOUNT: JSON.stringify({
      project_id: "icebow-fcm-concurrent-test",
      client_email: "concurrent@icebow-fcm-concurrent-test.iam.gserviceaccount.com",
      private_key: `-----BEGIN PRIVATE KEY-----\n${rsaPkcs8}\n-----END PRIVATE KEY-----\n`,
    }),
  };
  const fcmToken = `cConcToken1234567890_-:APA91b${"zY9_x-8".repeat(16)}`;
  const fcmPayload = { opens: "session", host: "h1", session: "w10", sealed: "c2VhbGVk" };
  const ipHeaders = { "cf-connecting-ip": "198.51.100.93" };

  let oauthCount = 0;
  let releaseSecondOauth;
  const secondOauthGate = new Promise((r) => {
    releaseSecondOauth = r;
  });
  let secondOauthStarted;
  const secondOauthStartedPromise = new Promise((r) => {
    secondOauthStarted = r;
  });
  let releaseSecondFcm401;
  const secondFcm401Gate = new Promise((r) => {
    releaseSecondFcm401 = r;
  });
  let fcmSendCount = 0;

  globalThis.fetch = async (url, init) => {
    if (url === "https://oauth2.googleapis.com/token") {
      oauthCount += 1;
      if (oauthCount === 2) {
        secondOauthStarted();
        await secondOauthGate;
      }
      return Response.json({ access_token: `ya29.conc-${oauthCount}`, expires_in: 3600 });
    }
    fcmSendCount += 1;
    // Call 1 seeds cache with ya29.conc-1.
    if (fcmSendCount === 1) {
      return Response.json({ name: "projects/icebow-fcm-concurrent-test/messages/1" }, { status: 200 });
    }
    // Calls 2 & 3 are concurrent requests using expired ya29.conc-1:
    // Request A returns 401 immediately (starts inflight OAuth #2); Request B returns 401 while OAuth #2 is inflight.
    if (init.headers.authorization === "Bearer ya29.conc-1") {
      if (fcmSendCount === 3) {
        await secondFcm401Gate;
      }
      return Response.json({ error: { code: 401, status: "UNAUTHENTICATED" } }, { status: 401 });
    }
    return Response.json({ name: `projects/icebow-fcm-concurrent-test/messages/${fcmSendCount}` }, { status: 200 });
  };

  // Seed cache.
  const seedFcm = await service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  assert.deepEqual(await seedFcm.json(), { status: 200, gone: false });

  // Launch concurrent A and B with the same cached token.
  const fcmReqA = service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  const fcmReqB = service.fetch(
    new Request("https://push.test/v1/push", {
      method: "POST",
      headers: ipHeaders,
      body: JSON.stringify({ kind: "fcm", token: fcmToken, payload: fcmPayload }),
    }),
    fcmEnv,
  );
  await secondOauthStartedPromise;
  // Let B observe 401 while A's OAuth refresh is inflight (`fcmSigned.token === ""`).
  releaseSecondFcm401();
  await new Promise((r) => setTimeout(r, 15));
  releaseSecondOauth();

  const [resA, resB] = await Promise.all([fcmReqA, fcmReqB]);
  assert.deepEqual(await resA.json(), { status: 200, gone: false });
  assert.deepEqual(await resB.json(), { status: 200, gone: false }, "concurrent FCM 401 during inflight mint must retry");
  assert.equal(oauthCount, 2, "must share single inflight OAuth refresh");

  // Part B: Concurrent APNs 403 ExpiredProviderToken while ECDSA signing mint is inflight.
  const apnsTok = "99".repeat(32);
  const origSign = crypto.subtle.sign.bind(crypto.subtle);
  let apnsSignCalls = 0;
  let releaseSecondSign;
  const secondSignGate = new Promise((r) => {
    releaseSecondSign = r;
  });
  let secondSignStarted;
  const secondSignStartedPromise = new Promise((r) => {
    secondSignStarted = r;
  });
  let releaseSecondApns403;
  const secondApns403Gate = new Promise((r) => {
    releaseSecondApns403 = r;
  });
  let seededAuth = "";
  let apnsCalls = 0;

  crypto.subtle.sign = async (...args) => {
    apnsSignCalls += 1;
    if (apnsSignCalls === 2) {
      secondSignStarted();
      await secondSignGate;
    }
    return origSign(...args);
  };

  try {
    const freshPair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
    const freshPkcs8 = Buffer.from(await crypto.subtle.exportKey("pkcs8", freshPair.privateKey)).toString("base64");
    const concEnv = {
      APNS_KEY: `-----BEGIN PRIVATE KEY-----\n${freshPkcs8}\n-----END PRIVATE KEY-----\n`,
      APNS_KEY_ID: "KEYCONC123",
      APNS_TEAM_ID: "TEAMCONC12",
    };

    globalThis.fetch = async (_url, init) => {
      apnsCalls += 1;
      if (apnsCalls === 1) {
        seededAuth = init.headers.authorization;
        return new Response(null, { status: 200 });
      }
      if (init.headers.authorization === seededAuth) {
        if (apnsCalls === 3) {
          await secondApns403Gate;
        }
        return Response.json({ reason: "ExpiredProviderToken" }, { status: 403 });
      }
      return new Response(null, { status: 200 });
    };

    // Seed cache.
    const seedApns = await service.fetch(
      new Request("https://push.test/v1/push", {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({ token: apnsTok, sandbox: true, payload }),
      }),
      concEnv,
    );
    assert.deepEqual(await seedApns.json(), { status: 200, gone: false });

    const apnsReqA = service.fetch(
      new Request("https://push.test/v1/push", {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({ token: apnsTok, sandbox: true, payload }),
      }),
      concEnv,
    );
    const apnsReqB = service.fetch(
      new Request("https://push.test/v1/push", {
        method: "POST",
        headers: ipHeaders,
        body: JSON.stringify({ token: apnsTok, sandbox: true, payload }),
      }),
      concEnv,
    );
    await secondSignStartedPromise;
    releaseSecondApns403();
    await new Promise((r) => setTimeout(r, 15));
    releaseSecondSign();

    const [apnsResA, apnsResB] = await Promise.all([apnsReqA, apnsReqB]);
    assert.deepEqual(await apnsResA.json(), { status: 200, gone: false });
    assert.deepEqual(
      await apnsResB.json(),
      { status: 200, gone: false },
      "concurrent APNs 403 during inflight mint must retry",
    );
    assert.equal(apnsSignCalls, 2, "must share single inflight APNs JWT mint");
  } finally {
    crypto.subtle.sign = origSign;
  }
});
