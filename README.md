# Tern

A workspace for agents that is not an IDE. One column: say what you want in
the Line, watch sessions, open what they leave behind. A terminal is one gesture
away, and your devices are one workspace. It was called Mayfly while it had
no name.

Why it exists: [docs/prd.md](docs/prd.md). What could go wrong, and what stops it:
[docs/threat-model.md](docs/threat-model.md).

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

