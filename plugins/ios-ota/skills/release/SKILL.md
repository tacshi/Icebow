---
name: release
description: 'Share a signed iOS .ipa build for over-the-air installation on a phone using the iOS OTA Installer plugin (`plugin_ios-ota__serve`, `list`, `stop`). Use whenever the person asks to send an iOS build to their phone, install an .ipa over OTA, or check/stop active OTA links.'
---

# iOS OTA Release Workflow

## 1. Confirm a signed `.ipa` inside the workspace
- Locate the `.ipa` inside the current session workspace (for example `build/nsh/ios/<App>.ipa`). `plugin_ios-ota__serve` rejects paths outside the workspace and non-`.ipa` files.
- If no fresh signed `.ipa` exists yet, build or export it first (or ask the person which `.ipa` they want shared) before calling `serve`.
- Never claim a link is ready before `serve` succeeds.

## 2. Check active shares and tunnel providers
- Call `plugin_ios-ota__list` first when unsure which HTTPS provider is available or whether an old share is still running.
- Prefer `provider: "auto"` (uses `tailscale-serve` on the person's tailnet when available, otherwise `cloudflared`).
- Use `tailscale-funnel` or `cloudflared` only when the target phone is not on the tailnet; mention that the URL is publicly reachable until it expires or reaches `max_downloads`.
- Reserve `loopback` strictly for local testing (iOS cannot install an OTA manifest from `127.0.0.1`).

## 3. Serve with tight defaults
- Keep `ttl_minutes` short (default `15`, max `60`) and `max_downloads` small (default `3`, max `20`) unless the person asks for a wider window or multiple testers.
- Keep `post_card: true` so the person gets the one-tap `itms-services` install card and QR code directly in the timeline.
- Wait for `serve` to return before summarizing; include the expiration window and download limit in your reply.

## 4. Clean up when asked
- Use `plugin_ios-ota__stop` with `id` to revoke a single share, or omit `id` to stop all active shares after the person confirms installation.
