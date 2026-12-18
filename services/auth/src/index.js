// Icebow's stateless OAuth 2.0 PKCE broker (https://auth.icebow.dev).
//
// Keeps confidential OAuth client secrets out of Icebow binaries and provides a single fixed
// HTTPS callback URL per provider while bouncing authorization codes straight back to the caller's
// local loopback listener (`http://127.0.0.1:<port>/oauth/callback`) or mobile app scheme
// (`icebow1://oauth/callback`). Tokens are never stored or logged.
//
// Routes:
//   GET  /v1/providers              -> {"providers": [...]} (configured providers when STATE_SECRET is set)
//   GET  /v1/start/:provider        -> 302 to upstream authorize URL with HMAC-signed outer state
//   GET  /v1/callback/:provider     -> 302 to validated caller return_to with original state + code/error
//   POST /v1/token/:provider        -> exchanges authorization_code or refresh_token with upstream

const MAX_BODY = 8192;
const STATE_TTL_MS = 10 * 60 * 1000;
const MOBILE_CALLBACK = "icebow1://oauth/callback";
const LOOPBACK_RE = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})\/oauth\/callback$/;

export const PROVIDERS = Object.freeze({
  google: {
    envPrefix: "GOOGLE",
    authorizeUrl: "https://accounts.google.com/o/oauth2/v2/auth",
    tokenUrl: "https://oauth2.googleapis.com/token",
    tokenAuth: "form",
    extraAuthorize: [
      ["access_type", "offline"],
      ["prompt", "consent"],
    ],
  },
  microsoft: {
    envPrefix: "MICROSOFT",
    authorizeUrl: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    tokenUrl: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    tokenAuth: "form",
    extraAuthorize: [],
  },
  gitlab: {
    envPrefix: "GITLAB",
    authorizeUrl: "https://gitlab.com/oauth/authorize",
    tokenUrl: "https://gitlab.com/oauth/token",
    tokenAuth: "form",
    extraAuthorize: [],
  },
  bitbucket: {
    envPrefix: "BITBUCKET",
    authorizeUrl: "https://bitbucket.org/site/oauth2/authorize",
    tokenUrl: "https://bitbucket.org/site/oauth2/access_token",
    tokenAuth: "form",
    extraAuthorize: [],
  },
  codeberg: {
    envPrefix: "CODEBERG",
    authorizeUrl: "https://codeberg.org/login/oauth/authorize",
    tokenUrl: "https://codeberg.org/login/oauth/access_token",
    tokenAuth: "form",
    extraAuthorize: [],
  },
  linear: {
    envPrefix: "LINEAR",
    authorizeUrl: "https://linear.app/oauth/authorize",
    tokenUrl: "https://api.linear.app/oauth/token",
    tokenAuth: "form",
    extraAuthorize: [["prompt", "consent"]],
  },
  slack: {
    envPrefix: "SLACK",
    authorizeUrl: "https://slack.com/oauth/v2/authorize",
    tokenUrl: "https://slack.com/api/oauth.v2.access",
    tokenAuth: "form",
    extraAuthorize: [],
  },
  notion: {
    envPrefix: "NOTION",
    authorizeUrl: "https://api.notion.com/v1/oauth/authorize",
    tokenUrl: "https://api.notion.com/v1/oauth/token",
    tokenAuth: "basic_json",
    extraAuthorize: [["owner", "user"]],
  },
  atlassian: {
    envPrefix: "ATLASSIAN",
    authorizeUrl: "https://auth.atlassian.com/authorize",
    tokenUrl: "https://auth.atlassian.com/oauth/token",
    tokenAuth: "form",
    extraAuthorize: [
      ["audience", "api.atlassian.com"],
      ["prompt", "consent"],
    ],
  },
  figma: {
    envPrefix: "FIGMA",
    authorizeUrl: "https://www.figma.com/oauth",
    tokenUrl: "https://api.figma.com/v1/oauth/token",
    tokenAuth: "basic_form",
    extraAuthorize: [],
  },
});

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function nonEmpty(value) {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : "";
}

function providerCreds(env, provider) {
  const clientId = nonEmpty(env?.[`${provider.envPrefix}_CLIENT_ID`]);
  if (!clientId) return null;
  const clientSecret = nonEmpty(env?.[`${provider.envPrefix}_CLIENT_SECRET`]);
  return { clientId, clientSecret };
}

export function isValidReturnTo(raw) {
  if (typeof raw !== "string" || raw.length > 256) return false;
  if (raw.toLowerCase() === MOBILE_CALLBACK) return true;
  const match = LOOPBACK_RE.exec(raw);
  if (!match) return false;
  const port = Number(match[1]);
  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

function b64urlEncode(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function b64urlDecode(str) {
  if (typeof str !== "string" || !/^[A-Za-z0-9_-]+$/.test(str)) return null;
  const padded = str.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (str.length % 4)) % 4);
  try {
    const bin = atob(padded);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

async function hmacKey(secret) {
  return crypto.subtle.importKey("raw", encoder.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, [
    "sign",
    "verify",
  ]);
}

async function signState(secret, payload) {
  const body = b64urlEncode(encoder.encode(JSON.stringify(payload)));
  const key = await hmacKey(secret);
  const sig = new Uint8Array(await crypto.subtle.sign("HMAC", key, encoder.encode(body)));
  return `${body}.${b64urlEncode(sig)}`;
}

async function verifyState(secret, token) {
  if (typeof token !== "string") return null;
  const dot = token.indexOf(".");
  if (dot <= 0 || dot !== token.lastIndexOf(".")) return null;
  const body = token.slice(0, dot);
  const sig = b64urlDecode(token.slice(dot + 1));
  if (!sig) return null;
  const key = await hmacKey(secret);
  const ok = await crypto.subtle.verify("HMAC", key, sig, encoder.encode(body));
  if (!ok) return null;
  const bytes = b64urlDecode(body);
  if (!bytes) return null;
  try {
    return JSON.parse(decoder.decode(bytes));
  } catch {
    return null;
  }
}

function constantTimeEqual(a, b) {
  const ab = encoder.encode(a);
  const bb = encoder.encode(b);
  if (ab.length !== bb.length) return false;
  let diff = 0;
  for (let i = 0; i < ab.length; i += 1) diff |= ab[i] ^ bb[i];
  return diff === 0;
}

function authorized(request, expected) {
  const header = request.headers.get("authorization") || "";
  if (!header.toLowerCase().startsWith("bearer ")) return false;
  return constantTimeEqual(header.slice(7).trim(), expected);
}

async function checkRateLimit(request, env) {
  if (!env?.RATE_LIMITER?.limit) return true;
  const key = request.headers.get("cf-connecting-ip") || "unknown";
  const { success } = await env.RATE_LIMITER.limit({ key });
  return success !== false;
}

async function readBoundedJson(request, limit) {
  const text = await request.text();
  if (encoder.encode(text).length > limit) {
    return { error: Response.json({ error: "request body too large" }, { status: 413 }) };
  }
  try {
    const data = JSON.parse(text);
    if (!data || typeof data !== "object" || Array.isArray(data)) {
      return { error: Response.json({ error: "expected JSON object" }, { status: 400 }) };
    }
    return { data };
  } catch {
    return { error: Response.json({ error: "invalid JSON body" }, { status: 400 }) };
  }
}

function htmlError(title, message, status = 400) {
  const esc = (s) =>
    String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
  return new Response(`<!doctype html><html><body><h3>${esc(title)}</h3><p>${esc(message)}</p></body></html>`, {
    status,
    headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" },
  });
}

function callbackUrlFor(origin, id) {
  return `${origin}/v1/callback/${id}`;
}

export function createHandler(fetchImpl = (...args) => globalThis.fetch(...args)) {
  return {
    async fetch(request, env = {}) {
      const url = new URL(request.url);
      const parts = url.pathname.split("/").filter(Boolean);
      if (parts[0] !== "v1") {
        return Response.json({ error: "not found" }, { status: 404 });
      }
      if (!(await checkRateLimit(request, env))) {
        return Response.json({ error: "rate limit exceeded" }, { status: 429 });
      }

      const authToken = nonEmpty(env?.AUTH_TOKEN);
      const stateSecret = nonEmpty(env?.STATE_SECRET);

      if (parts.length === 2 && parts[1] === "providers") {
        if (request.method !== "GET") return Response.json({ error: "GET only" }, { status: 405 });
        if (authToken && !authorized(request, authToken)) {
          return Response.json({ error: "unauthorized" }, { status: 401 });
        }
        const providers = stateSecret
          ? Object.entries(PROVIDERS)
              .filter(([, cfg]) => providerCreds(env, cfg) !== null)
              .map(([id]) => id)
          : [];
        return Response.json({ providers }, { headers: { "cache-control": "no-store" } });
      }

      if (parts.length !== 3) {
        return Response.json({ error: "not found" }, { status: 404 });
      }
      const [, action, rawId] = parts;
      const id = rawId.toLowerCase();
      const provider = Object.hasOwn(PROVIDERS, id) ? PROVIDERS[id] : null;
      if (!provider) {
        return Response.json({ error: "unknown provider" }, { status: 404 });
      }
      const creds = providerCreds(env, provider);
      if (!creds) {
        return Response.json({ error: `provider ${id} is not configured` }, { status: 404 });
      }

      if (action === "start") {
        if (request.method !== "GET") return Response.json({ error: "GET only" }, { status: 405 });
        if (!stateSecret) return htmlError("Unavailable", "OAuth broker is not initialized.", 503);
        const returnTo = url.searchParams.get("return_to") || "";
        const state = nonEmpty(url.searchParams.get("state"));
        const challenge = nonEmpty(url.searchParams.get("code_challenge"));
        const method = url.searchParams.get("code_challenge_method") || "";
        const scope = nonEmpty(url.searchParams.get("scope"));
        const userScope = nonEmpty(url.searchParams.get("user_scope"));
        if (!isValidReturnTo(returnTo)) {
          return htmlError("Invalid redirect", "Return address must be Icebow on this device.");
        }
        if (!state || state.length > 512) return htmlError("Invalid request", "Missing or invalid state.");
        if (!challenge || challenge.length > 256 || method !== "S256") {
          return htmlError("Invalid request", "PKCE S256 code_challenge is required.");
        }
        const signed = await signState(stateSecret, { p: id, s: state, r: returnTo, t: Date.now() });
        const upstream = new URL(provider.authorizeUrl);
        upstream.searchParams.set("response_type", "code");
        upstream.searchParams.set("client_id", creds.clientId);
        upstream.searchParams.set("redirect_uri", callbackUrlFor(url.origin, id));
        upstream.searchParams.set("state", signed);
        upstream.searchParams.set("code_challenge", challenge);
        upstream.searchParams.set("code_challenge_method", "S256");
        if (scope) upstream.searchParams.set("scope", scope);
        if (userScope) upstream.searchParams.set("user_scope", userScope);
        for (const [k, v] of provider.extraAuthorize) upstream.searchParams.set(k, v);
        return Response.redirect(upstream.toString(), 302);
      }

      if (action === "callback") {
        if (request.method !== "GET") return Response.json({ error: "GET only" }, { status: 405 });
        if (!stateSecret) return htmlError("Unavailable", "OAuth broker is not initialized.", 503);
        const outer = url.searchParams.get("state") || "";
        const payload = await verifyState(stateSecret, outer);
        if (
          !payload ||
          payload.p !== id ||
          typeof payload.s !== "string" ||
          !isValidReturnTo(payload.r) ||
          typeof payload.t !== "number" ||
          Math.abs(Date.now() - payload.t) > STATE_TTL_MS
        ) {
          return htmlError("Sign-in expired", "This sign-in link is invalid or expired. Start again in Icebow.");
        }
        const code = nonEmpty(url.searchParams.get("code"));
        const err = nonEmpty(url.searchParams.get("error"));
        const back = new URL(payload.r);
        back.searchParams.set("state", payload.s);
        if (code && !err) {
          back.searchParams.set("code", code);
        } else {
          back.searchParams.set("error", err || "access_denied");
        }
        return Response.redirect(back.toString(), 302);
      }

      if (action === "token") {
        if (request.method !== "POST") return Response.json({ error: "POST only" }, { status: 405 });
        if (authToken && !authorized(request, authToken)) {
          return Response.json({ error: "unauthorized" }, { status: 401 });
        }
        const parsed = await readBoundedJson(request, MAX_BODY);
        if (parsed.error) return parsed.error;
        const body = parsed.data;
        const grantType = nonEmpty(body.grant_type);
        const params = new Map([["grant_type", grantType]]);
        if (grantType === "authorization_code") {
          const code = nonEmpty(body.code);
          const verifier = nonEmpty(body.code_verifier);
          if (!code || !verifier) {
            return Response.json({ error: "code and code_verifier are required" }, { status: 400 });
          }
          params.set("code", code);
          params.set("code_verifier", verifier);
          params.set("redirect_uri", callbackUrlFor(url.origin, id));
        } else if (grantType === "refresh_token") {
          const refresh = nonEmpty(body.refresh_token);
          if (!refresh) return Response.json({ error: "refresh_token is required" }, { status: 400 });
          params.set("refresh_token", refresh);
        } else {
          return Response.json({ error: "unsupported grant_type" }, { status: 400 });
        }

        const headers = { accept: "application/json", "user-agent": "Icebow-Auth" };
        const useBasic =
          (provider.tokenAuth === "basic_form" || provider.tokenAuth === "basic_json") && creds.clientSecret;
        if (useBasic) {
          headers.authorization = `Basic ${btoa(`${creds.clientId}:${creds.clientSecret}`)}`;
        } else {
          params.set("client_id", creds.clientId);
          if (creds.clientSecret) params.set("client_secret", creds.clientSecret);
        }
        let upstreamBody;
        if (provider.tokenAuth === "basic_json") {
          headers["content-type"] = "application/json";
          upstreamBody = JSON.stringify(Object.fromEntries(params));
        } else {
          headers["content-type"] = "application/x-www-form-urlencoded";
          upstreamBody = new URLSearchParams(params).toString();
        }

        let upstreamResp;
        try {
          upstreamResp = await fetchImpl(provider.tokenUrl, {
            method: "POST",
            headers,
            body: upstreamBody,
            redirect: "manual",
          });
        } catch {
          return Response.json({ error: "upstream token endpoint unreachable" }, { status: 502 });
        }
        if (upstreamResp.status >= 300 && upstreamResp.status < 400) {
          return Response.json({ error: "upstream token endpoint attempted redirect" }, { status: 502 });
        }
        const text = await upstreamResp.text();
        return new Response(text, {
          status: upstreamResp.status,
          headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
        });
      }

      return Response.json({ error: "not found" }, { status: 404 });
    },
  };
}

export default createHandler();
