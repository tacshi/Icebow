# Across hosts

Draft 1, 2026-11-28, with what is built since (2026-11-29). Two computers
pair from one code, and each one's screen then sees the other's sessions in one
list with its own; a session is started on the computer chosen on the Line, and
what it hands over is saved on the computer in front of the person
([protocol.md](protocol.md), "Two computers"; [results.md](results.md),
"Handed over"). And an agent on one computer can ask another to do a piece
of work, once the person says it may: an errand, below. That is X1, and Hand
off (X4, X5, X6) in a first form. Reach, the list a host gives of itself,
and code that travels (X2, X3, X7) are not built.

A person works across machines and expects Tern to follow: "test the app
on the Windows" said on the Mac should run there and answer here. This file
says how, without making one agent span two machines.

Related: [architecture.md](architecture.md), [protocol.md](protocol.md),
[agent-adapter.md](agent-adapter.md), [threat-model.md](threat-model.md).

## The decision

**One session for the person. One host per agent.**

An agent's session belongs to one machine: its files, its folder, its tools
and its limits are all there. Stretching one agent session over two machines means
remote file systems, states left half done when a link drops, and no clear
answer to what an agent may touch. So Tern does not do that. It gives an
agent two ways to use another host, and shows both inside the session the person
is already in.

| | Reach | Hand off |
| --- | --- | --- |
| What | Run a command in another host's terminal | Start a child session on another host, with its own agent |
| For | "Run the tests on Windows" | "Fix what fails on Windows" |
| Needs there | The daemon | The daemon and an agent |
| Who thinks | The agent that asked | A second agent, briefed by the first |
| Built on | The `shell` tool, which already runs commands in a terminal Tern owns (spike S6) | `sessions.send`, from one host to another |

Reach comes first: it is small, and it covers most requests of this kind.

## How it works

- **Hosts pair with each other** (X1), as a device pairs with a host: a
  code shown on one and given to the other, then two keys. On one network
  that is the eight digits, typed in Settings or given to `ternd pair`;
  from another, the long code, copied and pasted. Each can end it.
- **A host describes itself** to its paired hosts (X2): name, operating
  system, projects by name and repository. The agent is given this list, so
  "the Windows" or "the build server" resolves to a host. When two fit or
  none does, it asks (X8).
- **Reach** (X3): `shell` takes a `host`. The daemon passes the command to
  the other host's daemon, which runs it in a terminal of its own under its
  own write limit, and streams the output back. In the session it is one more
  command, marked with where it ran. A person can type into it like any
  other.
- **Hand off** (X4, X5): a `delegate(host, brief)` tool. The other host
  starts a session with that brief; it is a child of the session that asked. Its
  steps and results show under the parent. The tool returns when the child
  ends, with its last sentence and its results. The same tool with no host
  starts a second agent on this one.
- **Code** (X7): before either, the daemon can offer the session's changes to
  the other host as a Git branch that host fetches over the link. Nothing is
  pushed to a remote. Whether that is enough for real projects is open.
- **Permission** (X6): the first reach from a project to a host is a request
  to the person. Yes is kept as a rule for that project and host.

## Errands (built 2026-11-29)

Hand off, as it is built. An agent on one computer asks another, by name, to
do something said in plain words. Nothing of the first agent's session
crosses: the other computer starts a session of its own, with its own agent.

- **The tools.** Every agent a host starts is given Tern's own tools
  ([agent-adapter.md](agent-adapter.md), "The `tern` tool server"):
  `list_computers`, `ask_computer(computer, request, seconds?)` and
  `wait_for_computer(errand, seconds?)`. The computers are the ones this
  host is paired with, by the names their owners gave them.
- **The person is asked first**, on the session whose agent asks: "Ask The
  studio PC to do this?", with the request in full, and three answers: Ask;
  Ask, always (from then on this host's agents ask that computer with no
  word to the person, until that is taken back in Settings, under Devices);
  Don't ask. Until they answer nothing is sent. The rule is kept per
  computer for the whole host, not per project as X6 has it.
- **The asking.** The host dials the other computer as its own screen does,
  with the key it was paired by, and says the request with `sessions.send`: to
  that computer it is a device it trusts starting a session. So the session is in
  that computer's list, and in the one list of every screen that sees it. It
  is not drawn as a child of the session that asked.
- **What comes back.** The host follows that session. When it is done, the
  agent that asked is told what the other agent said, in full, and any file
  that session handed over is fetched into `received/<session>/` in the host's
  folder, which the agent may read. The session that asked gets steps in the
  host's own words: "Asked The studio PC: …", "The studio PC finished: …",
  "Brought a file back from The studio PC".
- **Waiting.** A build takes longer than an agent lets one tool call run.
  `ask_computer` answers when the errand is over or after `seconds` (50
  unless said, 600 at most), with where it stands and an id;
  `wait_for_computer` waits on. An errand not over reads as: the person is
  being asked, the computer is being reached, it is working (with its
  sentence), or its agent waits for the person there.
- **Stopping.** Stopping the session that asked stops the session it started on
  the other computer. A turn that ends while an errand runs leaves it
  running: the other computer's session is its own.
- **When it comes to nothing**, the agent is told why in a sentence: the
  person said no, no computer is called that (and which there are), the
  computer did not answer in 20 seconds, or its session stopped.

Not built in it: Reach; a brief richer than the request's own words; the
other computer's session shown under the one that asked; a rule per project.
Tried with the scripted agent on two hosts on one machine
(`crates/ternd/tests/errands.rs`, and a flow of the app). Not tried with a
real agent, on two machines, or on Windows.

## One pairing (built 2026-11-29)

A phone paired with the Mac sees the PC the Mac is paired with, with no code of the PC's: the
Mac vouches for the phone there. A person's computers that are paired with each other trust
the same devices, and let one go together when it is removed where it was vouched for
([protocol.md](protocol.md), "One pairing, every computer").

## What it does not do

- No agent session moves between machines, and none spans two.
- No shared or mounted file system between hosts.
- A host with no daemon cannot be reached. A phone is a device, not a host.

## Open

| Question | Decided by |
| --- | --- |
| How a branch travels between hosts without a push to a remote | A spike |
| The daemon on Windows at all (it does not serve there yet) | Before any of this |
| How deep child sessions may nest, and how many at once | With the first build |
| Whether this moves ahead of M5 | PRD open question 12 |
