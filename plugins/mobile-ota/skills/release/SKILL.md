---
name: release
description: 'Build (if needed) and share an iOS .ipa or Android .apk for over-the-air installation on a phone using the Mobile OTA Installer plugin (`plugin_mobile-ota__build_and_serve`, `serve`, `list`, `stop`). Use whenever the person asks to build and send an iOS or Android app to their phone, install an .ipa or .apk over OTA, or check/stop active OTA links.'
---

# Mobile OTA Release Workflow

## 1. Prefer one-step `build_and_serve` when building from a project
- Call `plugin_mobile-ota__build_and_serve` with `platform: "ios"` or `platform: "android"` to automatically check whether the project's `.ipa` or `.apk` is missing or stale relative to git `HEAD` and uncommitted edits.
  - If the package is already up to date (and `force_rebuild` is false), it skips the build and serves immediately.
  - If missing or stale, it runs that project's configured build command natively on the host, streams progress into the **Mobile OTA Installer** canvas, and automatically serves the resulting `.ipa` or `.apk` when done.
  - There is no default build script — each project configures its own iOS and Android debug/release build commands (e.g. `scripts/run-ios.sh --ipa`, `scripts/run-apk.sh --apk`, `./gradlew assembleDebug`) and optional output paths in the **Mobile OTA Installer** panel. If a project is not configured yet for the requested platform, guide the person to set its build script in the panel (or pass an already-built `.ipa`/`.apk` to `plugin_mobile-ota__serve`).
- When you already have a specific `.ipa` or `.apk` path ready inside the workspace, call `plugin_mobile-ota__serve` directly with `file` (or `ipa`/`apk`). `serve` auto-detects iOS vs Android from the file extension and rejects paths outside the workspace or other file types.
- Never claim a link is ready before `serve` (or `list` after a background build) confirms it is live.

## 2. Check active shares and transport providers
- Call `plugin_mobile-ota__list` first when unsure which transport provider is available, whether a build is running, or whether an old share is still live.
- Prefer `provider: "auto"`:
  - **iOS:** uses `tailscale-serve` on the person's tailnet when available, else `cloudflare-tunnel` when one is set up, else a `cloudflared` Quick Tunnel (iOS `itms-services://` requires trusted HTTPS; `lan` HTTP is not supported for iOS).
  - **Android:** uses `tailscale-serve` when available, else `cloudflare-tunnel` when one is set up, else a `cloudflared` Quick Tunnel, else local Wi-Fi `lan` HTTP.
- Use `tailscale-funnel`, `cloudflare-tunnel` or `cloudflared` when the target phone is on cellular or not on the tailnet; mention that the URL is publicly reachable until it expires or reaches `max_downloads`.
- A `cloudflared` Quick Tunnel gets a new address each time, which can take minutes to be reachable. When the person finds that slow, suggest a tunnel of their own, which keeps one address:
  1. On this computer, once: `cloudflared tunnel login`, `cloudflared tunnel create <name>`, then `cloudflared tunnel route dns <name> <hostname>`. These change the person's Cloudflare account and DNS, so run them only when asked to.
  2. The person fills in **Cloudflare Tunnel Name** and **Cloudflare Tunnel Hostname** in this plugin's settings. Each computer needs a tunnel and hostname of its own, with no Cloudflare Access login on it.
- Reserve `loopback` strictly for local testing on the host.

## 3. Serve with tight defaults
- Keep `ttl_minutes` short (default `30`, max `60`) and `max_downloads` small (default `3`, max `20`) unless the person asks for a wider window or multiple testers.
- Keep `post_card: true` so the person gets the one-tap install card and QR code directly in the timeline (with one-tap Re-serve if it expires).
- Wait for `serve` (or `build_and_serve`) to return before summarizing; include the platform, expiration window, and download limit in your reply.

## 4. Clean up when asked
- Use `plugin_mobile-ota__stop` with `id` to revoke a single share, or omit `id` to stop all active shares after the person confirms installation.
