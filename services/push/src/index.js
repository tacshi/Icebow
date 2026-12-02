// Gannet's push service. A host hands it a notice for one device's push token, and it passes the
// notice on to Apple's push service (APNs), signed with Gannet's APNs key, which hosts never hold.
//
// POST /v1/push {"token": hex, "sandbox": bool, "payload": {"aps": …, …}, "collapse"?: string}
//   200 {"status": what APNs answered, "reason"?: why it refused, "gone": whether to forget the token}
//   400 {"error": why the notice was not sent}

const TOPIC = "app.capyvibe.gannet";
const APNS = { production: "https://api.push.apple.com", sandbox: "https://api.sandbox.push.apple.com" };
/** APNs refuses a payload larger than this, in bytes. */
const LARGEST = 4096;
/** APNs takes a signed token for an hour. Each isolate signs one per window, all with its start as `iat`. */
const WINDOW = 40 * 60;
/** What APNs says of a token it will never deliver to again; 410 says it too. */
const GONE = new Set(["BadDeviceToken", "DeviceTokenNotForTopic", "Unregistered", "ExpiredToken"]);

export default {
  async fetch(request, env) {
    if (new URL(request.url).pathname !== "/v1/push") {
      return Response.json({ error: "Gannet's push service takes POST /v1/push" }, { status: 404 });
    }
    if (request.method !== "POST") {
      return Response.json({ error: "POST only" }, { status: 405 });
    }
    const notice = await request.json().catch(() => null);
    const wrong = fault(notice);
    if (wrong) {
      return Response.json({ error: wrong }, { status: 400 });
    }
    return Response.json(await deliver(env, notice));
  },
};

function fault(notice) {
  if (!notice || typeof notice !== "object") return "a JSON object is needed";
  const { token, sandbox, payload, collapse } = notice;
  if (typeof token !== "string" || !/^[0-9a-f]{64,200}$/i.test(token)) return "token: a device token, in hex";
  if (typeof sandbox !== "boolean") return "sandbox: true or false";
  if (!payload || typeof payload.aps !== "object") return "payload: an object with aps";
  if (bytes(JSON.stringify(payload)).length > LARGEST) return `payload: at most ${LARGEST} bytes`;
  if (collapse !== undefined && (typeof collapse !== "string" || bytes(collapse).length > 64)) {
    return "collapse: at most 64 bytes";
  }
  return null;
}

async function deliver(env, { token, sandbox, payload, collapse }) {
  const headers = {
    authorization: `bearer ${await bearer(env)}`,
    "apns-topic": TOPIC,
    "apns-push-type": "alert",
    "apns-priority": "10",
  };
  if (collapse) headers["apns-collapse-id"] = collapse;
  const server = sandbox ? APNS.sandbox : APNS.production;
  const sent = await fetch(`${server}/3/device/${token}`, { method: "POST", headers, body: JSON.stringify(payload) });
  const reason = sent.ok ? undefined : (await sent.json().catch(() => ({}))).reason;
  if (!sent.ok) console.log(`APNs answered ${sent.status} ${reason ?? ""}`);
  return { status: sent.status, reason, gone: sent.status === 410 || GONE.has(reason) };
}

let signed = { window: -1, token: "" };

async function bearer(env) {
  const window = Math.floor(Date.now() / 1000 / WINDOW) * WINDOW;
  if (signed.window !== window) {
    const algorithm = { name: "ECDSA", namedCurve: "P-256" };
    const key = await crypto.subtle.importKey("pkcs8", der(env.APNS_KEY), algorithm, false, ["sign"]);
    const unsigned = `${json64({ alg: "ES256", kid: env.APNS_KEY_ID })}.${json64({ iss: env.APNS_TEAM_ID, iat: window })}`;
    const signature = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, bytes(unsigned));
    signed = { window, token: `${unsigned}.${base64url(signature)}` };
  }
  return signed.token;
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
