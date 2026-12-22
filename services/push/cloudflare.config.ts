// Icebow's push service, on Cloudflare Workers. Its signing secrets are set once:
//   npx cf workers secrets update APNS_KEY --worker icebow-push --type secret_text < AuthKey_<key id>.p8
//   npx cf workers secrets update FCM_SERVICE_ACCOUNT --worker icebow-push --type secret_text < firebase-service-account.json
import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "icebow-push",
    compatibilityDate: "2026-11-25",
    entrypoint: "src/index.js",
    workersDev: false,
    observability: { enabled: true },
    domains: ["push.icebow.dev"],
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
