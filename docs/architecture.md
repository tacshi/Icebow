# Tern architecture

Draft 1, 2026-11-28.

Tern is two programs. A daemon on the host owns everything that must keep
running: agents, terminals, results and state. An app on each device shows
that state and sends what the person says. This file says what runs where,
what each crate owns, how one session flows through, what is stored, and how the
daemon starts, stays up and restarts.

Related: [protocol.md](protocol.md), [agent-adapter.md](agent-adapter.md),
[projects.md](projects.md), [results.md](results.md),
[growing.md](growing.md), [threat-model.md](threat-model.md).

## Processes

```
 Host (Mac first; later Linux, Windows, a server)
 ┌───────────────────────────────────────────────────────────────┐
 │ ternd ── agent process ── tern mcp (shim, talks back)         │
 │    │   └── PTYs, one headless terminal emulator each          │
 │    │   └── result router (loopback HTTP)   └── page processes │
 │    │   └── store (SQLite)                   └── signer        │
 │    │ local socket                                             │
 │ Tern app (the host's own screen is a device like any other)   │
 └────┬──────────────────────────────────────────────────────────┘
      │ iroh (QUIC, end to end encrypted, direct or by relay)
 Phone, tablet, another computer: the same Tern app
```

| Process | Where | Owns |
| --- | --- | --- |
| `ternd` | The host, one per user | Sessions, agents, terminals, projects, results, the store, the link, pairing, signing surfaces, notifications |
| Agent | Child of `ternd`, one per session that is running | The agent's own session. It is someone else's program ([agent-adapter.md](agent-adapter.md)) |
| `tern mcp` | Child of the agent | A stdio shim that carries the agent's `present`, `ask` and `app_logs` calls to the daemon |
| Page process | Child of `ternd` (M4) | One running page ([results.md](results.md)) |
| Tern app | Every device, the host included | What is on screen. No session state of its own beyond a cache |

Decisions:

- **A separate daemon, not a library in the app.** Sessions must outlive the
  window (H1), a phone and the host's own screen then use one protocol, and a
  server needs no window at all (H6).
- **Agents, PTYs and page processes are children of the daemon.** They stop
  when it stops. That keeps supervision simple, and it means a daemon restart
  interrupts running sessions (see "Restart").
- **A device holds no truth.** Everything a device shows can be fetched again
  from the host, so a lost or wiped device loses nothing.

## The app

The app is a Rust NSH app with a Rust root, one codebase for macOS, Windows,
Linux, iOS and Android.

- Its own interface is Rust: the top bar, sessions, the Line, sheets, the
  terminal drawer (NSH's `Terminal` view).
- It carries QuickJS (the platform crates' `js` feature) for one purpose:
  surfaces. A surface is a signed TSX package that runs in an engine of its
  own, inside a slot in the Rust layout. Spike S0 proved this on macOS and in
  the iOS simulator ([growing.md](growing.md)).
- Results that are pages (Changes, a file preview, a page a session made) show
  in a web view pointed at the host's router, directly on the host and
  through the tunnel elsewhere ([results.md](results.md)).

## Workspace

```
Tern/
  src/                 the NSH app: ui/ (styled controls), screens/, host (what each host
                       last said, as signals a screen shows), slots/
  crates/
    tern-proto/        wire types and ids, shared by daemon and app
    tern-link/         the two carriers, pairing, the trusted-device list
    tern-client/       connection keeper and client state, no UI
    ternd/             the daemon
    tern-relay/        a relay of one's own for the link: iroh's relay server, with a token
  apps-builtin/        first-party pages the router serves (Changes, file preview)
  tests/flows/         the design system's flows, headless
  tests/works/         the home screen's flows, headless, against a daemon in the same process
  scripts/             the builds of each platform: a Mac app, iPhones and iPads, the simulator
  packaging/           what a build adds to what NSH packages: an iPhone's alternate icons
```

| Crate | Owns | Does not |
| --- | --- | --- |
| `tern-proto` | Message types, ids (`HostId`, `DeviceId`, `SessionId`, `Seq`), the version handshake, encoding | Any I/O |
| `tern-link` | The link between machines, with iroh kept inside it. Two doors: `dial`, a device's line to its host (the control stream as two blocking halves, and a tunnel to a result's port), which also keeps the device's key and the host it is paired with; and `listen`, a host answering devices, which asks the host through `Gate` whom it takes. Beside them the pairing code and where the host's local socket is | What the streams mean; which devices a host trusts (the daemon decides and remembers) |
| `tern-client` | One connection per host, reconnect and resume, the device's cache of sessions, verifying and caching surface packages. It shows two things: `connect`, and `ask`, which takes any of the protocol's calls | Drawing anything; a function of its own per call |
| `ternd` | Modules: `store`, `sessions`, `agents`, `projects`, `terminals`, `results`, `grow`, `notify`, `share` | Anything the app draws |
| root `src/` | The interface, and per platform the slot component that hosts a surface | Talking to the link directly; it goes through `tern-client` |

No crate for a pure domain core. The architecture review found full event
sourcing too much for a first version; state changes are plain functions in
`ternd::sessions` over the store.

## One session, end to end

1. The person sends "Tax totals are sometimes a cent short…" from any device.
   The app sends `sessions.send` with the text and the chosen projects (L2, L3).
2. `sessions` creates the session, appends its first item, and asks `projects` to
   prepare each project: a snapshot ref for the turn, and a separate checkout
   if another session is running there ([projects.md](projects.md)).
3. `agents` opens an agent session through the adapter, with the `tern` MCP shim
   attached, and starts a turn ([agent-adapter.md](agent-adapter.md)).
4. Adapter events become items: a step (W2, W4), a request (R1, R2), terminal
   output. Each is one transaction: append the item, update the session's row.
5. Every subscribed device gets the item (W6). A phone that was asleep asks
   for everything after the last `seq` it saw (W7).
6. A request waits for an answer from any device (R3). `notify` sends a
   webhook if no device is present (R4, M3).
7. When the turn ends, `projects` compares each project with its snapshot.
   If files changed, `results` adds a Changes result (V1). Anything the agent
   handed back with `present` is a result too.
8. The session's row gets its final sentence and state. Devices show it.

```
 app ──sessions.send──▶ works ──▶ projects (snapshot, checkout)
                      │  └──▶ agents ──▶ adapter ──▶ agent
                      │                     │ events
 app ◀── items ───── store ◀───────────────┘
 app ◀── result ──── results ◀── projects (what changed) / present
```

## The store

One SQLite file per host, `~/.tern/state.sqlite`, in WAL mode, opened only
by the daemon.

| Table | Holds |
| --- | --- |
| `sessions` | One row per session: title, state, the current status sentence, agent, timestamps, the agent's session reference |
| `session_projects` | Which projects a session runs in, and the checkout it uses in each |
| `items` | Append-only, keyed `(session_id, seq)`: steps, messages, request raised and answered, result added, terminal marks |
| `requests` | Open and closed requests: kind, body, who answered and from which device |
| `results` | Changes, files and pages: kind, where it lives, lifespan, kept, share |
| `projects` | Registered folders: path, whether it is a repository, settings (P10) |
| `devices` | Paired devices: id, name, kind, paired and last seen, revoked |
| `surfaces`, `growth_log` | What Tern has grown and the record of each change ([growing.md](growing.md)) |
| `settings` | Host-level settings |

Rules:

- **One transaction per change**: the item, the row it changes, and a bump of
  the host-wide `shell_seq` that the sessions list resumes from.
- **The tables are the truth.** The item log is the session's timeline and the
  resume cursor. Nothing is rebuilt by replaying it. This is the deliberate
  difference from T3 Code's event sourcing: fewer moving parts for the same
  guarantee a device needs, which is "give me what I missed".
- **Terminal bytes are not stored.** The daemon keeps each terminal's current
  screen and a bounded scrollback in memory ([protocol.md](protocol.md)).
- Secrets are not in the store. Keys live in the system keychain.

## Daemon lifecycle

| Matter | Decision |
| --- | --- |
| Starting | The app installs a per-user service when it finds no host, by `ternd start`: a launchd agent on macOS (`app.capyvibe.tern.host`, in `~/Library/LaunchAgents`), which starts the host at once, at each login and after a crash (H1). The service is given the PATH the person's login shell makes, since one the system starts has only the system's and would find no agent. Built on macOS; a systemd user unit on Linux and a startup task on Windows are not built yet, and there `ternd start` starts the host as a process of its own. So does a host built for development or kept in another folder (`TERN_HOME`), so that nothing in a checkout or a test starts at login |
| Finding it | The app connects to the local socket. If nothing answers, it starts the service and retries |
| Staying awake | While any session is running the daemon holds a system sleep assertion and releases it when none is (H2) |
| Versions | App and daemon exchange the protocol versions they speak before anything else ([protocol.md](protocol.md)). An app that is too old or too new says so and offers the fix |
| Updating | The desktop app carries its daemon. After an app update, the app asks the older daemon to stop once no session is running, or at once if the person says so |
| Headless hosts | The same daemon with a small `tern` command for pairing and status (H6, M6) |

### Restart

What survives a daemon restart:

| Thing | After a restart |
| --- | --- |
| Sessions, items, results, projects, devices | Kept. They are in the store |
| A running session | Marked interrupted. The person can continue it; the adapter resumes the agent's session where it can (H8) |
| A pending request | Expired, and shown as such (R5). Continuing the session raises it again if the agent still needs it |
| Terminals | Gone. Their processes were children of the daemon |
| Running pages | Stopped. They start again when next opened |
| Device connections | Devices reconnect and resume from their last `seq` |

Spike S4 checks the macOS side: the service, the sleep assertion, and that
system permission prompts name Tern.

## Several hosts

One session reaching or handing off to another host is in
[across-hosts.md](across-hosts.md).

A device can be paired with more than one host (H7, M5). To make that a small
change later, it is in the types now:

- `HostId` is the host's link identity. Every key a device holds is
  `(HostId, …)`: a session, a result, a surface, a cached package.
- A device keeps one connection per host and merges their sessions lists by
  time. Each session shows its host. As built (2026-11-29): one connection per
  host (`Session`), and one list of them all (`Desk::sessions`), each session
  saying which computer it is on where the device sees more than one. One
  session is open at a time, and the Line speaks to its host; with none open
  the Line says which computer the next session runs on, and is where that is
  chosen. The Line, what is typed in it and the sentence above it are the
  device's, shared by every host it sees. A computer that is a host sees itself
  and the computers it paired with ([protocol.md](protocol.md), "Two
  computers"); a phone sees each host it paired with.
- A host's agent has work done in another session through the daemon
  (`errand`): on another host, which the daemon dials as the app does, or on
  its own, at its own door as its own screen reaches it. Nothing else passes
  between two daemons.
- Trust is per host. A surface signed by one host never runs for another
  ([growing.md](growing.md)).

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| Whether iroh behaves on real phones, through sleep and wake | Spike S1 |
| How each agent takes several folders, and whether its commands run in a terminal the daemon owns | Spike S2 |
| The write limit on commands in Tern's terminal, on Linux (settled on macOS by spike S7) | Before M2 |
| One origin per result on every web engine | Spike S3 |
| The service, sleep assertion and prompts on macOS | Spike S4 |
| libghostty-vt as the daemon's terminal state, and how full-screen programs look | Spike S5 |
| Surfaces on Android and on real phones | With S1 |
