// Icebow's push service. A host hands it a notice for one device's push token, and it passes the
// notice on to Apple's push service (APNs), signed with Icebow's APNs key, which hosts never hold.
//
// POST /v1/push {"token": hex, "sandbox": bool, "payload": {"aps": …, …}, "collapse"?: string}
//   200 {"status": what APNs answered, "reason"?: why it refused, "gone": whether to forget the token}
//   400 {"error": why the notice was not sent}

const TOPIC = "dev.icebow.app";
const APNS = { production: "https://api.push.apple.com", sandbox: "https://api.sandbox.push.apple.com" };
/** APNs refuses a payload larger than this, in bytes. */
const LARGEST = 4096;
/** Largest raw HTTP body accepted before JSON parsing. */
const MAX_BODY = 8192;
/** APNs takes a signed token for an hour; each isolate reuses its signed token for 40 minutes. */
const WINDOW_MS = 40 * 60 * 1000;
/** Per-isolate burst cap per device token and per client IP within a 60s window. */
const TOKEN_BURST_LIMIT = 30;
const IP_BURST_LIMIT = 120;
const TOKEN_BURST_WINDOW_MS = 60_000;
const MAX_RATE_WINDOWS = 4096;
/** What APNs says of a token it will never deliver to again; 410 says it too. */
const GONE = new Set(["BadDeviceToken", "DeviceTokenNotForTopic", "Unregistered", "ExpiredToken"]);

const tokenWindows = new Map();
const ipWindows = new Map();

export default {
  async fetch(request, env) {
    if (new URL(request.url).pathname !== "/v1/push") {
      return Response.json({ error: "Icebow's push service takes POST /v1/push" }, { status: 404 });
    }
    if (request.method !== "POST") {
      return Response.json({ error: "POST only" }, { status: 405 });
    }
    if (env.PUSH_TOKEN !== undefined && env.PUSH_TOKEN !== null) {
      if (typeof env.PUSH_TOKEN !== "string" || !(await authorized(request, env.PUSH_TOKEN))) {
        return Response.json({ error: "unauthorized" }, { status: 401 });
      }
    }
    const raw = await readBoundedBody(request, MAX_BODY);
    if (raw === null) {
      return Response.json({ error: `request body exceeds ${MAX_BODY} bytes` }, { status: 400 });
    }
    let notice = null;
    try {
      notice = JSON.parse(raw);
    } catch {
      notice = null;
    }
    const wrong = fault(notice);
    if (wrong) {
      return Response.json({ error: wrong }, { status: 400 });
    }
    if (
      typeof env?.APNS_KEY !== "string" ||
      !env.APNS_KEY.trim() ||
      typeof env?.APNS_KEY_ID !== "string" ||
      !env.APNS_KEY_ID.trim() ||
      typeof env?.APNS_TEAM_ID !== "string" ||
      !env.APNS_TEAM_ID.trim()
    ) {
      return Response.json({ error: "push service is not configured" }, { status: 503 });
    }
    const ip = request.headers.get("cf-connecting-ip") ?? "local";
    const ipLimiter = env.IP_RATE_LIMITER ?? env.RATE_LIMITER;
    const tokenLimiter = env.TOKEN_RATE_LIMITER ?? env.RATE_LIMITER;
    if (ipLimiter && typeof ipLimiter.limit === "function") {
      const byIp = await ipLimiter.limit({ key: `ip:${ip.toLowerCase()}` });
      if (!byIp?.success) {
        return Response.json({ error: "too many push requests" }, { status: 429 });
      }
    }
    if (tokenLimiter && typeof tokenLimiter.limit === "function") {
      const byToken = await tokenLimiter.limit({ key: `tok:${notice.token.slice(0, 32).toLowerCase()}` });
      if (!byToken?.success) {
        return Response.json({ error: "too many push requests for this token" }, { status: 429 });
      }
    }
    if (!allowWindowBurst(ipWindows, ip, IP_BURST_LIMIT)) {
      return Response.json({ error: "too many push requests" }, { status: 429 });
    }
    if (!allowTokenBurst(notice.token)) {
      return Response.json({ error: "too many push requests for this token" }, { status: 429 });
    }
    try {
      return Response.json(await deliver(env, notice));
    } catch (err) {
      console.log(`APNs delivery failed: ${err?.message ?? err}`);
      return Response.json({ error: "could not reach APNs" }, { status: 502 });
    }
  },
};

async function readBoundedBody(request, maxBytes) {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (Number.isFinite(declared) && declared > maxBytes) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let total = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {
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
  return new TextDecoder().decode(merged);
}

function allowWindowBurst(windows, rawKey, limit) {
  const now = Date.now();
  const key = String(rawKey).toLowerCase();
  const cur = windows.get(key);
  if (!cur || now - cur.since >= TOKEN_BURST_WINDOW_MS) {
    if (cur) {
      windows.delete(key);
    } else if (windows.size >= MAX_RATE_WINDOWS) {
      for (const [k, entry] of windows) {
        if (now - entry.since >= TOKEN_BURST_WINDOW_MS) {
          windows.delete(k);
        }
      }
      if (windows.size >= MAX_RATE_WINDOWS) {
        const oldest = windows.keys().next().value;
        if (oldest !== undefined) windows.delete(oldest);
      }
    }
    windows.set(key, { since: now, count: 1 });
    return true;
  }
  if (cur.count >= limit) return false;
  cur.count += 1;
  return true;
}

function allowTokenBurst(token) {
  return allowWindowBurst(tokenWindows, token, TOKEN_BURST_LIMIT);
}

async function authorized(request, expected) {
  if (typeof expected !== "string") return false;
  const cleanExpected = expected.trim();
  if (!cleanExpected) return false;
  const header = request.headers.get("authorization") ?? "";
  const match = header.match(/^bearer\s+(.+)$/i);
  if (!match) return false;
  const cleanGiven = match[1].trim();
  if (!cleanGiven) return false;
  const [digestA, digestB] = await Promise.all([
    crypto.subtle.digest("SHA-256", bytes(cleanGiven)),
    crypto.subtle.digest("SHA-256", bytes(cleanExpected)),
  ]);
  if (typeof crypto.subtle.timingSafeEqual === "function") {
    return crypto.subtle.timingSafeEqual(digestA, digestB);
  }
  const a = new Uint8Array(digestA);
  const b = new Uint8Array(digestB);
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

function isValidSealedBase64(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= 5500 &&
    value.length % 4 === 0 &&
    /^[A-Za-z0-9+/]+={0,2}$/.test(value)
  );
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function fault(notice) {
  if (!isPlainObject(notice)) return "a JSON object is needed";
  const { token, sandbox, payload, collapse } = notice;
  if (typeof token !== "string" || !/^[0-9a-f]{64,200}$/i.test(token)) return "token: a device token, in hex";
  if (typeof sandbox !== "boolean") return "sandbox: true or false";
  if (!isPlainObject(payload) || !isPlainObject(payload.aps)) return "payload: an object with aps";
  if (
    payload.aps.category !== undefined ||
    payload.request !== undefined ||
    payload.allow !== undefined ||
    payload.deny !== undefined ||
    payload.verified !== undefined
  ) {
    return "payload: interactive actions must be sealed";
  }
  if (payload.sealed !== undefined && !isValidSealedBase64(payload.sealed)) {
    return "payload.sealed: non-empty base64, at most 5500 characters";
  }
  if (
    bytes(JSON.stringify(payload)).length > LARGEST ||
    bytes(JSON.stringify(sanitizeOutgoingPayload(payload))).length > LARGEST
  ) {
    return `payload: at most ${LARGEST} bytes`;
  }
  if (collapse !== undefined && (typeof collapse !== "string" || !/^[\x20-\x7e]{0,64}$/.test(collapse))) {
    return "collapse: printable ASCII, at most 64 bytes";
  }
  return null;
}

function sanitizeOutgoingPayload(payload) {
  const threadId =
    typeof payload.aps["thread-id"] === "string" && /^[\x20-\x7e]{1,128}$/.test(payload.aps["thread-id"])
      ? payload.aps["thread-id"]
      : undefined;
  const hasSealed = typeof payload.sealed === "string" && payload.sealed.length > 0;
  const aps = {
    alert: { title: "Icebow", body: "A session has news." },
    sound: "default",
    ...(threadId ? { "thread-id": threadId } : {}),
    ...(hasSealed ? { "mutable-content": 1 } : {}),
  };
  const out = { aps };
  if (
    typeof payload.opens === "string" &&
    (payload.opens === "session" || payload.opens === "screen" || payload.opens === "rex")
  ) {
    out.opens = payload.opens;
  }
  if (typeof payload.host === "string" && /^[\x20-\x7e]{1,128}$/.test(payload.host)) {
    out.host = payload.host;
  }
  if (typeof payload.session === "string" && /^[\x20-\x7e]{1,128}$/.test(payload.session)) {
    out.session = payload.session;
  }
  if (hasSealed) {
    out.sealed = payload.sealed;
  }
  return out;
}

async function deliver(env, { token, sandbox, payload, collapse }) {
  const outgoing = sanitizeOutgoingPayload(payload);
  const jwt = await bearer(env);
  const headers = {
    authorization: `bearer ${jwt}`,
    "apns-topic": TOPIC,
    "apns-push-type": "alert",
    "apns-priority": "10",
  };
  if (collapse) headers["apns-collapse-id"] = collapse;
  const server = sandbox ? APNS.sandbox : APNS.production;
  const sent = await fetch(`${server}/3/device/${token}`, {
    method: "POST",
    headers,
    body: JSON.stringify(outgoing),
    signal: AbortSignal.timeout(10_000),
  });
  const reason = sent.ok ? undefined : (await sent.json().catch(() => ({}))).reason;
  if (sent.status === 403 && reason === "ExpiredProviderToken" && signed.token === jwt) {
    signed = { untilMs: 0, cacheKey: "", token: "", inflight: null };
  }
  if (!sent.ok) console.log(`APNs answered ${sent.status} ${reason ?? ""}`);
  return { status: sent.status, reason, gone: sent.status === 410 || GONE.has(reason) };
}

let cachedKey = { pem: "", cryptoKey: null };
let signed = { untilMs: 0, cacheKey: "", token: "", inflight: null };

async function signingKey(pem) {
  if (cachedKey.pem === pem && cachedKey.cryptoKey) return cachedKey.cryptoKey;
  const algorithm = { name: "ECDSA", namedCurve: "P-256" };
  const cryptoKey = await crypto.subtle.importKey("pkcs8", der(pem), algorithm, false, ["sign"]);
  cachedKey = { pem, cryptoKey };
  return cryptoKey;
}

async function bearer(env) {
  const nowMs = Date.now();
  const cacheKey = `${env.APNS_KEY_ID}:${env.APNS_TEAM_ID}:${env.APNS_KEY ?? ""}`;
  if (signed.token && signed.cacheKey === cacheKey && nowMs < signed.untilMs) {
    return signed.token;
  }
  if (signed.inflight && signed.cacheKey === cacheKey) {
    return signed.inflight;
  }
  const minting = (async () => {
    const key = await signingKey(env.APNS_KEY);
    const iat = Math.floor(Date.now() / 1000);
    const unsigned = `${json64({ alg: "ES256", kid: env.APNS_KEY_ID })}.${json64({ iss: env.APNS_TEAM_ID, iat })}`;
    const signature = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, bytes(unsigned));
    const token = `${unsigned}.${base64url(signature)}`;
    signed = { untilMs: Date.now() + WINDOW_MS, cacheKey, token, inflight: null };
    return token;
  })();
  signed = { untilMs: 0, cacheKey, token: "", inflight: minting };
  try {
    return await minting;
  } catch (err) {
    if (signed.inflight === minting) signed = { untilMs: 0, cacheKey: "", token: "", inflight: null };
    throw err;
  }
}

function der(pem) {
  const body = pem.replace(/-----[^-]+-----/g, "").replace(/\s+/g, "");
  return Uint8Array.from(atob(body), (c) => c.charCodeAt(0));
}

function bytes(text) {
  return new TextEncoder().encode(text);
}

function json64(value) {
  return base64url(bytes(JSON.stringify(value)));
}

function base64url(buffer) {
  const binary = String.fromCharCode(...new Uint8Array(buffer));
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
