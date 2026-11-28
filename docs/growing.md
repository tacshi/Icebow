# Growing

Draft 1, 2026-11-28.

Mayfly can add parts to itself. A person asks for something Mayfly lacks, an
agent writes it, the person approves what it may touch, the host signs it,
and it appears natively on every paired device, removable in one step. Spike
S0 proved the mechanism on macOS and in the iOS simulator. This file turns
that into a design. It is the reason Mayfly exists beside T3 Code and Noop
(PRD section 3), so it is built and judged first.

Related: [architecture.md](architecture.md), [protocol.md](protocol.md),
[threat-model.md](threat-model.md), `spikes/s0-growing/README.md`.

## What the spike settled

Proved on macOS and in the iOS simulator (`spikes/s0-growing/README.md`): a
Rust NSH app shows a signed TSX package it did not ship with, inside its own
layout; trusts a key added at run time; refuses a changed or foreign package;
gives a package only the host calls it declared; cuts off one that never
returns; and stops it cleanly on removal.

Not proved: Android, real phones, delivery over the link, and whether
Apple's store allows it.

## What a surface is

A surface is a small folder in Mayfly's own project
([projects.md](projects.md)):

```
~/.mayfly/self/surfaces/open-pull-requests/
  App.tsx        what it shows, written in TSX
  nsh.json       its id, build number, and the capabilities it declares
  surface.toml   its slot, its title, and any data it needs from the host
```

Built and signed, it is one NSH package. On a device it runs in a slot: a
native component in Mayfly's Rust layout that holds an NSH view with its own
engine, limits and host channel. The package's calls to `mayfly.…` are
answered by Mayfly's Rust code. The spike report has the diagram.

- **One engine per surface.** A surface that fails takes nothing else with
  it, and removing it is dropping a view.
- **A surface's code runs on the device and only draws.** It runs no
  commands. Anything it needs from the host comes through a named call.
- **Mayfly's own interface stays Rust.** Surfaces are additions in named
  slots. They cannot replace or restyle what shipped.

## Trust

- Each host has a signing root key and a release key, both in the system
  keychain. The root certifies the release key for surface ids only
  (`app.capyvibe.mayfly.surface.*`) and signs revocations. The release key
  signs packages. These are NSH's own two levels.
- A device receives the host's root public key when it pairs
  ([protocol.md](protocol.md)) and keeps it under that `HostId`. It trusts
  nothing else. A device paired with two hosts keeps two trust stores, and a
  surface from one host never shows as part of the other.
- **The daemon is the only signer, and only after a person approves.** An
  agent cannot sign, cannot reach the keys, and cannot raise or answer the
  approval itself.

## The grant

A surface can do exactly what its request listed. The grant has two parts.

**On the device**: the capability list in `nsh.json`. Mayfly allows a
surface one kind of capability, host calls by exact name from the interface
below. Before signing, the daemon refuses a surface that declares anything
else (network, files, clipboard, web views, a wildcard). This check matters
because on macOS the embedded view cannot be given less than a package
declares; on iOS the app also passes the allowed list to the view.

**On the host**: the data sources in `surface.toml`. A surface cannot run
anything, so data that only the host has is fetched for it by the daemon:

```toml
slot = "above-works"
title = "Open pull requests"

[data.pulls]
run = "gh pr list --json number,title,url,statusCheckRollup"
in = "each project that is a repository"
every = "5m"
```

A data source is a command the daemon runs on the host with the person's
own rights, in the named projects, on a timer or when the surface asks. Its
output is what `mayfly.data.read("pulls")` returns. It is shown in full in
the request, and changing it by a single character needs a new approval.

The request a person approves (G3) shows, for the example above:

```
Add this to Mayfly?
  surface   open-pull-requests, above your Works
  may call  mayfly.data.read, mayfly.line.fill
  host runs gh pr list --json …   in 4 repositories, every 5 minutes
  writes    nothing
```

## The interface a surface may call

Version 1, kept small on purpose. The names are a public contract.

| Call | Returns or does |
| --- | --- |
| `mayfly.version` | The interface version and the app's build |
| `mayfly.projects.list` | The host's projects: id, name, whether a repository |
| `mayfly.works.list` | Summaries of Works, optionally for one project or state |
| `mayfly.data.read(name)` | The latest output of one of this surface's own data sources, and when it was fetched |
| `mayfly.works.show(id)` | Brings a Work into view |
| `mayfly.results.open(id)` | Opens a result |
| `mayfly.line.fill(text, projects?)` | Puts text in the Line. It never sends |

Events from Mayfly to a surface: `mayfly.data.changed(name)` and
`mayfly.works.changed`.

What is absent, deliberately: sending a request to an agent, answering a
request, reading a file, reading another surface's data, reaching the
network, and anything about devices or keys. `line.fill` not sending keeps a
person between a surface and an agent.

Rules for changing it:

- Names and the shapes they return are only added to. A name is never
  reused for something else.
- A surface states the lowest interface version it needs. A device with an
  older app shows "needs a newer Mayfly" in the slot instead of running it.
- Removing a call takes a new major version, and old packages keep getting
  an honest error, not a silent change.

Surfaces draw with NSH's own elements and Mayfly's theme, as in the spike. A
small set of Mayfly's styled controls for them (list, row, badge, button) is
planned and becomes part of the same contract. M3 decides its first shape.

## Slots

| Slot | Where | Milestone |
| --- | --- | --- |
| `above-works` | A card above the Works, in the same column | M3 |
| `result:<kind>` | The page for a kind of result, in the Result frame | M3 (G8) |
| `line-command` | A named command in the Line that opens the surface in a sheet | M3 (G8) |

A slot's frame is drawn by Mayfly, outside the surface's engine: its width, a
height limit, the dashed edge and "Made for you" mark, and the remove control
(DESIGN.md). A surface cannot hide its own mark or its own remove button.

## From asking to running

1. The person asks for something Mayfly lacks. The Work runs in Mayfly's
   own project (G1), with any agent, which writes a folder under `surfaces/`
   using its normal file tools. There is no tool for adding a surface.
2. When the turn ends, the daemon sees the change. It type checks and builds
   the surface, checks its declared capabilities, and reads its data sources.
3. The daemon raises a Grow request with the grant spelled out (G3).
4. On approval the daemon commits the change in Mayfly's own project, raises
   the build number, signs the package, and writes the growth log.
5. Devices learn of it through the `shell` subscription, fetch the package,
   check it, and show it (G4). Its source is the Work's Changes result (G6).

A refusal leaves the files as the Work's uncommitted changes, undoable like
any others. The daemon must be able to compile TSX on the host; whether it
carries the NSH tool or links its crates is decided at M3.

## Builds, undoing and removal

- NSH refuses a build number lower than one it has accepted for the same
  surface, which stops an old, weaker package being replayed. So **going
  back is going forward**: reverting publishes the earlier source as a new,
  higher build.
- **Removing** a surface (G6) takes effect at once on the device where it is
  done and reaches the others through `shell`. The daemon revokes the
  package's hash, stops its data sources and records the removal. The source
  stays in the history of Mayfly's own project.
- **The growth log** is a table in the store and `CHANGELOG.md` in Mayfly's
  own project. Each entry has an id (`G-2026-11-28-1`), the date, what
  changed, the grant, and the Work that asked for it. "Undo G-2026-11-28-1"
  works in the Line. The id, the evidence and the one-step revert are
  borrowed from how Noop records its own evolution.

## Kinds of change, by risk

| | Change | How it happens |
| --- | --- | --- |
| 0 | A recipe: a saved request, its projects and how much to ask (G9) | Saved when the person asks. Listed and removable. No code |
| 1 | A surface that only reads through `mayfly.*` | A Grow request |
| 2 | A surface with a data source, or a change to one | A Grow request that shows each command in full |
| 3 | Mayfly's own source | A pull request to the Mayfly repository. Never the running app (G11) |

No kind of change can alter the approval step, the allowed capability kind,
the limits, or signing. Those are compiled into the daemon and the app.

**Suggestions** (G10, M5): the daemon may notice a request repeated in the
same shape and offer to add something for it. Accepting starts an ordinary
Work in Mayfly's own project, which still ends in a Grow request. Mayfly
never changes itself unasked, and the counting never leaves the host.

## Limits and failure

- Each surface runs under limits set by Mayfly: memory, time per call, and
  node count. The spike used 32 MB, 500 ms and 2,000 nodes; M3 tunes them.
- A surface whose engine stops shows a short notice in its slot with Remove
  and Try again. One that fails on two starts in a row is turned off on that
  device and reported to the host (G7).
- **Starting without surfaces** (G7): a setting, a launch option on
  computers, and a long press on the app's icon on phones. No package is
  loaded at all, and the list of surfaces is still reachable to remove one.

## Stores

The spike report has the findings and sources. Google Play's policy appears
to allow interpreted code. Apple's App Store is unclear: guideline 2.5.2
bars code that adds features, and Apple applied it in March 2026 to apps
that run AI-generated code. Apps a person builds or sideloads are
unaffected, and Mayfly is open source, so that route always exists.

The design already lowers the risk: code comes only from the person's own
paired computer, each surface is approved and removable, there is no gallery
or sharing between people, and the interface passes through no platform API.

**Fallback**: surfaces described as data. A fixed vocabulary (list, row,
text, badge, button bound to a `mayfly.*` call) that Mayfly's Rust code
draws, with the same grant, the same data sources and no interpreter. It
covers lists and simple cards and nothing richer. The interface above is
designed so a simple surface can be written either way. Which form an App
Store build carries is decided before any store submission (M6).

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| Surfaces on Android, on real phones, arriving over the link | With S1 |
| The first set of styled controls for surfaces; theme passing on each platform | M3 |
| How the daemon compiles TSX on the host | M3 |
| Data sources: timers, failures, and whether they can be confined | M3, then M5 with the sandbox |
| The App Store route | Before M6 |
| Whether learning how a person decides (as Noop does) belongs in Mayfly | PRD open question 9 |
