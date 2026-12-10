// Alton's push service, on Cloudflare Workers. Its APNs key is a secret, set once:
//   npx cf workers secrets update APNS_KEY --worker alton-push --type secret_text < AuthKey_<key id>.p8
import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "alton-push",
    compatibilityDate: "2026-11-25",
    entrypoint: "src/index.js",
    workersDev: false,
    observability: { enabled: true },
    domains: ["alton-push.capyvibe.app"],
    env: {
      APNS_KEY_ID: bindings.text("5UYS92U2DC"),
      APNS_TEAM_ID: bindings.text("X5X4TD477G"),
      RATE_LIMITER: bindings.rateLimit({
        namespace: "1001",
        simple: { limit: 60, period: 60 },
      }),
    },
  },
});
