# Tern protocol

Draft 1, 2026-11-28.

One protocol connects every device to a host, whether the device is a phone
across the world or the host's own screen. It has a control stream for
requests and subscriptions, and separate streams for each terminal and each
tunnelled connection. Items marked **S1 decides** wait on the link spike.

Related: [architecture.md](architecture.md), [results.md](results.md),
[growing.md](growing.md), [threat-model.md](threat-model.md).

## Carriers

| Carrier | Used by | Gives |
| --- | --- | --- |
| iroh (QUIC) | Every device that is not the host | Encryption end to end, both ends identified by key, direct paths where the network allows and a relay where it does not (D2), many streams with their own flow control |
| Local socket | The app on the host itself | A Unix socket (a named pipe on Windows), `~/.tern/ternd.sock`, readable only by the user. `TERN_HOME` names another folder. The path stays short because a socket's path may not be long |

Both sit behind one `Carrier` interface in `tern-link`: open a stream,
accept a stream, close. The local carrier opens one socket connection per
stream. There is no multiplexer of our own.

Decision: **no HTTP or WebSocket server for devices.** QUIC streams give the
multiplexing and back-pressure that T3 Code builds by hand over one
WebSocket, and the daemon then listens on no TCP port for devices at all.

**S1 decides**: that iroh builds and runs on iOS and Android from plain Rust
inside an NSH app; how a connection behaves when a phone sleeps and wakes;
how long reconnecting takes; whether the default relays are acceptable or a
self-hosted relay is needed from the start (D6).

## Identity and pairing

- A host and each device has a link key. `HostId` and `DeviceId` are the
  public halves.
- The host keeps a list of paired devices. A connection from any other key is
  refused before a frame is read (D3).

Pairing (D1, D5):

1. On the host, the person chooses Add a device. The daemon offers a pairing
   for five minutes: eight random digits, and a long code.
2. The host shows the digits (`1234 5678`), and the same as a QR code. While
   they are good it announces itself on its network by Bonjour.
3. The device, on the same network, is given the digits: typed, or read by
   its camera from the QR code. It finds the hosts announcing and checks the
   digits with each by SPAKE2, over the link and bound to both link keys.
4. The host that shows those digits adds the device's key to the list and
   tells it where the host can be reached from anywhere, its addresses on a
   tailnet and its relay included.
   Later the answer also gives the host's name and the public key that signs
   its surfaces ([growing.md](growing.md)).

A computer on another network pairs by the long code instead: the host's key,
where to reach it, and a 128-bit secret, checked the same way.

From then on the two keys are the whole of authentication. There is no
account and no password.

Pairing can only be started on the host's own carrier. A paired phone cannot
add another device.

### As built (M1 slice 5)

- **Keys.** The host's key is `~/.tern/host.key` and a device's is
  `device.key` in its own folder, each readable by its user alone and made
  the first time it is needed. `HostId` and `DeviceId` are the keys' public
  halves, as iroh writes them.
- **The carrier.** iroh 1.5 with address lookup off: a device reaches the
  host at the places the host gave it when it paired, which are this
  machine, the host's address on its network, its addresses on a tailnet,
  and the host's relay.
- **A tailnet** (built 2026-11-29). A host whose machine is on a tailnet
  (Tailscale) gives its addresses there too: those of iroh's own that are
  in 100.64.0.0/10 or fd7a:115c:a1e0::/48, with the port it listens on, after
  its address on its network and before its relay. A device on the same
  tailnet then reaches it directly from any network, with relays on or
  `off`, and Tailscale carries the packets the link has already encrypted.
  Nothing is asked of Tailscale itself and nothing of it is needed on a
  device that is on no tailnet: the address is one more place to try. The
  digits stay for the host's own network: Bonjour does not cross a tailnet,
  and a tailnet's addresses are not local ones, so a device there pairs by
  the long code. A device paired before its host was on a tailnet is told
  the tailnet's address the next time it connects ("A device told where its
  host is now", below). `host.settings` says the
  addresses (`tailnet`), and Settings says what they come to. Tried on one
  Windows PC on a tailnet: a device given the host's tailnet address alone,
  with no relay, was taken, by that path only; and a second host paired by
  a long code that held only that address, with relays off on both.
- **Relays** (decided 2026-11-28, D2 and D6): a choice of each host, with
  iroh's public relays as the default, so that a phone on mobile data
  reaches a host at home without anything being set up. `ternd relay`
  names a relay of one's own by its address, or `off`, kept by the host and
  used from its next start; `TERN_RELAY` names one for a single run. A host
  tells a device that pairs which relay it is connected to, and so does its
  long code. A device uses that relay and none of its own choosing. A relay carries bytes it
  cannot read, and learns which keys talk and from which addresses: with
  the public ones that is iroh's makers, which is why the choice is the
  host's. A relay to run oneself is `tern-relay`, in this workspace:
  iroh's relay server with a token. It serves only who brings the token
  it made the first time it started, and prints its address with that
  token before its name (`https://<token>@relay.example.com`), which is
  what `ternd relay` is given. A host gives the address as it was given,
  token and all, to the devices it pairs and in its long codes, so they are
  served too and nothing is set up on them. Whoever has a paired device or
  has read a long code can therefore use the relay, though not the host:
  deleting the relay's `token` file gives it another, and every host is
  told again. A device is told the new one the next time it connects some
  other way (at home, or on a tailnet), since the relay no longer serves
  it.
- **Tried 2026-11-28** through iroh's public relays (`usw1-1.relay.n0.iroh.link`
  from here): a device with no way to the host but the relay was taken in
  about two seconds and carried 256 KB there and back intact; a device
  paired with a code that named only the relay, and worked; the iPhone app
  in the simulator did the same, its first packets by the relay and the
  rest directly once the two had found each other. Two tests keep this,
  and run only when asked, since they talk to those servers. Not shown:
  two networks with no direct path between them, where all of it stays on
  the relay, which from here carried about 60 KB a second each way.
- **Where a host is waits for the relay.** A host is connected to its relay
  a few seconds after it starts. What it tells a device that paired, and
  its long code, are made after that, waiting up to six seconds, since
  neither is of use away from home without the relay.
- **The host's port.** A device comes back to the places the host gave it
  when it paired, so the host keeps the port it listens on (`host.port`, beside
  its key) and takes it again when it starts. If something else has taken
  it, the host takes another. A paired device that still reaches it
  through its relay is told the new port and finds it there from then on;
  one with no relay has to be paired again. A host that stops closes the link first, so its
  devices hear that it went rather than waiting for the silence to say so;
  one that is killed is noticed only after that wait.
- **A device told where its host is now** (built 2026-11-29). A device
  pairs with where the host was then, and the host may move since: another
  address on its network, another port, a tailnet, another relay or token.
  So a moment after a device on the link says hello, the host tells it
  where it can be reached now (`reach`, a frame of its own), as it would
  tell a device that pairs, and the device keeps that for its next dial
  (`tern_link::keep_reach`, beside the host it paired with). The host waits
  for its relay first, as for a pairing, and asks nothing of the device, so
  nothing the device asks waits on it. A host that uses relays and reached
  none in time says nothing: a device told only the rest would no longer
  look for it through one. A device keeps it only for the host it dialed,
  by that host's key and not by anything the host says, and only while it
  is still paired with it. Computers paired with each other are told the
  same, as each dials the other as a device. A host's own screen is not
  told: it is on the same machine. An older device skips the frame and
  keeps what it had; an older host never sends it.
- **A stream's first words.** Every stream starts with a two-byte length and
  a small JSON header: `{"open":"control"}`, `{"open":"pair","name":…,"far":…}`
  or `{"open":"tcp","port":…}`. To a control stream the host answers one
  byte: 1, and then the same frames its own screen speaks; or 0, and
  nothing. A pairing stream is below, under "Pairing by code".
- **A device keeps its host** in `host.json` in its own folder: who the host
  is and where it was reached. Beside it, `host.name` is what the host last
  called itself, so a device that starts with its host away still says whose
  sessions it shows. A phone's own folder is the app's data folder, the one
  place it may write (its home folder is not its own to make folders in: a
  simulator allows that and a real iPhone does not). A device says its own
  name when it pairs: a computer its machine's name, a phone what kind of
  phone it is, since iOS keeps the name its owner gave it from apps. The
  host's owner can give it a better one (`devices.name`). It dials again by itself every second it is
  not connected. If the host answers 0 to that, the device was removed
  there: it forgets the host and says it is not paired.
- **Removing a device** (`devices.remove`) ends its connections and its
  trust. **Which devices there are**, and which are connected now, every
  device may ask (`devices.list`) and is told when it changes (the `devices`
  event). Only the host's own screen may make a code or remove a device.
- **The code is a link.** `tern1:` is a URL scheme the app claims
  (`nsh.json` `schemes`). The QR code on the host's own screen holds
  `tern1:` and the eight digits, and the long code is `tern1:` and more. A
  phone's own camera reads the QR and offers to open Tern with it, and a
  long code sent in a message opens Tern when tapped; the app is handed the
  code and pairs. A device with no host pairs at once. A device that has
  one keeps it and says so, since anyone can show a phone a code: moving to
  another host begins with the first host removing the device. On the
  host's own screen a code says it is for another device.
- **A code whose host does not answer** is said to be that, and the device
  stays without a host. "Out of reach" is said only of a host a device has.
- **Not yet:** the host's name and its surface-signing key in the pairing
  answer; a scanner inside the app on Android, whose camera opens the link
  instead.

### Pairing by code (built 2026-11-29)

A host offers one pairing at a time, when its own screen asks (`devices.invite`, or `ternd
invite` in a terminal). A new offer takes the place of the last. It lasts five minutes, is
kept only in the host's memory, and ends when a device pairs by either half of it:

- **The digits**, eight at random: about 27 bits. The host's own screen shows them as
  `1234 5678`, and as a QR code that holds `tern1:` and the digits. They are for a device on
  the host's own network.
- **The long code**, for a computer somewhere else: `tern1:` and then the host's key, where to
  reach it (its addresses, then those on a tailnet, then its relay), and a 128-bit secret, in base64. The host's own
  screen copies it; a person sends it to the other computer and pastes it there. A phone's
  keyboard may capitalise it and a message may break it across lines: it is read all the same.

**Finding the host.** While its digits are good, a host announces itself on its network by
Bonjour (mDNS), as the service `_tern._udp`. The record says the host's key and its addresses
on that network, and nothing about the code. A device given digits looks for three seconds at
most (less once it has heard a host and then nothing more), and tries the digits with each host
it heard, which is nearly always one. The system's own Bonjour is asked where there is one.
On Apple's systems that is `dns_sd`, so an iPhone app needs only `NSBonjourServices` and the
person's leave to use the local network, not the multicast entitlement Apple has to grant. On
Android it is `NsdManager`, called through NSH's JNI with its listeners implemented in Rust
(`nsh::proxy`), so the app holds no multicast lock. On Windows it is the system's DNS-SD
(`DnsServiceRegister`, `DnsServiceBrowse`, from Windows 10 1809), so a host does not share the
mDNS port with the DNS Client service, which already speaks it. Its record names the computer's
own host name: the service answers no other with an address, and a record that names another
is heard but never resolves. On Linux the `mdns-sd` crate
speaks mDNS itself. Wherever the host is, its firewall has to let devices on its network reach
its port, as it does for any device there: Windows asks the first time `ternd` listens. An
iPhone, and a Mac from macOS 15, ask the person once whether Tern may look on the local
network. So the app looks briefly, its findings dropped, as soon as a device has no host or
"Add a computer…" opens, and the question is answered before a code is typed. A device whose
owner said no is told where to allow it (Settings, Privacy & Security, Local Network). The
long code needs no finding: it says where the host is.

**The check.** The device opens a pairing stream (`{"open":"pair","name":…,"far":…}`; `far`
says it brings the long code) and the two run SPAKE2 (RFC 9382, RustCrypto's `spake2`, the
Ed25519 group). The device is side A and the host side B, and their identities are their link
keys, so the key each ends with is for those two keys and no others. The password is the
digits, or the long code's secret, each marked as which it is. Each side then proves it has
the key with an HMAC-SHA256 over a word of its own, the host first. In bytes, after the header:
the device's SPAKE2 message; the host's one byte (1, go on; 0, nothing offered now; 2, those
digits are not for a device on another network), and then its SPAKE2 message and its proof;
the device's proof; the host's answer, 1 and where it can be reached from anywhere (the same
JSON list as `host.reach`), or 0 and the tries left. Each message of variable length has a
two-byte length before it.

So a wrong guess teaches nothing about the next: a device, or a fake host that a device tries,
learns from each run only that one guess was wrong. And something between the two that
passes the messages on makes each end's key for a different pair of keys, so neither proof
holds.

**Tries, and where from.** Each run with the digits takes a try, counted when it starts. Three
wrong tries end the digits, and the host stops announcing itself; the long code is good until it
is used or the five minutes are up, since its 128 bits are not something to guess. The host
takes the digits only from a device that reached it directly from an address on a local
network (loopback, private, link-local, or IPv6 unique-local); a device that pairs by them
dials with no relay. The long code is taken from anywhere, a tailnet among it. The digits'
announcement names only the host's addresses on its network, not those on a tailnet.

**On the device**, `tern_link::pair` finds or names the host, runs the check, and keeps the
host and where it can be reached (`host.json`); it then dials as a device the host trusts. A
host passed over by the caller (this computer itself, or one this device already sees) costs
that host no try. Said to the person: a code that is not one ("A code is 8 digits."); no
computer on this network showing one; the wrong digits, with the tries left; a computer that
shows no code now; digits from elsewhere; and a host that did not answer.

**Not yet run:** Windows and Android compile and pass clippy, but have not paired a real phone.
What to check there is in [windows-pairing-handoff.md](windows-pairing-handoff.md).

### Two computers (built 2026-11-29)

Two computers that are each a host pair both ways from one code. The one given the code
(`tern_client::join`, which the app's Settings and `ternd pair <code>` both use):

1. asks its own host who it is (`host.reach`), so that its own host, if it hears it showing
   digits, is passed over and told "That code is this computer's own", and so is a host it
   already sees;
2. pairs with the other host as a device does, by its digits or its long code, with a key of
   its own for that host, kept in `hosts/<host id>/` under its folder beside where that host
   was reached;
3. brings its own host (`hosts.join`): the other host keeps it the same way, under its own
   folder, and says who its own screen will be there;
4. has its own host trust that screen (`devices.trust`).

Each host also keeps, beside the other, who the other's screen is as its own device (`screen`),
so that an app shows the pair as one computer and removes both halves together. The app on
each computer then holds one connection per host: its own on this machine, and one over the
link to each other. Nothing passes between the two daemons, and no agent's session spans two
machines: a session belongs to the host it was started on, and either computer's screen can
start one there, follow it, answer it and go on with it.

Since then a host also dials the other itself, with that same key, for an errand
([across-hosts.md](across-hosts.md), "Errands"): one of its agents asked the other computer to
do something, and the person said it may. To the host that is dialed it is the other's screen
asking, and nothing new: `sessions.send`, `sessions.watch`, `results.files`, `sessions.stop`.

### One pairing, every computer (built 2026-11-29)

A device paired with one of a person's computers sees the others that one is paired with,
with no code of theirs. Each time it reaches a host elsewhere, and each time that host's
devices change, the app asks it for its computers (`hosts.list`). For each one it does not see
(`tern_client::introduce`):

1. it makes a key of its own for that computer, in `hosts/<host id>/`, and keeps nothing else
   there yet;
2. it asks the host it sees to vouch for that key there (`hosts.introduce`); that host dials
   the computer as its own screen does, as it does for an errand, and asks `devices.vouch`;
3. once the computer has taken it, the device keeps it as a host, as pairing does, and dials
   it; a device that is a computer's own screen then brings its own host (`hosts.join`), as
   pairing two computers does.

A computer that could not be reached, or did not take the device, is asked again after five
minutes; the first time, the device says why. A host that stops trusting a device, because its
owner removed it or a computer took it back, tells each computer it is paired with
(`devices.disown`), and those let go of the device it vouched for, and tell theirs. A device
removed by a computer's owner after it was vouched for there is not taken again from another
computer: it is paired there with a code. Tried with two hosts and two phones on one machine
(`crates/ternd/tests/computers.rs`, and a flow of the app); not on two machines.

### The local door (built 2026-11-29)

A host answers its own screen on its own machine: a Unix socket in its folder where the system
has them, and elsewhere (Windows) a port on loopback with a secret. The port and the secret
are in `ternd.local` in the host's folder; whoever connects says the secret first and is
answered one byte before the control stream begins. `TERN_LOCAL=loopback` asks for the
second on a machine that has both. The loopback door is tested on macOS; the daemon has not
been compiled or run on Windows.

## Encoding and versions

- The link's protocol name is `tern/2`. A change that an old peer cannot
  survive raises the number. Version 2 (2026-11-29): what was a Work is a
  session, in every method and field (`sessions.*`, `session`); a peer that
  speaks only 1 is told to update.
- The control stream carries frames: a 4-byte length, then one JSON object.
  JSON because a phone's app and a host's daemon update at different times,
  and a self-describing format lets each ignore fields it does not know.
  Terminal and tunnel streams carry raw bytes after one JSON header.
- The first frame each way is `hello`: the protocol versions the peer
  speaks (lowest and highest), its build, a list of optional features, and,
  if it says one, its `name` for a person to read. A host says the name its
  machine's owner gave it (a Mac's computer name; elsewhere its name on the
  network without the domain), and a device shows its host by it.
  The peers use the highest version both speak. If there is none, the
  connection ends with a message a person can act on ("update Tern on this
  phone").
- Within one version, messages and fields are only added. A peer ignores
  what it does not know.

**S1 decides**: the largest frame we allow, and whether JSON on the control
stream costs anything that matters on a phone.

## The control stream

One bidirectional stream, opened by the device. Every frame is one JSON
object whose `frame` field names its kind. After `hello`:

| Frame | Direction | Meaning |
| --- | --- | --- |
| `req` `{id, method, params}` | device → host | Ask for something |
| `res` `{id, ok \| error}` | host → device | The answer to one `req`. `error` is a sentence a person can read |
| `event` `{kind, seq, …}` | host → device | Something changed in `shell`: `snapshot` (every session and every project), `session` (one session as it is now), `gone` (a session's id), `projects` (all the host's projects) |
| `item` `{session, seq, item, …}` | host → device | The next item of a watched session: `step` (something the agent did), `said` (what the person said to continue it; with `from`, which other session's agent said it, in a person's words, when an agent did), `note` (what the agent said on its way, before it went on working, in full), `message` (what the agent said when a turn ended, in full, and `turn`, which turn that was, from 1). A device skips an `item` kind it does not know |
| `saying` `{session, text}` | host → device | What the agent of a watched session is saying now, so far, as it writes: all of it each time, at most ten times a second. Not kept, and no item: the `note` or `message` item with the whole of it follows and replaces it, and a session that stops running drops it. Built |
| `reach` `{reach}` | host → device | Where the host can be reached from anywhere now, as it tells a device that pairs: sent once to a device on the link, a moment after its hello, once the host is connected to its relay (not at all if it uses relays and reached none). The device keeps it, beside the host it paired with, and dials there next time. Not sent to the host's own screen. A device that does not know the frame skips it. Built |
| `settings` `{…}` | host → device | The host's settings as they now stand (as `host.settings` gives them, beside `frame`), when they changed by themselves: an agent it was installing or updating is done, or it heard of a newer version of one. Sent to every device. A device that does not know the frame skips it, and is not out of step for that |
| `asking` `{asking}` | host → device | The host's screen shows something only a person may answer (`true`), or no longer does: the system asking to allow a program something, or for an administrator's password. Sent to the devices on the link when it changes, and to one once after its hello while it is so (see "The screen" below). Built |
| `bye` `{reason}` | either | The connection is ending, and why, in words a person can act on |

Methods, first set. The first six are built (M1, slices 1 and 2).
`sessions.send` answers with the id of the session it started or continued, and a
device follows that session without asking again. With `session` it continues that
session, which must have ended; its projects are the ones it started in.

| Method | Does | Requirement |
| --- | --- | --- |
| `shell.subscribe` `{cursor}` | Subscribes to `shell` from a cursor, or from nothing | W1, W6, W7 |
| `sessions.watch` `{session, cursor}` | Subscribes to one session's items from a cursor, or from its start | W4, W7 |
| `sessions.send` `{text, projects, session, about, files, mentions, brought, chosen, agent, folders, from}` | Starts a session in `projects` (ids), or continues `session`, with text. `about` is words the session showed that the person selected: the agent is sent them as a quotation, and the `said` item keeps them. `files` are files that go with it, each by its whole path on the host: one sent ahead with `files.put`, or, from the host's own screen, any file or folder on that machine (a file is copied in beside the others, a folder is given where it is). `mentions` are other sessions of this host the person points at: the agent is told of each in a few lines. `brought` are sessions of other hosts they point at, each `{title, on, text}`: what the host that has it said of it (`sessions.describe`), and what its computer is called. `chosen` is what is chosen for this session alone among its agent's own options, each `{id, value}`, from this turn on. All four are left out when empty. Said to a session while a turn of it runs, all of it is held, in order, and sent as it came once the turn ends well: the session's summary lists what is held (`held`, each `{id, text}`), and its files are taken when it is sent. A session that is stopped, or whose host stops, keeps what is held until it is sent something or `sessions.release`. For a new session only: `agent` is the agent it has, by its id or its name, one installed on the host (with none, the one its owner chose for every session); the session keeps it for all its turns, whatever is chosen in Settings later, and is refused another. `folders` are folders on the host it runs in, by their whole paths, after `projects`: each that is not a project becomes one, as `projects.add` makes it. `from` is the session whose agent says this, when an agent does and not a person (`{session, title, on, hops}`, `on` its computer's name, `hops` how many agents passed the work along before that session's turn since a person last said something): the agent told is told whose words they are and how to answer, a new session's first step says who asked, and the `said` item keeps who said it. Work passed along more than three times is refused. Answers `{session, turn}`, the turn it began, or `{session, held}`, what it is held as. Built | L2, L3, L9, L5 |
| `sessions.withdraw` `{session, held}` | Takes back what is held for a session, by its id: it is not sent. Any device the host trusts. Built | L5 |
| `sessions.release` `{session}` | Sends the first thing held for a session whose turn has ended (one that was stopped): refused if nothing is held or a turn still runs. Any device the host trusts. Built | L5 |
| `sessions.option` `{session, option, value}` | Chooses one of its agent's own options for one session alone, from its next turn on: a value the agent offers, or empty to go back to what the host's owner chose for every session (`host.set`). The session's summary carries what was chosen (`chosen`), so every device shows it. Any device the host trusts. Built | N5 |
| `results.attached` `{session}` | The files that were attached to what was said in a session: answers `{attached: [{name, bytes, at, place}], from, by}`, as `results.files` does. One with a `place` is a folder that was attached where it is on the host: it is listed, and has no address. A file's address is `from`, then `at` (the folder the host keeps it in), a slash, and its name. A picture is answered as one (`image/png` and the like, to be shown where it is listed); anything else as a file to save. Refused if nothing was attached. The session's summary says how many there are (`attached`). Any device the host trusts, whichever device attached them. Built | V5 |
| `sessions.describe` `{session}` | What this host would tell an agent of one of its sessions: answers `{title, told}`, the request it began with and a few lines about it, for a device to carry to another host in `brought`. Any device the host trusts. Built | L9 |
| `files.put` `{id, name, at, data}` | A part of a file a device sends ahead of what it says. The first part has no `id` and names the file, by its own name alone; the answer `{id, path, bytes}` gives the `id` for the parts that follow and the path for `sessions.send`. `at` is how much of the file the host should have, so a part sent twice is refused, and `data` the next bytes as base64, 256 KB a part from Tern's own app. Kept under `attached/` in the host's folder, 2 GB a file at most. Any device the host trusts. Built | L9 |
| `sessions.stop` `{session}` | Stops a running session. Its agent's session stays, for the next thing said | W5 |
| `sessions.settle` `{session}` | A person has looked at an ended session and left it, or settled it from its row's menu: it is settled on every device until it goes on | W10 |
| `sessions.archive` `{session, archived}` | Puts an ended session away (`archived` true), out of the list's groups on every device into a folded "Archived" one, or brings it back. Refused for a session that is going. The host keeps all of it, and a session that goes on is back in the list. The summary says `archived`. Any device the host trusts. Built | W9 |
| `projects.add` `{path}` | Adds a folder that exists on the host as a project. Any device the host trusts. Built | P1 |
| `folders.list` `{path}` | The folders in the host's folder at `path`, for a device that is not the host's own screen to pick one to add: answers `{listing: {at, up, folders: [{name, path, repository, project}], unreadable}}`, `up` the folder it is in, each folder with whether it is a repository and a project already, those a person keeps only (not hidden, not `Library` or `AppData`), by name. With no `path`, the places to begin from: home, the folders in it where code is often kept, the folders the projects are in, and on Windows each disk. `unreadable` says why the host could not look: its system does not let it, or a Mac is asking its owner on its own screen whether Tern may (Documents, Desktop, Downloads, a disk plugged in), which the host waits three seconds for. Paths are written as the host's system writes them, on Windows with no `\\?\` before them. Any device the host trusts. Built | P1 |
| `projects.remove` `{project}` | Forgets a project; the folder is left alone | P9 |
| `requests.answer` `{session, request, choice}` | Answers what a session's agent asked to be allowed, with one of its own choices. The first answer is the answer. Built (slice 3); questions in words are not | R3 |
| `projects.suggest` | Folders the host could add (the list itself comes on `shell`) | P2 |
| `results.open` `{session}` | Asked when a result is opened, and again by a device each time it finds its host again while one is open, since a host that restarted serves it at a new address. Where the host's router serves the session's Changes: answers `{url, of}`, the first address for a web view on the host itself (a key that is exchanged for a cookie). Refused if the session changed no files. A device elsewhere reaches its address through a tunnel (slice 5), and is given a page of its own, on a port of its own, that offers nothing the host would open on its own screen. Built (slice 4) | V1, V2 |
| `results.openIn` `{session, opener}` | Opens what the session's latest turn changed somewhere else on the host's own screen, and remembers the choice for the host. `opener` is one of those the answer to `results.open` listed (`openers`: `{id, name}`, the browser first, then the editors found on the host; `opener`: the one chosen last). An editor the host starts itself; `browser` the host only remembers, and the device opens the address it has. The host's own screen only: a device elsewhere is listed no openers and is refused. Built | V7 |
| `results.keep`, `.letGo`, `.undo` | Acts on a result | A3, V3 |
| `terminal.open` | Names a terminal; the device then opens a terminal stream | T1 |
| `tunnel.open` | Names a result; the device then opens tunnel streams to it | D4 |
| `surfaces.fetch` | Asks for a surface package by its hash | G4 |
| `surfaces.data` | Reads the latest output of one of a surface's own data sources ([growing.md](growing.md)) | G5 |
| `surfaces.remove` | Removes a surface | G6 |
| `devices.list`, `.remove` | Paired devices | D3 |
| `share.create`, `.revoke` | A public link (M5) | S2, S3 |
| `devices.invite` | Offers a new device a pairing, in place of any before: answers `{code, long, devices}`, the eight digits, the long code and the devices. The host's own screen only. Built | D1, D5 |
| `devices.list` | The devices the host trusts, and which are connected now. Built | D3 |
| `devices.remove` `{device}` | Stops trusting a device and ends its connections. The host's own screen only. Built | D3 |
| `devices.name` `{device, name}` | Gives a device the name its owner knows it by, in place of the one it said when it paired; an empty name gives the device's own back. Kept by the host until the device is removed, 40 characters at most. The host's own screen only. Built | D3 |
| `host.relays` `{relays}` | Chooses the relays the host is reached through: `public`, `off`, or a relay's address. Kept, and used from the host's next start. The host's own screen only. Built | D2, D6 |
| `host.settings` | What the host says of itself and what its owner chose for it: answers `{settings}` with its `name`, the `agents` it knows (`{id, name, found, version, latest, installable, installing, trouble}`: whether one is installed, the person's own or the host's copy; the version of the host's copy; a newer one it can install, or with no copy the one it would; whether it can install one; whether it is now; and why the last install failed), whether it is `updating` them, which is chosen (`agent`: `auto`, an agent's id, or `custom`), the `command` written for `custom`, what that comes to now (`taking`, a name, or none when a stand-in would take the turn), its `relays`, its addresses on a tailnet its machine is on (`tailnet`, none if it is on none), `build`, `system` and `home`, `options`: what the agent that takes the turns lets its owner choose, as the host last heard from it (`{id, name, about, choices: [{value, name, about}], current, chosen}`; none until a session of that agent's has started), and `commands`: that agent's own commands, typed after a `/` at the start of what is said (`{name, about, hint}`, from ACP's `available_commands_update`; none until a session of its has started), whether the host is `asking` that agent now what it offers, and why it did not say when last asked (`unheard`). Each of the `agents` carries its own `options` and `commands` as the host last heard from it, for a session of that agent's to show. `unasked` is whether its agents start and message sessions on this computer with no word to the person first. Any device may ask, and a device asks each time it finds its host again. Built | N5 |
| `host.set` `{key, value}` | Changes one of them: `name` (empty gives the machine's own back; said to devices as they next connect), `agent`, `command` (used by sessions that start or go on after it), `relays` (as `host.relays`), or `option:<id>` for one of the agent's own options (a value it offers, or empty to leave it as the agent has it; set at the start of each turn). Answers with the settings as they now stand. The host's own screen only. Built | N5 |
| `agents.install` `{agent}` | Installs the host's own copy of one of the agents it knows, by its id, or brings the copy up to the newest version: from the ACP Registry, into a folder of the host's ([agent-adapter.md](agent-adapter.md), "Finding agents"). Answers at once with the settings, that agent `installing`, and sends `settings` once it is done. Refused for an agent the person has installed themselves. The host's own screen only. Built | H3 |
| `agents.update` | Finds out now which of the host's copies have newer versions, and updates those; answers at once with the settings, `updating`, and sends `settings` once it is done. The host also does this by itself, a minute after it starts and every six hours. The host's own screen only. Built | H3 |
| `permissions.list` | What the host's system allows the agents it starts: answers `{permissions: {program, needed}}`, where `program` is what the system's settings call the program they are allowed to (Tern's host, `ternd`, or the app or terminal that started it; empty where the system asks nothing), and each of `needed` is `{id, name, about, allowed, how, askable}`: what the host knows it by, what the system calls it, what an agent can do with it, whether it is allowed now (`null` where the system does not say), where a person allows it while it is not, and whether the host can ask for it. Checked in a program the host starts (`ternd permissions`), as one an agent starts finds it (see "Permissions" below). Any device may ask; a screen that shows them asks again every two seconds. Built | — |
| `permissions.ask` `{permission}` | Asks the host's system for one of those, by its id, on the host's own screen: on a Mac, macOS's own question for Accessibility and Screen Recording, and System Settings opened at its list; for Full Disk Access, which has no question, the list, and the program shown in the Finder to be dragged there. Answers as `permissions.list`. The host's own screen only. Built | — |
| `host.reach` | Who the host is on the link and where it can be reached now: `{host, reach, name}`, what a long code says without the secret. The host's own screen only. Built | X1 |
| `hosts.join` `{host, reach, name}` | Asked by a device that is the screen of a host of its own: this host keeps that one among the computers its own screen sees (a folder under its own, as a device keeps a host), and answers `{screen, name}`, who its own screen will be when it dials there. Refused from a host's own screen, and for the host itself. Built | X1 |
| `devices.trust` `{device, name}` | Trusts a device by its key, with no code: the other half of `hosts.join`, asked by the screen of the host that was joined to. The host's own screen only. Built | X1 |
| `results.files` `{session}` | The files a session handed over: answers `{handed: [{name, bytes}], from, by}`. `from` is what each file's address begins with on the host's router (`http://127.0.0.1:<port>/get/<key>/`, the file's name after it); a device elsewhere reaches that port through a tunnel, as it does a result's page. Refused if the session handed over nothing. Built | V5 |
| `hosts.list` | The other computers this host is paired with, which its agents can ask to do work: answers `{computers: [{id, name, unasked, reach}]}`. `unasked` is whether its agents ask that one with no word to the person first; `reach` where it was last reached. Any device may ask. Built | X4 |
| `hosts.introduce` `{host, device, name}` | The device asking, which this host trusts, is to be trusted by `host`, one of the computers this host is paired with: `device` is who it will be there, by a key of its own for that computer. This host vouches for it there (`devices.vouch`) and answers `{introduced}` once that computer has taken it. Refused from a host's own screen, and for a computer this host is not paired with. Built | X1 |
| `devices.vouch` `{device, name, of}` | Asked by the screen of a computer this host is paired with: trusts `device`, called `name`, which that computer trusts as `of`, and keeps that it did. Refused from any other device, and for a device this host's owner removed after it was vouched for. Built | X1 |
| `devices.disown` `{of}` | Asked by the screen of a computer this host is paired with: that computer no longer trusts its device `of`, so this host no longer trusts the device it vouched for as `of`. A host tells each computer it is paired with of every device it stops trusting, and tries again every minute where one cannot be reached. Built | X1 |
| `hosts.unasked` `{host, unasked}` | Keeps whether they may, and answers as `hosts.list`. `host` is a computer's id, or `here` for this computer: whether its agents start and message sessions on it with no word to the person (`unasked` in `host.settings`). The person's "always" in answer to an errand's request sets it; Settings takes it back. The host's own screen only. Built | X6 |
| `errands.ask` `{session, computer, text, to, folders, agent, wait}` | The agent of `session`, in a turn of it, asks for `text` to be done in another session of `computer`: one this host is paired with (a name from `hosts.list`, however capitalised, or an id), or this one when it is empty or named as this one is. A new session, in `folders` (their paths there, the first its working folder) and with `agent` where they are named; or the session `to`, which goes on with it as its next turn, once any turn it is in has ended. Refused for an agent whose session's turn is three hops from a person (`sessions.send`, `from`), and while four of its errands are going. Answers `{errand: {id, computer, session, state, says, answer, files}}` when the errand is over, or after `wait` seconds (50 with none, 600 at most) as it stands: `state` is `asking` (the person has not answered), `reaching`, `working`, `needs_you` (that computer's agent waits for a person), `done`, `refused` or `failed`; `says` a sentence; `answer` what the other agent said at the end of that turn, in full; `files` where what it handed over now is on this host; `session` the session there that does it. Asked at the host's own door by Tern's tools for an agent; refused over the link. Built | X4, X5 |
| `errands.computers` | What the host's agents are told of the computers they can have work done on: answers `{computers: [{name, here, unreached, system, agents, usual, projects, sessions}]}`, this one first, then each one it is paired with as that one says of itself now, over the link (eight seconds each at most, else `unreached` says why): its system, the agents installed and the one used when none is named, its projects, and its latest twelve sessions that are not archived. Asked at the host's own door by Tern's tools; refused over the link. Built | X2 |
| `errands.wait` `{errand, wait}` | The same answer for an errand already asked. Built | X4 |
| `screen.look` `{display, view, width}` | A picture of the host's screen: answers `{picture: {displays, display, view, jpeg, width, height, locked, prompt}}`. `display` is one of the host's displays by its place in `displays` (each `{width, height, main}` in points; the one with the menu bar first); `view` the part of it shown, `{x, y, width, height}` in points from its top left (all of it when none is asked); `jpeg` the picture, base64, at most `width` pixels wide and never larger than the screen has it; `locked` whether the computer's lock screen is up; `prompt` where the system is asking something, `{display, area}`, or `null`. A device asks for the next once it has shown the last. Refused at the host's own door. Built, on a Mac | — |
| `screen.click` `{display, x, y}` | Clicks the host's screen at that point, in points on that display: the pointer goes there, rests 300 ms, and the left button is pressed and let go, as the hardware's are. Refused at the host's own door. Built, on a Mac | — |
| `screen.type` `{text}` | Types `text` on the host's keyboard, into whatever has it. Refused at the host's own door. Built, on a Mac | — |
| `screen.press` `{key}` | Presses one key that types no character: `return`, `escape`, `delete`, `tab`, `left`, `right`, `up` or `down`. Refused at the host's own door. Built, on a Mac | — |

### Permissions

An agent is a child of the host, and what it runs is a child of the agent. macOS asks
about every one of them as the program responsible for it: the host itself where launchd
started it (`ternd`), else the app or terminal that started the host. So what that program
is allowed, every agent is allowed, and a question macOS has for an agent's command (may it
see the screen, use the mouse and keyboard, open Documents) is put as that program's, on the
host's screen, while the command waits for an answer. Allowed once in Settings, under
Permissions, nobody has to be at the computer while an agent works. The host checks them in a
program it starts rather than in itself, because macOS tells a running process some of this
once (Screen Recording among it) and does not tell it again. The Mac build signs `ternd` with
the Apple Events entitlement and gives it a usage sentence (`packaging/macos`), so that an
agent's command that controls another app is asked about rather than refused. An agent on a
Mac is told where these are allowed. Windows asks nothing of a program for the screen or the
mouse and keyboard; it keeps windows run as administrator, and its own prompts to allow a
change, for a person.

### The screen

Built 2026-11-29, for one thing: answering what the host's system asks while nobody is at the
computer. An agent's command that wants a folder, the screen or another app waits on a question
macOS puts on the screen, and only a person may answer it; a locked computer asks for its
password first. So a device elsewhere sees the host's screen and clicks and types on it as a
person there would. It is not a remote desktop: no dragging, scrolling or other button.

The host watches its screen every two seconds for a window of the programs the system asks in
(`UserNotificationCenter` for privacy questions, `universalAccessAuthWarn` for Accessibility's,
`SecurityAgent` for an administrator's password, `CoreServicesUIAgent` for an app from the
internet), and tells the devices on the link when one comes and goes (`asking`). A device that is
not in front shows a notification, "<computer> is asking", that opens the screen; the bar's
Screen button stands out while it asks. The screen opens on the question: the host says where it
is in each picture (`prompt`), and the device asks for that part, with 24 points around it, at
two pixels a point, a picture of some tens of kilobytes. The whole display is a press away, for a
switch in System Settings. A press on the picture is a click where it shows; a field below types
what the system asks for, nearly always a password, and presses Return. A device asks for the
next picture 400 ms after one comes, so one picture at a time is on its way, on the control
stream: a stream of its own would wait on nothing else being sent there.

The host does all of it as itself, with what the system allows it (see "Permissions"): Screen
Recording to see the screen, Accessibility to click and type. macOS takes a click posted that way
as a person's, on its own questions too: tried on macOS 27.2, where a click on a Documents
question and an Automation question allowed each, and a password typed as keys unlocked the lock
screen. The question takes no click from a pointer that has only just arrived, so the host moves
it first and waits. A picture is taken with `CGDisplayCreateImageForRect`, which Apple has
deprecated for ScreenCaptureKit; the host looks for it when it needs it, so a macOS without it
says so. A password is typed on the keys of the ABC and US layouts, since a lock screen's field
takes keys and not text; other characters go as text. Every screen call is refused at the host's
own door, where an agent's tools ask too, and answered only for a device on the link. Other
systems say Tern does not show their screen yet.

On an iPhone or iPad, a password that unlocked the computer may be kept for it, when the person
says so: in the system's keychain, for that device alone, readable only after Face ID or Touch ID
with the faces or fingers enrolled then (`kSecAccessControlBiometryCurrentSet`). The next time the
computer is locked, "Unlock with Face ID" reads it and types it. It can be forgotten from the
screen. Not run yet on a real phone: the Face ID part is built and compiled only.

### Subscriptions and resume

There are two subscriptions.

| Subscription | Carries | Cursor |
| --- | --- | --- |
| `shell` | The sessions list (one summary per session), open requests, results, who is present, which surfaces exist. A session's summary carries `changes` once a turn has changed files: `{turn, files, projects}` for the latest turn that did. It carries `handed` once the session has handed files over: `{files, bytes, name}`, how many, how much, and the first by name. `turns` is how many turns it has had, and `agent` which agent took the latest | `shell_seq`, one counter for the host |
| `session:<id>` | The items of one session | `seq`, one counter per session |

A device subscribes with the last cursor it saw, or none.

- With a cursor, the host sends what came after it, then live events.
- With none, or if the host cannot serve from that point, the host sends a
  full snapshot marked as such, then live events.

That is the whole of catching up (W7). A phone that slept for an hour and one
that slept for a week run the same code. Events on a subscription arrive in
order; a device that sees a gap in `shell` subscribes again with no cursor
and takes the snapshot.

A device keeps one connection and makes it again by itself, once a second,
when it ends. After each reconnect it subscribes to `shell` from its cursor
and watches again every session it was watching, each from its last item
(`tern-client`).

Presence: the host counts a device as present while its control stream is
open, and tells the others through `shell` (D3).

## Terminal streams

One bidirectional stream per device per terminal, opened after
`terminal.open`.

The rule that shapes it: **the PTY never waits for a device.** The daemon
reads the PTY as fast as the program writes and feeds a terminal emulator
of its own, with no screen, so it always knows the current screen (T3).

- device → host: bytes typed, and resize messages.
- host → device, first: a snapshot. The bytes that redraw the current screen
  and a tail of scrollback into an empty terminal.
- host → device, then: live output.
- Each device has a bounded send buffer. If a device falls behind and the
  buffer fills, the daemon drops that buffer and sends a fresh snapshot when
  the device can take it. A sleeping phone costs the program nothing.

A session has two terminals a device can open. Its own, where the agent's
commands run one after another, each in a PTY the daemon owns: the stream
carries the command that is running, and finished commands are items in the
session's log. And the person's shell, one PTY that lasts. A device may type
into either: into the running command, or at its own prompt (T2, T5).

Which device typed last is a field on the terminal. The host tells every
device through `shell`. Any paired device may type, and nothing is locked.
When a project uses the agent's own shell (T10), the session's terminal is
items only and takes no typing ([agent-adapter.md](agent-adapter.md)).

The daemon's emulator is libghostty-vt. Devices draw with NSH's `Terminal`
view and its built-in emulator at first, so nothing has to be built for
phones; libghostty-vt on devices comes later through NSH's emulator trait
(T6, M5). Spike S5 checks the snapshot path and how full-screen programs
look.

**S1 decides**: that a terminal stream survives a phone's sleep and wake by
reopening with a snapshot, and how large the per-device buffer should be.

## Tunnel streams

A result that is a page is served by the host's router on loopback
([results.md](results.md)). A device reaches it like this:

```
 web view on the phone ──▶ loopback port on the phone (tern-client)
        one TCP connection = one QUIC stream, bytes copied both ways
 host: stream ──▶ the router's port for that result
```

- One stream per TCP connection, with a one-line header naming the result.
  After the header the bytes are not interpreted. WebSockets and server-sent
  events inside a page therefore work, which framing each HTTP request would
  break.
- The device listens on loopback only, on a port of its own per result, and
  only while that result is open.
- The link already proves who the device is. The router still runs its own
  check for every connection, so the host's screen and a phone go through
  the same code.

As built (M1 slice 5): when a device elsewhere asks where a result is
(`results.open`), its client makes the same port on its own loopback lead to
that port on the host, one `tcp` stream per connection, for as long as the
connection to the host lasts. The address the host gave therefore works on
the device as it is, with the same `Host` and the same cookie, and the
router's checks are unchanged. The host carries a `tcp` stream only for a
device it trusts and only to a port a result is served on. A port that
cannot be taken on the device is assumed to lead there already: an earlier
asking, or the host is the same machine (the iOS simulator).

**S1 decides**: that an NSH web view on iOS and Android loads a loopback
address served this way (iOS is expected to need local networking allowed in the
app's settings, and Android cleartext to loopback), and whether one port
per result or one name per result is the workable form on phones. Spike S3
answers the same question for the four web engines.

## Surface packages

- The `shell` subscription lists each surface: name, slot, build number, the
  hash of its package, and its size.
- A device that lacks a package asks with `surfaces.fetch`. The host sends
  the bytes on a one-way stream.
- The device checks the package against the host's signing key from pairing,
  refuses anything else, and caches it by hash under that `HostId`.
- When the host revokes a package or a key, it sends the signed revocation
  list the same way. A device keeps the newest list it has seen.

Checking is done by NSH's own package code, as in spike S0. The protocol only
moves bytes.

## Notifications

Not part of this protocol. A sleeping phone holds no stream, so the daemon
calls a notification service the person configured (ntfy or Bark) with a
short line and no content that matters (R4, N2). Opening the app reconnects
and resumes; the request arrives through `shell` like anything else.

Built 2026-11-29, as T3 Code does: an app that is running and not in front
tells the person itself, from what `shell` already says. A session that comes
to need them ("Needs you") or whose turn ends well ("Done") is a system
notification on that device, with the session's request and its sentence;
pressing it opens the session. The app's icon counts the sessions that need them
and those that ended while it was not in front, until it is again. Nothing
of it leaves the device, and the system asks the person once whether Tern
may notify.

## What a device may ask

Every paired device may use every method except `devices.invite`, `devices.remove` and `host.relays`. There are no
roles in the first version: a host has one owner (PRD, non-goals), and a
device is that owner's. Removing a device (D3) is the control.

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| iroh on phones: builds, sleep and wake, relays | S1 |
| Loopback pages in phone web views | S1 and S3 |
| Frame size limits, buffer sizes | S1, then tuned in M2 |
| Whether surfaces load on Android through the same slot | With S1 |
| A second carrier for browsers as devices | Later; not planned |
