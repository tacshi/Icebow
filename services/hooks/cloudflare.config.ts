// Icebow's webhook relay, on Cloudflare's free plan (Workers + SQLite Durable Objects).
//
// Deploying (only when ready):
//   cd services/hooks && npm install && npx cf deploy
// Optional secret for private self-hosted relays (matches ICEBOW_HOOKS_TOKEN on icebowd):
//   npx cf workers secrets update HOOKS_TOKEN --worker icebow-hooks --type secret_text
// Optional PUBLIC_ORIGIN var if served behind a proxy whose public URL differs from request.url.
//
// Free plan limits are shared across the Cloudflare account with services/push and services/auth:
//   - Workers: 100,000 requests/day, 10 ms CPU/request, 128 MB memory
//   - Durable Objects (SQLite only): 100,000 requests/day, 13,000 GB-s/day, 100,000 rows written/day, 5 GB total
// Over a limit, requests fail until midnight UTC and nothing is billed.
//
// What the rate limiters below can and cannot do:
//   - They reject floods per inbox/connection before calling any Durable Object, protecting DO
//     requests and SQLite row writes (and avoiding per-IP limits on webhook POSTs, which would
//     throttle shared GitHub/Linear/Sentry egress IPs).
//   - Requests refused inside the Worker (404/405/413/429) STILL count toward the 100,000/day
//     Worker request budget, so an HTTP flood can exhaust the day's Worker quota (including for
//     services/push if both share one Cloudflare account). The WAF custom rule in
//     docs/self-hosting.md refuses what isn't shaped like a webhook before the Worker runs, but
//     not a flood made to look like one.
import { bindings, defineConfig, exports } from "cf/config";

export default defineConfig({
  worker: {
    name: "icebow-hooks",
    compatibilityDate: "2026-11-25",
    entrypoint: "src/index.js",
    workersDev: false,
    // Keep invocation logs off so Cloudflare does not record /<inbox>/<token> URLs.
    observability: {
      logs: {
        enabled: true,
        invocationLogs: false,
      },
    },
    domains: ["hooks.icebow.dev"],
    exports: {
      Inbox: exports.durableObject({ storage: "sqlite" }),
    },
    env: {
      INBOXES: bindings.durableObject({
        worker: "icebow-hooks",
        exportName: "Inbox",
      }),
      INBOX_RATE_LIMITER: bindings.rateLimit({
        namespace: "1004",
        simple: { limit: 60, period: 60 },
      }),
      CONNECT_RATE_LIMITER: bindings.rateLimit({
        namespace: "1005",
        simple: { limit: 30, period: 60 },
      }),
      CREATE_RATE_LIMITER: bindings.rateLimit({
        namespace: "1006",
        simple: { limit: 10, period: 60 },
      }),
    },
  },
});
