# Mayfly

A workspace for agents that is not an IDE. One column: say what you want in
the Line, watch Works, open what they leave behind. A terminal is one gesture
away, and your devices are one workspace. "Mayfly" is a working name.

Why it exists and what it will do: [docs/prd.md](docs/prd.md). How it looks
and moves: [DESIGN.md](DESIGN.md). How it is built: [docs/architecture.md](docs/architecture.md).
The plan and where it stands: [docs/plan.md](docs/plan.md).

## Where it stands

M1, two slices in: a daemon (`mayflyd`) that keeps Works and projects and
answers on a local socket, and an app whose home screen shows them. Add a
folder you already have, say what you want in the Line, and an agent you have
installed (Claude Code or Codex, through its ACP adapter) works there; its
steps and its answer are the Work. Saying more continues the open Work. What
the agent asks to be allowed reaches you as a card with its own choices. What
a turn changed in a repository is the Work's Changes: a page the host
serves, opened over the Works.
A second device pairs with a code made on the host's own screen, scanned as a
QR code by the phone (Scan in the app, or its own camera) or pasted, and is then
a device like any other: it sees the Works, starts them, and answers what an
agent asks. Across networks it is reached through a relay: iroh's public ones
unless `mayflyd relay` names your own or `off`. Built and run on macOS and in
the iOS simulator only so far. A device that knew only the host's relay has
paired through iroh's public relays, and through `mayfly-relay` on one machine;
a real phone on mobile data has not yet.

Settings (the gear in the bar, or Command and comma) hold what is chosen:
the computer's name, light or dark, which agent takes the turns, the devices
and computers it is paired with, and how it is reached away from home. Two
computers pair from one code and then see each other's Works in one list:
say what you want to the one you pick on the Line, and a file it hands over
is saved to Downloads on the one in front of you. An agent on one can ask
the other to do a piece of work and bring back what it hands over, once you
say it may (`docs/across-hosts.md`, "Errands"). Files go with what you say
by the paper clip or by letting them go over the Line, and another Work by
typing "@"; an agent is told it is working in Mayfly and what that means. A host on Windows answers its own
screen on loopback instead of a socket; that path is tested on macOS and has
not been built on Windows.

```
src/            the app, in Rust on NSH: ui/ (the styled controls), screens/
crates/
  mayfly-proto  wire types and ids, shared by daemon and app
  mayfly-link   how a device reaches its host: the pairing code, the link between machines (iroh), the local socket
  mayfly-client a device's view of its hosts
  mayflyd       the daemon
  mayfly-relay  a relay of your own, for a server you run
apps-builtin/   first-party pages the daemon serves: changes/ (what a turn changed)
tests/flows     the design system's flows on the headless engine
tests/works     the home screen's flows, headless, against a daemon in the same process
assets/fonts    the three typefaces the app ships, each with its licence
prototype/      the interactive prototype (HTML)
spikes/         throwaway code that answered a question, each with a report
docs/           the PRD and the design
```

## Run it

Needs Rust and the [NSH](https://nsh.dev) command line at the version in `Cargo.toml`.

```sh
make daemon   # the host on this machine: start it first, or let the app start it. It runs the
              # agent chosen in Settings, else the one MAYFLY_AGENT names, else claude-agent-acp
              # or codex-acp from your path, or a stand-in if there is none
make run      # the app on this machine
make test     # unit tests and the headless flows
make check    # formatting, lints and deslop-please
make shots    # the gallery and the home screen on a real macOS window, to out/*.png
make iphone PHONE=<name or UDID> SIGN=<identity> PROFILE=<file.mobileprovision>
              # a signed build on a real iPhone, installed and opened: the phone as
              # `xcrun devicectl list devices` names it, a development identity, and a profile
              # that covers app.capyvibe.mayfly and that phone (a team's wildcard profile does)
```

A host with no screen is set up from a terminal, as the app's Settings do it:

```sh
mayflyd invite          # a pairing code for a phone, or for another computer
mayflyd pair <code>     # pair this host with the computer that made the code: each sees the other's Works
mayflyd name "Studio"   # what this host is called on other devices
```

## A relay of your own

A phone on another network reaches a host through a relay. By default that is one of iroh's
public ones. To use a server of yours instead, build `mayfly-relay` there and give it the name
that leads to it:

```sh
cargo build --release -p mayfly-relay
target/release/mayfly-relay relay.example.com you@example.com
```

It gets its own certificate from Let's Encrypt, so ports 80 and 443 (TCP) and 7842 (UDP) have to
be open to it. It serves only who brings its token, and when it starts it prints the one line to
run on each host, of this form:

```sh
mayflyd relay https://<token>@relay.example.com
```

The host uses it from its next start, and the devices it pairs are told of it by the pairing
code. `mayfly-relay --plain 127.0.0.1:8080` serves plain HTTP instead, behind a proxy that ends
TLS. Tried on one machine only so far: not yet on a server, and not with a certificate.

