# Running parts of Icebow yourself

Icebow works with nothing to set up. This is for a host on a server, a relay of your own, and your own
copies of the three services Icebow runs.

## A host with no screen

On a Linux computer or server, install the host as yourself, not with `sudo`, as it works with your own agents, Git and
keys:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
```

It puts `icebowd` in `~/.local/share/icebow-host`, linked from `~/.local/bin`, and prints a code to pair it with. Where
there is systemd, the host is a service of yours, `icebow-host`, that starts again if it stops and keeps running after you
log out. If your system does not allow that last part, it prints the command that does. Run the installer again to
update, or with `--uninstall` to remove it, which leaves your sessions in `~/.icebow`. For more options:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh -s -- --help
```

It needs `git`, and `bubblewrap` to run plugins. Ubuntu 24.04 and some others keep `bubblewrap` from making its sandbox, and
plugins then do not start: `bwrap --ro-bind / / true` says `Permission denied`. An AppArmor profile for `bwrap` that allows
`userns` lets it. To build it from source, on a Mac too, use `scripts/build-linux-host.sh`,
and install what it makes with `scripts/install-host.sh --from <file>`.

Set a host up from a terminal, as the app's Settings do it:

```sh
icebowd invite          # a pairing code: 8 digits for this network, and a long code for another
icebowd pair 1234 5678  # pair this host with the computer showing those digits (or give its long code)
icebowd name "Studio"   # what this host is called on other devices
```

## Icebow in a browser

A host can open Icebow in a browser: the same app, with its sessions, files, changes, terminals and settings. It is for
computers with no Icebow app, such as a Linux desktop. It is off until you turn it on, from a terminal:

```sh
icebowd web on   # opens it at http://127.0.0.1:4720; --port chooses another port
icebowd web      # prints an address that lets one browser in, once, within five minutes
icebowd web off
```

A browser that is not let in yet asks for a code: the 8 digits that **Settings → Devices → Add a device** shows in the app, or
that `icebowd invite` prints.

Only the computer itself reaches that port. From another computer, bring the same port over with SSH, then open the
address there:

```sh
ssh -N -L 4720:127.0.0.1:4720 you@server
```

Or put a proxy with HTTPS in front of it, such as Caddy or `tailscale serve`, that passes on WebSockets and the
`Host` it was asked for, and name its address: `icebowd web on --address https://icebow.example.com`. Who reaches that
address sees only a page that asks to be let in.

A browser works with the host it came from alone. What needs a program of its own on the computer stays with the app:
previews of a dev server, opening files in your editor, attaching whole folders, and other computers beside this one. Its
settings and drafts stay in that browser, apart for each host, so the same port may lead to one host today and another
tomorrow. It is paired with one at a time.

A browser that was let in is one of the host's devices. Remove it in **Settings → Devices**, and it is out at once.

## A relay of your own

A phone on another network reaches a host through a relay. By default that is one of iroh's
public ones. To use a Linux server of yours instead, point a DNS record (DNS only, not proxied) at
the server with ports 80 and 443 (TCP) and 7842 (UDP) open, and run the one-line installer:

```sh
curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-relay.sh \
  | sudo sh -s -- relay.example.com you@example.com
```

Or run it with Docker:

```sh
docker run -d --name icebow-relay --restart unless-stopped \
  --network host -v icebow-relay:/data \
  ghcr.io/tacshi/icebow-relay relay.example.com you@example.com
```

You can also build `icebow-relay` directly from source (including cross-compiling a static Linux binary from macOS):

```sh
scripts/build-relay.sh linux-amd64   # build/relay/icebow-relay-linux-amd64 (static musl, runs on any Ubuntu/Debian)
scripts/build-relay.sh               # native binary for this machine
```

It gets its own certificate from Let's Encrypt, serves only who brings its token (stored in
`~/.icebow-relay/token`, or supplied via `ICEBOW_RELAY_TOKEN`), and prints the address to paste into
**Settings → Network → Through a relay of your own** (or run on each host):

```sh
icebowd relay https://<token>@relay.example.com
```

You can print the address again at any time with `icebow-relay --print-address relay.example.com`.
The host uses it from its next start, and the devices it pairs are told of it by the pairing
code. `icebow-relay --plain 127.0.0.1:8080` serves plain HTTP instead, behind a proxy that ends
TLS.

The devices you pair with a host never get the relay's own token. A pairing code carries one that works for a few
minutes, and each paired device gets one of its own, made from the relay's. To shut one device out of the relay and leave the others as they are,
write its id on a line of its own in a file named `revoked` in the relay's folder: `/var/lib/icebow-relay/revoked` with
the one-line installer, `/data/revoked` in Docker, and `~/.icebow-relay/revoked` otherwise. A line that begins with `#`
is a comment. The relay reads the file each time a device connects, so it needs no restart.

A host keeps the ids of the devices paired with it:

```sh
sqlite3 ~/.icebow/state.sqlite 'SELECT id, name FROM devices'
```

This is for the relay alone. To end a device's access to a host, remove it in **Settings → Devices**.

## Notices on a phone

A phone hears of its sessions while Icebow sleeps there through Apple's APNs (iOS) or Google's Firebase Cloud Messaging
(Android). A host hands each notice to Icebow's push service, which alone holds Icebow's APNs and FCM signing credentials
and passes the notice on to Apple or Google. It sends one when:

- a session needs you or ends its turn, its CI fails, or its pull request offers something
- the computer asks to allow something, or an agent asks for it to be unlocked
- a Rex terminal needs you, finishes or fails, with the bell on for its server, or a Rex server sends a notice of its own
- a plugin posts a notice, unless **Notices** is off on its page in **Settings → Plugins**

The service is a Cloudflare Worker in `services/push`, reached at `https://push.icebow.dev`. Neither it, Apple, nor Google
reads what a notice says: the host seals that with a per-host key derived from the phone's `notices.key`
(`ChaCha20-Poly1305` with routing AAD), and Icebow opens it on the phone (`packaging/ios/notices` on iOS;
`packaging/android/notices` on Android). What goes in the clear is only the host and what a press opens: a session, the
computer's screen, its Rex terminals or the app (plus `"A session has news."` on iOS). An id by which a newer notice
replaces an older one goes along. For a Rex terminal it names the terminal, and for a plugin it is opaque, made with the
phone's own key, so the plugin stays unknown to them.

`ICEBOW_PUSH=off` keeps a host from pushing, and `ICEBOW_PUSH=<url>` hands its notices to another
service. A service of your own can take notices only from your hosts: give it a `PUSH_TOKEN`
secret (`npx cf workers secrets update PUSH_TOKEN --worker icebow-push --type secret_text`) and each host the same as `ICEBOW_PUSH_TOKEN`.

```sh
cd services/push
node --test .                                                                                # its tests
npm install                                                                                  # once: cf and @cloudflare/vite-plugin
npx cf deploy
npx cf workers secrets update APNS_KEY --worker icebow-push --type secret_text < AuthKey_<id>.p8             # iOS APNs key
npx cf workers secrets update FCM_SERVICE_ACCOUNT --worker icebow-push --type secret_text < service-account.json  # Android FCM service account
```

To enable Android remote push in an APK build, create an Android app for `dev.icebow.app` in
Firebase Console, download its `google-services.json` to
`packaging/android/notices/google-services.json` (gitignored, or point
`ICEBOW_ANDROID_GOOGLE_SERVICES` at it), upload the Firebase service account JSON to
`services/push` as `FCM_SERVICE_ACCOUNT`, and rebuild with `scripts/run-apk.sh`. Without
`google-services.json`, the APK still builds and shows local notifications (including inline
**Allow once** / **Deny** actions on Android 13+ via `POST_NOTIFICATIONS`).

An iPhone build receives pushes only when signed with a profile for `dev.icebow.app` itself
that grants Push Notifications and the group `group.dev.icebow.app`, and opens them with one
for `dev.icebow.app.notices` that grants the group; Xcode makes both for the team. With a
team's wildcard profile, a phone is told only that a session has news.

## Browser sign-in for connectors

Connector sign-in uses a stateless Cloudflare Worker in `services/auth`, reached at
`https://auth.icebow.dev`. It holds confidential OAuth client secrets and gives each provider a
single fixed callback URL (`https://auth.icebow.dev/v1/callback/<provider>`), then bounces the
one-time code straight back to `http://127.0.0.1:<port>/oauth/callback` or
`icebow1://oauth/callback` with PKCE preserved. Tokens are never stored or logged.
`ICEBOW_AUTH=off` disables the broker, and `ICEBOW_AUTH=<url>` points hosts at your own deployment.
Optionally lock down a private deployment with `AUTH_TOKEN` on the worker and `ICEBOW_AUTH_TOKEN` on each host.

```sh
cd services/auth
node --test .
npm install
npx cf deploy
openssl rand -base64 32 | npx cf workers secrets update STATE_SECRET --worker icebow-auth --type secret_text
# Repeat <PROVIDER>_CLIENT_ID (and <PROVIDER>_CLIENT_SECRET when needed) for each provider you register.
```

## Webhooks for plugins

Plugins with `"webhooks"` receive external HTTP `POST` requests through a Cloudflare Worker and SQLite
Durable Object in `services/hooks`, reached at `https://hooks.icebow.dev`. There are no accounts: each
plugin's host generates an Ed25519 + X25519 key pair, derives its inbox address from the public keys,
and proves ownership with a signed challenge. Incoming requests are stripped of `cf-*`, `x-forwarded-*`,
and `x-real-ip`, sealed at once for the inbox's X25519 public key, and held for up to 24 hours until
the host acknowledges storing them over a hibernating WebSocket.

`ICEBOW_HOOKS=off` turns webhooks off on a host, and `ICEBOW_HOOKS=<url>` points hosts at your own
deployment. The host refuses any challenge whose origin does not match `ICEBOW_HOOKS`, so if your
worker sits behind a reverse proxy or custom domain where `request.url` has a different origin from
the public address, set `PUBLIC_ORIGIN` on the worker to match the public `https://...` origin. To
restrict host connections on a private deployment, set `HOOKS_TOKEN` on the worker and the same value
as `ICEBOW_HOOKS_TOKEN` on each host (external webhook senders still `POST` without it).

On Cloudflare's free plan, `services/hooks` shares daily account limits with `services/push` and
`services/auth` (100,000 Worker requests, 100,000 Durable Object requests, and 100,000 SQLite rows
written per day; over a limit calls fail until midnight UTC and nothing is billed). The Worker's rate
limiters stop floods per inbox and per connection before any Durable Object runs (saving DO requests
and SQLite writes, without throttling shared GitHub/Linear/Sentry sender IPs). Requests refused inside
the Worker still count toward the 100,000/day Worker request budget, so an HTTP flood can still use up
the day's Worker quota (including for `services/push` in the same account).

A WAF custom rule on the zone refuses what is neither a webhook nor an Icebow host before the Worker
runs, so scanners don't count toward the budget, and refuses plain `http://`, which would show the token
in an address to the network. `hooks.icebow.dev` has this one, with the action Block:

```text
http.host eq "hooks.icebow.dev" and (not ssl or not (
  (http.request.method eq "POST" and len(http.request.uri.path) eq 66) or
  (http.request.method eq "GET" and starts_with(http.request.uri.path, "/v1/inbox/")
    and len(http.request.uri.path) eq 42)))
```

It does not stop a flood made to look like webhooks. A rate-limiting rule could, but a free zone has only
one, which can't be kept to one host name.

```sh
cd services/hooks
node --test test.mjs         # unit tests (no npm install needed)
npm install                  # once: cf, vite, @cloudflare/vite-plugin, miniflare/workerd
node --test workerd.test.mjs # real workerd + SQLite Durable Object tests
npx cf deploy
# Optional for private deployments:
# npx cf workers secrets update HOOKS_TOKEN --worker icebow-hooks --type secret_text
```
