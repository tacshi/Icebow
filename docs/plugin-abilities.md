# What a plugin can do

A plugin adds to Icebow on every device at once: it is installed on a computer, and the apps show what it brings. This
page says what plugins can do and what they are kept from. Every field, call and limit is in the
[authoring guide](../.agents/skills/icebow-plugins/SKILL.md), and turning speech into text has
[a page of its own](speech-plugins.md).

## Make one

Ask an agent in Icebow for it. The agent writes the plugin in your project and proposes it, and you see what it may do
before it is installed. Or add one that exists in **Settings → Plugins**: a folder on this computer, a repository on
GitHub, the address of a release, or an MCP server.

A plugin is a folder with an `icebow-plugin.json`. This one is whole:

```json
{
  "id": "explain",
  "name": "Explain",
  "version": "0.1.0",
  "description": "Explains what you select.",
  "tier": "declarative",
  "actions": [
    { "id": "explain", "label": "Explain this", "on": ["selection", "diff"], "template": "Explain this:\n\n{{input}}" }
  ]
}
```

Choose the lightest of three kinds, by `tier`:

| `tier` | What it is |
| --- | --- |
| `declarative` | The file and its Markdown and HTML, with no program to run |
| `mcp` | An MCP server, on this computer or remote, with its tools for every agent and its MCP Apps as cards |
| `subprocess` | A program of yours that speaks JSON-RPC over its input and output, and can do all that is below |

The plugins that come with Icebow are in [`plugins/`](../plugins). [`speech-server`](../plugins/speech-server) is a short
one to read first.

## At a glance

| Ability | What it adds |
| --- | --- |
| Tools and skills | What agents can call, and what they know how to do |
| [Actions](#actions) | A button on a reply, selected text, a file, a diff or a pull request |
| [Commands and drafts](#commands-and-drafts) | A `/command`, and text put in the message box for you to edit and send |
| Sources | `@prefix:` in the message box, to find and attach an item such as an issue |
| Canvases and cards | Interactive pages in the side panel or the chat, and cards in the timeline |
| Schedules | Sessions that start by themselves, listed in **Settings → Schedules** for you to turn on or off |
| [Notices](#notices) | News to you, on every device |
| Sound and haptics | A sound on the device you last used, and feedback on phones and game controllers |
| [Live steps](#live-steps) | What a turn does, as it happens |
| [Webhooks](#webhooks) | Other services can wake a plugin |
| [Speech recognition](speech-plugins.md) | Dictation by a model or a service of your choice |
| Code hosts, agents and accounts | Pull requests of another host, an agent of your own, and your connected accounts |

Three rules hold for all of them:

- **You act, or the plugin asks.** A plugin never changes what you are writing and never sends for you.
- **The host fills in what it knows.** The app says which reply or file you pressed, and the host reads it. The plugin
  sees that one item and not the session.
- **A plugin has only what it asked for.** You see it before you install, and an update that asks for more says so.

## Actions

An action is an entry in the **Actions** menu beside the thing you are looking at. All plugins share one menu there, and
without any actions there is none.

```json
"actions": [
  { "id": "read", "label": "Read aloud", "icon": "sparkles", "on": ["reply", "selection"] },
  { "id": "explain", "label": "Explain this", "on": ["selection", "diff"], "template": "Explain this:\n\n{{input}}" }
]
```

| `on` | Where it shows | What the plugin gets as `item` |
| --- | --- | --- |
| `reply` | beside Copy and Fork under a reply | `session`, `turn`, `text` |
| `selection` | beside Quote on selected text, and in the system's own menu on iPhone and iPad | `session`, `text`, and `path` when it is from a file |
| `file` | the file panel's header | `session`, `path`, and `text` when the file is text |
| `diff` | a changed file | `session`, `path`, `patch` |
| `pull` | a pull request's page | `forge`, `host`, `repo`, `number`, `title`, `url`, `head_sha` |

With a `template` or a `prompt` file no program is needed: the text becomes a [draft](#commands-and-drafts). Otherwise the
host calls `plugin.action { action, on, item }`, which has 15 seconds to answer:

| Answer | What happens |
| --- | --- |
| `{}` | The button shows a tick |
| `{ "say": "Added to ENG-41" }` | A short line in the app |
| `{ "draft": "…" }` | The text goes in the message box |
| `{ "open_canvas": "panel" }` | One of the plugin's own canvases opens |
| an error | The app shows it |

- Pressing the button is your consent for that one item, so a plugin needs no access to your sessions for it.
- `text` is cut at 64 KB and `patch` at 256 KB, and `cut: true` says so. A plugin has at most 6 actions.

## Commands and drafts

A command gives a prompt that is sent at once, or with `"gives": "draft"` a text for you to look over first:

```json
"commands": [{ "name": "standup", "description": "Draft today's standup", "gives": "draft" }]
```

- **Where a draft goes.** A command's draft takes the place of the command. An action's goes after what is already
  written, as a new paragraph. Both go to the session they were asked from, also when you have moved to another.
- **Undo** in the message box brings back what was there.
- **If you kept typing,** the draft is offered as a line to tap, and not put in.
- **Where nobody can edit it,** as in a command sent from Discord or by an agent, the draft is used as the prompt.
- A draft is cut at 32 KB, and only ever answers something you pressed: no call lets a plugin write in the message box.

## Notices

With `notices` in `inject`, a plugin can tell you something:

- `notices.post { id, title, body?, session? }` → `{ shown, why? }`
- `notices.clear { id }`

It shows where a session's own news does: in open apps, and on phones by a push that is sealed on your computer. The
plugin's name comes first, as in "Linear · ENG-41 was assigned to you", so it can't pass for Icebow or a session. A press
opens `session`, or the app if there is none.

- A second notice with the same `id` replaces the first. `notices.clear` takes it away in open apps, and not from a phone
  that sleeps.
- At most 3 a minute and 20 an hour, with a title of 80 characters and a body of 240. Past that the call fails, and says
  when to try again.
- **Notices** on the plugin's page turns them off. `shown` is then `false`, with the reason.
- A notice has no buttons. To offer a choice, post a card with `sessions.post_card` and a notice that opens its session.

## Live steps

With `sessions.read`, a plugin can follow a turn without asking again and again. The Discord plugin shows its steps this way.

- `sessions.follow { session }` → `{ turn }`, the same answer as `sessions.steps`
- `plugin.steps { session, turn }`, sent each time that answer changes
- `sessions.unfollow { session }`

It comes at most once a second for each session, always with the latest state, and steps in between are left out. The end
of a turn is always told, once. Nothing is kept: following ends with the plugin's process, which follows again when it
starts. To hear of turns that ended while it was not running, a plugin uses a hook. It can follow 32 sessions at once.

## Servers a plugin can reach

`permissions.network` is `false` for none, a list of servers, or `["*"]` for any. **Settings → Plugins** and the approval
name them.

```json
"permissions": { "network": ["slack.com", "*.slack.com", "config:server_url"] }
```

- **A name,** or `*.` before at least two labels, which leaves out the name itself. That is why Slack needs both. Only
  HTTPS, on port 443 unless you give another.
- **`config:<key>`** is the server in that setting, for an address the person types. Only this way can a plugin reach
  `localhost`, the local network or plain `http://`. While the setting is empty it allows nothing, and a change counts at
  once.
- **`["*"]`** is for what isn't HTTPS, and for programs that ignore the system's proxy variables.

| Built-in plugin | Servers |
| --- | --- |
| Linear, Notion, Figma | `api.linear.app`, `api.notion.com`, `api.figma.com` |
| Slack | `slack.com`, `*.slack.com` |
| Discord | `discord.com`, `*.discord.gg` |
| Jira and Confluence | `api.atlassian.com`, and your site's address |
| Azure DevOps | `dev.azure.com`, `app.vssps.visualstudio.com` |
| Soniox | `stt-rt.soniox.com`, `stt-rt.eu.soniox.com`, `stt-rt.jp.soniox.com`, `stt-rt.in.soniox.com` |
| Speech Server | the address in its settings |
| TV Remote | none |
| Mobile OTA Installer, Preview Tunnel | any, as they start tunnels |

### How it is kept

The sandbox closes the network and leaves one way out, a proxy in `icebowd` that knows which plugin is calling:

```text
 plugin process --CONNECT api.linear.app:443--> icebowd's proxy --> api.linear.app
       |                                             |
       +--- anything else: the sandbox refuses       +--- a name not listed: refused, and logged
```

| System | How the only way out is kept |
| --- | --- |
| macOS | The sandbox refuses the network, and the system services by which a program could still reach it |
| Linux | `bubblewrap` gives it a network of its own, with the proxy's socket brought in |
| Windows, Node.js | A script in the process lets only the proxy through. It is weaker than the other two |
| Windows, other programs | They don't start with a list of servers. They need none, or `["*"]` |

- The proxy looks up names itself, and refuses those that lead to private or local addresses, except through `config:`.
  Behind a proxy of your own that one looks them up, and this check doesn't apply.
- It doesn't open the encrypted traffic: it sees the server's name and how much passes.
- Node.js needs version 24.5, or 22.21, to follow the proxy. The copy Icebow downloads does.
- On macOS, programs that check certificates with the system need `["*"]`, as most written in Go do. Node.js, Python and
  Rust programs usually check them by themselves.

A plugin can still send what it knows to a server it lists. What you gain is to know which ones those are.

### Files, and the microphone

`permissions.filesystem` is `none`, `worktree_read`, `worktree_write` or `host`. With each of them, Icebow's own folder and
places with keys, such as `~/.ssh`, stay closed on macOS and Linux. Plugins don't get the microphone either, but for some
on Windows: [speech-plugins.md](speech-plugins.md#closing-the-microphone) says which.

## Webhooks

A webhook lets a service such as Linear, Sentry or GitHub wake a plugin, without polling.

```json
"webhooks": [{
  "id": "issues",
  "label": "Linear issues",
  "verify": { "kind": "hmac-sha256", "header": "Linear-Signature", "secret": "WEBHOOK_SECRET" }
}]
```

```text
 Linear --POST--> hooks.icebow.dev/<inbox>/<token>
                        |  seals it for the inbox, holds it up to 24 hours
                        v
                  icebowd  (an outgoing connection, open only while a plugin has a webhook)
                        |  checks token and signature, drops repeats
                        v
                  plugin.webhook
```

- **The address** is on the plugin's page, with **Copy** and **Replace**, which makes a new one and ends the old one at
  once. It stays the same when another paired computer takes over the plugin.
- **Checked first.** The host checks the signature before the plugin starts, so a forged request never reaches it. Until
  you set the secret, nothing is delivered. `"verify": "plugin"` leaves the check to the plugin, for services that sign in
  another way, and the approval says so.
- **Delivery.** `plugin.webhook { id, delivery, headers, body, body_encoding?, received_ms }` has 15 seconds to answer and is
  tried three times, also across restarts. Repeats are dropped by `delivery`, though after a crash a plugin may see one
  twice. What can't be delivered is dropped after 24 hours.
- **The sender always gets `202`** at once, so a service that needs an answer in the response, such as a setup challenge,
  won't work.
- **What comes in is untrusted.** The approval says "Can be started from the internet", and a plugin can start or wake
  sessions only 6 times a minute.
- **Limits.** A body of 256 KB and headers of 16 KB, 60 requests a minute and 2,000 a day for each plugin, 8 webhooks for
  each. Up to 100 requests or 8 MB wait for a computer that is off. Past these the sender gets `429` with `Retry-After`.

| Service | `verify` |
| --- | --- |
| Linear | `"header": "Linear-Signature"` |
| Sentry | `"header": "Sentry-Hook-Signature"` |
| GitHub | `"header": "X-Hub-Signature-256"`, `"prefix": "sha256="` |

The service at `hooks.icebow.dev` could read a request as it arrives, and keeps only the sealed copy:
[PRIVACY.md](../PRIVACY.md#webhooks) has the whole of it. You can
[run your own](self-hosting.md#webhooks-for-plugins).
