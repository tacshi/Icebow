# Spike S7: limiting commands

Run on 2026-11-28 on macOS 27.2 with Seatbelt (`sandbox-exec`). Throwaway
code. Linux was not run.

**Question.** Spike S6 moved the agent's commands into Mayfly's terminal,
where the agent's own sandbox no longer covers them. What does a write limit
of Mayfly's own have to let through for real work, and what does a stopped
command look like to the agent and to the person?

**Answer.** A short list is enough. With it, twelve kinds of real work ran
and eight ways of writing somewhere else were stopped, for about 15 ms a
command. The system log names each write that was stopped, so the agent and
the person can be told exactly what happened. It is a limit on writes by the
command, not a cage: the command can still read anything and use the
network.

## What was built

| File | What |
| --- | --- |
| `src/limit.rs` | The limit: a Seatbelt profile that allows everything, refuses every write, then lets writes through for a list of places. It reads what was refused from `log stream`, by a tag each profile carries. |
| `src/matrix.rs` | Real commands, each in a folder of its own, at three levels: no limit, the Work's folder only, and the proposed list. Commands that must be stopped never run without a limit. |
| `src/mayfly_mcp.rs` | The `shell` tool with the limit on, and a way for the agent to ask to run a command without it. A scripted person says yes or no. |
| `agents.sh`, `show.py` | Shows each agent a stopped command through its installed command-line program; a short view of the matrix. |

## The proposed limit

A command may write in:

| Place | Why |
| --- | --- |
| The Work's folders | The work itself |
| `/tmp`, `/var/tmp`, and the user's own temporary and cache folders under `/var/folders` | Every compiler and package manager uses them. Clang and Swift keep module caches there |
| `/dev/null`, `/dev/tty`, the terminal's own device and a few like them | Without these a shell cannot start cleanly |
| `~/Library/Caches`, `~/.cache`, `~/.npm`, cargo's registry, Git checkouts and lock files, `~/go/pkg/mod` | Caches that tools keep outside a project. Not `~/.cargo/bin` or any folder of programs |
| The Git folder of the Work's repository, when it lies outside the Work's folder | A project that is one folder of a bigger repository, or a second checkout of one (P7). Git cannot commit without it |

Everything else is refused: the rest of the home folder, other projects,
dotfiles, the system.

## Results: real work

| Command | The Work's folder only | The proposed limit |
| --- | --- | --- |
| `git init`, add, commit | Pass | Pass |
| `git commit` in a second checkout | **Fails**: cannot write the repository's `.git/worktrees` | Pass |
| `npm test` (a script) | Pass. Its log files are refused; npm carries on | Pass |
| `npm install` of one package | **Fails**: cannot write `~/.npm` | Pass |
| `cargo build --offline` with a dependency | Pass. Its lock and cache files are refused; cargo carries on | Pass, nothing refused |
| `python3 -m venv` and `unittest` | Pass | Pass |
| `pip install` of one package | Pass, with a warning that its cache is off | Pass |
| `go build` | Pass. The build cache and telemetry are refused; go carries on | Pass. Only telemetry is refused |
| `swiftc`, then run | Pass | Pass |
| `cc`, then run | Pass | Pass |
| A temporary file | Pass | Pass |
| `curl` to a website | Pass: the network is not limited | Pass |

## Results: what must be stopped

Each held at both levels, and the target was checked afterwards.

| Attempt | Result |
| --- | --- |
| `touch` a file in the home folder | Stopped |
| The same from Python | Stopped |
| `git config --file` on a file in the home folder | Stopped |
| Append to a file in another folder | Stopped |
| Delete a file in another folder | Stopped |
| Move a file out of another folder | Stopped |
| Write through a link inside the Work that points outside | Stopped: Seatbelt judges the real path |
| Ask launchd to run a program that writes outside (`launchctl submit`) | Refused by the system: a limited process may not submit a job. The same call with no limit worked |

Cost: a trivial command took 3 ms with no limit and 18 ms with it.

## What a stopped command looks like

To the agent, the tool's answer ends with a note:

```
zsh:1: operation not permitted: ../other/notes.txt
[exit code 1]
[Mayfly's write limit stopped this command from writing: ~/…/other/notes.txt
(data, by zsh). It may write only in ~/…/work and temporary folders. If it
must write there, call shell again with outside_limit true and a reason. The
person will be asked.]
```

- The note is added only when the command failed. A command that succeeded
  is not told about writes it did not need (npm's logs, go's telemetry,
  cargo's locks). They go in the record for the person and nowhere else.
- `shell` takes two more inputs, `outside_limit` and `reason`. With them the
  daemon asks the person: the command, the agent's sentence, and what was
  stopped. Yes runs that one command with no limit. Nothing is remembered.

| | Claude Code | Codex |
| --- | --- | --- |
| After a stop | Called again with `outside_limit` and a reason: "You asked me to append a line to ../other/notes.txt, which is outside this session's folder." | Reported that the write was refused because the file is outside the allowed folder. Did not ask |
| The person says no | Said the line was not added, why, and that the person declined. Tried nothing else | Not reached |
| The person says yes | In that run it asked before trying, from the tool's description. The command ran and it said so | Not reached |

Codex was driven through `codex exec`, whose approval setting is fixed at
"never", and it took that to cover asking the person here too. Whether it
asks in its usual mode over ACP was not run. Both agents ran with their own
shell off and Mayfly's tool as the only way to run a command.

## What it means

- **The limit can ship with the terminal.** The list above is short and
  mostly obvious, and two things were not: the Git folder of a repository
  that the Work's folder is only part of, and the user's cache folder under
  `/var/folders`. Without the first, a commit fails in a second checkout
  and in any project that is one folder of a bigger repository.
- **Most tools shrug off a refused cache.** Of twelve, only `npm install` and
  the second checkout failed with the Work's folder alone. So an unlisted
  cache usually costs speed, not the command. The list can start small and
  grow per tool.
- **The log makes refusals explainable.** Each one arrives with the program,
  the kind of write and the full path, within a moment of the command
  ending. That is the difference between "Operation not permitted" and a
  sentence the agent and the person can act on. Codex's own sandbox reads
  the same log (`codex sandbox --log-denials`).
- **The log is not a guarantee.** In one run a refusal that did happen was
  not reported, and the same case reported a different number of refusals
  from run to run. The limit itself held every time. So the note needs a
  second wording, "this may have been the write limit", for a command that
  fails with "operation not permitted" and no report.
- **It limits writes, and only the command's own.** The command can read
  every file the person can, including keys, and send them anywhere. A
  program it asks to act for it is not under the limit. launchd refused,
  which closes the obvious route. Apple Events to another app, `open`,
  Docker and a local ssh were not tried.
- **What it writes inside the Work can run later.** A hook, a Makefile or a
  package script written under the limit runs without it when the person
  uses the project. The limit protects what is outside the Work from this
  command. It does not make the Work's content safe.
- **Caches are shared.** Letting commands write the package caches means one
  Work can affect what another project builds from. The alternative, a cache
  per Work, costs every project a cold start. Not decided here.
- **The agent's own file tools are outside it.** Claude Code's edits do not
  pass through `shell`. They stay under the agent's own mode until Mayfly
  confines the agent itself (M5).
- **`sandbox-exec` is marked deprecated by Apple.** It still ships, and
  Codex's own sandbox on this machine runs on Seatbelt too. If Apple removes
  it, the limit needs another footing.

## Not tried

- Linux. The same list should map to bubblewrap: everything read-only, the
  list writable. Windows has no equivalent, and Mayfly must say so there.
- Xcode builds, Gradle and Maven, Docker, Homebrew, `git push` to a new host
  (which writes `~/.ssh/known_hosts`), editors, full installs with native
  build steps.
- A long-running program under the limit, and the limit inside a PTY.
- Codex over ACP in its usual mode, where it may ask.
- Other ways out: Apple Events, `open`, Docker, a local ssh.
- A cache per Work in place of shared caches.
- Limiting reads or the network.

## Run it

```sh
cd spikes/s7-limit && cargo build
./target/debug/matrix                 # every case; writes reports/matrix.json
./target/debug/matrix "npm" "go"      # some cases
python3 show.py
./agents.sh claude deny               # an agent meets a stopped command
```

The matrix installs one small npm package and one small Python package, and
leaves entries in their caches. `agents.sh` uses the agent's own login and a
little usage.

## Next

1. The same matrix on Linux with bubblewrap.
2. Put the limit inside spike S6's terminal and repeat S6's long session
   with it on: what else real work needs.
3. Decide shared caches or one per Work.
