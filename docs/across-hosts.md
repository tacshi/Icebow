# Across hosts

Draft 1, 2026-11-28. Not built, and not spiked.

A person works across machines and expects Mayfly to follow: "test the app
on the Windows" said on the Mac should run there and answer here. This file
says how, without making one agent span two machines.

Related: [architecture.md](architecture.md), [protocol.md](protocol.md),
[agent-adapter.md](agent-adapter.md), [threat-model.md](threat-model.md).

## The decision

**One Work for the person. One host per agent.**

An agent's session belongs to one machine: its files, its folder, its tools
and its limits are all there. Stretching one session over two machines means
remote file systems, states left half done when a link drops, and no clear
answer to what an agent may touch. So Mayfly does not do that. It gives an
agent two ways to use another host, and shows both inside the Work the person
is already in.

| | Reach | Hand off |
| --- | --- | --- |
| What | Run a command in another host's terminal | Start a child Work on another host, with its own agent |
| For | "Run the tests on Windows" | "Fix what fails on Windows" |
| Needs there | The daemon | The daemon and an agent |
| Who thinks | The agent that asked | A second agent, briefed by the first |
| Built on | The `shell` tool, which already runs commands in a terminal Mayfly owns (spike S6) | `works.send`, from one host to another |

Reach comes first: it is small, and it covers most requests of this kind.

## How it works

- **Hosts pair with each other** (X1), as a device pairs with a host: a
  secret shown on one and given to the other, then two keys. Each can end it.
- **A host describes itself** to its paired hosts (X2): name, operating
  system, projects by name and repository. The agent is given this list, so
  "the Windows" or "the build server" resolves to a host. When two fit or
  none does, it asks (X8).
- **Reach** (X3): `shell` takes a `host`. The daemon passes the command to
  the other host's daemon, which runs it in a terminal of its own under its
  own write limit, and streams the output back. In the Work it is one more
  command, marked with where it ran. A person can type into it like any
  other.
- **Hand off** (X4, X5): a `delegate(host, brief)` tool. The other host
  starts a Work with that brief; it is a child of the Work that asked. Its
  steps and results show under the parent. The tool returns when the child
  ends, with its last sentence and its results. The same tool with no host
  starts a second agent on this one.
- **Code** (X7): before either, the daemon can offer the Work's changes to
  the other host as a Git branch that host fetches over the link. Nothing is
  pushed to a remote. Whether that is enough for real projects is open.
- **Permission** (X6): the first reach from a project to a host is a request
  to the person. Yes is kept as a rule for that project and host.

## What it does not do

- No agent session moves between machines, and none spans two.
- No shared or mounted file system between hosts.
- A host with no daemon cannot be reached. A phone is a device, not a host.

## Open

| Question | Decided by |
| --- | --- |
| How a branch travels between hosts without a push to a remote | A spike |
| The daemon on Windows at all (it does not serve there yet) | Before any of this |
| How deep child Works may nest, and how many at once | With the first build |
| Whether this moves ahead of M5 | PRD open question 12 |
