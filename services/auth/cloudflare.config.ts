// Icebow's stateless OAuth broker, on Cloudflare Workers.
// Set STATE_SECRET once (32+ random bytes, e.g. `openssl rand -base64 32`):
//   npx cf workers secrets update STATE_SECRET --worker icebow-auth --type secret_text
// Then set <PROVIDER>_CLIENT_ID (and <PROVIDER>_CLIENT_SECRET when required) for each provider
// you register (GOOGLE, MICROSOFT, GITLAB, BITBUCKET, LINEAR, SLACK, NOTION, ATLASSIAN, FIGMA, CLOUDFLARE).
// Optional for private self-hosted deployments: AUTH_TOKEN (matches ICEBOW_AUTH_TOKEN on icebowd).
import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "icebow-auth",
    compatibilityDate: "2026-11-25",
    entrypoint: "src/index.js",
    workersDev: false,
    observability: { enabled: true },
    domains: ["auth.icebow.dev"],
    env: {
      RATE_LIMITER: bindings.rateLimit({
        namespace: "1002",
        simple: { limit: 60, period: 60 },
      }),
    },
  },
});
