# Security

## Report a problem

Please don't open a public issue for a security problem. Report it privately on GitHub:
[**Report a vulnerability**](https://github.com/tacshi/Icebow/security/advisories/new). Say what you found, how to
see it happen, and which version you have (**Settings → About**).

You will get an answer in the report within a week. Once a fix is out, the report is published with credit to
you, unless you would rather not be named.

## Which versions get fixes

The latest release. Icebow updates itself from **Settings → About**.

## What counts

Icebow runs agents that can run commands, so what matters most is anything that lets someone, or something an
agent reads, go past what the person allowed. For example:

- reaching a host without having been paired with it, or reading what passes between paired devices
- running or changing something that Guardian should have asked about, without it asking
- a plugin or a Canvas getting out of what it was given: files, addresses, keys, another plugin's data
- getting a key or a sign-in out of the keychain, the logs, or the push and sign-in services
- an update that is installed without the signature of Icebow's release key

An agent doing something unwise that you allowed is not a vulnerability in Icebow; its maker will want to hear
of it.

## How it is kept safe

- Paired devices know each other by keys and speak over an encrypted, authenticated connection (iroh, QUIC).
- Updates are checked against a public key built into the app before anything is opened.
- Keys and sign-ins are in Keychain on a Mac and in the system keyring on a Linux desktop. On Windows they are in
  files inside `~/.icebow`, encrypted for your Windows account (with DPAPI), and on a Linux server without a keyring
  in a file there that only you can read. A connector's go only to your own paired computers, over the encrypted
  connection above, and are never shown again once given.
- A plugin says what it needs (network, files, secrets, tools) and gets only that, and the pages plugins and
  agents draw run in a sandbox with no network.
