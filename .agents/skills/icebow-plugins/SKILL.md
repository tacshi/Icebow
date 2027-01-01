---
name: icebow-plugins
description: 'Author, test, and propose Icebow host plugins (`icebow-plugin.json` + `icebow-plugin/1` stdio JSON-RPC + `"tier": "mcp"` bridges). Use whenever creating or modifying plugins in `~/.icebow/plugins/`, `plugins/`, Stage Canvases (`window.icebow.call`), `/spells` (prompt or draft), context-menu `"actions"`, `@prefix:` context sources, durable schedules, sessions on a schedule (`scheduled_sessions`), incoming webhooks (`webhooks` / `plugin.webhook`), custom providers/quotas, custom file openers, speech recognizers for dictation (`recognizers`), or calling `propose_plugin`.'
---

# Icebow Plugins

Icebow plugins install once on the host daemon (`icebowd` under `<ICEBOW_HOME>/plugins/<id>/icebow-plugin.json`) and project natively across desktop and mobile over `icebow/2` without shipping executable client bundles.

## Choose the Lightest Tier

1. **`"tier": "declarative"` (Zero Process):**
   Pure `icebow-plugin.json` + sibling `.md` / `.html` files. Supports `/spells` (`"commands"` with `"prompt"` or `"template"`, giving `"prompt"` or `"draft"`), context-menu `"actions"` with `"prompt"` or `"template"`, bundled agent skills (`"skills": "skills"` pointing to `<name>/SKILL.md` folders), static Right Stage Canvases (`"canvases"`), sessions on a schedule the person sees and controls (`"scheduled_sessions"`), background Markdown prompts on a timer (`"schedules"` with a `"prompt"`), custom ACP agent wrappers (`"providers"`), and Stage/desktop file openers (`"openers"`).
2. **`"tier": "mcp"` (Stdio or Streamable HTTP MCP Bridge + MCP Apps):**
   Mounts an unmodified stdio MCP server (`"runtime": { "command": [...] }`, or via `icebowd plugin add-mcp <id> -- <cmd...>`) or a remote Streamable HTTP MCP server (`"runtime": { "transport": "streamable_http", "url": "https://...", "auth": "<auth_id>" }`) into Icebow's `EffectScope`, OS sandbox, Host Connectors / Keychain `secret_env`, and 5-strike circuit breaker, exposing `plugin_<id>__<tool>` to every agent on the host. Supports **MCP Apps (`io.modelcontextprotocol/ui`)**: Icebow advertises `text/html;profile=mcp-app`, fetches `ui://` HTML resources from tools declaring `_meta.ui.resourceUri` (or embedded `ui://` resources), enforces validated `_meta.ui.csp` allowlists, renders them as interactive inline cards with an "Open in side panel" action, and proxies app-initiated `tools/call` and `resources/read` requests.
3. **`"tier": "subprocess"` (`icebow-plugin/1` JSON-RPC 2.0 over stdio):**
   Full host plugin capable of bidirectional Stage RPCs (`window.icebow.call`), `@prefix:` live autocomplete and context injection (`"sources"`), synchronous pre-hooks (`"interceptors"`), durable SQLite `Seq` post-hooks (`"hooks"`), durable cron/interval triggers (`"schedules"` + `triggers.schedule`), timeline cards (`sessions.post_card`), Results Tray links (`sessions.link_item`), loop-guarded session wakes (`sessions.create` / `sessions.send`), and live `AgentQuota` feeds (`providers.report_quota`).

## Manifest Structure (`icebow-plugin.json`)

```json
{
  "id": "my-plugin",
  "name": "My Plugin",
  "version": "0.1.0",
  "description": "One-sentence description shown in Settings -> Plugins.",
  "icon": "sparkles",
  "update": { "github": "owner/repo", "subdir": "plugins/my-plugin" },
  "tier": "subprocess",
  "platforms": ["macos", "windows", "linux"],
  "strict": false,
  "runtime": {
    "command": ["node", "server.mjs"],
    "persistent": false,
    "single_host": false,
    "env": { "LOG_LEVEL": "info" },
    "secret_env": { "SERVICE_API_KEY": "SERVICE_API_KEY" }
  },
  "inject": ["canvas", "dock", "haptics", "audio", "notices", "speech", "auth", "approvals", "tools", "sources", "triggers", "providers", "sessions.read", "sessions.wake", "schedules", "jobs", "storage", "secrets"],
  "permissions": {
    "network": ["api.example.com", "*.example.com", "config:server_url"],
    "filesystem": "none",
    "secrets": ["SERVICE_API_KEY"],
    "auth": ["google"]
  },
  "hooks": ["session.turn.after", "ci.failed"],
  "interceptors": ["session.turn.before"],
  "schedules": [{ "id": "heartbeat", "every_secs": 300 }],
  "webhooks": [
    {
      "id": "issues",
      "label": "Linear issues",
      "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" }
    }
  ],
  "scheduled_sessions": [{ "id": "triage", "title": "Morning triage", "request": "Triage new issues.", "time": "09:00", "days": ["mon", "tue", "wed", "thu", "fri"] }],
  "canvases": [{ "id": "panel", "title": "My Panel", "file": "ui/panel.html", "focus": "passive", "state": {} }],
  "dock": [{ "id": "panel", "label": "My Panel", "icon": "sparkles", "canvas": "panel" }],
  "openers": [{ "id": "stage-view", "name": "Inspect in My Panel", "canvas": "panel" }],
  "recognizers": [{ "id": "large", "name": "Whisper large", "languages": ["en", "zh", "ja"] }],
  "actions": [
    { "id": "read", "label": "Read aloud", "icon": "sparkles", "on": ["reply", "selection"] },
    { "id": "explain", "label": "Explain this", "on": ["selection", "diff"], "template": "Explain this:\n\n{{input}}" }
  ],
  "commands": [
    { "name": "my-spell", "description": "Run custom workflow", "hint": "<arg>" },
    { "name": "standup", "description": "Draft today's standup", "gives": "draft" }
  ],
  "skills": "skills",
  "sources": [{ "prefix": "myitem", "label": "My Items", "placeholder": "Search items..." }],
  "config": [
    { "key": "project_key", "label": "Project Key", "kind": "string", "default_value": "ENG" },
    { "key": "reply_model", "label": "Agent & model", "kind": "agent_model", "default_value": {} }
  ],
  "secrets": [{ "key": "SERVICE_API_KEY", "label": "Service API Key", "description": "Stored in host OS Keychain" }],
  "auth": [{ "id": "google", "provider": "google", "label": "Google Calendar", "scopes": ["https://www.googleapis.com/auth/calendar.readonly"] }],
  "tools": [
    {
      "name": "lookup",
      "description": "Looks up an item.",
      "read_only": true,
      "auto_allow": true,
      "untrusted_output": true,
      "input_schema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
    },
    {
      "name": "send_item",
      "description": "Sends an external action (host always asks the person first).",
      "approval": "always",
      "input_schema": { "type": "object", "properties": { "to": { "type": "string" } }, "required": ["to"] }
    }
  ]
}
```

### Naming & Safety Rules

- **`id` / tool / command / opener / schedule slugs:** `1..=40` chars, starts with `a-z`, uses `a-z0-9-_` (`id` cannot contain `__`, end with `_`, or match reserved names `agent`, `icebow`, `host`, `auto`, `custom`, `plugin`, `data`, `secrets`, `installed`).
- **`icon`:** Optional, for the plugin and for each `dock` item: `mail`, `calendar`, `inbox`, `board`, `chat`, `globe`, `doc`, `people`, `bell`, `bolt`, `chart`, `code`, `folder`, `terminal`, `sparkles` or `plug`. Any other name shows `plug`; image files are not supported. A plugin without one shows the icon of its first `dock` item. It appears in `Settings -> Plugins`, beside the plugin's `@prefix:` suggestions and on its timeline cards.
- **`platforms`:** Optional OS allowlist (`macos`, `windows`, `linux`); empty or omitted means all.
- **`strict`:** Makes a failing interceptor fail closed: `worktree.setup` aborts, `worktree.teardown` blocks, `permission.classify` falls back to `ask`. Without it, and always for the other interceptors, a failure is skipped.
- **`"tier": "mcp"` limits:** Cannot declare `hooks`, `interceptors`, `sources` or `schedules`.
- **`mesh` removed:** Do not list `mesh` in `inject`. New installs and updates that list it are refused; already-installed plugins still load with a warning in `trouble`.
- **`config[].per_computer`:** Settings sync between paired computers. `"per_computer": true` keeps a value on each computer instead, for what belongs to one of them, such as a tunnel or a path. `Settings -> Plugins` then shows the setting once for each computer.
- **`sources[].prefix`:** `2..=24` chars, starts with `a-z`, not `w`, `file`, `session`, `role`, `agent`, `icebow`, `host`. Source item IDs must be `1..=64` ASCII chars (`a-zA-Z0-9-_.:/`).
- **`recognizers`:** Up to 8, `subprocess` tier with `"speech"` in `inject`. See [Speech Recognizers](#speech-recognizers-recognizers). `languages` is optional: leave it out for one that takes any.
- **`actions` & draft `"commands"`:** Up to 6 `"actions"` per plugin (`on`: `"reply"`, `"selection"`, `"file"`, `"diff"`, `"pull"`). With `"template"` or `"prompt"` (no process needed), an action works in any tier and produces a draft; otherwise `subprocess` handles `plugin.action`. A command with `"gives": "draft"` puts its answer in the message box instead of sending (`"gives": "prompt"` is the default). See [Actions & Drafts](#actions--drafts).
- **`webhooks`:** Up to 8, `subprocess` tier only. See [Webhooks](#webhooks-webhooks). Secret keys starting with `__icebow_` are reserved for Icebow.
- **Bundled skills (`"skills"`):** Optional relative directory (works in all tiers, no `inject` needed) containing `<name>/SKILL.md` subdirectories (plus optional sibling UTF-8 reference files). Each `SKILL.md` starts with YAML frontmatter (`name` matching the folder slug, non-empty `description` ≤ 1 KB). Icebow appends a compact `<plugin_skills>` index (`<plugin>/<skill>: <description>`) to main-session agent spawn instructions (skipped for `@role` sidecars) and exposes a read-only, auto-allowed `read_plugin_skill` MCP tool (`{ plugin, skill, path? }`) only while at least one enabled plugin declares skills. Limits: `SKILL.md` and each reference file ≤ 64 KB, ≤ 16 skills per plugin, no symlinks, no `scripts/` execution.
- **Sibling assets (`file`, `prompt`):** Must be clean relative paths inside the plugin folder (no `..` or symlinks).
- **Named-server network & sandbox isolation:** `permissions.network` accepts `false`/`[]` (network blocked), `true`/`["*"]` (any server, shown plainly in approvals and `Settings -> Plugins`), or a list of named servers: exact domains (`"api.linear.app"`), wildcards with `*.` before at least two labels (`"*.slack.com"`, excluding the apex itself), optional `:port` (default `443`, HTTPS only, public IPs only), and `"config:<key>"` referencing a declared `string` setting (the only way to allow `localhost`, local/private networks, raw IPs, or plain `http://`; empty allows nothing, updates live when the setting changes, closes open connections if a server is removed, and names any non-empty `default_value` server in install approvals and update warnings). `icebowd` enforces named servers via a per-process proxy with OS sandbox rules (macOS Seatbelt denying `network*`, `lsopen`, and all `mach-lookup` except `com.apple.system.opendirectoryd.libinfo`, opening only `localhost:<port>`; Linux `bwrap --unshare-net` with Unix-socket forwarder; Windows Node.js preload script — non-Node programs with named servers are refused on Windows). On macOS a plugin without unrestricted network can ask no system service but the one for user accounts, so programs that need another one (the pasteboard, `cfprefsd`) must do without it. As that includes `trustd`, native macOS programs that validate TLS certificates through `Security.framework` / `trustd` (including Go's default `crypto/x509` verifier, unless using an in-process root pool) need `["*"]`; Node.js, Python (OpenSSL), and Rust (`webpki-roots`/OpenSSL) validate certificates in-process and work with named servers. Plugins with named servers receive standard `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` plus `NODE_USE_ENV_PROXY=1`; Node.js must be `>= 24.5.0` or `>= 22.21.0` (older system `node` binaries are refused or wait for Icebow's Node.js 24 download). Plugin subprocesses run with `env_clear()` and cannot access `<ICEBOW_HOME>` (`icebowd.sock`, `state.sqlite*`, `plugins/secrets`), OS Keychain IPC, or user credential dotfiles.
- **Node.js:** A `command` that starts with a plain `node` runs on the copy of Node.js 24 that Icebow downloads to `<ICEBOW_HOME>/runtimes/node` once such a plugin is enabled, so users need none of their own. The `node` on `PATH` serves until it is there and when it cannot be downloaded, provided it meets the plugin's requirements (for named servers, `>= 24.5.0` or `>= 22.21.0`). `ICEBOW_NODE`, set for `icebowd` to the full path of a `node`, goes before both. `npx` and `npm` still need Node.js on the computer. A `node` named by its path is used as it is, and its version is not checked before it starts.
- **Windows file restrictions:** Unless `permissions.filesystem` is `"host"`, Windows refuses to start a plugin through a batch script (`npx`, `npm` and other `.cmd` / `.bat` commands), with a Node.js older than 20, or with a Node.js inside the plugin's own folder, as it cannot limit which files those read. For the same reason it refuses Node.js options before the script, other than harmless ones such as `--no-warnings` or `--max-old-space-size`. Use `["node", "server.mjs"]`; for an npm package, install it and run its script by full path with `node`. Any other program with `"filesystem": "none"` runs in an AppContainer: it must be in the plugin's folder or installed for all users (Program Files), and it cannot reach servers on `localhost`.
- **Agent environment allowlist:** `worktree.setup` and `agent.spawn.before` can only inject `PLUGIN_[A-Z0-9_]+` environment keys into host agents.
- **Connectors, secrets & tool policies:** Never hardcode tokens in `icebow-plugin.json` or Canvas state. Prefer `auth` + `permissions.auth` (backed by `Settings -> Connectors`) over per-plugin `secrets` for supported SaaS accounts (Google, Microsoft, Linear, Slack, Notion, Atlassian, Figma, Discord, GitHub, GitLab, Bitbucket, Codeberg) so one connected account can be shared across plugins and synced securely. Reserve `secrets` + `permissions.secrets` for custom services or keys without a connector. `auto_allow` and `read_only` tool flags are honored strictly from the approved `icebow-plugin.json` manifest.

## Sessions on a Schedule (`"scheduled_sessions"`)

Sessions the plugin starts on a schedule, listed with the person's own in `Settings -> Schedules` under a badge with the plugin's name. They need `"schedules"` in `inject`, and work in every tier. `"schedules"` in the manifest is something else: timers that `Settings -> Schedules` does not list, which call a `subprocess` plugin (`plugin.trigger`) or start a session with the `prompt` of a `declarative` one.

- **Fields:** `id`, `title`, `request` (or `prompt`, a file of the plugin), and `time` (`"HH:MM"`, or `":MM"` for hourly) with optional `days`, `every_hours` (2-12) and `between`. Optional: `agent` (an agent's id, such as `claude-agent-acp`), `only_if` (`"always"` or `"new_commits"`), `worktree` (`"share"` or `"new"`), `quiet_when_clear`, `memory` (`"fresh"` or `"last_summary"`), `on_overlap` (`"skip"` or `"cancel_previous"`), `skip_if_late_mins`, `max_mins`, `on_ac_power`.
- **On or off:** those in the manifest start on when the person installs the plugin, as they approved them then. All others stay off until the person turns them on: those of a built-in plugin that Icebow added turned off, and those that come with an update or through `schedules.set`. One with `only_if: "new_commits"` is off while it has no project.
- **Changing one that is on:** what the person turned on is what it did then. `schedules.set` can change its `title`; once it changes anything else (`request`, its times, `only_if`, `worktree` and the other options) the schedule is off again until the person turns it back on. An update of the manifest shows what it changes before the person takes it, and leaves it on.
- **Paired computers:** each keeps the schedules, and the one the person picked for the plugin runs and lists them. `schedules.set` and `schedules.list` answer with `runs_here`.
- **The person's to choose:** on or off, agent and project. Changes by the plugin or an update keep these. The manifest cannot set `project` or `once`, and neither way can set `paused`, `model`, `effort` or a command as the check.
- **Removing:** the person cannot remove one, only turn it off or make a copy of their own. Turning the plugin off pauses them; uninstalling removes them. Sessions already started stay.
- **Limit:** 20 in the manifest. `schedules.set` adds no more once the plugin has 20 in all.

## `icebow-plugin/1` Stdio Protocol

Newline-delimited JSON-RPC 2.0 over `stdin` / `stdout` (`stderr` logs to `host.log` and updates `trouble` in `Settings -> Plugins`).

### Host -> Plugin Requests

- `plugin.initialize` (`{ protocol, pluginId, dataDir, sandboxed, config, owns_host }`) -> `{ ready: true }` (`owns_host` is `false` on non-owning paired computers when `runtime.single_host` is `true`)
- `plugin.call` (`{ method, params, session?, canvas? }`) — invoked by `window.icebow.call(method, params)` from a Stage Canvas
- `plugin.tool_call` (`{ tool, arguments, session }`) -> `{ text: "..." }` (or structured JSON)
- `plugin.command` (`{ command, args, session }`) -> `{ prompt: "..." }` or `{ draft: "..." }` (1.5 s for `"gives": "prompt"`, 15 s for `"gives": "draft"`)
- `plugin.action` (`{ action, on, item }`, 15 s) -> `{}` | `{ say: "..." }` | `{ draft: "..." }` | `{ open_canvas: "<slug>" }` (see [Actions & Drafts](#actions--drafts))
- `plugin.source_query` (`{ prefix, query, session? }`) -> `{ items: [{ id, title, subtitle?, url? }] }`
- `plugin.source_resolve` (`{ prefix, id, session }`) -> `{ prepend_context: "...", link?: { title, url?, canvas?, kind_label? } }`
- `plugin.card_action` (`{ session, card_id, action_id, payload }`) -> `{ ... }`
- `plugin.intercept` (`{ interceptor, payload }`), each with its own deadline:
  - `worktree.setup` (15 s) -> `{ env?, abort? }`
  - `worktree.teardown` (10 s) -> `{ block_reason? }`
  - `agent.spawn.before` (1.5 s) -> `{ env?, append_instructions?, disable_tools? }`
  - `session.turn.before` (1.5 s) -> `{ prepend_context? }`
  - `session.compact.before` (1.5 s) -> `{ instructions? }`, a string or list of what the summary must keep, added to the person's compaction instructions. The payload has `session`, `mode`, `instructions`, `used_tokens`, `context_window`, `folders`, `projects`. Sidecar sessions are skipped.
  - `permission.classify` (3 s) -> `{ verdict: "allow" | "ask" | "deny", reason? }`. Only called when Guardian's own rules cannot decide, so it never overrides them. Any plugin's `deny` wins; `ask` abstains, so another plugin may still allow, and if none does the person is asked.
- `plugin.hook` (`{ seq, event, session?, payload, at_ms }`) — durable `Seq` post-hook for the events named in `"hooks"` (see below)
- `plugin.canvas_event` (`{ session, canvas, action, payload }`) — sent when a Canvas this plugin opened calls `window.icebow.emit(action, payload)`; `subprocess` tier only
- `plugin.trigger` (`{ id, scheduled_ms, fired_ms, payload }`) — durable cron/interval fire
- `plugin.webhook` (`{ id, delivery, headers, body, body_encoding?, received_ms }`) — incoming webhook verified and stored by `icebowd` (15 s deadline, tried up to 3 times; `body_encoding: "base64"` when the raw body is not valid UTF-8)
- `plugin.speech.start`, `plugin.speech.sound`, `plugin.speech.finish`, `plugin.speech.cancel` — see [Speech Recognizers](#speech-recognizers-recognizers)
- `plugin.steps` (`{ session, turn }`) — notification (no `id`) pushed while following `session` via `sessions.follow`, each time its `sessions.steps` answer changes (at most once a second per session, always with the latest state; the turn's end is always told once)
- `plugin.config_changed` (`{ config }`), `plugin.host_changed` (`{ owns_host }`), `plugin.connector_changed` (`{ provider, accounts }`) & `plugin.shutdown` (`{}`)

### Hook Events (`"hooks"`)

Spell names exactly: the manifest does not validate them, so a misspelled hook never fires. Set `"observe_own_turns": true` in `icebow-plugin.json` if a plugin needs to observe post-hooks (such as `session.turn.after` or `session.asked`) for turns it originated via `sessions.wake` (for example, to relay replies back to Discord or Slack). While a self-origin hook is in flight, `sessions.create`, `sessions.send`, and `sessions.reply_question` are rejected by the host loop guard so hooks cannot trigger recursive wakes.

| Event | Payload, besides `session` |
| --- | --- |
| `session.turn.after` | `turn`, `finished`, `state`, `agent`, `says`, `reply`, `files_changed`, `checkpoints`, `checks`, `origin_plugin` |
| `session.asked` | `request_id`, `title`, `what`, `questions`, `question_items`, `origin_plugin` |
| `session.state.changed` | `state`, `turn` |
| `session.settled` | — |
| `session.rewound` | `to_seq`, `remaining_turns` |
| `session.forked` | `parent`, `child`, `before` (in place of `session`) |
| `session.compacted` | `compaction_id`, `status`, `trigger`, `before_tokens`, `after_tokens`, `summary`, `error` |
| `file.handed` | `files` |
| `dev_server.started` | `terminal_id`, `name`, `folder`, `port`, `url`, `status` |
| `dev_server.stopped` | `stopped` |
| `pr.event` | `kind` (`opened` or `merged`), `pr`, `head_sha`, and `url` when opened |
| `pr.merged` | `pr`, `head_sha` |
| `pr.closed` | `pr` |
| `ci.passed` | `pr`, `branch`, `head_sha` |
| `ci.failed` | `pr`, `failed_checks`, `url`, `head_sha` |

### Plugin -> Host Callbacks (gated by `"inject"`)

- Always available: `config.get`
- `"storage"`: `storage.get`, `storage.set`, `storage.delete`, `storage.list`
- `"secrets"`: `secrets.get` (`{ key }` must be in `permissions.secrets`)
- `"canvas"`: `canvas.open` (accepts `display: "inline" | "stage"` and optional `height` for session-scoped canvases), `canvas.update`, `canvas.read`, `canvas.close`
- `"dock"`: `dock.set_badge` (`{ id, count?, dot?, tone?, clear? }` on a declared `dock[].id`; cleared automatically on disable/crash/reload)
- `"haptics"`: `haptics.play` (`{ target?: "auto" | "device" | "controller" | "all", style?: string, events?: [{ kind?: "transient" | "continuous" | "selection" | "success" | "warning" | "error", at_ms?, duration_ms?, intensity?, sharpness?, low_frequency?, high_frequency? }], intensity?, sharpness?, duration_ms?, low_frequency?, high_frequency? }` — plays arbitrary multi-event haptic timelines up to 128 events / 30 s or shorthand styles across connected device UI haptics over `icebow/2` and desktop game controllers), `haptics.set_trigger` (`{ side?: "left" | "right" | "both", mode?: "off" | "feedback" | "slope" | "weapon" | "vibration" | "zones" | "raw", start_position?, end_position?, strength?, start_strength?, end_strength?, frequency?, zone_strengths?: [0..1; <=10], raw_bytes?: [u8; <=11] }` — DualSense adaptive triggers on macOS; returns `controller_handled: false` on Windows/Linux), `haptics.stop` (`{ target? }`), `haptics.status` (`{}` -> live connected UI client & game controller capability flags). Controller support: macOS supports CoreHaptics for Xbox/DualSense/Switch Pro plus raw DualSense USB/Bluetooth rumble & adaptive triggers; Windows supports XInput rumble for Xbox controllers; Linux relays device haptics over `icebow/2`. Rate-limited to 60 commands / 10 s per plugin; physical actuators are shared (last writer wins per actuator), while `haptics.stop` and disable/reload/crash unwinds only reset actuators owned by that plugin.
- `"audio"`: `audio.play` (`{ data?: <base64> | file?: <path inside the plugin's data folder>, session?, device?, title?, volume?: 0..1, rate?: 0.5..2, queue? }` -> `{ play_id, device, state }`) plays a sound on one device: the one called `device` (`"here"` is this computer), else the one the person last wrote to `session` from, else this computer or the only device Icebow is open on. Pass `session` whenever the sound belongs to one. With Icebow open on several other devices and none of these to go by (after a restart of the host, or in a scheduled session), it fails and names the devices, so let the person choose a `device` in the plugin's config. `data` is for sounds of up to 1 MB, as one message may hold 2 MB: write a larger one to the data folder (`ICEBOW_PLUGIN_DATA_DIR`) and pass `file`. It replaces what plays there, also of other plugins, unless `queue: true` has it wait its turn, which is how to speak a long text piece by piece. MP3, M4A and WAV play everywhere, AAC, FLAC and Ogg on most devices; 16 MB per sound, at most 32 sounds and 32 MB waiting per plugin. `audio.stop` (`{ play_id? }`, all of the plugin's without one) and `audio.status` (`{}` -> `{ plays: [{ play_id, device, state, error? }] }`, `state` being `waiting | playing | ended | stopped | failed`). The person sees the plugin's name and `title` with a Stop button, and dictating stops all sound, with what comes meanwhile waiting until it is over. Sound also stops when the device's headphones are unplugged, a call comes in, or its link to the host is lost. Sounds go on when the plugin's process exits and stop when it is disabled, reloaded or removed. A phone plays only while Icebow is open on it, and Linux ignores `rate`
- `"notices"`: `notices.post` (`{ id, title, body?, session? }` -> `{ shown, why? }`) and `notices.clear` (`{ id }`). Shows a notice everywhere a session's own news shows: open connected apps, and phones by sealed push (with an opaque collapse key derived per phone from the plugin and `id` via HMAC-SHA256 under the phone's push key, so posting the same `id` again replaces the first without exposing the plugin or `id` to the push service). The host puts the plugin's display name first (`"<Name> · <title>"`). Pressing it opens `session` (which must exist on this host; otherwise the call is refused), or opens the app when `session` is omitted. Limits: 3 per minute and 20 per hour per plugin (tracked on the host across plugin restarts), `id` 1–128 non-whitespace chars, `title` ≤ 80 chars, `body` ≤ 240 chars; past any limit the call fails and says when to try again. The person can turn notices off per plugin in `Settings -> Plugins` (the app's own notification setting still applies); when turned off, `notices.post` returns `{ shown: false, why }` without consuming rate-limit quota. `notices.clear` dismisses the notice in open, connected apps only; one already pushed to a sleeping phone stays until the person deals with it (there is no silent push path). Notices have no buttons: for a choice, post a timeline card (`sessions.post_card`) and a notice pointing to that `session`.
- `"speech"`: `speech.partial`, `speech.failed`, `speech.status` — see [Speech Recognizers](#speech-recognizers-recognizers)
- `"auth"`: `auth.list_accounts` (`{ auth_id }`), `auth.get_token` (`{ auth_id, account_id?, scopes? }` — returns `{ account_id, access_token, credential, expires_at_ms, scopes }`, where `credential` is `"oauth"` for `Authorization: Bearer <token>` or `"api_key"` for a personal API key formatted per provider, e.g. bare `Authorization: <key>` for Linear, `X-Figma-Token: <key>` for Figma, `Authorization: Bot <key>` for Discord, `Authorization: Basic <base64(email:token)>` for Atlassian Cloud (or `Bearer` without `:`), and `Bearer` for Notion/Slack; refresh tokens stay on host)
- `"approvals"`: `sessions.request_approval` (`{ session, title, summary?, fields?, confirm_label?, cancel_label?, wait_secs? }`)
- `"tools"`: `tools.register`
- `"sessions.read"`: `sessions.list`, `sessions.get`, `sessions.last_reply` (accepts optional `turn` to scope lookup to an exact turn), `sessions.steps` (`{ session, turn? }` -> `{ turn }`, what the latest turn, or `turn`, has done so far: `number`, `state`, `since_ms`, `busy`, `total`, its last 50 `steps` as `{ text, status }`, and `origin_plugin` and `origin_meta`, both `null` until the turn begins), `sessions.follow` (`{ session }` -> `{ turn }`, same answer as `sessions.steps`, then pushes `plugin.steps { session, turn }` notifications as it changes, at most once a second per session with the latest state and once at the turn's end; steps in between are skipped, nothing is stored, following ends when the plugin's process ends, and a plugin may follow at most 32 sessions at once), `sessions.unfollow` (`{ session }` -> `{}`), `projects.list`, `agents.list` (returns `{ default_agent, agents: [{ id, name, handle, aliases, default_model, models, efforts }] }`)
- `"sessions.wake"`: `sessions.post_card` (set `open_canvas: "<slug>"` on an action to open Stage directly on client), `sessions.link_item`, `sessions.create` (accepts `{ prompt, folders?, agent?, model?, effort?, strict_model? }`; `strict_model` defaults to `true`, pass `false` for resilient fallback on synced plugin defaults), `sessions.send` (accepts `{ session, prompt, model?, effort?, strict_model? }`), `sessions.set_model` (updates `{ session, model?, effort?, reset? }` on an existing session without starting a turn), `sessions.reply_question` (answers a pending structured question form on a plugin-originated turn; never answers approval cards; rate-limited to 6 wakes/min with turn-bound `origin_plugin` loop suppression and self-origin hook re-entry guard)
- `"jobs"`: `jobs.start` (`{ command_key, folder, timeout_secs? }` — runs a manifest-declared `string` config command unsandboxed on the host inside a permitted workspace root; never accepts arbitrary runtime commands), `jobs.status` (`{ job_id, wait_secs? }`), `jobs.stop` (`{ job_id }`) — strictly scoped to jobs started by this plugin (max 2 concurrent)
- `"triggers"`: `triggers.schedule` (`{ id, every_secs? | cron?, payload? }`), `triggers.cancel`, `triggers.list`
- `"schedules"`: `schedules.set` (one of `scheduled_sessions`, with `request` rather than `prompt`; also takes `project` and `once: "YYYY-MM-DD HH:MM"`; adds it, or changes the one of that `id`), `schedules.remove` (`{ id }`), `schedules.list` (each with `on`, `when`, `next_ms` and its last 5 `runs`), `schedules.start` (`{ id }`, only one that is on; counts toward the wakes per minute). Those in the manifest can only be changed there
- `"providers"`: `providers.report_quota` (`{ agent, quota: { windows: [...], credits?: ... } }`)

## Webhooks (`"webhooks"`)

Let external services (`Linear`, `Sentry`, `GitHub`, etc.) push events to a `subprocess` plugin without polling or keeping a service-specific socket open. Up to 8 webhooks per plugin.

- **Verification (`verify`):**
  - `{ "kind": "hmac-sha256", "header": "<Header-Name>", "secret": "<SECRET_KEY>", "encoding"?: "hex" | "base64", "prefix"?: "<prefix>" }`: `icebowd` checks the HMAC-SHA256 signature over the raw body bytes in constant time **before** starting the plugin. Declare `<SECRET_KEY>` in `"secrets"` (it does not need to be in `"permissions.secrets"` unless the plugin itself also reads it). Until the person sets that secret in Settings, nothing is delivered.
    - Linear: `{ "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" }`
    - Sentry: `{ "kind": "hmac-sha256", "header": "Sentry-Hook-Signature", "secret": "WEBHOOK_SECRET" }`
    - GitHub: `{ "kind": "hmac-sha256", "header": "X-Hub-Signature-256", "secret": "WEBHOOK_SECRET", "prefix": "sha256=" }`
    - Base64 HMAC (e.g. Shopify): `{ "kind": "hmac-sha256", "header": "X-Shopify-Hmac-Sha256", "secret": "WEBHOOK_SECRET", "encoding": "base64" }`
  - `"plugin"`: for services with custom or timestamped schemes (Stripe, Slack, Discord). Icebow starts the plugin before verification and warns the person plainly on install and update.
- **Delivery:** `plugin.webhook` receives `{ id, delivery, headers, body, received_ms }` (`headers` are lowercase, with `cf-*`, `x-forwarded-*`, and `x-real-ip` stripped). If the raw body is not valid UTF-8, `body` is base64-encoded and `body_encoding: "base64"` is set. Deliveries have 15 s to answer, are tried up to 3 times across restarts (deferrals while a plugin's circuit breaker is resting do not count as tries), run in order within a plugin and concurrently across plugins, and drop duplicate `delivery` ids (though a plugin may still see one twice after a crash). Verified deliveries held locally while a plugin is disabled or unavailable are kept for up to 24 hours, then dropped. External senders always get `202` at once; services requiring synchronous challenge responses are not supported.
- **Limits & ownership:** 256 KB body, 16 KB headers, 60/min and 2,000/day per inbox, 100 held / 8 MB held for up to 24 h on the relay (`429` with `Retry-After` past limits). Only the single paired computer chosen for the plugin connects; inbox keys and tokens sync with the plugin's secrets so the address stays the same across computers, and are never exposed to the plugin process. Any sessions started stay within the 6 wakes/minute budget.

## Speech Recognizers (`"recognizers"`)

Turn what the person dictates in Icebow into text. Icebow has the microphone, its permission, the mic button and the message box; the plugin gets sound and gives back text. A recognizer is used only once the person chooses it in `Settings -> General -> Speech recognizer`, on each device for itself. `plugins/speech-server` is the simplest example, and `plugins/soniox` shows text while the person speaks.

All sound is mono, 16-bit little-endian PCM at 16 kHz, in base64, about a tenth of a second at a time.

| Host -> plugin | Answer |
| --- | --- |
| `plugin.speech.start` (`{ dictation, recognizer, language }`, `language` being the app's, such as `zh-Hans`) | anything, within 10 s, or an error that the person is shown. The sound follows the answer, so answer at once and load a model meanwhile. With a service that may refuse the key, answer once it has taken it |
| `plugin.speech.sound` (`{ dictation, data }`) | none: it has no `id` |
| `plugin.speech.finish` (`{ dictation }`) | `{ text }`, all that was said, within 60 s, or an error |
| `plugin.speech.cancel` (`{ dictation }`) | none. Forget the dictation: neither its sound nor its text is wanted |

- `speech.partial` (`{ dictation, text }` -> `{ wanted }`) shows text while the person speaks: all of it so far, not only what is new. Optional. `wanted` is `false` once the dictation is over.
- `speech.status` (`{ recognizer, state: "ready" | "preparing" | "unavailable", percent?, why? }`) says whether the recognizer can be used, and Settings shows it. One that never says so counts as ready, and what was said is forgotten when the process exits.
- **Failing:** throw an error with a sentence the person can act on, or between two requests call `speech.failed` (`{ dictation, why }`), as when a connection is lost while they speak. Dictation stops, shows it, and offers the device's own recognition; it never changes to another by itself.
- **Limits:** 4 dictations at once per host, each up to 10 minutes and then finished as if the person had; 32 KB of text. A plugin more than a minute behind with the sound is given up on.
- **Loading:** the host starts the process ahead of time. Set `"persistent": true` for a model that takes seconds to load.
- Never write the sound to disk or a log. Do not open the microphone yourself: macOS and Linux refuse it, and on Windows the approval warns the person of any program that could.

## Actions & Drafts

Actions put a plugin's entries into one shared **Actions** menu on a reply, selected text, a file panel, a changed file's diff, or a pull request. Pressing an action is the person's consent for that one item, so `sessions.read` is not required; the install approval lists each action and what it receives, and updates warn when an action is added or gains a new `on` target.

| `on` | Where it shows | `item` filled by the host |
| --- | --- | --- |
| `reply` | beside Copy and Fork under a reply | `session`, `turn`, `text` |
| `selection` | beside Quote on selected text (native Actions submenu on iOS) | `session`, `text`, and `path` when from a file |
| `file` | the file panel's header tools | `session`, `path`, `text` (omitted for binary files) |
| `diff` | a changed file | `session`, `path`, `patch` |
| `pull` | a pull request's page | `forge`, `host`, `repo`, `number`, `title`, `url`, `head_sha` |

- **Caps:** `text` is cut at 64 KB and `patch` at 256 KB; `item.cut: true` indicates truncation.
- **Declarative actions:** Set `"template"` (inline) or `"prompt"` (sibling UTF-8 file) and omit any process. Substitutes `{{input}}` (text or patch), `{{text}}`, `{{patch}}`, `{{path}}`, `{{session}}`, `{{turn}}`, `{{forge}}`, `{{host}}`, `{{repo}}`, `{{number}}`, `{{title}}`, `{{url}}`, `{{head_sha}}`, and `{{args}}` (same as `{{input}}`), and returns the result as a draft.
- **`plugin.action` answers (15 s):** `{}` (shows a brief check on the button), `{ "say": "..." }` (short notice in the app), `{ "draft": "..." }` (appended to the originating session's message box as a new paragraph), `{ "open_canvas": "<slug>" }` (opens one of the plugin's own canvases), or a JSON-RPC error (shown in the app).
- **Drafts (`"gives": "draft"`):** On a command, pressing Send calls `plugin.command` with 15 s (or expands `template`/`prompt`) and puts `{ "draft": "..." }` (or `{ "prompt": "..." }`) into the message box, replacing the `/spell` without sending. Drafts are cut at 32 KB, offer one Undo in the message box, route back to the originating session even if the person moved elsewhere, and appear as a clickable insert/use bar instead of overwriting if the person typed meanwhile. Older apps, Discord, and agents that cannot edit a message box fall back to using the draft as a prompt. There is no callback by which a plugin can push into the message box unprompted.

## Timeline Cards (`sessions.post_card`)

`{ session, card_id, title, subtitle?, body?, tone?, blocks?, actions? }` draws a native card; posting the same `card_id` again updates it in place. `body` is Markdown, `tone` is `neutral | info | success | warning | danger`, `actions` are up to 3 `{ id, label, primary?, open_canvas? }` buttons.

`blocks` are drawn under `body`, in order. Prefer them to a Canvas for a short list, a small table or a few inputs:

```json
"blocks": [
  { "type": "list", "items": [{ "title": "Build", "subtitle": "linux-x86_64", "detail": "Passed", "tone": "success" }] },
  { "type": "table", "columns": [{ "label": "File" }, { "label": "KB", "numeric": true }], "rows": [["app.apk", "22300"]] },
  { "type": "text_field", "id": "note", "label": "Release note", "placeholder": "What changed", "multiline": true, "required": true },
  { "type": "select_field", "id": "channel", "label": "Channel", "value": "beta", "options": [{ "value": "beta", "label": "Beta" }, { "value": "stable", "label": "Stable" }] },
  { "type": "toggle", "id": "notify", "label": "Notify the team", "value": true }
],
"actions": [{ "id": "publish", "label": "Publish", "primary": true }]
```

- **Sending:** every action on a card with fields sends `plugin.card_action` with `payload: { "fields": { "note": "...", "channel": "beta", "notify": true } }`; a card without fields sends `null`. Fields require at least one action. The host refuses the submitting action (the `primary` one, else the first) unless every field arrives, filled as the card asks, and tells the person why; an app too old to draw fields is told to update. Other actions are passed on unchecked.
- **Required:** only a `text_field` can be `required`, and only the submitting action waits for it. Keep `Cancel` and `open_canvas` actions non-primary.
- **Updates:** what the person typed or chose stays while the field keeps its `id` (also after the app is closed and opened again), whatever `value` a later post gives. To clear a form after it is sent, post its fields under new ids; an id posted again brings back what was typed. A select shows its `value`, else its first option.
- **Limits (the whole call fails past them):** 12 blocks and 32 KB per card, 50 list items, 6 columns and 50 rows per table (one string cell per column), 50 select options, field ids unique and 1–64 characters.

## Inline & Right Stage Canvases (`OFFLINE_CSP` + MCP Apps)

Agent and plugin Canvases run under strict `connect-src 'none'` (while MCP App `ui://` resources may declare validated `https:` / loopback `http:` origins in `_meta.ui.csp`). Session-scoped Canvases can render inline in the chat timeline (`display: "inline"`, with an "Open in side panel" handoff into Right Stage) or directly in Right Stage (`display: "stage"`). Write self-contained HTML/CSS/JS using Icebow's theme variables (`var(--icebow-bg)`, `var(--icebow-fg)`, `var(--icebow-card)`, `var(--icebow-muted)`, `var(--icebow-muted-fg)`, `var(--icebow-accent)`, `var(--icebow-accent-fg)`, `var(--icebow-border)`), read `window.icebow.state` / `window.icebow.onState(fn)`, and call your backend via `await window.icebow.call(method, params)`. `window.icebow.emit(action, payload)` sends a one-way event (`plugin.canvas_event`). MCP Apps additionally receive the standard `io.modelcontextprotocol/ui` JSON-RPC `postMessage` bridge (`ui/initialize`, `ui/notifications/tool-input`, `ui/notifications/tool-result`, `ui/notifications/size-changed`, `ui/notifications/host-context-changed`, `ui/open-link`, `ui/message`, `ui/update-model-context`, `ui/request-display-mode`, `tools/call`, and `resources/read`).

## Installing via Creator Mode (`propose_plugin`)

Never write directly into `~/.icebow/plugins/`. Instead, build the plugin files in the session workspace (or pass an inline `files` map) and call the `icebow` MCP tool `propose_plugin` (`action: "save"`, `id`, `source_dir` or `files`, `summary`) so the person can review its capabilities and approve installation in one tap.
