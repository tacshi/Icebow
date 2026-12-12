# Alton

A workspace for agents that is not an IDE. One column: say what you want in
the Line, watch sessions, open what they leave behind. A terminal is one gesture
away, and your devices are one workspace.

## Run it

Needs Rust and the [NSH](https://nsh.dev) command line at the version in `Cargo.toml`.

```sh
make daemon   # the host on this machine, in this terminal. It runs the agent chosen in
              # Settings, else the one ALTON_AGENT names, else claude-agent-acp, codex-acp or
              # agy (Antigravity) from your path, or a stand-in if there is none
make run      # the app on this machine: it starts a host itself when it finds none
make test     # unit tests and the headless flows
make check    # formatting, lints and deslop-please
```

Nobody needs a terminal to use Alton. The Mac app carries its host (`altond`, beside its own
program) and starts it whenever it finds none, with nothing pressed: as a login item of the
person's own, a launchd agent (`app.capyvibe.alton.host`), so that it runs from each login and
comes back if it crashes. It is given the PATH the person's shell gives a terminal, where it
finds their agents. `altond start` does the same from a terminal. A host built for development,
or kept in another folder (`ALTON_HOME`), is started as a process instead, never at login.
The Windows app carries `altond.exe` the same way and starts it as a process, with no window;
it does not start at login yet. What a host started either way says is kept in
`~/.alton/host.log`.

The builds of each platform are scripts, each with `--help`:

```sh
scripts/build-macos.sh debug    # build/Alton-<arch>-debug.app, to run on this Mac
scripts/build-macos.sh release  # build/Alton-<version>-macos-<arch>.dmg, signed and notarized
scripts/run-ios.sh              # a development build on iPhones and iPads: lists those paired
                                # with this Mac and asks which, and finds the signing identity
                                # and a profile that covers app.capyvibe.alton itself
scripts/run-simulator.sh        # the same in the iOS simulator, the booted one or one named
scripts/run-apk.sh              # a debug-signed APK on the Android devices adb sees: lists them
                                # and asks which, and builds only the ABIs they run
```

On Windows, in PowerShell:

```powershell
scripts\build-windows.ps1 debug    # build\Alton-<arch>-debug\Alton.exe, with altond.exe beside it
scripts\build-windows.ps1 release  # build\Alton-<version>-windows-<arch>-setup.exe (with Inno
                                   # Setup 6) and .zip, signed if ALTON_WIN_SIGN_CERT names a
                                   # certificate
```

A host with no screen is set up from a terminal, as the app's Settings do it:

```sh
altond invite          # a pairing code: 8 digits for this network, and a long code for another
altond pair 1234 5678  # pair this host with the computer showing those digits (or give its long code)
altond name "Studio"   # what this host is called on other devices
```

## A relay of your own

A phone on another network reaches a host through a relay. By default that is one of iroh's
public ones. To use a Linux server of yours instead, point a DNS record (DNS only, not proxied) at
the server with ports 80 and 443 (TCP) and 7842 (UDP) open, and run the one-line installer:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Alton/main/scripts/install-relay.sh \
  | sudo sh -s -- relay.example.com you@example.com
```

Or run it with Docker:

```sh
docker run -d --name alton-relay --restart unless-stopped \
  --network host -v alton-relay:/data \
  ghcr.io/tacshi/alton-relay relay.example.com you@example.com
```

You can also build `alton-relay` directly from source:

```sh
cargo build --release -p alton-relay
target/release/alton-relay relay.example.com you@example.com
```

It gets its own certificate from Let's Encrypt, serves only who brings its token (stored in
`~/.alton-relay/token`, or supplied via `ALTON_RELAY_TOKEN`), and prints the address to paste into
**Settings → Network → Through a relay of your own** (or run on each host):

```sh
altond relay https://<token>@relay.example.com
```

You can print the address again at any time with `alton-relay --print-address relay.example.com`.
The host uses it from its next start, and the devices it pairs are told of it by the pairing
code. `alton-relay --plain 127.0.0.1:8080` serves plain HTTP instead, behind a proxy that ends
TLS.

## Notices on a phone

A phone hears of its sessions while Alton sleeps there through Apple's push service. A host hands
each notice (a session that needs you, ends its turn, has its CI fail or its pull request offer
something, and its computer asking to allow something) to Alton's push service, which alone holds
Alton's APNs key and passes the notice on to Apple. It is a Cloudflare Worker in `services/push`,
reached at `https://alton-push.capyvibe.app`. Neither it nor Apple reads what a notice says: the
host seals that with a key the phone gave it with its push token, and Alton's notice extension
(`packaging/ios/notices`, which `scripts/ios-notices.sh` builds into the app) opens it on the phone.
What goes in the clear is "A session has news." and the host and session a press opens.
`ALTON_PUSH=off` keeps a host from pushing, and `ALTON_PUSH=<url>` hands its notices to another
service. A service of your own can take notices only from your hosts: give it a `PUSH_TOKEN`
secret (`npx cf workers secrets update PUSH_TOKEN --worker alton-push --type secret_text`) and each host the same as `ALTON_PUSH_TOKEN`.

```sh
cd services/push
node --test .                                                                                # its tests
npm install                                                                                  # once: cf and @cloudflare/vite-plugin
npx cf deploy
npx cf workers secrets update APNS_KEY --worker alton-push --type secret_text < AuthKey_<id>.p8  # once: the key, from Apple's developer site
```

An iPhone build receives pushes only when signed with a profile for `app.capyvibe.alton` itself
that grants Push Notifications and the group `group.app.capyvibe.alton`, and opens them with one
for `app.capyvibe.alton.notices` that grants the group; Xcode makes both for the team. With a
team's wildcard profile, a phone is told only that a session has news.
