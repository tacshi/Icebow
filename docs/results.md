# Results

Draft 1, 2026-11-28.

A result is what a session leaves for a person to open: its changes, a file, or
a page. Every result is served by the host over HTTP and shown in the Result
frame, on the host's screen directly and on other devices through the
tunnel. This file covers the three kinds, the router that serves them, how a
phone reaches them, and sharing.

Related: [architecture.md](architecture.md), [protocol.md](protocol.md),
[projects.md](projects.md), [threat-model.md](threat-model.md).

## The three kinds

| Kind | Comes from | Lives | Milestone |
| --- | --- | --- | --- |
| Changes | The daemon, when a turn changed files (V1) | As long as its session | M1 |
| File | The agent's `present`, or a file a turn created (V5) | The file is the person's; the result is a pointer to it | M4 |
| Page | The agent's `present` of a folder (A1, A2) | A lifespan, unless kept (A4) | M4 |

All three open the same way: a web view in the Result frame, pointed at the
result's address on the router. That is why Tern needs no diff view, file
viewer or app runner of its own (V2).

### In the session itself

Built in M1's second slice: what the agent said when a turn ended is shown in
the open session, in full, as Markdown drawn natively (headings, lists, tables,
code). It is the session's answer, not a result: nothing is kept apart from the
session's items, and it has no address on the router.

A direction, not yet designed (PRD open question on what an agent can
show): an answer should be able to be more than text. A chart, a form, a
card a person acts on. Some of that is a typed block Tern draws itself;
some is a small page shown inside the session in place of opening the Result
frame, with the same isolation a page has. Which is which, how each agent
hands one over, and what it may do are to be worked out before any of it is
built.

## Changes

The Changes page is a first-party page in `apps-builtin/changes`, served by
the router with data from `projects`.

- **What it shows**: the session's request as its heading; a line saying how
  many files changed in which projects; files grouped by project (V1); the
  diff of the chosen file.
- **Where the data comes from**: the snapshot before the turn against the
  snapshot after it, per project ([projects.md](projects.md)). The page
  asks the router for the file list and for one file's diff at a time.
- **Undo** (V3): a button that calls the daemon's undo for that turn. If a
  file has changed again since, the page lists it and changes nothing.
- **A separate checkout** (P7): the page adds "Apply to the project folder".
- **What it is not**: an editor, a staging area, or a place to commit. A
  commit is asked for in the Line (V6).

A session with several turns has one Changes result. It opens on the latest
turn and can show any earlier one.

As built (M1 slice 4): the page is one file, `apps-builtin/changes/index.html`,
compiled into the daemon. It asks the router for `/api/turns` (the session's
title, and for every turn that changed files: what the person said, and the
files by project with lines added and removed) and `/api/diff` (one file of
one turn, as lines marked added, removed, around, or a place in the file).
A place reads "Line 12", not git's `@@`. A file that is not text has no
lines and says so; a very long diff is cut and says so. It follows the
system's light or dark, loads nothing from anywhere else, and fits a
phone's width. Undo and "Apply to the project folder" are not built. It does
not follow a turn that ends while it is open; opening it again does.

It has no heading of its own: the frame it is shown in says "Changes" and
how many files in which projects, and the window's title says what was
asked. Each file that is still there has a glyph that opens it in the
person's editor on the host, at the line where it first differs
(`POST /api/do/open`): the editor chosen in the frame, or the first found.

### Opening a result elsewhere

Built after slice 4 (V7). The Result frame's bar says "Open in" a place and
lists the others: the browser, then the editors found on the host. The
browser is given the page's first address by the device, so the same page
opens there with a cookie of its own. An editor is started by the host
with the folder and the changed files of the latest turn. The choice is a
setting of the host. Tern knows VS Code, Cursor and Zed by their commands;
nothing is installed, and an editor's own settings are not read or written.

All of it is for the host's own screen, since that is where a browser or an
editor opens: asked for from a phone, it would open where nobody is
looking. The host therefore lists these places only to its own screen, and
serves a device elsewhere a Changes page of its own, on a port of its own,
which offers no button for opening a file. A device that asks all the same
is refused.

Until a result's page has loaded, the frame shows the app's own ground
rather than the web view, which is a white sheet until then, and says
"Opening…" once the wait is long enough to notice. The first page after the
app starts takes a second or two; later ones are quicker than the words.

## Files

A file result is a path inside one of the session's projects, or in its scratch
folder. Opening it shows a preview page from `apps-builtin/file`:

| Type | Preview |
| --- | --- |
| Text, Markdown, source | Rendered text |
| CSV and similar | A table, first rows, with a count of the rest |
| Images, PDF | The browser's own viewer |
| Anything else | Name, size, where it is, and "Reveal on the host" |

The file is never copied into Tern. If it is deleted or moved, the result
says the file is gone.

### Attached (built 2026-11-29)

What a person attaches to what they say ([agent-adapter.md](agent-adapter.md),
"What goes along") stays with the session. Its summary says how many files
there are, and `results.attached` lists them and says where the host serves
them: the same door as the files the session handed over, each attached file
asked for by the folder the host keeps it in and its name. So a picture
attached on a phone is seen on the computer, and one dropped on the computer
is seen on the phone: the app lists the files from the session ("Attached"),
shows a picture where it is listed, and saves any of them as it saves a
handed file. A folder attached where it is, on the host's own machine, is
listed too, with where it is (`place`): the host keeps no copy of it, so it
is named and not fetched.

### Handed over (built 2026-11-29)

What is built is narrower, and made for one case: a session on one computer
makes something (a build, an export) and the person wants it on the device
in their hand. Until the `present` tool exists the agent is told, in what
Tern adds to its system prompt, a folder of the session's own
(`~/.tern/handed/<session>/`) to copy such a file into; that folder is among
the folders it may write. When a turn ends the host looks there: the files
in it are what the session handed over, said on its summary (`handed`) and
shown on the open session as a chip (the file's name, or "3 files to save").

Opened, they are a list in the app, not a page: each file by name and size
with Save, and Save all for several. Save fetches the file from the host's
router (`/get/<key>/<name>`, by the door's key, since the app has no cookie;
only a file in that folder, by its own name) and writes it to the Downloads
folder on a computer, beside a file of the same name and never over it. On a
phone it is fetched into the app's own folder and the system's share sheet
offers where it goes. From a device elsewhere the bytes cross the link
through the same tunnel a result's page uses. A file is sent as it is read,
however large. Not built: a preview, a folder handed over as one, and
removing what was handed over.

## Pages

A page is a folder the agent hands back with `present` (M4).

| Form | What the folder holds | How it is served |
| --- | --- | --- |
| Static (A1) | `index.html` and its assets | The router serves the files, with a strict content security policy |
| Running (A2) | A `tern.toml` naming a command | The daemon starts the command, tells it a port, and the router forwards to it |

```toml
# tern.toml
name = "Checkout latency"
run = "node server.js"      # started in this folder; must listen on $PORT
ready = "/health"           # optional: a path that answers once it is up
```

Life of a page:

| State | Meaning | Moves when |
| --- | --- | --- |
| Awake | A running page's process is up | It has had no connection for ten minutes: it sleeps |
| Asleep | Not running; opens after a short wait | Someone opens it: the daemon starts it and holds the first request until it is ready |
| Kept | Has no lifespan (A3) | The person lets it go |
| Gone | Folder deleted, address dead | Its lifespan ran out, or the person let it go |

- **Lifespan** (A4): counted from the last time the page was opened. The
  prototype uses one day. The length is PRD open question 6.
- **Let go**: deletes the page's folder under `~/.tern/pages/`, not
  anything in a project. A page built inside a project is copied to
  `~/.tern/pages/<id>/` when presented, so letting it go never deletes a
  person's files.
- **Logs**: a running page's output is kept, bounded, for `app_logs` and for
  a "Show log" action.
- **Trust**: a running page is a program the agent wrote, run with the
  person's rights, as the agent's own commands are. The sandbox that
  confines it comes with sharing (below). Until then, running pages are
  never shared.

A page can put text in the Line of its session (A6) by posting a message to
its frame, which Tern shows as a filled Line and never sends.

## The router

One HTTP listener in the daemon, bound to loopback only. It serves every
result. It is the part of Tern most exposed to other software on the
host, so its rules are strict.

| Rule | Why |
| --- | --- |
| Loopback only | Nothing on the network can reach it |
| One origin per result | A page cannot read another result's cookies, storage or responses (A5) |
| The `Host` header must be one the router issued | Stops a web page elsewhere reaching it through a DNS name that points at loopback |
| An unguessable id in the first address, exchanged at once for a `SameSite=Strict`, `HttpOnly` cookie | Another local program cannot guess a result's address; the id does not stay in history or leak in a referrer |
| Requests with a cross-site `Origin` are refused | A page in the person's browser cannot post to a result |
| Static results get a content security policy with no network access | A presented page cannot send data out by itself |
| The router's own API (file list, diff, undo) needs the same cookie and a per-result token in a header | A page cannot call another result's API |

**One origin per result** is done with one port per result, each on
loopback. A name per result (`<id>.localhost`) would be tidier. It resolves
to loopback on this Mac, but no web engine has been tried with it, and iOS
and WebKitGTK are in doubt. Spike S3 tries both on the
four web engines; one port per result is the form that must work.

As built (M1 slice 4), in `ternd`'s `router`: one port per result, opened
when a device first asks for the result (`results.open`) and kept while the
host runs. `GET /open/<key>` answers with the cookie (`tern-<port>`,
`HttpOnly`, `SameSite=Strict`) and sends the web view on to `/`. Cookies
are not kept apart by port, so the cookie is named for its port and each
port accepts only its own. The page is served with its token in it and a
content security policy that allows its own script and style by a nonce
and connections to itself alone. `/api/…` needs the cookie and the token
(`X-Tern-Token`). `Host` must be `127.0.0.1:<port>`, an `Origin` that is
not the page's own is refused, and only `GET` is answered. It reads one
request a connection, with `httparse`, and closes. Spike S3 (a name per
result) has not been run.

The tool shim reaches the daemon by the local socket, not the router. It
proves itself with a token from a file only the user can read, never from a
command line or the environment ([agent-adapter.md](agent-adapter.md)).

## From another device

A phone opens a result through the tunnel ([protocol.md](protocol.md)): the
app listens on a loopback port on the phone and copies each connection to
the host's router. To the web view it is an ordinary local address.

- The same router rules apply. The id-for-cookie exchange happens through
  the tunnel as it does on the host.
- The phone's port exists only while the result is open.
- A running page that is asleep wakes on the first connection, wherever it
  comes from.
- Results therefore open wherever the host is reachable by the link, with
  no port forwarding and no public address (D4).

## Sharing

Sharing gives someone without Tern a link (S2). It is the one place
where the public internet reaches the host, so it is separate from
everything above.

- **Only a person shares** (S1). There is no tool for it.
- **A separate listener.** Shared content is served by a second listener
  that knows only shared copies. The private router is never exposed.
- **The path out** is a `cloudflared` quick tunnel to that listener, started
  when the first link is made and stopped when the last one ends. Quick
  tunnels allow 200 requests in flight and no server-sent events, which is
  acceptable for something temporary. A relay or domain of the person's own
  can replace it later.
- **A link** carries an unguessable token, has an expiry chosen when it is
  made, counts opens, and can be revoked at once (S3).

Two tiers:

| Tier | What is shared | Condition | Milestone |
| --- | --- | --- | --- |
| A | A frozen copy of a static page: its files, copied when the link is made | None beyond the above | M5 |
| B | A running page (S4) | It runs inside a sandbox for as long as it is shared | M5, after the sandbox |

The sandbox policy is one policy everywhere: read and write only the page's
own folder; no home directory; a cleaned environment; no outgoing network;
limits on memory and processes; stopped when the link ends.

| Host | Sandbox |
| --- | --- |
| macOS | Seatbelt |
| Linux | bubblewrap, with its own network namespace and a socket to the listener |
| Windows | None yet. Tern says so and offers frozen copies only |

The reason for the line between the tiers: a page running with the agent's
trust is acceptable when only its owner uses it. A stranger sending requests
to code nobody reviewed is not.

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| One port or one name per result | S3 |
| Loopback pages in phone web views | S1 and S3 |
| Lifespan length; where a kept page's data lives (PRD open question 6) | M4 |
| Whether running pages are sandboxed even when not shared | M5 |
| The diff renderer for the Changes page | M1 |
