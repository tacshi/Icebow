# Developing Icebow

How to run Icebow from source, what each part is, and how each platform is built.
[CONTRIBUTING.md](../CONTRIBUTING.md) says how to send a change,
[releasing.md](releasing.md) how a version goes out.

## Run it

It needs Rust (stable) and the [NSH](https://nsh.dev) command line at the version in `Cargo.toml`. Go
is needed for the built-in Tailscale helper, and Node for the tests of the services and of the
plugins.

Plugins run on a Node.js that `icebowd` downloads when one that needs it is enabled. Which release is
in `crates/icebowd/src/host/plugins/runtime/node.rs`, with its hashes: update both together, from the
`SHASUMS256.txt` of the release once its signature is checked, then run the test that downloads it
with `cargo test -p icebowd --lib plugins::tests::process -- --ignored`. `ICEBOW_NODE` names another
`node` to run them on.

```sh
make daemon   # the host on this machine, in this terminal. It runs the agent chosen in
              # Settings, else the one ICEBOW_AGENT names, else claude-agent-acp, codex-acp or
              # agy from your path, or a stand-in if there is none
make run      # the app on this machine: it starts a host itself when it finds none
make test     # unit tests and the headless flows
make check    # formatting, lints and deslop-please
make lint-phones   # lints for Android, and for iPhone on a Mac
```

`scripts/build-web.sh` builds the app for a browser, which a host built here then serves
([self-hosting.md](self-hosting.md#icebow-in-a-browser) says how to open it). What a page cannot do is behind
`icebow_ground::IN_BROWSER`.

## How the host starts

Nobody needs a terminal to use Icebow. The Mac app carries its host (`icebowd`, beside its own
program) and starts it whenever it finds none, with nothing pressed: as a login item of the
person's own, a launchd agent (`dev.icebow.app.host`), so that it runs from each login and
comes back if it crashes. It is given the PATH the person's shell gives a terminal, where it
finds their agents. `icebowd start` does the same from a terminal. A host built for development,
or kept in another folder (`ICEBOW_HOME`), is started as a process instead, never at login.
The Windows app carries `icebowd.exe` the same way and starts it as a process, with no window.
Windows starts it again each time the person signs in, by `Icebow host` among their startup
apps; `icebowd stop` takes it out. What a host started either way says is kept in
`~/.icebow/host.log`.

## Build it

The builds of each platform are scripts, each with `--help`:

```sh
scripts/build-macos.sh debug    # build/Icebow-<arch>-debug.app, to run on this Mac
scripts/build-macos.sh release  # build/Icebow-<version>-macos-<arch>.dmg, signed and notarized,
                                # and the .tar.gz an installed Icebow updates itself from
scripts/run-ios.sh              # a development build on iPhones and iPads: lists those paired
                                # with this Mac and asks which, and finds the signing identity
                                # and a profile that covers dev.icebow.app itself
scripts/run-simulator.sh        # the same in the iOS simulator, the booted one or one named
scripts/run-apk.sh              # a debug-signed APK on the Android devices adb sees: lists them
                                # and asks which, and builds only the ABIs they run
```

On Windows, in PowerShell:

```powershell
scripts\build-windows.ps1 debug    # build\Icebow-<arch>-debug\Icebow.exe, with icebowd.exe beside it
scripts\build-windows.ps1 release  # build\Icebow-<version>-windows-<arch>-setup.exe (with Inno
                                   # Setup 6) and .zip, signed if ICEBOW_WIN_SIGN_CERT names a
                                   # certificate
```

## Where things are

| Path | What it is |
|---|---|
| `src/` | The app, on every device: `screens/` (what is shown), `desk/` (the app's state), `host/` (its connection to a host), `ui/` (components), `prefs/` |
| `crates/icebowd` | The host: it owns agents, terminals, results and state on a computer |
| `crates/icebow-proto` | What hosts and apps say to each other. No I/O |
| `crates/icebow-client` | A device's view of its hosts. Draws nothing |
| `crates/icebow-link` | How a device reaches a host: pairing, the local network, relays, Tailscale |
| `crates/icebow-relay` | A relay of one's own, for a server |
| `crates/icebow-ground` | What the app stands on where it runs: threads, files and a process of its own, or a page in a browser |
| `crates/icebow-haptics` | Rumble and adaptive triggers of game controllers, for plugins that ask for `haptics` |
| `crates/icebow-tv-remote` | The buttons and microphone of a TV remote, on macOS and Windows |
| `crates/icebow-android` | The Android app's entry point, which `scripts/run-apk.sh` builds for a debug APK |
| `tailscale-bridge/` | The built-in Tailscale helper, in Go |
| `plugins/` | The plugins that come with Icebow, and `sdk.mjs`, which `icebowd` copies into each as it installs it |
| `services/push`, `services/auth`, `services/hooks` | The Cloudflare Workers: notices to phones, browser sign-in for connectors, and webhooks to plugins |
| `patches/` | Changed copies of crates Icebow builds on |
| `packaging/`, `scripts/` | What each platform's build needs, and the builds |
| `locales/` | The app's words in its seven languages |
| `docs/readme/` | `README.md` in the other six: change them along with it |

## Reading a crash

A panic in a release is written to `app.log` as addresses. Unpack the symbols kept of that release
(`Icebow-<version>-<os>-<arch>-symbols`, on its GitHub release) and give them with the log:

```sh
scripts/read-backtrace.sh symbols/Icebow.exe app.log
scripts/read-backtrace.sh symbols/Icebow.dSYM/Contents/Resources/DWARF/Icebow app.log
```
