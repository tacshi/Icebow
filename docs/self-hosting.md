# Running parts of Icebow yourself

Icebow works with nothing to set up. This is for a host on a server, a relay of your own, and your own
copies of the two services Icebow runs.

## A host with no screen

Set it up from a terminal, as the app's Settings do it:

```sh
icebowd invite          # a pairing code: 8 digits for this network, and a long code for another
icebowd pair 1234 5678  # pair this host with the computer showing those digits (or give its long code)
icebowd name "Studio"   # what this host is called on other devices
```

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

## Notices on a phone

A phone hears of its sessions while Icebow sleeps there through Apple's APNs (iOS) or Google's
Firebase Cloud Messaging (Android). A host hands each notice (a session that needs you, ends its
turn, has its CI fail or its pull request offer something, and its computer asking to allow
something) to Icebow's push service, which alone holds Icebow's APNs and FCM signing credentials
and passes the notice on to Apple or Google. It is a Cloudflare Worker in `services/push`,
reached at `https://push.icebow.dev`. Neither it, Apple, nor Google reads what a notice says: the
host seals that with a per-host key derived from the phone's `notices.key` (`ChaCha20-Poly1305`
with routing AAD), and Icebow opens it on the phone (`packaging/ios/notices` on iOS;
`packaging/android/notices` on Android). What goes in the clear is only the host and session a
press opens (plus `"A session has news."` on iOS).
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
