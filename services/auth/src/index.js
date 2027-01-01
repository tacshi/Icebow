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
    extraTokenHeaders: [["notion-version", "2022-06-28"]],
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
  cloudflare: {
    envPrefix: "CLOUDFLARE",
    authorizeUrl: "https://dash.cloudflare.com/oauth2/auth",
    tokenUrl: "https://dash.cloudflare.com/oauth2/token",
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
  const clientSecret = nonEmpty(env?.[`${provider.envPrefix}_CLIENT_SECRET`]);
  if (!clientId || !clientSecret) return null;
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

function b64Encode(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

function b64urlEncode(bytes) {
  return b64Encode(bytes).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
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

async function authorized(request, expected) {
  if (typeof expected !== "string") return false;
  const cleanExpected = expected.trim();
  if (!cleanExpected) return false;
  const header = request.headers.get("authorization") || "";
  const match = header.match(/^bearer\s+(.+)$/i);
  if (!match) return false;
  const cleanGiven = match[1].trim();
  if (!cleanGiven) return false;
  const [digestA, digestB] = await Promise.all([
    crypto.subtle.digest("SHA-256", encoder.encode(cleanGiven)),
    crypto.subtle.digest("SHA-256", encoder.encode(cleanExpected)),
  ]);
  if (typeof crypto.subtle.timingSafeEqual === "function") {
    return crypto.subtle.timingSafeEqual(digestA, digestB);
  }
  const a = new Uint8Array(digestA);
  const b = new Uint8Array(digestB);
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) diff |= a[i] ^ b[i];
  return diff === 0;
}

async function checkRateLimit(request, env) {
  if (!env?.RATE_LIMITER?.limit) return true;
  const key = request.headers.get("cf-connecting-ip") || "unknown";
  const { success } = await env.RATE_LIMITER.limit({ key });
  return success !== false;
}

async function readBoundedText(request, limit) {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (Number.isFinite(declared) && declared > limit) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let total = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > limit) {
      await reader.cancel().catch(() => {});
      return null;
    }
    chunks.push(value);
  }
  const merged = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return decoder.decode(merged);
}

async function readBoundedJson(request, limit) {
  const text = await readBoundedText(request, limit);
  if (text === null) {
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

      const hasAuthToken = env?.AUTH_TOKEN !== undefined && env?.AUTH_TOKEN !== null;
      const stateSecret = nonEmpty(env?.STATE_SECRET);

      if (parts.length === 2 && parts[1] === "providers") {
        if (request.method !== "GET") return Response.json({ error: "GET only" }, { status: 405 });
        if (hasAuthToken && (typeof env.AUTH_TOKEN !== "string" || !(await authorized(request, env.AUTH_TOKEN)))) {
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
        const age = typeof payload?.t === "number" ? Date.now() - payload.t : Number.NaN;
        if (
          !payload ||
          payload.p !== id ||
          typeof payload.s !== "string" ||
          !isValidReturnTo(payload.r) ||
          !Number.isFinite(age) ||
          age < -60_000 ||
          age > STATE_TTL_MS
        ) {
          return htmlError("Sign-in expired", "This sign-in link is invalid or expired. Start again in Icebow.");
        }
        const code = nonEmpty(url.searchParams.get("code"));
        const err = nonEmpty(url.searchParams.get("error"));
        const errDesc = nonEmpty(url.searchParams.get("error_description"));
        const back = new URL(payload.r);
        back.searchParams.set("state", payload.s);
        if (code && !err) {
          back.searchParams.set("code", code);
        } else {
          back.searchParams.set("error", err || "access_denied");
          if (errDesc) back.searchParams.set("error_description", errDesc.slice(0, 512));
        }
        return Response.redirect(back.toString(), 302);
      }

      if (action === "token") {
        if (request.method !== "POST") return Response.json({ error: "POST only" }, { status: 405 });
        if (hasAuthToken && (typeof env.AUTH_TOKEN !== "string" || !(await authorized(request, env.AUTH_TOKEN)))) {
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
        if (Array.isArray(provider.extraTokenHeaders)) {
          for (const [k, v] of provider.extraTokenHeaders) headers[k] = v;
        }
        const useBasic =
          (provider.tokenAuth === "basic_form" || provider.tokenAuth === "basic_json") && creds.clientSecret;
        if (useBasic) {
          headers.authorization = `Basic ${b64Encode(encoder.encode(`${creds.clientId}:${creds.clientSecret}`))}`;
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
        let text;
        try {
          upstreamResp = await fetchImpl(provider.tokenUrl, {
            method: "POST",
            headers,
            body: upstreamBody,
            redirect: "manual",
            signal: AbortSignal.timeout(15_000),
          });
          if (upstreamResp.status >= 300 && upstreamResp.status < 400) {
            upstreamResp.body?.cancel?.().catch?.(() => {});
            return Response.json({ error: "upstream token endpoint attempted redirect" }, { status: 502 });
          }
          text = await upstreamResp.text();
        } catch {
          return Response.json({ error: "upstream token endpoint unreachable" }, { status: 502 });
        }
        try {
          JSON.parse(text);
        } catch {
          return Response.json(
            { error: "upstream token endpoint returned non-JSON response", status: upstreamResp.status },
            { status: upstreamResp.status >= 400 ? upstreamResp.status : 502, headers: { "cache-control": "no-store" } },
          );
        }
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
