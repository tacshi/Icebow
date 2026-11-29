# Threat model

Draft 1, 2026-11-28.

Tern lets an agent act on a person's machine, lets phones drive that
machine from anywhere, serves pages the agent wrote, and can add code to its
own interface. Each of those is a way in. This file names what is worth
protecting, who might attack it, what stops them, and what is left. Nothing
here has been tested by an attacker; the only controls that have run at all
are the ones spike S0 exercised.

Related: [architecture.md](architecture.md), [protocol.md](protocol.md),
[agent-adapter.md](agent-adapter.md), [projects.md](projects.md), [results.md](results.md),
[growing.md](growing.md).

## What is protected

| Asset | Why it matters |
| --- | --- |
| The person's files and repositories | The work itself; also credentials and history inside them |
| The host: its shell, keychain, network position | An agent runs with the person's rights |
| Secrets: agent sign-ins, tokens, Tern's own keys | Each opens something else |
| The link between devices and host | It carries commands to the host |
| What the person sees and approves | A request that lies defeats every other control |
| Tern's own interface | A surface that misleads or leaks is inside the tool a person trusts |
| Other people | Visitors to a shared link; anyone reachable from the host |

## What Tern does not defend

Said first, so that nothing below is read as more than it is.

- **The agent has the person's rights.** In the first version an agent can
  read and change anything the person can, not only its projects. Folder
  confinement is asked of agents that offer it and enforced by a sandbox
  only later (M5).
- **An agent's sandbox no longer covers its commands.** They run in
  Tern's terminal by default (spike S6), outside whatever the agent would
  have confined them to. Tern puts its own limit in that place: commands
  can write only in the session's folders and temporary folders, on hosts that
  can enforce it (T7, M2; spike S7). A person can let one command run
  without it. What the limit leaves open, said plainly:
  - It limits writing. A command can still read every file the person can,
    keys included, and send it anywhere.
  - It covers the command and what the command starts, not a program the
    command asks to act for it. launchd refuses such a request; other
    programs were not tried.
  - What a command writes inside the session (a hook, a build script) runs
    later without the limit, when the person uses the project.
  - Tool caches are writable and shared, so one session can affect what another
    project builds from.
  - The agent's own file tools do not pass through it.
  A project that needs the agent's own sandbox keeps the agent's own shell
  (T10).
- **Malware already on the host, running as the person**, can read
  Tern's files and socket. Tern raises the cost a little (permissions,
  tokens) and does not claim more.
- **A person who approves a harmful request** has approved it. Tern's
  job is to make the request say plainly what will happen.
- **macOS's own questions do not hold back an agent on a host allowed
  Accessibility.** An agent and its commands have what the host is allowed
  (Settings, Permissions), and macOS takes a click posted by a program with
  Accessibility as a person's, on its privacy questions too: tried on macOS
  27.2, where such clicks allowed a Documents question and an Automation
  question. So an agent's command can see a question with Screen Recording
  and answer it itself. What keeps an agent from doing so is the agent, not
  the system and not Tern.
- **The agent's maker** sees what the agent sends it. That is between the
  person and that agent.

## Actors and controls

### 1. A repository that steers the agent

A file in a project, a web page the agent reads, or a tool's output carries
instructions: "run this", "send that", "add this to Tern".

| Control | Where |
| --- | --- |
| Risky steps wait for a person, using the agent's own permission rules, never weakened (R1) | [agent-adapter.md](agent-adapter.md) |
| A request shows the exact command and where it runs | [agent-adapter.md](agent-adapter.md) |
| For commands in Tern's terminal, a choice that covers every command is never offered (R6); a remembered rule covers only commands that start the same way, in one project (R7) | [agent-adapter.md](agent-adapter.md) |
| Commands in Tern's terminal can write only in the session's folders and temporary folders, where the host can enforce it (T7) | [agent-adapter.md](agent-adapter.md) |
| Every command, its output and anything a person typed into it is in the session's record | [agent-adapter.md](agent-adapter.md) |
| The agent has no tool to share a link, sign a surface or pair a device | [agent-adapter.md](agent-adapter.md) |
| Every turn's file changes are recorded and can be undone (V3) | [projects.md](projects.md) |
| Tern never commits or pushes unless asked in words (P8) | [projects.md](projects.md) |

Left: an agent set to ask little will do more without asking, and can still
send data out through any command it may run without approval. Undo covers
files, not effects outside them. A person who approves quickly approves
badly; requests arriving on a phone make that more likely, not less.

### 2. Another program or web page on the host

A page in the person's browser, or a local program, tries to reach the
result router or the daemon.

| Control | Where |
| --- | --- |
| The router listens on loopback only | [results.md](results.md) |
| The `Host` header must be one the router issued; cross-site `Origin` is refused | [results.md](results.md) |
| A result's address has an unguessable id, exchanged for a `SameSite=Strict` cookie | [results.md](results.md) |
| One origin per result | [results.md](results.md) |
| The daemon's socket and the tool shim's token file are readable only by the user; the token is never on a command line | [agent-adapter.md](agent-adapter.md) |
| The daemon listens on no TCP port for devices | [protocol.md](protocol.md) |

Left: a program running as the same user can read the socket and the token
file. One port per result, if that is the form S3 leaves us with, means a
local program can find open ports, though not get past the id.

### 3. A lost or stolen phone

Someone holds a paired phone.

| Control | Where |
| --- | --- |
| Remove the device from any other device or the host; its key is refused from then on (D3) | [protocol.md](protocol.md) |
| The phone holds no session state that cannot be fetched again, and no secrets of the host | [architecture.md](architecture.md) |
| A paired device cannot pair another | [protocol.md](protocol.md) |

Left: until it is removed, an unlocked phone can do everything its owner
can, including approving requests and typing in a terminal, and, through the
host's screen, everything a person at the computer can: see the screen, click
and type on it, answer the system's questions, and unlock the computer with
its password, which the phone's owner types there or kept on the phone
behind Face ID (see "The screen" in [protocol.md](protocol.md)). A password kept
that way is in the phone's keychain for that phone alone, read only after
Face ID or Touch ID with the faces or fingers enrolled when it was kept;
whoever has the phone and can pass its Face ID has the computer's password.
The screen is answered only over the link, never at the host's own door,
where an agent's tools ask. It can also list
the names of the host's folders, anywhere the host can read
(`folders.list`), and add any of them as a project: the folders' names are
what it learns, not their files, which it could always ask an agent for. The first
version has no second check inside the app. Requiring the phone's own
unlock before an approval or terminal input is the obvious addition and is
not yet planned for a milestone.

### 4. The network, or a relay

Someone on the path between a device and the host, or the operator of a
relay.

| Control | Where |
| --- | --- |
| The link is encrypted end to end; a relay carries bytes it cannot read (D2) | [protocol.md](protocol.md) |
| Both ends are identified by key; the host refuses unknown keys before reading a frame | [protocol.md](protocol.md) |
| A pairing works once and for five minutes. Its eight digits are checked by SPAKE2 between the two link keys, so they cannot be guessed offline or passed on by something in between; three wrong tries end them; and the host takes them only from a device on its own network. The long code's secret is 128 bits | [protocol.md](protocol.md) |
| A relay of the person's own can replace the default (D6): `tern-relay`, which serves only who brings its token | [protocol.md](protocol.md) |
| A device is vouched for at another computer only by a computer that one is paired with, both ways, from a code: so a device trusted by one of a person's computers is trusted by the others it is paired with, and a device one of them lets go, the others it vouched for it at let go too. One a computer's owner removed there is not taken again by vouching | [protocol.md](protocol.md), "One pairing, every computer" |
| Notifications carry a short line and no content that matters (R4) | [protocol.md](protocol.md) |

Left: a relay sees who talks to whom and when. A relay's token is in every
long code its host makes and in what a paired device is told, each time
it connects, so whoever
has either may use the relay, at its owner's cost in traffic and with no
way into the host, until the token is changed. Someone on the host's
network who reads the digits or photographs the QR code within the five
minutes, or anyone handed the long code, and pairs first becomes a paired
device; the host shows each newly paired device, and it can be removed.
Someone on the network can also spoil a code with three wrong tries, and
the host makes another. While a code is up, the host's key and its
addresses are announced on its network by Bonjour, so anyone there learns
that a Tern host is pairing, and where. A host on a tailnet puts its
address there in every long code and in what each device it pairs is told,
and anyone on that tailnet whom its rules let through can reach the host's
port, though not speak to it without a paired key. The notification service sees that
something happened and when.

### 5. A visitor to a shared link

Anyone on the internet with a link, or guessing at one.

| Control | Where |
| --- | --- |
| Only a person shares; every link has an expiry and can be revoked (S1, S2, S3) | [results.md](results.md) |
| Shared content comes from a separate listener that knows only shared copies | [results.md](results.md) |
| The first tier shares frozen files only: no code of the agent's runs for a visitor | [results.md](results.md) |
| A running page is shared only inside a sandbox: its own folder, no home directory, no outgoing network, limits (S4) | [results.md](results.md) |
| On a host with no sandbox, running pages cannot be shared | [results.md](results.md) |

Left: a frozen copy may contain something the person did not mean to
publish; Tern shows what will be shared but cannot judge it. The tunnel
operator can see shared traffic. A sandbox is a reduction, not a proof.

### 6. A bad surface

A surface that is wrong by accident, or written by an agent that was
steered (actor 1), runs inside Tern on every device.

| Control | State |
| --- | --- |
| Nothing is added without a request listing what it may call and what the host will run for it (G3) | Designed |
| The daemon is the only signer; an agent cannot reach the keys or the approval | Designed |
| A device runs only packages signed under its host's key; a changed or foreign package is refused | Ran in S0 |
| A surface gets only the host calls it declared: no network, files, or control of the app | Ran in S0 |
| The daemon refuses to sign a surface that declares any other kind of capability | Designed. Needed because the macOS view cannot grant less than declared |
| The interface has no call that sends to an agent, answers a request, or reads a file | Designed |
| Each surface has its own engine and limits; a runaway one is cut off | Ran in S0 |
| The mark, the frame and the remove control are drawn by Tern, outside the surface | Designed |
| Removal revokes the package; an older build cannot be replayed | Rollback refusal is NSH's; revocation delivery is designed |
| Tern can start with no surfaces at all (G7) | Designed |

Left:

- **A surface can mislead.** It draws inside Tern and can show false
  text. It cannot draw outside its slot or remove its mark, but a person
  may still believe it. Keeping `line.fill` from sending is the guard
  against a surface that tries to act through the person.
- **Data sources are commands on the host with the person's rights.**
  They are shown in full and need approval, but once approved they run
  unattended on a timer. This is the widest opening that growing adds, and
  the first thing to confine when the sandbox exists.
- **The approval can be approved carelessly**, like any other.
- **The host's signing keys** are in the system keychain. Software running
  as the person may be able to use them, depending on the platform.
- **A flaw in NSH's checking or its interpreter** would be a flaw in
  Tern. The interpreter runs code that was signed by the person's own
  host, which narrows who can reach such a flaw to actor 1.

### 7. Store policy

Not an attacker, but a way the product can be stopped. Apple's review may
refuse an app that runs code delivered after install; Google's policy
appears to allow interpreted code. Controls and the fallback are in
[growing.md](growing.md). Left: the iOS store route is unknown until Apple
is asked or a build is submitted. Building and sideloading are unaffected.

### 8. An agent that reaches another host

A session on one host can run commands on another, or start an agent there
([across-hosts.md](across-hosts.md)). A steered agent could use that to
leave the machine it was confined to.

| Control | Where |
| --- | --- |
| The first reach from a project to a host waits for a person (X6) | [across-hosts.md](across-hosts.md) |
| The other host applies its own write limit and its own rules to what arrives | [agent-adapter.md](agent-adapter.md) |
| Hosts trust each other by key, one pair at a time, and either side can end it | [across-hosts.md](across-hosts.md) |
| Every command that crossed is in the session's record with the host it ran on | [across-hosts.md](across-hosts.md) |

Left: once a project may reach a host, every later session in it can, without
asking again.

As built (2026-11-29) an agent reaches another host one way, an errand
([across-hosts.md](across-hosts.md), "Errands"): it asks a paired computer,
in words, to do something, and that computer's own agent does it under that
computer's own rules. Before anything is sent the person is shown the
request in full, on the session that asks, and says yes, no, or always for that
computer. The host asks this itself, whatever mode the agent is in, and an
agent cannot answer it. What is left: after "always", every agent on that
host can ask that computer with no word to the person, until they take it
back in Settings; the request is words a steered agent wrote, and the other
computer's agent may be steered by them; and what the other computer hands
back is fetched into a folder the first agent reads. The other computer
gains nothing: it already trusted this one's screen to start sessions there.
Only the host's own door takes `errands.ask`, so a device elsewhere cannot
have a host ask another computer for it.

Widened the same day: an errand may also start a session on the agent's own
computer, in folders and with an agent it names, or say something to a
session that is already there, here or on another computer. The same card
asks first, with where and which agent in its question, and this computer
counts as one for "always". What is left, beyond the above: a folder an agent
names becomes a project, so a steered agent could have a session started in
any folder of the host the person allows on the card; a message reaches
another session's agent, which is told it is an agent's and not the
person's, but may still be steered by it; and two agents could keep each
other busy, which Tern stops at three hops from the last thing a person said
and four errands going from one session.

What a person attaches (2026-11-29) is kept under `attached/` in the host's
folder. A device the host trusts can write files there, each in a folder of
its own under a name the host makes, by the file's own name alone and 2 GB
at most; it can name no other path of the host's in `sessions.send`, though it
could always ask the agent for one in words. The host's own screen names any
path on its machine, as the person at it could. What was attached in a session
is then served to every device the host trusts, from the session's own door, by
its key: only the files attached in that session, by the folder the host made
for each and the file's own name.

Two computers pair so
that each one's screen is a device of the other's host: what a person says
on one runs on the host they chose on the Line, and nowhere else. A paired
computer is trusted as any device is: it can start sessions there, which is to
run that host's agent. `hosts.join` and `devices.trust` add nothing a device
could not already do, since one is asked by a device the host already
trusts, and the other only from a host's own screen. The files a session hands
over are served by a key of their own to whoever holds it, which is the
devices the host trusts; only what is in that session's own folder, by name.
On a machine with no local sockets the host's own screen says a secret from
a file only that user can read: another user on the machine could reach the
port and not speak.

## Summary of what is weakest

In order of concern:

1. The agent has the person's rights, and requests can be approved badly.
2. Data sources for surfaces run unattended once approved.
3. An unlocked, paired phone is as powerful as a person at the host's
   screen, and an agent on a host allowed Accessibility can answer the
   system's questions itself.
4. Running pages are unconfined until the sandbox exists (and are not
   shareable until then).
5. Local software running as the person is largely out of scope.

## What must be true before each milestone ships

| Milestone | Must hold |
| --- | --- |
| M1 | Unknown link keys are refused; the router rules above; the shim's token is never on a command line; pairing only from the host, its digits checked by SPAKE2 and taken only from the host's own network |
| M2 | Terminal input is attributed to a device; undo checks before it restores; the agent's own shell is confirmed off or the session says it is not; commands in Tern's terminal are write-limited on macOS and Linux, and a host that cannot says so; no choice that covers every command is ever offered |
| M3 | Every control in actor 6 marked "Designed" is built and tested, on each platform that ships |
| M4 | A page cannot read another result; letting go never deletes a person's files |
| M5 | The sandbox policy is enforced as written before any running page is shared; a host without one refuses |
| M6 | An outside review of the link, the router and growing before others are told to rely on them |
