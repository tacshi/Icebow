import assert from "node:assert/strict";
import test from "node:test";
import { createHandler, isValidReturnTo } from "./src/index.js";

const ENV = {
  STATE_SECRET: "test-state-secret-32-bytes-minimum!!",
  GOOGLE_CLIENT_ID: "g-id",
  GOOGLE_CLIENT_SECRET: "g-secret",
  NOTION_CLIENT_ID: "n-id",
  NOTION_CLIENT_SECRET: "n-secret",
  FIGMA_CLIENT_ID: "f-id",
  FIGMA_CLIENT_SECRET: "f-secret",
  CLOUDFLARE_CLIENT_ID: "cf-id",
  CLOUDFLARE_CLIENT_SECRET: "cf-secret",
};

test("isValidReturnTo accepts only loopback /oauth/callback and icebow1 scheme", () => {
  assert.equal(isValidReturnTo("http://127.0.0.1:43210/oauth/callback"), true);
  assert.equal(isValidReturnTo("icebow1://oauth/callback"), true);
  assert.equal(isValidReturnTo("https://evil.example/oauth/callback"), false);
  assert.equal(isValidReturnTo("http://127.0.0.1:0/oauth/callback"), false);
  assert.equal(isValidReturnTo("http://127.0.0.1:99999/oauth/callback"), false);
  assert.equal(isValidReturnTo("http://127.0.0.1:43210/other"), false);
  assert.equal(isValidReturnTo("http://127.0.0.1:43210/oauth/callback?x=1"), false);
  assert.equal(isValidReturnTo("http://localhost:43210/oauth/callback"), false);
});

test("GET /v1/providers lists only configured providers and requires STATE_SECRET", async () => {
  const worker = createHandler();
  const res = await worker.fetch(new Request("https://auth.icebow.dev/v1/providers"), ENV);
  assert.equal(res.status, 200);
  const body = await res.json();
  assert.deepEqual(body.providers, ["google", "notion", "figma", "cloudflare"]);

  const noSecret = await worker.fetch(new Request("https://auth.icebow.dev/v1/providers"), {
    GOOGLE_CLIENT_ID: "g-id",
  });
  assert.deepEqual((await noSecret.json()).providers, []);
});

test("start -> callback round-trips signed state and rejects tampering", async () => {
  const worker = createHandler();
  const startUrl =
    "https://auth.icebow.dev/v1/start/google?return_to=" +
    encodeURIComponent("http://127.0.0.1:51234/oauth/callback") +
    "&state=inner-state&code_challenge=chal123&code_challenge_method=S256&scope=openid%20email";
  const startRes = await worker.fetch(new Request(startUrl), ENV);
  assert.equal(startRes.status, 302);
  const loc = new URL(startRes.headers.get("location"));
  assert.equal(loc.origin + loc.pathname, "https://accounts.google.com/o/oauth2/v2/auth");
  assert.equal(loc.searchParams.get("client_id"), "g-id");
  assert.equal(loc.searchParams.get("redirect_uri"), "https://auth.icebow.dev/v1/callback/google");
  assert.equal(loc.searchParams.get("access_type"), "offline");
  const outerState = loc.searchParams.get("state");
  assert.ok(outerState && outerState !== "inner-state");

  const cbRes = await worker.fetch(
    new Request(`https://auth.icebow.dev/v1/callback/google?code=abc&state=${encodeURIComponent(outerState)}`),
    ENV,
  );
  assert.equal(cbRes.status, 302);
  assert.equal(cbRes.headers.get("location"), "http://127.0.0.1:51234/oauth/callback?state=inner-state&code=abc");

  const badSig = await worker.fetch(
    new Request(`https://auth.icebow.dev/v1/callback/google?code=abc&state=${encodeURIComponent(outerState)}x`),
    ENV,
  );
  assert.equal(badSig.status, 400);

  const wrongProvider = await worker.fetch(
    new Request(`https://auth.icebow.dev/v1/callback/notion?code=abc&state=${encodeURIComponent(outerState)}`),
    ENV,
  );
  assert.equal(wrongProvider.status, 400);
});

test("POST /v1/token injects credentials using provider-specific format and disables redirects", async () => {
  const calls = [];
  const worker = createHandler(async (url, init) => {
    calls.push({ url, init });
    return Response.json({ access_token: "tok_123", expires_in: 3600 });
  });

  const gRes = await worker.fetch(
    new Request("https://auth.icebow.dev/v1/token/google", {
      method: "POST",
      body: JSON.stringify({ grant_type: "authorization_code", code: "c1", code_verifier: "v1" }),
    }),
    ENV,
  );
  assert.equal(gRes.status, 200);
  assert.equal(calls[0].init.redirect, "manual");
  const gForm = new URLSearchParams(calls[0].init.body);
  assert.equal(gForm.get("client_id"), "g-id");
  assert.equal(gForm.get("client_secret"), "g-secret");
  assert.equal(gForm.get("redirect_uri"), "https://auth.icebow.dev/v1/callback/google");

  const nRes = await worker.fetch(
    new Request("https://auth.icebow.dev/v1/token/notion", {
      method: "POST",
      body: JSON.stringify({ grant_type: "authorization_code", code: "c2", code_verifier: "v2" }),
    }),
    ENV,
  );
  assert.equal(nRes.status, 200);
  assert.equal(calls[1].init.headers.authorization, `Basic ${btoa("n-id:n-secret")}`);
  assert.equal(calls[1].init.headers["content-type"], "application/json");
  assert.equal(calls[1].init.headers["notion-version"], "2022-06-28");
  const nBody = JSON.parse(calls[1].init.body);
  assert.equal(nBody.client_secret, undefined);

  const fRes = await worker.fetch(
    new Request("https://auth.icebow.dev/v1/token/figma", {
      method: "POST",
      body: JSON.stringify({ grant_type: "refresh_token", refresh_token: "r1" }),
    }),
    ENV,
  );
  assert.equal(fRes.status, 200);
  assert.equal(calls[2].init.headers.authorization, `Basic ${btoa("f-id:f-secret")}`);
  assert.equal(calls[2].init.headers["content-type"], "application/x-www-form-urlencoded");

  const cfRes = await worker.fetch(
    new Request("https://auth.icebow.dev/v1/token/cloudflare", {
      method: "POST",
      body: JSON.stringify({ grant_type: "authorization_code", code: "c3", code_verifier: "v3" }),
    }),
    ENV,
  );
  assert.equal(cfRes.status, 200);
  assert.equal(calls[3].url, "https://dash.cloudflare.com/oauth2/token");
  assert.equal(calls[3].init.headers.authorization, `Basic ${btoa("cf-id:cf-secret")}`);
  assert.equal(calls[3].init.headers["content-type"], "application/x-www-form-urlencoded");
});

test("AUTH_TOKEN protects /v1/providers and /v1/token when set", async () => {
  const worker = createHandler();
  const env = { ...ENV, AUTH_TOKEN: "top-secret" };
  assert.equal((await worker.fetch(new Request("https://auth.icebow.dev/v1/providers"), env)).status, 401);
  assert.equal(
    (
      await worker.fetch(
        new Request("https://auth.icebow.dev/v1/providers", { headers: { authorization: "Bearer top-secret" } }),
        env,
      )
    ).status,
    200,
  );
  assert.equal(
    (
      await worker.fetch(
        new Request("https://auth.icebow.dev/v1/token/google", {
          method: "POST",
          body: JSON.stringify({ grant_type: "refresh_token", refresh_token: "r1" }),
        }),
        env,
      )
    ).status,
    401,
  );

  for (const blank of ["", "   ", "\t\n"]) {
    const blankEnv = { ...ENV, AUTH_TOKEN: blank };
    assert.equal((await worker.fetch(new Request("https://auth.icebow.dev/v1/providers"), blankEnv)).status, 401);
    assert.equal(
      (
        await worker.fetch(
          new Request("https://auth.icebow.dev/v1/providers", { headers: { authorization: `Bearer ${blank}` } }),
          blankEnv,
        )
      ).status,
      401,
    );
  }
});

test("POST /v1/token returns 502 instead of throwing when upstream response body stalls", async () => {
  const worker = createHandler(async () => ({
    status: 200,
    async text() {
      throw new DOMException("The operation was aborted due to timeout", "TimeoutError");
    },
  }));

  const res = await worker.fetch(
    new Request("https://auth.icebow.dev/v1/token/google", {
      method: "POST",
      body: JSON.stringify({ grant_type: "authorization_code", code: "c1", code_verifier: "v1" }),
    }),
    ENV,
  );
  assert.equal(res.status, 502);
  const body = await res.json();
  assert.match(body.error, /upstream token endpoint/i);
});
