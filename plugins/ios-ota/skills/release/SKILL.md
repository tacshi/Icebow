---
name: release
description: 'Build (if needed) and share a signed iOS .ipa for over-the-air installation on a phone using the iOS OTA Installer plugin (`plugin_ios-ota__build_and_serve`, `serve`, `list`, `stop`). Use whenever the person asks to build and send an iOS app to their phone, install an .ipa over OTA, or check/stop active OTA links.'
---

# iOS OTA Release Workflow

## 1. Prefer one-step `build_and_serve` when building from a project
- Call `plugin_ios-ota__build_and_serve` to automatically check whether the project's signed `.ipa` is missing or stale relative to git `HEAD` and uncommitted edits.
  - If the `.ipa` is already up to date (and `force_rebuild` is false), it skips the build and serves immediately.
  - If missing or stale, it runs that project's custom build command natively on the Mac host, streams progress into the **iOS OTA Installer** canvas, and automatically serves the `.ipa` when done.
  - There is no default build script — each project configures its own debug/release build commands and optional `.ipa` output path in the **iOS OTA Installer** panel. If a project is not configured yet, guide the person to set its build script in the panel (or pass an already-built `.ipa` to `plugin_ios-ota__serve`).
- When you already have a specific `.ipa` path ready inside the workspace, call `plugin_ios-ota__serve` directly. `serve` rejects paths outside the workspace and non-`.ipa` files.
- Never claim a link is ready before `serve` (or `list` after a background build) confirms it is live.

## 2. Check active shares and tunnel providers
- Call `plugin_ios-ota__list` first when unsure which HTTPS provider is available, whether a build is running, or whether an old share is still live.
- Prefer `provider: "auto"` (uses `tailscale-serve` on the person's tailnet when available, otherwise `cloudflared`).
- Use `tailscale-funnel` or `cloudflared` only when the target phone is not on the tailnet; mention that the URL is publicly reachable until it expires or reaches `max_downloads`.
- Reserve `loopback` strictly for local testing (iOS cannot install an OTA manifest from `127.0.0.1`).

## 3. Serve with tight defaults
- Keep `ttl_minutes` short (default `30`, max `60`) and `max_downloads` small (default `3`, max `20`) unless the person asks for a wider window or multiple testers.
- Keep `post_card: true` so the person gets the one-tap `itms-services` install card and QR code directly in the timeline (with one-tap Re-serve if it expires).
- Wait for `serve` (or `build_and_serve`) to return before summarizing; include the expiration window and download limit in your reply.

## 4. Clean up when asked
- Use `plugin_ios-ota__stop` with `id` to revoke a single share, or omit `id` to stop all active shares after the person confirms installation.
