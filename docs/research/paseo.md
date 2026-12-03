# Competitive Research: Paseo (`getpaseo/paseo`) vs. Gannet

> **Date:** 2026-12-03
> **Primary Sources:**
> - Paseo Core Repo: `https://github.com/getpaseo/paseo` (README, `docs/`, `CHANGELOG.md`, `v0.19.0-beta.1` Dec 2026 release, GitHub Issues `#381`, `#499`, `#7121`, `#7760`, `#9563`, `#10048`, `#10227`, `#11410`, `#11426`, `#11490`)
> - Paseo Hub: `https://github.com/getpaseo/hub`
> - Paseo Plugin Registry: `https://github.com/getpaseo/plugins` & `https://paseo.sh/plugins`
> - Paseo Relay: `https://github.com/getpaseo/paseo-relay`
> - Paseo Docs & Site: `https://paseo.sh`, `https://paseo.sh/docs`
> - Gannet Codebase: `/Users/shibang/Code/personal/rust/Gannet` (`v0.1.0`, wire protocol `gannet/2`)

---

## 1. Executive Summary: What Paseo Is

**Paseo** (`getpaseo/paseo`, created by Mohamed Boudra in Sept 2025, relicensed AGPL-3.0 → **Apache-2.0** in Aug–Sept 2026) is an open-source, self-hosted **agentic development environment** with **26k–27k+ GitHub stars** (late 2026, `v0.19.0` cycle). It began as a push-to-talk voice remote for Claude Code (*paseo* = "stroll") and expanded into a multi-platform orchestration workbench.

**Architecture at a Glance:**
- **Daemon (`packages/server`):** Node.js/TypeScript control plane (`$PASEO_HOME`, default `~/.paseo`), JSON + `node:sqlite` state, built-in MCP server, hot-reloadable `config.json`, plugin subprocess host.
- **Separate Terminal Worker:** PTYs run in a dedicated worker process decoupled from the daemon, using headless `xterm` + `@xterm/addon-serialize` so daemon restarts/upgrades do not kill running shells or dev servers.
- **Clients:**
  - **Desktop (`packages/desktop`):** Electron (macOS, Windows, Linux) with embedded `<webview>` browser pane.
  - **Mobile & Web (`packages/app`):** Expo / React Native targeting native iOS (App Store), native Android (Google Play), and Web from one codebase.
  - **CLI (`@getpaseo/cli`) & SDK (`@getpaseo/client`):** Docker-style scripting (`paseo run`, `ls`, `attach`, `send`, `wait`, `workspace create`, `script`, `plugin`, `hub`) and WebSocket TypeScript SDK.
- **Remote Connectivity (`getpaseo/paseo-relay`):** Self-hostable Elixir/BEAM relay (`relay.paseo.sh`) using **Curve25519 + Noise NK** E2EE, QR pairing with daemon public key in URL fragment (`#offer=...`), or direct LAN/Tailscale.
- **Automation Plane (`getpaseo/hub`):** Self-hosted trigger dispatcher (`npx @getpaseo/hub` with embedded PGlite or PostgreSQL/Docker) routing GitHub, Linear, Slack (Socket Mode — no public HTTPS needed), Discord, cron, and webhooks to paired daemons using repo-committed `.paseo/triggers/*.yml`.
- **Plugin Ecosystem (`getpaseo/plugins`):** Plugins install once on the daemon (`paseo plugin add owner/slug`), run as Node subprocesses with lifecycle hooks & RPCs, and automatically project React/RN UI panels, badges, commands, and editors to all connected clients.

---

## 2. Feature Parity Check (Already Built in Both)

Before listing gaps, these high-profile Paseo features are **already built in Gannet** (in several cases earlier or deeper):

| Capability | Paseo | Gannet (Verified in Codebase) |
|---|---|---|
| Mid-session provider switching | Added `v0.19.0` (`#11410`) | Already built (`Call::SwitchAgent`, `crates/gannetd/src/host/sessions/handover.rs`, 24 KB context + 8 attachments) |
| Host-persisted message queue | Added `v0.19.0` | Already built (`Held` items with withdraw/release in `store.rs`) |
| Isolated Git worktrees & PR checkout | Worktree isolation + `--mode checkout-pr` | Already built (4 `Branching` modes: `Here`, `New`, `Existing`, `PullRequest` incl. fork PRs + auto-landing/cleanup in `files/worktree.rs`, `host/landings.rs`) |
| Cross-agent MCP orchestration | `create_agent`, `send_agent_prompt`, `wait_for_agent`, `create_worktree` | Already built (`list_computers`, `start_session`, `message_session`, `wait_for_session`, `claim`/`release_claim`, `handed/`→`received/` file transfers in `agent/tool.rs`) |
| GitHub PR & CI Watch | `gh` PR sidebar + PR watch tool + re-run/merge | Already built (in-app GitHub browser, batched GraphQL `ci_watch.rs`, `read_ci_logs`, conflict auto-wake, `expected_head_sha`-gated `request_github_approval`) |
| E2EE remote access + Tailscale + self-hosted relay | Noise NK + Elixir `paseo-relay` + Tailscale | Already built (`iroh 1.5` QUIC/TLS 1.3 + SPAKE2 pairing + Tailscale IPv4/IPv6 detection + `gannet-relay`) |
| Embedded terminal & diff viewer | `xterm.js` + diff panel | Already built (`ghostty-vt` multi-pane terminal + `nsh_base::diff_view` + turn snapshots) |

---

## 3. Paseo's Shiny Features We Don't Have

Ranked by user impact and strategic leverage:

### 3.1 Local-First Voice Mode & Push-to-Talk Dictation
- **What Paseo has:** Built-in **Dictation** (on by default) and hands-free **Voice Mode** (`features.voiceMode.enabled`), powered by an on-device **ONNX CPU runtime** (`parakeet-tdt-0.6b-v2-int8` / `v3` / `whisper-base` STT + `kokoro-en-v0_19` TTS, auto-downloaded to `$PASEO_HOME/models/local-speech`) or OpenAI independently per direction. Voice Mode bridges into any authenticated coding CLI via an MCP stdio `speak` tool so users can talk through problems while walking.
- **Gannet gap:** Zero voice, dictation, or audio input anywhere in the codebase.

### 3.2 Worktree Lifecycle Hooks (`paseo.json`), `.worktreeinclude`, Service Scripts & Public Preview Tunnels
- **What Paseo has:**
  - `.worktreeinclude` automatically copies gitignored files (e.g., `.env`) into new worktrees.
  - Repo-defined `paseo.json` `worktree.setup` and `worktree.teardown` hooks run sequentially with `$PASEO_SOURCE_CHECKOUT_PATH`, `$PASEO_WORKTREE_PATH`, `$PASEO_BRANCH_NAME`, and allocated port env vars. Failed teardown blocks deletion rather than leaking DBs/containers.
  - Managed `type: "service"` scripts (`paseo script ls|start|stop`) with per-worktree port allocation (`localhost:<port>`).
  - **Service Tunnels (`v0.19.0`, `#11490`):** One-click public HTTPS tunnel URLs from the Scripts menu supporting live-reload WebSockets (extensible via `server.registerTunnelProvider()`).
- **Gannet gap:** `files/worktree.rs` creates raw git worktrees with no `.worktreeinclude`, no repo `setup`/`teardown` hooks, no managed dev service scripts, and no public preview URLs (Gannet's `Doors` only tunnels localhost TCP privately between paired Gannet devices).

### 3.3 Shared-Session Built-in Browser Pane + Accessibility-Tree `browser_*` MCP Tools
- **What Paseo has:** Embedded Electron `<webview>` pane side-by-side with chat **sharing cookies, logins, and live DOM state** between the human and the agent. Exposes MCP tools (`browser_snapshot` returning compact ARIA trees with `@e3` refs, `browser_click`, `browser_fill`, `browser_type`, `browser_logs` for console + network, `browser_screenshot`, tab management, colored profiles).
- **Gannet gap:** No built-in web browser pane. Relies on external `agent-browser` CLI (`crates/gannetd/src/agent/browser.rs`) running isolated headless/separate Chrome sessions that do not share the user's live interactive browser pane.

### 3.4 Inline Line-Range Diff / File Review Comments into Agent Chat
- **What Paseo has (`#499`):** Highlight any line range in an agent-edited file or diff and click a floating/gutter button to attach structured `file:L12-L28` feedback straight into the chat composer.
- **Gannet gap:** Gannet supports quoting prose/images in chat and Plan Review (`src/screens/review.rs`), and viewing diffs (`nsh_base::diff_view`) and read-only files (`src/screens/file.rs`), but cannot anchor review comments to line ranges inside diffs/code files.

### 3.5 In-Daemon Schedules & Heartbeats + External Event Triggers (`Paseo Hub`)
- **What Paseo has:**
  - **Schedules** (cron/interval spawning fresh workspaces) and **Heartbeats** (re-prompting a long-lived session with preserved context) inside the daemon.
  - **Paseo Hub (`getpaseo/hub`):** Self-hosted automation layer dispatching agents from **GitHub**, **Linear**, **Slack** (using **Slack Socket Mode** — outbound-only, no public HTTPS server required), **Discord**, cron, and generic webhooks, configured via repo-committed `.paseo/triggers/*.yml` with an audit trail and short-lived scoped GitHub App tokens.
- **Gannet gap:** Zero cron/schedules, zero heartbeats, zero external event triggers (Linear/Slack/Discord/webhooks). Gannet's background loops only react to existing sessions (PR Watch, auto-landing, quota auto-resume).

### 3.6 Daemon-Hosted Plugin System & Registry (`@getpaseo/plugin`, `getpaseo/plugins`)
- **What Paseo has:** Install once on the daemon (`paseo plugin add owner/slug`) → server entry (`index.server.ts`) registers Zod-validated RPCs, blocking/observing lifecycle hooks (`agent.create.before`, `worktree.create.after`), and custom providers; client entry (`index.client.tsx`) automatically renders UI panels, sidebar badges, Command Center items, slash commands, and custom editors (`paseo-editor-plus` CodeMirror+LSP, Commit Diff, PDF viewer, Telegram/Feishu/smartwatch notifiers) across Desktop, Web, iOS, and Android. Includes in-app **Plugin Scorecards** (`v0.19.0`).
- **Gannet gap:** No plugin/extension API or registry (only a single hardcoded `apps-builtin/changes/index.html`).

### 3.7 Scriptable CLI (`paseo run/ls/attach/send/wait`), TypeScript SDK (`@getpaseo/client`) & Docker Headless Daemon
- **What Paseo has:** Full Docker-style CLI (`paseo run --provider ... --worktree ...`, `paseo ls --json`, `paseo attach`, `paseo send`, `paseo wait`, `paseo reload`), programmatic `@getpaseo/client` SDK, and official Docker image (`ghcr.io/getpaseo/paseo:latest`) for VPS/devbox deployment.
- **Gannet gap:** `gannetd` CLI only covers host admin (`serve`, `start`, `add`, `invite`, `pair`, `name`, `relay`, `hello`). No CLI commands to create/list/message/wait on sessions, no client SDK, no official Docker deployment story.

### 3.8 Daemon-Independent Terminal Worker (Restart-Resilient PTYs)
- **What Paseo has:** PTYs live in a **separate terminal worker process** with headless `xterm` serialization, so upgrading or restarting the Paseo daemon never kills active shells or dev servers.
- **Gannet gap:** `portable-pty` sessions live inside `gannetd` (`crates/gannetd/src/machine/terminals/`). Restarting or updating `gannetd` terminates every open terminal and dev server.

### 3.9 AI Auto-Review ("Guardian") Permission Mode
- **What Paseo has:** Classifier-backed **Auto-review** permission mode (notably native with Codex) that evaluates shell/tool approval requests against a risk policy to auto-approve safe operations, deny dangerous ones, and escalate ambiguous ones to the user.
- **Gannet gap:** Static shell-command parser (`crates/gannetd/src/agent/always.rs`) auto-allows routine `git`/`gh` commands and synthesizes safe "Allow always" rules, but cannot semantically judge arbitrary build/test/network commands — pushing more approval taps to the user's phone.

### 3.10 Platform Breadth (Android, Web, Linux) + First-Class Provider Breadth & Provider Profiles (`extends`)
- **What Paseo has:** Production **Android (Google Play)**, **Web app**, and **Linux desktop** alongside macOS/iOS/Windows. First-class adapters for **OpenCode, GitHub Copilot, Pi, Muse Code** in addition to Claude Code/Codex/Antigravity, plus **provider inheritance (`extends`)** (custom `ANTHROPIC_BASE_URL` proxies, per-provider `disabledTools` scoping), **named Agent Profiles** (model + thinking level + delegation hints), and built-in orchestration skills (`/paseo-handoff`, `/paseo-advisor`, `/paseo-committee`).
- **Gannet gap:** No Web client; Android is minimal scaffolding (no push, QR scanner, Ghostty VT, or build script); Linux lacks Ghostty VT, screen capture, and packaging. Only 3 first-class agents (Claude Code, Codex, Antigravity) with no provider inheritance, per-provider tool scoping, or named Agent Profiles.

---

## 4. Challenging Gannet's Existing Features & Design Bets

### Challenge 1: "One column, not an IDE" Creates Desktop Review Friction
- **Current bet:** Single-column conversation (`README.md:3`), terminal one gesture away, diffs in a separate view, no inline diff commenting.
- **Challenge:** One-column shines on **iPhone**, where Paseo's richer layout feels crowded. On **desktop**, however, the bottleneck in agentic engineering is *reviewing* diffs and verifying output. Having to switch away from chat to view a diff — and being unable to highlight lines in that diff to comment straight back to the agent — adds avoidable friction compared to a desktop split pane (Chat + Diff/Terminal) with inline line-range comments.
- **Suggested direction:** Keep one-column as the default and mobile identity, but add **optional desktop side-by-side Diff/Terminal docking** and **line-range review comments** in `nsh_base::diff_view` (reusing the quoting mechanic already built for Plan Review in `src/screens/review.rs`).

### Challenge 2: Mobile-First Identity Without Voice (or Android/Web)
- **Current bet:** Heavy investment in phone workflows (E2EE APNs push + iOS NotificationService, Face ID Mac unlock, iOS QR scanner, live mobile touch control of simulators/screens), yet **zero voice input** and **iOS-only mobile**.
- **Challenge:** If a person truly drives agents from their phone away from their desk, thumb-typing multi-sentence technical prompts is the #1 friction point. Paseo grew to 27k stars starting from push-to-talk voice alone. Meanwhile, zero Web client and unfinished Android exclude every non-iPhone device and locked-down browser.
- **Suggested direction:** Adding **push-to-talk dictation** (using Apple's native Speech framework / on-device Whisper or Parakeet) on iOS & macOS is dramatically higher leverage than almost any desktop-only feature.

### Challenge 3: Strict ACP-Only Coupling + Brittle Per-Agent Side-Channel Hacks
- **Current bet:** Exclusively ACP over stdio with 3 hardcoded known agents (`crates/gannetd/src/agent/known.rs`), yet `quota.rs`, `acp.rs`, and `install.rs` carry fragile vendor-specific workarounds (Google Go manifest scraping, undocumented Claude `--cli` `get_usage` + Keychain fallback, Codex `app-server` `$0.04`/credit constant, `_meta.antigravity`).
- **Challenge:** We absorb the maintenance burden of vendor-specific quirks while still missing popular harnesses (**OpenCode, Pi, GitHub Copilot CLI, Gemini CLI**) and **named Agent Profiles** (e.g., custom base URLs, per-profile model/thinking presets, tool restrictions).
- **Suggested direction:** Keep ACP as the clean core transport (many harnesses including OpenCode/Gemini/Copilot already support or wrap ACP), expand the built-in registry presets beyond 3 agents, and introduce declarative **Agent Profiles** (inheriting from a base agent with custom env, model/effort defaults, and MCP tool allow/deny lists).

### Challenge 4: Worktrees Without Project Setup Hooks & Daemon-Coupled PTYs
- **Current bet:** Raw worktree creation in `files/worktree.rs` and in-process `portable-pty` terminals inside `gannetd`.
- **Challenge:**
  1. Real repos fail in bare worktrees without `.env` copying or `setup`/`teardown` hooks — wasting agent turns and tokens rediscovering local setup on every session.
  2. Coupling PTYs inside `gannetd` makes daemon updates/restarts destructive to active shells and dev servers.
- **Suggested direction:** Add `.worktreeinclude` + lightweight repo config (`gannet.toml` or compatible `paseo.json` `worktree.setup`/`teardown`) first (huge win, tiny code); split PTYs into a small `gannet-pty` sidecar worker before `gannetd` auto-updates roll out broadly.

### Challenge 5: Static Shell Allowlists vs. Unattended Mobile Approval Fatigue
- **Current bet:** `crates/gannetd/src/agent/always.rs` parses shell syntax to auto-allow safe `git`/`gh` commands and synthesize per-session "Allow always".
- **Challenge:** On mobile, every non-git test runner, build tool, or local script triggers a push notification and stalls the agent until the user taps Allow. Paseo's **Auto-review Guardian** solves mobile stalls without resorting to YOLO mode.
- **Suggested direction:** Keep Gannet's deterministic `expected_head_sha` + hard gates on irreversible outward actions (`gh pr merge`, `git push --force`, `rm -rf`), and layer an optional **Guardian reviewer** for routine local commands when the user is away from desktop.

### Challenge 6: GUI-Only Triggering vs. Scriptability & Automation
- **Current bet:** `gannetd` CLI only configures pairing/relays/folders; sessions only start from GUI or MCP `start_session`.
- **Challenge:** Developers live in shells, CI, Slack, and issue trackers. Adding `gannet run / ls / send / wait` over `gannet-client` (which already exists as a headless crate!) is low-effort and immediately unlocks shell scripting, Alfred/Raycast launchers, and lightweight cron/webhook automation without needing to build a giant Paseo Hub server right away.

### Challenge 7: Niche Maintenance Sinks Worth Scrutinizing
- **3 vendored NSH patches (`patches/nsh-*`):** Necessary today, but represents ongoing upstream rebase risk.
- **`gannet-relay` (`README.md:81`):** Still untested on a real server with TLS certificates — either battle-test it or lean clearly on `iroh` public relays + Tailscale until self-hosted relay demand justifies hardening.
- **`apps-builtin/changes/index.html`:** Orphaned single-file HTML viewer while Gannet already has a native `nsh_base::diff_view` — decide whether `apps-builtin` is evolving into a real lightweight extension/viewer surface or dead weight to delete.
- **Custom Rust Mermaid flowchart-only renderer (`src/ui/session/drawing/flowchart.rs`):** Only handles flowcharts while agents frequently emit sequence/state/ER diagrams (which fall back to raw code). Meanwhile `draw` (inline SVG) already handles arbitrary diagrams cleanly!

---

## 5. Gannet's Real Moats — What NOT to Sacrifice

Do **not** chase Paseo into becoming a heavy Electron/Node/plugin platform. Protect Gannet's genuine advantages:

1. **Native Rust + Ghostty VT Efficiency:** Zero Chromium/Electron RAM bloat, zero frozen webviews, native scrolling, real Ghostty terminal fidelity, low battery draw — directly answering Paseo's #1 community complaint.
2. **True End-to-End Encrypted Push Notifications (ChaCha20-Poly1305):** Paseo leaks push text through Expo Push (`exp.host`). Gannet's sealed payloads decrypted solely inside iOS `NotificationService.swift` are strictly stronger privacy.
3. **True Peer-to-Peer Multi-Computer Mesh + Cooperative Claims + File Transfers:** An agent on Mac spawning Codex on a paired Windows PC, coordinating shared hardware via cooperative `claim` mutexes, and pulling build artifacts back via `handed/`→`received/` over iroh QUIC is uniquely differentiated.
4. **Live Interactive iOS Simulator / Android Emulator + Remote Desktop + Face ID Mac Unlock:** Unmatched for mobile/desktop native developers — Paseo has no equivalent for touching a live simulator from your phone or unlocking a locked Mac TCC prompt via Face ID.
5. **Quota-Aware Auto-Pause/Resume + `expected_head_sha` GitHub Safety Gates:** Practical, trust-building operational polish that keeps overnight runs alive and prevents stale-SHA merges.
6. **Zero-Infra Onboarding:** Bundled `gannetd`, macOS LaunchAgent, auto-installed/auto-updated ACP agents, and SPAKE2 8-digit LAN pairing with zero Node/npm/Docker setup.

---

## 6. Recommended Priority Roadmap (High-Leverage Steals)

| Priority | Feature to Adopt | Effort | Why It Matters Most for Gannet |
|---|---|---|---|
| **P0** | **Push-to-Talk Voice Dictation (iOS & macOS)** | Medium | Completes Gannet's phone-first promise; kills #1 mobile UX friction |
| **P0** | **Worktree `.worktreeinclude` + `setup`/`teardown` hooks** | Small | Makes parallel worktrees actually work on real repos out of the box |
| **P0** | **Inline Line-Range Diff Comments → Chat** | Small–Med | Massive daily review upgrade; reuses Plan Review quote mechanics |
| **P1** | **CLI Session Commands (`gannet run/ls/send/wait`)** | Small | `gannet-client` already exists! Unlocks scripting, launchers & automation |
| **P1** | **Agent Profiles (`extends`, custom env/URL, tool scoping) + OpenCode/Pi/Copilot presets** | Medium | Expands addressable audience without abandoning ACP architecture |
| **P1** | **Desktop Optional Split View (Chat + Diff / Terminal)** | Medium | Closes desktop review gap while keeping mobile one-column clean |
| **P2** | **Daemon-Independent PTY Worker + In-Daemon Schedules/Heartbeats** | Medium | Prevents terminal loss on daemon restart; enables nightly/recurring runs |
| **P2** | **Guardian Auto-Review Permission Mode (optional)** | Medium | Cuts phone approval fatigue while keeping hard gates on outward actions |
| **Skip (for now)** | Unsandboxed Node Plugin Runtime / Electron Browser Clone | High | High security & complexity tax; protect Gannet's lean native Rust moat |
