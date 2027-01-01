# Privacy

*For Icebow 0.1.0. Last changed on 1 January 2027.*

Icebow has no accounts, no analytics and no advertising. Your code, sessions, files and keys stay on your
own computers. This page says what leaves them, to whom, and how to stop it.

## What stays with you

Sessions, settings, files handed over and logs are in `~/.icebow` on each computer, and what the app itself
remembers is in the app's own folder. Keys and sign-ins are in the system's keychain (Keychain on a Mac,
Credential Manager on Windows). Logs are never sent anywhere by themselves: a problem report shows you
everything in it before you post it.

## Agents

An agent sends what it reads, and what you write to it, to the company that makes it or its model, under your
account with them and their terms, as it does outside Icebow. Icebow is not in between: the agent runs on your
computer and talks to them itself. To show what a plan has left, Icebow asks that company with the sign-in the
agent keeps.

Icebow gets its copies of agents from the Agent Client Protocol's registry, npm and Google's releases of
Antigravity, and asks them for new versions.

## Between your devices

What your devices say to each other is encrypted from end to end, with keys made when you paired them. They
connect directly where they can: on your own network, or over Tailscale if you use it.

Where they can't, a relay passes the encrypted traffic on. By default it is one of the public relays run by
[n0](https://n0.computer), who make iroh, the networking library Icebow uses. n0's service also tells your
devices where to find each other: it holds each computer's public key and address while Icebow runs there. A relay
sees the addresses of both ends and how much passes, and cannot read it. In **Settings → Network** you can use a
relay of your own or Tailscale instead, and n0 is then not used.

## Notices on a phone

While Icebow sleeps on your phone, your computer sends its notices (from sessions and plugins) through Icebow's push
service (`push.icebow.dev`, on Cloudflare) to Apple or Google, who deliver them. What a notice says is encrypted on
your computer and opened on your phone; none of them can read it. They see your phone's push token, and which computer
and (when it opens one) which session a press opens, as ids. The service passes each notice on and keeps nothing of it;
to stop floods it counts requests by address and token for a minute. `ICEBOW_PUSH=off` on a computer turns this off.

## Connectors and plugins

A connector you add (GitHub, Linear, Notion, Slack and so on) lets Icebow read and change things at that service
as you, and only that service gets what is sent to it. Signing in through your browser goes by Icebow's sign-in
service (`auth.icebow.dev`, on Cloudflare), which holds the secrets those services require of an app. It passes
the sign-in's codes and tokens on to your computer and does not store or log them. With a sign-in app or a key of
your own, it isn't used.

Built-in plugins only reach the servers they list in **Settings → Plugins** (except Preview Tunnel and Mobile OTA,
which open tunnels and can reach any server). Plugins you add from elsewhere are their makers' own, and reach only
the servers they list — or any server if they ask for it, which is shown before you install them and in
**Settings → Plugins**.

What you share is shared only when you say so: a Canvas published to Cloudflare goes to your own account there,
and a dev server opened with Preview Tunnel is reached through Tailscale or Cloudflare until you close it.

## Webhooks

A plugin that declares webhooks receives external requests through Icebow's webhook relay
(`hooks.icebow.dev`, on Cloudflare Workers and Durable Objects). The external service sends its request
over HTTPS to the relay, so the relay could read the body and headers as they arrive. It strips
Cloudflare and sender-IP headers (`cf-*`, `x-forwarded-*`, `x-real-ip`), seals the payload at once for
the inbox's public key, and stores only the sealed copy for up to 24 hours until your computer saves it
and acknowledges it. The relay never logs bodies, headers, tokens, or full webhook addresses. An inbox
with no host connected for 30 days deletes itself, and replacing a webhook or removing the plugin
deletes its inbox at once. `ICEBOW_HOOKS=off` on a computer turns webhooks off, and `ICEBOW_HOOKS=<url>`
points it at a relay of your own.

## Dictation

Dictation uses the speech recognition of your phone or Mac. Whether that sends sound to Apple or Google is a
setting of the system.

With a plugin's recognizer chosen in **Settings → General → Speech recognizer**, the sound goes to that plugin on your
computer instead, and Icebow keeps none of it. Settings says whether the plugin can use the internet. With the Speech
Server plugin, what you dictate goes to the address you set for it. With the Soniox plugin it goes to Soniox, in the
region you choose.

## Updates

Icebow asks GitHub for its latest release shortly after it starts and twice a day, and GitHub sees your address
as it does for any visitor. Turn off **Install updates automatically** in **Settings → About** to choose when an
update is brought.

## The website

icebow.dev is a plain site on Cloudflare, with no cookies and no analytics scripts. Cloudflare keeps the request
logs it needs to serve and protect it.

## Leaving

Uninstall Icebow, then delete `~/.icebow` to remove everything it kept on that computer. Nothing is kept
anywhere else.

## Questions

Ask in an [issue](https://github.com/tacshi/Icebow/issues). For something you would rather not say in public,
[report it privately](SECURITY.md). A change to this page is a commit in Icebow's repository, where you can see what
it was before.
