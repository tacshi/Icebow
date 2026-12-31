# Six More Plugin Abilities

Status: 1 to 5 implemented; 6 design, not implemented. Speech recognition is in [`speech-plugins.md`](speech-plugins.md).

| | Ability | What it adds | Size |
| --- | --- | --- | --- |
| 1 | Actions | a plugin's button on a reply, selected text, file, diff or pull request | medium |
| 2 | Drafts | a plugin's text in the message box, for the person to edit and send | small |
| 3 | Notices | a notice to the person, on every device | small |
| 4 | Live steps | a turn's steps as they happen, without polling | small |
| 5 | Named servers | network access to the servers a plugin lists, and no others | large |
| 6 | Webhooks | other services can wake a plugin | large, and a service to run |

Three rules hold for all of them:

- **The person acts or the plugin asks.** A plugin never changes what the person is writing, and never sends for them.
- **The host fills in what it knows.** The app says which reply or file; the host reads it. A plugin sees that one item,
  not the session.
- **Older apps and hosts keep working.** New things are new optional fields and calls.

Notifications from host to plugin, which 4 needs, come with the speech design (`PluginProcess::notify`). If 4 is built
first, it brings them.

## 1. Actions

Plugins have a dock button, `/spells` and `openers`, but nothing on the thing the person is looking at.

```json
"actions": [
  { "id": "read", "label": "Read aloud", "icon": "sparkles", "on": ["reply", "selection"] },
  { "id": "explain", "label": "Explain this", "on": ["selection", "diff"], "template": "Explain this:\n\n{{input}}" }
]
```

| `on` | Where it shows | What the plugin gets as `item` |
| --- | --- | --- |
| `reply` | beside Copy and Fork under a reply | `session`, `turn`, `text` |
| `selection` | beside Quote on selected text | `session`, `text`, and `path` when it is from a file |
| `file` | the file panel's header tools | `session`, `path`, `text` when it is text |
| `diff` | a changed file | `session`, `path`, `patch` |
| `pull` | a pull request's page | `forge`, `host`, `repo`, `number`, `title`, `url`, `head_sha` |

**On screen.** One menu button per place, listing the actions of all plugins with their icons. It is absent when there
are none. A row of buttons would grow with every plugin installed, and would not fit a phone.

**With `template` or `prompt`** no process is needed, so a `declarative` plugin can have actions. The text becomes a
draft (section 2).

**Otherwise** the host calls `plugin.action { action, on, item }`, with 15 s to answer:

| Answer | What happens |
| --- | --- |
| `{}` | nothing more; the button shows a tick |
| `{ "say": "Added to ENG-41" }` | a short line in the app |
| `{ "draft": "…" }` | section 2 |
| `{ "open_canvas": "panel" }` | opens one of the plugin's own canvases |
| an error | the error, in the app |

- New call `plugins.action { plugin, action, item }`, where `item` only points at the thing. Only selected text comes from
  the app, as only the app knows it. New `PluginSummary.actions`.
- `text` is cut at 64 KB, like `sessions.last_reply`, and `patch` at 256 KB. `cut: true` says so.
- Pressing the button is the consent for that one item, so `sessions.read` is not needed. The approval lists each action
  and what it is given.
- At most 6 actions per plugin.
- `openers` stay as they are: an opener shows a file, an action does something with it.

"Read aloud" then needs nothing else: the action gets the text, and `audio.play` with the item's `session` plays it on
the right device.

## 2. Drafts

A `/spell` is expanded on the host after the person sends it, within 1.5 s. They can't see or change the result first.

```json
"commands": [{ "name": "standup", "description": "Draft today's standup", "gives": "draft" }]
```

- With `"gives": "draft"`, pressing Send on `/standup` asks the host first (new call `plugins.command`, 15 s) and puts the
  answer in the message box. Nothing is sent. `"gives": "prompt"` is the default and works as today.
- `plugin.command` may answer `{ "draft": "…" }`. It works with `template` and `prompt` files too.
- **Where it goes.** A spell's draft replaces the spell. An action's draft goes after what is already written, as a new
  paragraph. It goes to the session it was asked from, even if the person has moved to another.
- **Undo.** The message box offers one Undo, which brings back what was there.
- **Typing meanwhile.** If the person changed the text while waiting, the draft is offered as a line to tap, and not put
  in.
- **From elsewhere.** A spell sent by an older app, Discord or an agent has nobody to edit it, so the host uses the draft
  as the prompt, as it does today.
- Cut at 32 KB.

There is no call to set the message box from a plugin. A draft is only ever the answer to something the person pressed.

## 3. Notices

Status: implemented.

`notices` provides two calls:

- `notices.post { id, title, body?, session? }` → `{ shown, why? }`
- `notices.clear { id }`

**Where it shows.** The same places as a session's own news: open apps show it, and phones get it pushed. `audio.play`
picks the one device the person last used, as a sound must play in one place. A notice sent only to the Mac would be
missed by someone who has gone out. `notices.clear` takes the notice away in open, connected apps; one already pushed to
a sleeping phone stays until the person deals with it (no silent push path).

**What it says.** The host writes the plugin's name first: "Linear · ENG-41 was assigned to you". A plugin can't look like
Icebow or like another session. Pressing it opens `session` (which must exist on this host, else the call is refused), or
the app when there is none.

- **Pushes** go through `Pushes::tell_with_collapse`, sealed as today, with a collapse key derived per phone via
  HMAC-SHA256 keyed with the phone's push key over the host, plugin id and notice id, so a second post with the same
  `id` replaces the first without exposing the plugin or notice id to the push service, Apple or Google (a phone without
  a push key falls back to the target's default collapse key). `Opens::App` opens only the app (`"opens": "app"`,
  authenticated as `app:<host>`).
- **Limits.** 3 a minute and 20 an hour per plugin. Title 80 characters, body 240. Past that, the call fails and says when
  to try again.
- **Turning it off.** A **Notices** switch on the plugin's page. The app's own notification setting still applies. When
  off, `shown` is `false` with the reason, so a plugin can post a card instead.
- **No buttons.** For a choice, post a card (`sessions.post_card`) and a notice that opens its session.

**`mesh`** has no use and no plan, so it goes. New installs and updates that list it are refused. An installed plugin that
lists it still loads, with a line in its `trouble`.

## 4. Live steps

Status: implemented.

`sessions.steps` had to be asked again and again. Live steps push changes to a plugin as they happen, and the Discord
plugin uses them in place of polling (falling back to polling on older hosts).

- `sessions.follow { session }` → `{ turn }`, the same answer as `sessions.steps`
- `plugin.steps { session, turn }`, a notification, each time that answer changes
- `sessions.unfollow { session }`

It uses the same shape, so a plugin that polls today keeps its drawing code and drops its timer.

- **At most once a second** per session, always with the latest state. Steps in between are skipped, not queued.
- **The end is always told,** once, with the turn's last state.
- **Not a hook.** Hooks are stored and delivered even after a restart, which suits "the turn ended" and not a stream of
  steps. Following ends when the plugin's process does, and the plugin follows again when it starts.
- Under `sessions.read`, at most 32 sessions per plugin.
- The Discord plugin moves to it in the same change, which shows that it is enough.

## 5. Named servers

Status: implemented.

`permissions.network` was all or nothing, so every built-in plugin that used the network could reach any server.

```json
"permissions": { "network": ["slack.com", "*.slack.com", "config:server_url"] }
```

- A name, or `*.` before at least two labels, which leaves out the name itself: Slack needs both of the above. HTTPS only,
  on port 443 unless a port is given.
- `config:<key>` is the server in that setting, for a plugin whose address the person types, such as Speech server. It is
  the only way to allow `localhost` or an address on the local network, and the only one that may be plain `http://`. The
  setting holds a whole address, of which the server and port count. While it is empty it allows nothing, and it is read
  again when it changes.
- `true` and `["*"]` still mean any server, and Settings and the approval say so plainly.

**How.** Operating systems filter by address, not by name, so the sandbox closes the network and leaves one way out: a
proxy in `icebowd` that knows which plugin is calling.

```text
 plugin process --CONNECT api.linear.app:443--> icebowd's proxy --> api.linear.app
       |                                             |
       +--- anything else: the sandbox refuses       +--- a name not listed: refused, and logged
```

| | How the only way out is kept |
| --- | --- |
| macOS | deny `network*`, `lsopen`, and all `mach-lookup` except `com.apple.system.opendirectoryd.libinfo`, allow `(remote tcp4 "localhost:<port>")` |
| Linux | `--unshare-net`, with the proxy's socket brought in and a small forwarder from `icebowd` inside |
| Windows, Node.js | the script that blocks the network for others, letting only the proxy through |
| Windows, other programs | refused with named servers; an AppContainer can't reach localhost |

- On macOS `network*` alone leaves system Mach/XPC services reachable (`com.apple.dnssd.service`, `com.apple.nsurlsessiond`, `trustd`, `WebKit.Networking`, etc.), by which a program can still have names looked up or pages fetched outside our sandbox. Denying all `mach-lookup` except `com.apple.system.opendirectoryd.libinfo` closes those for both named servers and `"network": false`.
- The proxy looks names up itself, and refuses names that lead to private or local addresses, except through `config:`.
- For a `config:` server with an `http://` address it also passes on plain requests (`GET http://…`), as Node.js does not
  send `CONNECT` for those. The one protocol such a request may switch to is WebSocket.
- It doesn't open the encrypted traffic. It sees the server's name and the amount.
- It follows Icebow's own proxy setting, which plugins were not given before.
- The process gets the usual proxy variables, and `NODE_USE_ENV_PROXY=1` for Node.js, whose `fetch`, `node:https` and
  `WebSocket` all follow it. That takes Node.js 24.5, or 22.21. The computer's own older one is refused with named servers,
  rather than left to fail at each request.
- Programs that ignore these, and anything else that is not HTTPS, need `["*"]`.
- An update that adds a server warns and names it.

**What it doesn't do.** A plugin can still send data to a server it lists. The gain is that the person knows which ones.
When Icebow itself is configured with an HTTP or `socks5h` proxy, names are looked up by that proxy rather than locally
(so Icebow does not leak the names to local DNS), which means Icebow's check for private or local IP addresses does not
apply to those lookups. On Windows the Node.js limit is a script inside the process, so it is weaker than on macOS and
Linux.

Mobile OTA and Preview Tunnel start tunnel programs and stay at `["*"]`. The others have moved:

| Plugin | Servers |
| --- | --- |
| Linear, Notion, Figma | `api.linear.app`, `api.notion.com`, `api.figma.com` |
| Slack | `slack.com`, `*.slack.com` |
| Discord | `discord.com`, `*.discord.gg` |
| Atlassian | `api.atlassian.com`, `config:site_url` |
| Azure DevOps | `dev.azure.com`, `app.vssps.visualstudio.com` |
| Speech server | the server in its address setting |

Azure DevOps sends a request with a bad token on to a sign-in page elsewhere. Its plugin no longer
follows that, and says what is wrong instead.

## 6. Webhooks

A plugin hears of outside events only by polling, or by keeping its own connection open as Discord and Slack do.

**Not through the relay.** The relay only passes sealed traffic between paired devices, and has no way to take a request
from another service. This needs a small service of its own beside `services/push`, open to self-hosting in the same way
(`ICEBOW_HOOKS`).

```text
 Sentry --POST--> hooks.icebow.dev/<inbox>/<token>
                        |  seals it for the inbox, holds it up to 24 h
                        v
                  icebowd  (an outgoing connection, open only while a plugin has a webhook)
                        |  checks token and signature, drops repeats
                        v
                  plugin.webhook
```

```json
"webhooks": [{
  "id": "issues",
  "label": "Linear issues",
  "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" }
}]
```

- **The address.** An inbox is a key pair, and the host proves it owns the inbox by signing, so there are no accounts. The
  key is kept with the plugin's secrets and synced between paired computers, so the address stays the same when another
  computer takes over the plugin. The plugin's page shows the address with Copy, and a button to replace it.
- **Checked before the plugin starts.** The host checks the signature over the raw body, so a forged request never runs
  plugin code. `"verify": "plugin"` leaves it to a plugin whose service signs in another way, and the approval says so.
- **Delivery.** `plugin.webhook { id, delivery, headers, body, received_ms }`, 15 s to answer, tried three times like a
  hook, and stored until then. A plugin may see one twice after a crash, with the same `delivery`.
- **Limits.** 256 KB each, 60 a minute per inbox, 100 held while the host is away. Past these the sender gets `429`.
- **The sender always gets `202`** at once. A service that needs an answer in the response, such as a setup challenge, is
  not covered in the first version.
- **What comes in is untrusted.** Sessions it leads to stay within the 6 wakes a minute. The approval says "Can be started
  from the internet".
- **Only the chosen computer** connects, as with a plugin's schedules.

**Privacy.** The sender's request is encrypted on the way to the service, which could read it as it arrives, and holds
only the sealed copy. `PRIVACY.md` has to say this. It is less private than push notices, which arrive already sealed.

**Cost.** Each connected host keeps a connection and a small store on Cloudflare, which Icebow would pay for. This is
the one design here with a running cost and a public service to look after.

## Order

1. **Actions and drafts together**, as an action without a draft can do little without a process.
2. **Notices**, with `mesh` removed.
3. **Live steps.**
4. **Named servers.** Sooner if a speech plugin for a cloud service is to come built in.
5. **Webhooks**, only once a plugin needs one that polling or its own connection can't serve.

Each is its own pull request, with the authoring guide updated in it.

## To confirm while building

- **Actions:** confirmed on phone sizes. On iOS, selected-text actions live as an Actions submenu inside the native edit menu (which stays clear of the selection); on Android and other platforms, the floating selection bar sits away from the selection and opens its menu away from it without dismissing the selection. Still to spot-check on a physical iPhone and Android device.
- **Named servers:** tried on macOS with Node.js 24.24 and 26.15, and section 5 says what came of it. Still to try: the
  forwarder on Linux, and the script on Windows that lets only the proxy through.
- **Webhooks:** each service's signature header against its current documentation.
