# Agents

Draft 1, 2026-11-28.

Tern drives agents that already exist; it is not one. The daemon talks to
every agent through one interface, the adapter. The first adapter speaks ACP,
which reaches Claude Code, Codex, Gemini CLI and others (H4). This file
defines the adapter, how ACP maps onto it, the small tool server Tern adds
to each agent session, and what happens to requests.

Related: [architecture.md](architecture.md), [projects.md](projects.md),
[results.md](results.md), [threat-model.md](threat-model.md).

## The adapter

The shape follows T3 Code's provider adapter: say what you can do, open an
agent session, take turns, emit events.

```rust
trait AgentAdapter {
    fn capabilities(&self) -> Capabilities;
    async fn open(&self, start: SessionStart) -> Result<Box<dyn AgentSession>>;
}

trait AgentSession {
    fn events(&mut self) -> EventStream;                 // steps, requests, output, turn end
    async fn start_turn(&mut self, text: Prompt) -> Result<TurnId>;
    async fn steer(&mut self, text: Prompt) -> Result<()>;      // only if capabilities.steer
    async fn interrupt(&mut self) -> Result<()>;
    async fn answer(&mut self, request: RequestId, choice: Answer) -> Result<()>;
    fn reference(&self) -> Option<SessionRef>;           // what resume needs, stored on the session
}
```

`SessionStart` carries the folders, the tool server to attach, the text to
add to the system prompt, how much the agent should ask (P10), and a
`SessionRef` when continuing.

| Capability | Meaning | If absent |
| --- | --- | --- |
| `folders: Many \| One` | The agent takes several folders | One parent folder of links ([projects.md](projects.md)) |
| `resume` | An agent session can be reopened later | A new agent session, given a short summary of the session's items |
| `steer` | Text can be added while a turn runs (L5) | The text waits and starts the next turn |
| `system_prompt` | Text can be added to the system prompt | The same text is put ahead of the first request, and in the tool server's own instructions |
| `client_terminals` | The agent runs commands in terminals the daemon creates | See "The terminal" |
| `modes` | The agent's own permission modes, by name | The setting is hidden for this agent |

Rule, taken from T3 Code: **the adapter passes the agent's own choices
through and never imitates one.** If an agent offers "Allow once", "Always
allow" and "Deny", those three are what the person sees (R1). Tern adds
none and renames none.

## Events

| Event | Becomes |
| --- | --- |
| Plan updated | The session's steps and status sentence |
| Tool call started or updated | A step. A command's output comes from the daemon's own terminal, or from the call when the agent uses its own shell |
| Thought from the agent (`agent_thought_chunk`) | A step for each name the agent gives a thought on a line of its own in bold, as Codex names its reasoning ("**Checking required guidance**"). The thoughts themselves are not shown or kept |
| Message from the agent | An item. What it says before it goes on working (it reaches for a tool, begins to sum up, or takes up the next thing on its plan) is a `note`, kept whole among the steps where it said it, and its opening is the session's sentence for the moment. What it says last is the turn's `message` |
| Request raised | A request ([below](#requests)) |
| Turn ended | The session's state; `projects` looks for changes |
| Agent session failed | The session is interrupted, with the agent's message |

### Status sentences

A session shows one sentence a person can read (W2). Tern runs no model of
its own to write it. In order:

1. While a turn runs: the plan entry in progress, if the agent keeps a plan.
2. Otherwise the title of the tool call that started last.
3. When the turn ends: the opening sentences of the agent's last message.

The text Tern adds to the system prompt asks the agent to open its final
message with what happened, in two sentences a person would say. That text
is short and is the same for every agent.

## ACP

The first adapter is an ACP client. The daemon starts the agent as a child
process and speaks over its standard input and output.

As built (M1, slice 2, `ternd::acp`): the messages are written by hand, as
in spikes S2 and S6, not through the `agent-client-protocol` crate. Tern
uses a small part of the protocol, and reading it as plain JSON lets an
agent add fields this build does not know. A real agent session can be recorded
with `TERN_WIRE_LOG=<file>`; what it shows is pinned in the tests of
`ternd::shape`.

- **Which agent.** `TERN_AGENT` names the command (a command line, or a
  JSON list when a part has a space); otherwise the first of Claude Code and
  Codex that is installed: the host's own copy of each where it has one
  ([below](#finding-agents)), or else `claude-agent-acp` or `codex-acp` on
  the path. A host with neither has a stand-in that takes each turn, does
  nothing and says so.
- **One agent session per session**, kept while the daemon runs and for
  fifteen minutes after the last turn. Its id is stored on the session. When a
  session continues with its agent gone, the agent session is picked up by that id
  (`session/resume`, or `session/load`); if that fails the agent starts
  over, and a step says that it does not remember what came before.
- **Steps.** A tool call is one step, in the agent's own title. A command
  waits a moment for the agent's description of it ("List files and show
  the README") and reads as that; with none it reads "Run `<command>`". The
  plan entry in progress is a step. The agent looking through its own tools
  is not.
- **Predictions.** Tern tells the agent it takes predictions of the next
  prompt (`clientCapabilities.session.promptSuggestions`). An agent that
  makes them sends `prompt_suggestions_update` after a turn ends; the first
  suggestion is kept on the session and offered in the Line, where Tab takes
  it. An empty list takes it back. Claude Code's adapter accepts the
  capability; in the runs so far it has sent none.
- **Asking for one.** When a turn runs to its end and no prediction comes
  within two seconds, the host asks the agent one question of its own in the
  same agent session: in one line, what is this person most likely to send next.
  The first line of the answer is kept as the prediction. Nothing of the
  exchange is shown in the session, and a thing the person says first calls it
  off. It costs one more request a turn and stays in the agent's session;
  `TERN_PREDICT=off` turns it off.
- **Requests reach the person.** `session/request_permission` becomes a
  request on the session, with the agent's own choices unchanged, and the turn
  waits for the answer. One at a time: a second request while one waits is
  told no. A stop calls the request off with the turn. How much an agent
  asks is one of the agent's own options, chosen by its owner in Settings
  or for one session ("The agent's own options"). Where nothing is chosen,
  an agent keeps the mode it is set to, and one set to ask about nothing
  acts as it would in a terminal.
- **Summing up a long agent session.** An agent makes a long agent session shorter by
  itself to go on (compaction), and goes quiet for a minute or two while it
  does. Tern tells the agent it takes word of that
  (`clientCapabilities.session.compaction`), and a `compaction_update` is one
  step in plain words when it starts ("The agent is summing up the work so
  far so that it can go on. This can take a minute or two"), nothing more
  when it ends well, and a step that says why when it fails. The summary the
  agent keeps is its own: Tern does not show or store it, and the session's
  own record is untouched. An agent that reports it as a tool call instead
  shows that call's title as a step, like any other.
- **Its own shell, for now.** Commands run in the agent's own shell, the
  fallback below. Tern's terminal, the `shell` tool and the write limit
  are M2.

| Agent | How |
| --- | --- |
| Gemini CLI | Speaks ACP itself |
| Claude Code | Through `claude-agent-acp`, a standalone program that wraps the Agent SDK |
| Codex | Through `codex-acp` |
| Others | Anything on the ACP agent list, added by its command line |

| Adapter need | ACP | Note |
| --- | --- | --- |
| Open an agent session | `session/new` with the folder and tool servers | Stdio tool servers are always accepted. HTTP ones only if the agent says so, so the shim is stdio |
| Continue an agent session | `session/load` or `session/resume` | Offered only by some agents: `resume` capability |
| Add to the system prompt | An agent session option | Offered only by some agents: `system_prompt` capability |
| A turn | `session/prompt`, updates as notifications | |
| Stop | `session/cancel` | |
| Approval | `session/request_permission` from the agent | Its options go through unchanged |
| Commands in our terminals | `terminal/*` requests from the agent | `client_terminals` capability |

The crate ships several releases a month. The version is pinned, and each
agent's behaviour is held in place by replay tests: real agent sessions recorded
once and played back against the adapter, as T3 Code does.

A second adapter, for Codex's own app-server protocol, comes at M5 where ACP
lags what Codex can do. Nothing above the adapter changes for it.

**Spike S2 decides**: how each of the three agents takes several folders;
which of them run commands in terminals the daemon creates; whether resume
works after the agent process has gone; and what a pending permission
request looks like after a daemon restart.

## The terminal

Two spikes settled this. S2: both agents run their own commands, and neither
uses a terminal the client offers (`terminal/create`). S6: with its own shell
turned off, each runs every command through a `shell` tool on Tern's tool
server instead. **Tern builds on S6.** By default an agent's commands run
in a terminal the daemon owns (T1). The agent's own shell is a setting per
project, and the fallback (T10).

### Commands in Tern's terminal

- When an agent session opens, the adapter turns the agent's own shell off and
  offers `shell` on the `tern` tool server.
- A `shell` call goes from the tool server to the daemon. The daemon checks
  the folder, applies the write limit (T7, [below](#the-write-limit)) and
  runs the command in a PTY of its own, in the session's first folder or the one
  the call names.
- Each command gets a fresh shell in the first version. Nothing carries from
  one command to the next.
- The daemon appends the command, its folder, its output and how it ended to
  the session's log. That record is the session's terminal on every device. It is
  the same for every agent and needs no shaping.
- While a command runs, any device may type into it (T2). What was typed
  shows in the record with the device's name, and the tool's answer tells
  the agent that a person typed.
- The tool answers with the output, cut to a size with the rest kept in the
  record, and how the command ended: an exit code, a signal, or its time
  limit.
- Stopping the session ends its running command first, then cancels the turn.

| | Claude Code | Codex |
| --- | --- | --- |
| Turning its shell off | `disallowedTools: ["Bash"]` in `_meta.claudeCode.options` on `session/new` | `CODEX_CONFIG` with `features.shell_tool` and `features.unified_exec` false |
| Finds the tool unprompted | Yes, after one tool search | Yes |
| File edits | Its own tools, as before | Shell one-liners; none reported as an edit |
| A request for the tool | Carries the command | Carries only the call's id; the command is on the earlier tool call |
| Its usual mode | Asks nothing | Reviews each call itself, 1.6 to 4.9 s |

What every adapter owes this design:

- **Proof that the shell is off.** Both switches are the adapters' own, not
  part of ACP, and can change with a release. If an agent reports a command
  it ran itself, the adapter records it as in the fallback below, and the
  session says that a command ran outside Tern's terminal.
- **Requests for the tool, narrowed.** An agent's choice to stop asking
  about every command is left out (R6). If one of the person's own rules
  covers the command, the adapter gives the agent's narrowest allow itself
  (R7). Tern never answers a request the agent did not raise.
- **One sentence in the system prompt**, the same for every agent: commands
  run in the person's terminal through `shell`. S6 showed it is not needed
  when the shell is off; it costs nothing and covers an agent that hesitates.

Codex pays more for this than Claude Code: it loses its way of editing
files and adds a review to each command. Tern's snapshots still find its
changes ([projects.md](projects.md)). Whether Codex should default to its
own shell is PRD open question 10.

### The write limit

Spike S7 settled what it is on macOS (its report: `spikes/s7-limit/README.md` in
commit `9ec40cb`). A
command in Tern's terminal can do anything except write outside:

- the session's folders;
- temporary folders, and the user's own temporary and cache folders;
- the terminal's own devices;
- caches that tools keep outside a project: `~/Library/Caches`, `~/.cache`,
  `~/.npm`, cargo's registry and lock files, Go's module cache. Never a
  folder of programs;
- the Git folder of the session's repository, when that lies outside the session's
  folder: a project that is one folder of a bigger repository, or a second
  checkout.

It is Seatbelt on macOS and costs about 15 ms a command. Linux should map to
bubblewrap and was not run. A host that cannot enforce it says so.

- **The daemon knows what was stopped.** Each refusal is in the system log
  with the program, the kind of write and the path. The daemon reads it by a
  tag on the command's own profile. The log is best effort: a command that
  fails with "operation not permitted" and no report is said to have
  *possibly* met the limit.
- **A stopped command tells the agent.** When the command failed, the tool's
  answer names what it could not write and how to ask. A command that
  succeeded is not told about writes it did not need. Those go in the record
  only.
- **Running without the limit is a request.** `shell` takes `outside_limit`
  and `reason`. The daemon then raises a request of its own: the command, the
  agent's sentence, what was stopped. Yes runs that one command with no
  limit. Nothing is remembered. In S7 Claude Code asked this way, with a
  plain reason, and stopped when told no. Codex in its one-shot mode reported
  the stop and did not ask; over ACP it is untried.
- **A project can widen it.** Extra folders a project may write are part of
  its settings (P10), listed where they can be removed.

What the limit is not: it does not limit reading or the network, it does not
cover a program the command asks to act for it, and it does not cover the
agent's own file tools. See [threat-model.md](threat-model.md).

### The agent's own shell

The design S2 allows, used when a project chooses it (P10, T10) and for any
agent whose shell Tern does not know how to turn off.

- **What the agent ran** is a read-only record built from tool-call updates:
  the command, its folder where the agent gives it, and its output. Codex
  sends output while the command runs, in `_meta.terminal_output_delta`.
  Claude Code sends it when the command ends, so the interface must say that
  a long command is running rather than look stalled.
- Nobody can type into those commands. To intervene, a person stops or
  steers the session, then uses their own shell.
- The agent's own sandbox, modes and remembered rules apply unchanged, and
  its requests are shown as they are (R1).

### The person's own shell

In either design a person has a shell of their own (T5): a PTY the daemon
owns, in the session's folders, seen and typed into by every paired device.
This is the shared terminal of spike S1.

### Still to design, at M2

- Programs that must keep running across calls (T9): start, read and stop,
  beside `shell`.
- A fresh shell per command, or one that lasts for the session and that the
  person shares. The second needs the shell to mark where output ends.
- How much output goes back to the agent, and the default time limit.
- The write limit on Linux, and inside a PTY with a long-running program.
- Shared tool caches, or one per session.

## The `tern` tool server

Every session gets one extra tool server: `tern mcp --session <id>`, a small
stdio program the agent starts. It connects to the daemon's local socket and
proves itself with a token read from a file only the user can read. The
token is never put on a command line or in the environment, because some
agent wrappers print both.

| Tool | Does |
| --- | --- |
| `shell(command, cwd?, timeout_ms?, outside_limit?, reason?)` | Runs a command in the session's terminal, which the daemon owns, under the write limit, and returns what it printed and how it ended ([above](#commands-in-terns-terminal)). With `outside_limit` the person is asked first. Not offered when the project uses the agent's own shell |
| `present(path, title?)` | Hands back a file or a folder as a result. A folder with an `index.html` or a `tern.toml` is a page ([results.md](results.md)) |
| `ask(question, choices?)` | Asks the person something and waits (R2) |
| `app_logs(result)` | Reads the log of a page this session made, so the agent can fix it |

As built (2026-11-29): `ternd tool --home <folder> --session <id>`, the
host's own program, named to the agent in `mcpServers` when its agent
session opens. It speaks MCP over its standard input and output (`initialize`,
`tools/list`, `tools/call`, `ping`), and passes each call to the host at its
local door, as the host's own screen would: it needs no token, since that
door is already the user's alone ([protocol.md](protocol.md), "The local
door"). Four tools, and none of the four above yet. With them an agent has
work done in another session, on this computer or another of the person's
([across-hosts.md](across-hosts.md), "Errands"):

| Tool | Does |
| --- | --- |
| `list_computers()` | This computer and each one it is paired with: system, installed agents, projects with their paths, latest sessions with their ids |
| `start_session(request, computer?, folders?, agent?, seconds?)` | Starts a new session there, in one or several folders and with any installed agent, and answers with what its agent said. The host asks the person first |
| `message_session(session, message, computer?, seconds?)` | Says something to a session that is there, as its next turn, and answers with what its agent said back. The host asks the person first |
| `wait_for_session(errand, seconds?)` | Waits on for one of these that was not over |

An agent that asks to be allowed one of these (Claude Code asks for a tool
that is not its own, as `mcp__tern__<tool>`) is told yes by the host
itself, for that once: what is the person's to decide, the tool asks them,
and they would otherwise be asked twice. The name must be the tool's and
nothing else, so a command that only mentions one is still asked about. A
call of these tools is no step of the session: the host writes the steps
itself. The system prompt says in a few sentences that other sessions run
beside this one, on this computer and the person's others, what the tools do
with them, and where what they hand back arrives.

Not tools, on purpose:

- **Changes.** The daemon sees what a turn changed without being told
  ([projects.md](projects.md)).
- **Sharing.** Only a person shares (S1). An agent that could publish a
  link could send anything out.
- **Adding a surface.** A session in Tern's own project writes files; the
  daemon raises the request and signs after a person approves
  ([growing.md](growing.md)).

## What goes along

Built 2026-11-29. A person can send two things with what they say, and an
agent is given both in forms every agent takes.

- **Files.** Each reaches the agent as a link after the words (ACP's
  `resource_link`, a `file:` address and the file's name), which every agent
  must take; it reads the file with its own tools. The files are kept under
  `attached/` in the host's folder, which the agent is told it may read when
  its agent session opens, so reading one asks the person nothing. From the host's
  own screen a file is copied there, and stays as it was when it was
  attached; a folder is linked where it is. A device elsewhere sends the
  file first, in parts over the control stream (`files.put`), and can name
  nothing else. A picture (PNG, JPEG, GIF or WebP, 4 MB at most) goes to an
  agent that says it takes pictures (`promptCapabilities.image`) as a
  picture too, after its link (ACP's `image`): its model sees it at once.
  To any other agent it is a link like the rest, which works where the
  agent's own file tool reads pictures, a step later. Claude Code's adapter
  (0.113) turns a link into the file's address in words and a picture into a
  picture for the model.
- **Other sessions.** A session pointed at with "@" reaches the agent as a few
  lines after the words: the request it began with, what the person went on
  to say, its folders, its one sentence if it has not finished, and its
  agent's last words (6000 characters at most). Its agent's own session is
  not read or shared. A session on another computer is told the same way: the
  device asks the host that has it for those lines (`sessions.describe`) and
  carries them with what is said (`brought`), and the agent is told too that
  the work is on that computer, by name, and that its folders are there.

The session says both as steps in the host's words: "Attached notes.txt",
"Pointed at “Chart the tides for Whitby”", "Pointed at “Build the Windows
version” on The studio PC".

## What the agent is told

One paragraph added to the agent's system prompt, the same for every agent
(`TOLD` in `agent/acp.rs`): that it is working inside Tern, an app through
which a person hands work to an agent on their own computers and follows it
from any device, often a phone; that they see one sentence, the steps with
what it says between them, and its last message in full, and no terminal,
so the last message opens with what happened; that its changes are shown as Changes without it
pasting them; that what it asks reaches them on whichever device they hold;
that files and other sessions may come with what they say; that the work goes
on while they are away; and that everything else it can do, it can do here
as anywhere, with its own tools, commands, skills and settings untouched.
After it: where a file goes to be handed over, and, where the agent is given
Tern's tools, that other computers can be asked and where what they hand
back arrives.

A person sees what was attached, on any of their devices, from the session it
was attached in ([results.md](results.md), "Attached").

## What the agent writes, as it writes

Built 2026-11-29, as T3 Code streams a turn. The agent's words arrive in
pieces (`agent_message_chunk`). The host passes on what it has written so
far, all of it each time and at most every tenth of a second, to the devices
watching that session (`saying`); the open session shows it as its last
step, growing. Nothing of it is kept: once the agent goes on to a tool, its
words are a `note`, and at the end of the turn its `message`, as before, and
those replace it. The hidden question that predicts what the person says
next is not passed on.

## What is said while it works

Built 2026-11-29, as T3 Code queues a follow-up. What a person says to a
session while a turn of it runs is held by the host, in the store, all of it
as it came (`sessions.send`), and sent once the turn ends well, one turn
each, in order. Every device shows it under the session's steps ("Next, once
this turn ends"), where any of them can take it back (`sessions.withdraw`).
A session that is stopped, or whose host stops, keeps it ("Waiting to be
sent") until the person sends the session something or presses Send now
(`sessions.release`). Steering a running turn (L5) is for agents that take it,
later.

## The agent's own commands

Built 2026-11-29. An agent says which commands it takes
(`available_commands_update`, as Claude Code's adapter does once an agent
session is open): `/compact`, `/review` and the like. The host keeps the last list
per agent, as it keeps the agent's options, and gives it in its settings
(`commands`). Typing a `/` at the start of the Line offers those whose names
begin with what follows it; pressing one, or Return, puts it in the Line for
what goes after it. A command reaches the agent as the text it is: Tern
adds none of its own.

## The agent's own options

Built 2026-11-29. An agent says what it lets its owner choose when an
agent session opens (`configOptions`, as Claude Code's adapter 0.113 sends them):
its model, how hard it thinks, how much it asks before it acts, and whatever
else it has, each one thing among a list, by the agent's own names. Tern
hard-codes none of them.

- The host keeps what the agent last said, per agent, and gives it with
  `host.settings` (`options`), each with what its owner chose. Where it has
  heard nothing, the host asks the agent when a screen opens the settings, or
  it is chosen or installed: as T3 Code probes one, it starts the agent on its
  own in a folder of the host's, opens an agent session, reads what it offers
  and its commands, and stops it, which takes a few seconds. Meanwhile the
  settings say it is `asking`, and Settings shows "Asking Codex what it lets
  you choose…". An agent that cannot be asked (not signed in, or not able to
  start) leaves why in `unheard`, which Settings shows, and is asked again
  the next time; one that said is not asked again while the host runs.
- The owner chooses on the host's own screen (`host.set`, `option:<id>`):
  a value the agent offers, or nothing, which leaves it as the agent has it.
- A session may have its own choice of any of them (`sessions.option`, or
  `chosen` on the `sessions.send` that starts it), kept with the session and shown
  by every device. It stands in place of the owner's for that session's turns.
- What was chosen goes with every turn: the session's own where it has one,
  and otherwise the owner's. Where the agent session
  is not at that value already, the adapter sets it before the prompt
  (`session/set_config_option`), and takes the agent's answer as how all of
  them now stand, since setting one may change another.
- When the agent changes one itself (`config_option_update`), the host
  hears, and Settings shows it.

Only lists are taken: a switch is offered as two values to a client that
has not said it takes switches, which Tern has not. `TERN_MODE` still
names a mode for an agent that offers its modes the older way. Tried with
the scripted agent, which offers a model and a mode in the same shape; not
with a real agent.

## Requests

| Kind | Raised by | Shows | Answers |
| --- | --- | --- | --- |
| Approval | The agent | What will run, where, and the agent's own choices. For `shell`, without a choice that covers every command (R6) | One of those choices (R1), or "always" for commands that start the same way, which Tern keeps (R7) |
| Question | The agent, or `ask` | The question, with choices or a short field | A choice or text (R2) |
| Sign-in | The adapter | That the agent needs signing in again, and how | Done, or cancel |
| Outside the limit | The daemon, when `shell` is called with `outside_limit` | The command, the agent's reason, and what the limit stopped | Run it once without the limit, or no |
| Grow | The daemon | What the new part is and what it may read and write | Add it, or not ([growing.md](growing.md)) |

A request is a row in the store and an item on the session. Any device may
answer; the first answer wins and every device sees it at once (R3). The
answer records which device it came from.

As built, a session waits on one request at a time, whoever raised it. The host
raises one of its own before an errand (`Host::raise`), and its answer goes
to the host and not to the agent. What the agent asks while the session already
waits is told no, with the agent's own choice for no.

### When a request cannot be answered

A request belongs to a live agent process. If that process is gone, the
request cannot be answered, whatever the store says.

- When the daemon starts, every request left open is marked expired, and
  the session is marked interrupted (R5).
- The person chooses Continue. The adapter reopens the agent session if it can
  (H8); the agent asks again if it still needs to.
- An agent with no `resume` starts a new agent session with a summary. The
  interface says that the agent is starting over, not continuing.
- A request is never answered automatically, and an expired one is never
  shown as answerable.

## How much the agent asks

Set per project (P10), in the agent's own words: the names of its
permission modes. Tern stores the chosen name and passes it when an agent
session starts. It has no permission system of its own, with one narrow exception:
for commands in its terminal it can remember "always allow" for commands
that start the same way in a project (R7). Such a rule only answers a
question the agent asked. For an agent that exposes no modes the setting
does not appear.

## Finding agents

At start the daemon looks for known agent commands on the user's path and
records which are present (H3). The person picks a default and may add any
ACP agent by its command.

As built (2026-11-29), following T3 Code's ACP Registry support
(`AcpRegistrySupport.ts`): an agent Tern knows that the person has not
installed, the host installs itself, on a press in Settings
(`agents.install`).

- **From the ACP Registry**
  (`cdn.agentclientprotocol.com/registry/v1/latest/registry.json`), which
  names each agent's latest version and how each kind of computer gets it.
  Claude Code is `claude-acp` there and Codex `codex-acp`.
- **An archive built for this computer, else the npm package.** An archive
  is used only where the registry gives its SHA-256, which the download must
  match; `curl` fetches it and `tar` unpacks it. Otherwise `npm install
  --global --prefix <folder>` installs the package; a computer without npm
  is told that it takes Node.js. Today Claude Code comes as an archive on
  macOS and Linux and as a package on Windows; Codex is a package
  everywhere, and brings its own `codex`.
- **The host's alone.** A copy goes in `agents/<id>/<version>` under the
  host's folder, with a receipt (`agents/<id>/installed.json`) naming the
  version that is whole and the command that starts it. Nothing is
  installed for the whole computer.
- **Used first.** Where the host has a copy, it is the one used, before an
  install of the person's own on their path: such an install, made once and
  never updated, would otherwise keep an old adapter in use where the host
  could keep one current. Theirs is used while the host has none, Settings
  says which is used ("Tern's own copy, 0.113.0", or "Your own install"),
  and Install is offered beside theirs. The person's own is never updated
  by the host; to use a build of their own on purpose, they choose Another
  agent with its command.
- **Kept up to date.** When a screen opens the settings, the host reads the
  registry if it has not for an hour and offers a newer version (`latest`).
  Install again, or `agents.update` (the button at the foot of the list of
  sessions), brings it; so does the host by itself, a minute after it starts
  and every six hours. The version before stays on disk, for a session whose
  agent still runs from it, and the one before that goes.

Tern's own updates are M6, with signed releases: the same button is to
bring them then.

## Claude and sign-in

Claude Code reaches Tern through a wrapper around Anthropic's Agent SDK.
The SDK's documentation says a third-party product may not offer Claude
subscription sign-in without approval; an API key always works. Before the
Claude path ships, this has to be checked against the terms as they then
stand. If subscription sign-in is not allowed, Tern says so plainly and
asks for a key.

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| Several folders, terminals, resume, pending requests, per agent | S2 |
| Whether the terminal promise (T1, T2) holds for all three agents | S2 |
| Agents' own shells, or Tern's shell tool | Decided after S6: Tern's, with the agent's own as a setting |
| What the write limit on commands lets through | Settled on macOS by S7; Linux before M2 |
| Whether Codex defaults to its own shell | A long session on a real repository, before M2 |
| Claude subscription sign-in | A reading of the terms before M1 ships |
| The native Codex adapter | M5 |
