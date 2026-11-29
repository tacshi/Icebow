# Tern

A workspace for agents that is not an IDE. One column: say what you want in
the Line, watch sessions, open what they leave behind. A terminal is one gesture
away, and your devices are one workspace. It was called Mayfly while it had
no name.

Why it exists and what it will do: [docs/prd.md](docs/prd.md). How it looks
and moves: [DESIGN.md](DESIGN.md). How it is built: [docs/architecture.md](docs/architecture.md).
The plan and where it stands: [docs/plan.md](docs/plan.md).

## Where it stands

M1, two slices in: a daemon (`ternd`) that keeps sessions and projects and
answers on a local socket, and an app whose home screen shows them. Add a
folder you already have, say what you want in the Line, and an agent you have
installed (Claude Code or Codex, through its ACP adapter) works there; its
steps and its answer are the session. Saying more continues the open session. What
the agent asks to be allowed reaches you as a card with its own choices. What
a turn changed in a repository is the session's Changes: a page the host
serves, opened over the sessions.
A second device pairs by the 8 digits the host's own screen shows: typed on
the phone, or scanned as a QR code (Scan in the app, or the phone's own camera).
The digits work on the host's network, where the phone finds the host by
Bonjour, and are checked with SPAKE2, so they cannot be guessed offline. A
computer somewhere else pairs by a long code instead, copied on one and pasted
on the other. Then the device is a device like any other: it sees the sessions,
starts them, and answers what an agent asks, from anywhere. Across networks it
is reached through a relay: iroh's public ones unless `ternd relay` names your
own or `off`. A host on a tailnet gives its Tailscale address too, so a device on the same
tailnet reaches it directly from anywhere, with relays on or off. Built and run on macOS, in
the iOS simulator and on an iPhone so far. A device that knew only the host's relay has
paired through iroh's public relays, and through `tern-relay` on one machine;
a real phone on mobile data has not yet.

Settings (the gear in the bar, or Command and comma) hold what is chosen:
the computer's name, light or dark and the app's icon (one of four),
which agent takes the turns, what the computer's system allows its agents
(on a Mac, Accessibility, Screen Recording and Full Disk Access, asked for
from Settings so that an agent can see the screen and use the mouse and
keyboard with nobody at the computer to say yes), the devices and computers
it is paired with, and how it is reached away from home. Two
computers pair from one code and then see each other's sessions in one list:
say what you want to the one you pick on the Line, and a file it hands over
is saved to Downloads on the one in front of you. An agent can have work
done in another session, on this computer or another, in folders and by an
agent it names (Claude Code can have Codex do something), or say something
to a session that is already there and hear back, and bring back what it
hands over, once you say it may (`docs/across-hosts.md`, "Errands"). A
session keeps its own agent, chosen on the Line where there is more than
one, and a phone adds a folder of its computer's from the folders that
computer lists. Files go with what you say
by the paper clip, by letting them go over the Line or by pasting them (a screenshot
too), and another session by
typing "@"; an agent is told it is working in Tern and what that means. A host on Windows answers its own
screen on loopback instead of a socket; the app `scripts\build-windows.ps1`
builds has connected to its host that way on one Windows PC.

```
src/            the app, in Rust on NSH: ui/ (the styled controls), screens/
crates/
  tern-proto  wire types and ids, shared by daemon and app
  tern-link   how a device reaches its host: pairing by code (Bonjour, SPAKE2), the link between machines (iroh), the local socket
  tern-client a device's view of its hosts
  ternd       the daemon
  tern-relay  a relay of your own, for a server you run
apps-builtin/   first-party pages the daemon serves: changes/ (what a turn changed)
tests/flows     the design system's flows on the headless engine
tests/works     the home screen's flows, headless, against a daemon in the same process
assets/fonts    the three typefaces the app ships, each with its licence
prototype/      the interactive prototype (HTML)
scripts/        the builds of each platform: a Mac app, a Windows app, iPhones and iPads, the simulator
packaging/      what a build adds to what NSH packages: an iPhone's alternate icons, and
                what macOS is told of the Mac's host (its entitlements and Info.plist)
docs/           the PRD and the design
```

## Run it

Needs Rust and the [NSH](https://nsh.dev) command line at the version in `Cargo.toml`.

```sh
make daemon   # the host on this machine, in this terminal. It runs the agent chosen in
              # Settings, else the one TERN_AGENT names, else claude-agent-acp or codex-acp
              # from your path, or a stand-in if there is none
make run      # the app on this machine: it starts a host itself when it finds none
make test     # unit tests and the headless flows
make check    # formatting, lints and deslop-please
make shots    # the gallery and the home screen on a real macOS window, to out/*.png
```

Nobody needs a terminal to use Tern. The Mac app carries its host (`ternd`, beside its own
program) and starts it whenever it finds none, with nothing pressed: as a login item of the
person's own, a launchd agent (`app.capyvibe.tern.host`), so that it runs from each login and
comes back if it crashes. It is given the PATH the person's shell gives a terminal, where it
finds their agents. `ternd start` does the same from a terminal. A host built for development,
or kept in another folder (`TERN_HOME`), is started as a process instead, never at login.
The Windows app carries `ternd.exe` the same way and starts it as a process, with no window;
it does not start at login yet. What a host started either way says is kept in
`~/.tern/host.log`.

The builds of each platform are scripts, each with `--help`:

```sh
scripts/build-macos.sh debug    # build/Tern-<arch>-debug.app, to run on this Mac
scripts/build-macos.sh release  # build/Tern-<version>-macos-<arch>.dmg, signed and notarized
scripts/run-ios.sh              # a development build on iPhones and iPads: lists those paired
                                # with this Mac and asks which, and finds the signing identity
                                # and a profile that covers app.capyvibe.tern itself
scripts/run-simulator.sh        # the same in the iOS simulator, the booted one or one named
```

On Windows, in PowerShell:

```powershell
scripts\build-windows.ps1 debug    # build\Tern-<arch>-debug\Tern.exe, with ternd.exe beside it
scripts\build-windows.ps1 release  # build\Tern-<version>-windows-<arch>-setup.exe (with Inno
                                   # Setup 6) and .zip, signed if TERN_WIN_SIGN_CERT names a
                                   # certificate
```

A host with no screen is set up from a terminal, as the app's Settings do it:

```sh
ternd invite          # a pairing code: 8 digits for this network, and a long code for another
ternd pair 1234 5678  # pair this host with the computer showing those digits (or give its long code)
ternd name "Studio"   # what this host is called on other devices
```

## A relay of your own

A phone on another network reaches a host through a relay. By default that is one of iroh's
public ones. To use a server of yours instead, build `tern-relay` there and give it the name
that leads to it:

```sh
cargo build --release -p tern-relay
target/release/tern-relay relay.example.com you@example.com
```

It gets its own certificate from Let's Encrypt, so ports 80 and 443 (TCP) and 7842 (UDP) have to
be open to it. It serves only who brings its token, and when it starts it prints the one line to
run on each host, of this form:

```sh
ternd relay https://<token>@relay.example.com
```

The host uses it from its next start, and the devices it pairs are told of it by the pairing
code. `tern-relay --plain 127.0.0.1:8080` serves plain HTTP instead, behind a proxy that ends
TLS. Tried on one machine only so far: not yet on a server, and not with a certificate.

