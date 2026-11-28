# Spike S2: agents

Run on 2026-11-28 against Claude Code and Codex, through their ACP adapters
(`@agentclientprotocol/claude-agent-acp` 0.113.0 and
`@agentclientprotocol/codex-acp` 2.12.1), from Rust. Throwaway code. Each agent
got seven small prompts in a throwaway folder.

**Question.** Can Mayfly drive real agents over ACP from Rust and get what its
design assumes: status, permission requests, its own tool server, several
folders in one session, a session that survives a restart, and a shell it
owns?

**Answer.** Everything but the last. Both agents run their own commands. Mayfly
can show what they ran and what came out, live for Codex and at the end for
Claude Code, but it cannot hold the agent's shell or type into it. The
terminal the PRD and the prototype promise has to change.

## What was built

| File | What |
| --- | --- |
| `client/src/probe.rs` | An ACP client written by hand, so every message is seen and logged. It runs a fixed set of prompts and prints what happened. |
| `client/src/mayfly_mcp.rs` | The tool server Mayfly would add to every session, cut down to one tool, `present`. |
| `client/src/sdk_check.rs` | The first exchange again with the official Rust SDK (`agent-client-protocol` 5.6.1). |
| `adapters/` (not in git) | The two adapters, installed from npm into this folder only. 861 MB together. |

## Results

| # | Check | Claude Code | Codex |
| --- | --- | --- | --- |
| 1 | Start, initialize, open a session, run a prompt | Pass | Pass |
| 2 | The same with the official Rust SDK | Pass | Not run |
| 3 | **Runs commands in a terminal the client owns**, when the client offers one | **No.** It ran them itself. The adapter's code never asks | **No.** It ran them itself. The adapter carries the SDK's call but does not use it |
| 4 | Says what it ran | The title is always "Terminal"; a short description comes as text, e.g. "Print a check string" | The title is the command; the folder comes with it |
| 5 | Output while a command runs | No. All of it arrives when the command ends | Yes, line by line, in a field of its own (`_meta.terminal_output_delta`). The first line was not seen as a delta |
| 6 | Asks permission, with its own choices | Yes, in `default` mode: Yes · Yes, and allow access to repo-a/ and `echo y *` commands · No | Yes, in `read-only` mode: Yes, proceed · Yes, and don't ask again for commands that start with … · No, and tell Codex what to do differently |
| 7 | Each choice says what kind it is | Yes: `allow_once`, `allow_always`, `reject_once` | Yes, the same three |
| 8 | Its mode can be changed from the client | Yes (`session/set_mode`): default, acceptEdits, plan, auto, bypassPermissions | Yes: read-only, workspace-write, agent, agent-full-access |
| 9 | Asked for nothing in its usual mode here | True: this machine's mode is `auto` | True: its mode is `agent` |
| 10 | Reaches Mayfly's tool server (stdio) | Yes, as "mayfly: present" | Yes, as "mcp.mayfly.present" |
| 11 | Several folders in one session (`additionalDirectories`) | Advertised and accepted; a file was made in all three | Advertised and accepted; a file was made in all three |
| 12 | A request left unanswered when the host goes down | Lost. Nothing ran | Lost. Nothing ran |
| 13 | The session after a restart (`session/resume`) | Resumed. It knew the last request had been cut off | Resumed. It knew the last attempt was interrupted |
| 14 | A system prompt from the client | Advertised, not tried | Advertised, not tried |

One flaw in the run: checks 1, 10 and 11 for both agents ran at the same time
in the same three folders, so check 11 cannot say which agent made which file.
Each did issue a command for all three. Later runs use a folder per agent.

## What it means

- **There is no agent's shell to take over.** ACP lets an agent ask the client
  to run commands, and neither of these does. So Mayfly's terminal for a Work
  is two things, not one: a live record of what the agent ran (read-only), and
  a shell of the person's own in the Work's folders, which is the shared
  terminal spike S1 already built. Intervening means stopping or steering the
  Work, then using your own shell.
- **A way to own the shell exists but is untried.** Mayfly's tool server
  reaches both agents. It could offer a `shell` tool that runs in a terminal
  the daemon owns, with the agent told to use it and its own shell turned off.
  That fights each agent's own safety checks and sandbox, and is its own spike.
- **Live output depends on the agent.** Codex streams it, in an extension
  field the adapter must read. Claude Code gives it at the end, so a long
  build shows nothing until it finishes.
- **Requests work as designed, and are rarer than the prototype suggests.**
  The choices and their kinds arrive ready to show unchanged (R1). But in the
  modes people actually run, neither agent asked for anything here. "Approve
  from the phone" matters for people who choose a stricter mode.
- **Status sentences need a shaper per agent.** Codex's titles are raw
  commands; Claude Code's are the word "Terminal" with a description beside
  it. One rule will not make a good sentence from both (W2).
- **Several repositories in one Work is native.** Both accept extra folders
  when the session is opened, and again on resume. No folder-of-links needed
  for these two.
- **A restart is survivable.** Both resume by id with what they knew. The
  pending request is gone, as the design assumed: the daemon marks it expired
  and the person re-asks.
- **The adapters are heavy and bring their own agent.** 861 MB for the two,
  each with its own copy of the agent's runtime, run under Node. They used the
  logins already on this machine without asking again.
- **The Rust SDK works** for the basic exchange. The probe was written by hand
  to see every message, not because the SDK fell short.

## Not tried

Gemini CLI and OpenCode (which speaks ACP itself and is installed here);
turning away a request; steering a turn in flight; the system prompt; HTTP
tool servers; loading a session with its history replayed; images.

## Run it

```sh
cd spikes/s2-agents/adapters && npm install        # 861 MB
cd ../client && cargo build && cd ..
./client/target/debug/probe claude-on on all  -- node adapters/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
./client/target/debug/probe claude-more on more -- node adapters/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js
```

Swap `claude-agent-acp` for `codex-acp` (and the label) for Codex. Every
message is written to `<label>-wire.log` with the time it arrived. Each run
uses the agent's own login and a little usage.
