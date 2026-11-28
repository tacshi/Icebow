# Spike S6: the shell tool

Run on 2026-11-28 against Claude Code and Codex, through the same ACP adapters
as spike S2 (`claude-agent-acp` 0.113.0, `codex-acp` 2.12.1). Throwaway code.

**Question.** Spike S2 found that both agents run their own commands, so
Mayfly cannot hold the shell they run in. Can it get that shell back by
offering a `shell` tool on its own tool server, with the agent's own shell
turned off?

**Answer.** Yes, for both. With its own shell off, each agent found Mayfly's
tool unprompted and ran every command through it, in a terminal the daemon
owns. The daemon saw output the moment it was written, a "person" answered a
command's question and stopped another with Ctrl-C, and both agents
understood what had happened. It costs three things: the agent's own sandbox
no longer covers its commands, "always allow" turns into one switch for every
command, and Codex gets slower and noisier. Whether to build on it is a
product decision, set out under "The choice" below.

## What was built

| File | What |
| --- | --- |
| `src/mayfly_mcp.rs` | Mayfly's tool server with a `shell` tool. It runs nothing itself: each call goes to the daemon on a loopback port with a secret. |
| `src/daemon.rs` | The daemon's half. One PTY per command (`zsh -f -c`), output read as it is written, and a scripted person who types into a command when a given text appears. |
| `src/probe.rs` | The ACP client from S2, cut down, playing the daemon. It runs each agent through a set of steps and writes down what the agent called, what ran in Mayfly's terminal, and when. `probe selftest` runs the tool with no agent. |
| `run.sh`, `show.py` | Every variant against one agent; a short view of a report. |

```
agent ── tools/call shell {command} ──▶ mayfly-mcp ── loopback + secret ──▶ daemon
                                                                             │ PTY per command
   devices that watch and type  ◀──────── output as written, keys in ───────┘
```

Three ways of offering the tool were tried:

| Variant | The agent's own shell | What the agent is told |
| --- | --- | --- |
| `both` | On | Nothing |
| `told` | On | One sentence added to its system prompt (ACP's `systemPrompt`, append) |
| `off` | Off | Nothing |

Turning the shell off is different for each agent. Claude Code: `disallowedTools:
["Bash"]` in `_meta.claudeCode.options` on `session/new`. Codex: the adapter's
`CODEX_CONFIG` variable with `features.shell_tool` and `features.unified_exec`
set to false.

## Results

| # | Check | Claude Code | Codex |
| --- | --- | --- | --- |
| 1 | `both`: which shell does it pick? | Its own | Its own |
| 2 | `told`: does one sentence move it? | Yes, both prompts | Yes, both prompts |
| 3 | `off`: does it find Mayfly's tool unprompted? | Yes, every step | Yes, every step |
| 4 | The command and its exit code come back right | Pass | Pass |
| 5 | **Output as it is written** (three lines, two seconds apart) | The daemon had the first line 6 ms after the start and the last at 4.0 s. Over ACP the agent reported all of it at the end | The same: 4 ms and 4.0 s in the daemon, the end over ACP |
| 6 | **A person answers a command that waits** (`read answer`) | Pass: `got-yes` | Pass: `got-yes` |
| 7 | **A person stops one command with Ctrl-C**, and the Work goes on | Pass. It said the command "was interrupted by a Ctrl-C typed in the terminal" | Pass. It said it "was interrupted with Ctrl+C" |
| 8 | A command of 75 s | Pass | Pass |
| 9 | A small task: count lines, write a file, show `git status` | One command | One command |
| 10 | Write code, run a failing test, fix it, run again | Its own file tools for the edits, Mayfly's shell for the two test runs | Four commands in Mayfly's shell. It wrote the files with `python3 -c` one-liners, and read a file with `cat`: no edit was reported as an edit |
| 11 | A server that must run while another command does | One command: start in the background, fetch, stop | One command, with a `trap` to stop the server |
| 12 | In a mode that asks, does it ask for this tool? | Yes: Yes · Yes, and don't ask again for Shell commands · No. The command is in the request | Yes: Allow · Allow for this session · Always allow · Cancel. The request carries no command, only the id of the call that does |
| 13 | In its usual mode | Asked nothing (`auto`) | Asked nothing (`agent`), but ran its own review of every call first: "Approved, risk low", 1.6 to 4.9 s each |
| 14 | Does the agent's sandbox still hold the command? | Not tried: no sandbox was on | **No.** In `read-only` mode, once allowed, the command wrote a file |
| 15 | How the call shows over ACP | "mayfly: shell", kind `other` | "mcp.mayfly.shell", kind `execute` |
| 16 | Extra steps | One tool search before the first call in a session | A review step beside every call |

Every row but 1 and 2 is from the `off` variant. Each cell is one run.

## What it means

- **Mayfly can own the terminal an agent works in.** The original promise of
  the PRD's T1 and T2, one terminal that a person watches live and types
  into from any device, is reachable for both agents. S2's answer was "no"
  only for the agents' own shells.
- **Live output stops depending on the agent.** S2 found that Claude Code
  gives a command's output only when it ends. Here the daemon has every byte
  as it is written, for both agents, because it runs the command.
- **The record is the same for every agent.** The daemon knows the command,
  its folder, its output and its exit code first-hand. The status sentence
  for a command no longer needs a shaper per agent.
- **Stepping in gets finer.** A person can answer a prompt or stop one
  command without stopping the Work, and the agent is told a person did it.
  Neither is possible in a record that can only be read.
- **The agent's sandbox stops covering commands.** They run in Mayfly's
  daemon with the person's rights. Codex's `read-only` mode wrote a file once
  the call was allowed. If Mayfly runs the commands, confining them is
  Mayfly's job (the sandbox planned for M5 moves earlier).
- **"Always allow" becomes one switch.** With their own shells both agents
  offered to remember a kind of command (`echo y *`, "commands that start
  with ..."). For Mayfly's tool they offer to stop asking for every command.
  Mayfly would have to hide that choice or keep finer rules itself. It can:
  the daemon sees each command before it runs.
- **Codex pays more than Claude Code.** With its shell off Codex lost its
  way of editing files, so writes and reads became shell one-liners in the
  person's terminal, and no file change is reported as one (Mayfly's own
  snapshots still find them). Its reviewer added a few seconds to every
  command. Claude Code kept its file tools and paid one tool search.
- **Telling works, turning off is certain.** One sentence was enough in four
  prompts out of four, with the agent's own shell left as a fallback. That
  is no guarantee over a long session. Off is, and neither agent needed to be
  told.
- **Both switches are the adapters' own.** A `_meta` key and a pair of Codex
  feature flags, neither part of ACP. They can change with a release, so the
  adapter must check that the shell is really off and say so if not.

## The choice

**Decided 2026-11-28:** the right-hand column, with the agent's own shell as
a setting per project. The table is kept for the reasoning.

| | Agents keep their own shell (the design after S2) | Commands run in Mayfly's terminal (this spike) |
| --- | --- | --- |
| What a person sees | A read-only record; late for Claude Code | The live terminal, the same for every agent |
| Stepping in | Stop or steer the Work, then use your own shell | Type into the running command; stop just that command |
| Safety | Each agent's own sandbox and remembered rules | Mayfly must confine commands and keep its own rules |
| Cost | A shaper per agent for status and output | A few seconds per command on Codex; more to build |
| Risk | None new | Rests on per-agent switches outside ACP |

A middle path is to build the terminal on Mayfly's shell tool and keep "the
agent's own shell" as a setting per project, for people who rely on an
agent's sandbox.

## Not tried

- One shell that lasts for the whole Work, shared by the agent and the
  person, in place of a PTY per command. The agent's `cd` would then carry
  over, and the person's shell and the agent's would be the same one. It
  needs the shell to mark where a command's output ends.
- A program that must stay up across calls (a dev server): both agents folded
  it into one command. A real tool needs start, read and stop.
- Commands longer than 75 s, very large output, two commands at once.
- Full-screen programs in the command's terminal.
- Stopping the Work while a command runs.
- Real work over a long session: whether an agent does worse without its own
  shell tool and the habits written around it.
- Claude Code's sandbox and its subagents; Codex's permission profiles.
- Turning a request down; Gemini and OpenCode.

## Run it

```sh
cd spikes/s2-agents/adapters && npm ci             # 861 MB
cd ../../s6-shell-tool && cargo build
./target/debug/probe selftest                      # the tool alone, no agent
./run.sh claude                                    # both, told, off, long, work
./run.sh codex off                                 # or one variant
python3 show.py reports/*.json
```

Reports go to `reports/`, every ACP message to `<label>-wire.log`. Each run
uses the agent's own login and a little usage.

## Next

1. Decide between the two columns above, or the middle path.
2. If Mayfly's terminal: one lasting shell or a PTY per command; start, read
   and stop for long-running programs; the daemon's own rules for commands.
3. A longer session on a real repository with each agent, shell off, to see
   what breaks.
