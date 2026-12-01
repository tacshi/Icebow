# Gannet product requirements

Draft 2, 2026-11-28. Named Tern on 2026-11-29 and Gannet on 2026-12-01; before
that the working name was Mayfly.

Changes from draft 1: Gannet works in the projects you already have, in
several at once, and on tasks that are not code. Throwaway apps are one kind of
result, not the centre of the product. Gannet can change itself. Section 3
says why it is worth building beside T3 Code and Noop, and when to stop.

## 1. Summary

Gannet is a workspace for getting work done with agents by saying what you
want. An agent you already use (Claude Code, Codex, Gemini CLI or any ACP
agent) does the work on your own machine, in the projects that are already
there: one repository, several at once, a plain folder, or no folder at all.

Gannet has no editor, no file tree, no transcript and no diff panel. You get a
sentence that says what happened, and results you can open: the changes, a
file, or sometimes a small page. A terminal is always one gesture away, and
every device you own is a window onto the same work.

Gannet ships small and grows. When it lacks something you need, you ask, and
it adds that part to itself: reviewed by you, on every device, removable.

It is open source, self-hosted and has no accounts.

## 2. Why

Coding-agent apps have converged on one shape: a sidebar of threads, a chat
transcript, a diff panel and a file tree. That shape is an IDE with a chat
bolted on, and it exists because people still read the code the agent writes.

As agents get more capable, reading every diff stops being how people supervise.
Three needs remain:

- **State intent.** Say what you want, in words or by voice.
- **Trust the result.** See what happened in plain language, be asked before
  anything risky, and check the result yourself when you care to.
- **Intervene.** Drop into a terminal when words are not enough.

Gannet is built around those three needs and nothing else.

## 3. Why build this

Excellent products already exist. T3 Code is an open-source agent IDE with
several agents, remote access and a phone app. Noop, by the author of NSH, is
an autonomous team of agents that learns how you decide and rewrites its own
rules. A third product needs better reasons than taste.

### What is not a reason

- A calmer interface. One list instead of a sidebar is a preference, and any
  of these products could adopt it.
- Native code, or pairing without an account. Welcome, and not enough.
- Working in several repositories at once. A real gap today, and one release
  away for anyone who wants to close it.

If these were all, the right move would be to contribute to T3 Code or Noop.

### The reasons

1. **The tool itself grows.** T3 Code has the shape its makers chose, the same
   for everyone. Noop evolves how its agents behave: rules, prompts, memory.
   Neither changes the instrument in your hands. Gannet's bet is that the
   interface should be grown per person by its own agent: a list you wanted, a
   kind of result, a command, a view. NSH can load signed, sandboxed screens
   at run time on every platform, so a part the agent wrote on your Mac is
   native on your phone a moment later. This is the one thing a designed
   product cannot bolt on, and the one that makes Gannet not a copy.
2. **Hands on, not hands off.** Noop is built to be left alone and to stay
   quiet. T3 Code is built for reading what the agent wrote. Gannet is for the
   person who wants to say it, glance, and reach in. The terminal the agent
   works in is yours too: watch a command as it runs, answer it or stop it,
   from any device.
3. **A session is not a thread in a project.** It spans repositories and plain
   folders, and its results are served by the host as pages any device opens.
4. **Nothing in between.** No cloud account, hub or relay you must set up.
   Devices find the host and talk to it directly, encrypted.
5. **It is ours to shape.** We want this tool daily, in the stack we know. That
   is a fair reason to build, and not a reason for anyone else to use it.

Reason 1 is the bet. Reasons 2 to 4 make the product good; they do not make
it necessary.

### Neighbours

Read from each project's repository and documentation on 2026-11-28.

| | T3 Code | Noop | Gannet |
| --- | --- | --- | --- |
| What it is | An agent IDE | An autonomous team of agents | A workspace you talk to and reach into |
| Unit of work | A thread in one project | A task given to an agent | A session, in zero, one or several projects |
| What you read | A transcript, plans, a diff panel | A channel of updates; decisions with choices | One sentence; steps on request |
| Review | A diff panel in the app | You answer decisions with a few choices | A page the host serves |
| Terminal | A panel beside the chat | None in its app, as far as its docs show | The agent's commands run in a terminal you watch live and type into, on any device |
| What evolves | The product is as shipped | The team: rules, prompts, memory, roles | The tool: its own surfaces and commands |
| Between devices | Its own relay, Tailscale or SSH | Your own Cloudflare Worker | Direct, no service to set up |
| Built with | TypeScript, React, Electron | TypeScript, Bun, NSH | Rust, NSH |

### The test, and when to stop

For any feature: does it serve stating intent, trusting the result,
intervening, or growing the tool? "Other products have it" is not a reason.
Features that recreate the IDE (file trees, inline editing, a diff panel,
thread sidebars, model pickers in the main view) are out.

For the product: growing is proven first. If the spike cannot put an
agent-written part on a phone safely, or if after M3 we use Gannet as a
thinner T3 Code and never ask it to change, we stop and take what we learned
to one of the neighbours.

## 4. Principles

1. **Say it.** There is one input, the Line. You never navigate to a place
   before you can ask for something.
2. **Work where the work already is.** Gannet uses the folders and
   repositories you have. It does not import, copy or own them.
3. **More than one thing at a time.** A session can span several repositories,
   and several sessions run at once.
4. **Not only code.** A repository is the common case, not the only one.
5. **Trust without reading code.** Status is written for a person. Risky steps
   wait for you. Evidence is one tap away.
6. **The terminal is the escape hatch.** One gesture from anywhere, on any
   device: the terminal the agent's commands run in, live and yours to type
   into, and a shell of your own beside it.
7. **Your devices are one workspace.** Nothing to sync and nothing to hand
   off. Pick up the other device and carry on.
8. **Results in the form that fits.** Usually the change itself. Sometimes a
   file. Now and then a small page, when showing beats telling.
9. **Local first.** Session and state live on your machine. Nothing leaves it
   unless you share a link.
10. **It grows with you.** Gannet starts with little. What it lacks, it can
    add to itself when asked, and every such change is reviewed, signed,
    limited in what it may touch, and removable.

## 5. Who it is for

Developers who already run a coding agent on their own machine and trust it
with real work, across more than one repository. They also have tasks around
the code that are not code: release notes, receipts, data to tidy, a server to
check. They have a phone in their pocket and often more than one computer.

- **At the desk.** Ask, glance, and get on with something else.
- **Away from the desk.** The agent is still working at home or in the office.
  Answer its questions and see results from the phone.
- **On a remote machine.** The agent runs on a server or a second computer,
  without SSH sessions and port forwarding.

## 6. Glossary

| Term | Meaning |
| --- | --- |
| **Host** | A machine that runs the Gannet daemon. Agents, terminals and results live here. |
| **Device** | A phone, tablet or computer running the Gannet app and paired with a host. A host's own screen is also a device. |
| **Project** | A folder on a host that Gannet has been told about. Usually a Git repository; it can be any folder. |
| **Line** | The single input. Text, voice or a dropped file. It shows which projects it will work in. |
| **Session** | One request and everything that came of it: its steps, requests, terminal and results. It runs in zero, one or several projects. |
| **Step** | One thing the agent did, in a sentence. |
| **Request** | Something the agent needs from you: an approval or an answer. |
| **Terminal** | For a session: the terminal its agent's commands run in. The host owns it, so every device sees a command as it runs and can type into it. Beside it, a shell of your own in the session's folders. |
| **Result** | What a session leaves behind for you to open: its changes, a file, or a page. |
| **Changes** | The files a session changed, reviewed on a page the host serves, grouped by project. |
| **Page** | A small web page or app a session makes when showing is better than telling. It expires unless kept. |
| **Share** | A public link to a page, with an expiry. |
| **Surface** | A part of Gannet's own interface that Gannet made for you: a list above the sessions, a way to show a kind of result, a command. |
| **Gannet's own project** | The folder on the host where surfaces live. Asking Gannet to change itself is a session in this project. |

## 7. The shape

One column, one line, three surfaces.

```
 ┌────────────────────────────────────┐
 │  host        projects · devices    │
 ├────────────────────────────────────┤
 │  session   in storefront              │
 │         status in a sentence       │
 │         ± Changes                  │   sessions: the home surface
 │  session   in 3 projects  needs you   │
 │  session   in receipts    done        │
 ├────────────────────────────────────┤
 │  [storefront ▾] Say what you want… │   the Line, always present
 └────────────────────────────────────┘

 Result frame     a result opens over everything, full bleed
 Terminal drawer  pulls up from the bottom, from anywhere
```

The layout is the same on a phone and on a computer. A computer shows more of
each session at once; it does not add panels.

## 8. Journeys

### J1. First run
1. Install Gannet on a Mac. The app starts the daemon and finds the agents
   already installed.
2. It lists repositories it found in the folders you point it at, and the
   ones your agents have worked in before. Tick the ones you want.
3. The Line is focused. Type a request.

Done when the first session is running in an existing repository within two
minutes of opening the app, with no account, no import and no configuration
file.

### J2. Work in a project
1. The Line shows the project it will use. Type "Tax totals are sometimes a
   cent short. Find out why and fix it."
2. The session shows what the agent is doing, one sentence at a time.
3. It finishes with a sentence and a Changes result.

Done when the fix is in your working tree and you understood what happened
without reading a transcript.

### J3. Several repositories at once
1. Open the project chip in the Line and tick the API and both client apps.
2. Type "Rename postcode to postalCode in the API and both apps."
3. One session reports progress in each repository. Another session keeps running
   in a fourth repository meanwhile.
4. It finishes with one Changes result covering all three.

Done when a change that spans repositories was one request and one review.

### J4. Approve from the phone
1. A session reaches a step that needs approval. The phone gets a notification.
2. The request shows what will run and where, with the agent's own choices.
3. Approve. The computer at home carries on at once.

Done when the request was answered from the notification in under ten
seconds, and both devices agree on the state.

### J5. Watch and step in
1. Pull up the terminal on any device. It shows the command the agent is
   running, as it runs.
2. A command waits for an answer, or runs away. Answer it, or stop that one
   command. The agent is told, and the session goes on.
3. Or look for yourself in your own shell, in the same folders, and tell the
   agent what you found.

Done when an answer typed on the phone reached a command the agent started on
the computer, and the session carried on from it.

### J6. Review changes
1. Open the Changes result of a session.
2. It lists the files by project, shows each diff, and offers to undo the
   turn.
3. Accept by closing it, or undo.

Done when a change across three repositories was reviewed in one place,
without Gannet itself containing a diff view.

### J7. Not code
1. Pick a plain folder in the Line. Type "Put October's receipts into a
   spreadsheet and tell me the total."
2. The session reads the files and writes a new one.
3. It finishes with the total in a sentence and the file as a result.

Done when a task with no repository and no code used the same loop.

### J8. A page when showing helps
1. Type "Why did checkout latency jump last night? Show me."
2. The session answers in a sentence and also hands back a small page with a
   chart.
3. Open it. Keep it, share a link to it, or let it expire.

Done when the page made the answer clearer than the sentence alone, and left
nothing behind a day later unless kept.

### J9. Make it yours
1. Type "Show my open pull requests across all projects at the top."
2. Gannet has no such thing. The session runs in Gannet's own project and writes
   a surface.
3. A request says what the new part is, and what it may read and write.
   Approve it.
4. The list appears above your sessions on every device. Its source is a Changes
   result like any other. Remove it with one tap, or by asking.

Done when the app has a part it did not ship with, on the phone as well, and
taking it away again left nothing behind.

### J10. Add a device
1. On the host, choose Add a device. A QR code appears.
2. Scan it with the phone.
3. The phone shows the same sessions, live.

Done when pairing took one scan and no typing.

### J11. Work on another machine
1. In a session on the Mac, say "test the app on the Windows".
2. The agent finds the host that fits. The first time, Gannet asks whether
   this project's sessions may reach that host.
3. The tests run in that host's terminal. Their output and result show in the
   same session, on whichever device you hold.
4. Say "fix what fails there". A second agent starts on the Windows host,
   under the same session, and reports back.

Done when one request on the Mac ran tests on a Windows host and showed the
result, with nothing typed on the Windows machine.

## 9. Requirements

Priorities: **P0** needed for the product to make sense, **P1** expected soon
after, **P2** later. Milestones M0–M6 are defined in section 14.

### The Line

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| L1 | One input, present on every screen of every device | P0 | M1 |
| L2 | Sending with no session open starts a new session; with a session open, it continues that session | P0 | M1 |
| L3 | The Line shows which projects it will work in and lets you change them in place: none, one or several | P0 | M1 |
| L4 | It remembers the last choice, and can be set by naming a project in the request | P1 | M2 |
| L5 | Sending while the agent is working steers it without waiting for the turn to end, where the agent supports that | P1 | M3 |
| L6 | A global shortcut summons the Line from anywhere on a computer | P1 | M2 |
| L7 | Hold to talk on a phone; speech becomes text you can edit before sending | P1 | M3 |
| L8 | Paste or drop images and files; take a photo on a phone | P1 | M3 |
| L9 | Select any text a session shows and ask about it: the selection rides with what you say next and continues that session | P1 | M1 |
| L10 | The Line predicts what you will say next and shows it as ghost text; Tab (a button on a phone) takes it. It is never sent by itself | P1 | M1 |

### Projects

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| P1 | Add any existing folder on the host as a project. Nothing is copied, moved or changed by adding it | P0 | M1 |
| P2 | Suggest projects: repositories under folders you choose, and those your agents have worked in | P1 | M2 |
| P3 | A session can run in several projects at once; the agent can read and change all of them | P0 | M2 |
| P4 | A session can run in a plain folder that is not a repository | P0 | M4 |
| P5 | A session can run with no folder; such sessions share one folder on the host, so what their agent keeps by folder (memory, rules, skills) carries over | P1 | M4 |
| P6 | Several sessions run at the same time, in the same or different projects | P0 | M2 |
| P7 | Two sessions in the same repository do not overwrite each other: the second works in its own checkout | P1 | M3 |
| P8 | Gannet leaves your branches, index, history and remotes alone unless asked. A session changes the working tree, and Gannet keeps its own hidden snapshots for undo | P0 | M1 |
| P9 | Remove a project from Gannet without touching its files | P0 | M1 |
| P10 | Per project: the default agent, how much it asks, where its commands run (T10), and any more folders its commands may write (T7) | P1 | M2 |
| P11 | Each session shows the projects it ran in | P0 | M1 |

### Sessions

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| W1 | Home is a single list of sessions, newest activity first, across all projects on the host | P0 | M1 |
| W2 | Each session shows one status sentence a person can read, taken from the agent's own plan and step titles | P0 | M1 |
| W3 | A session that needs you is visibly different from one that is running or done | P0 | M1 |
| W4 | Opening a session shows its steps; raw agent output is one level further down | P0 | M1 |
| W5 | Stop a running session | P0 | M1 |
| W6 | Every device shows the same sessions and updates live | P0 | M1 |
| W7 | A device that was asleep or offline catches up without a reload | P0 | M1 |
| W8 | Show only the sessions of one project | P1 | M2 |
| W9 | Done sessions fade from the list over time; search finds them | P2 | M5 |
| W10 | The list is an inbox: sessions are grouped by what they ask of you (needs you, working, done, settled), and a session you have looked at and left is settled and folds away | P0 | M1 |
| W11 | On a wide window the open session is beside the list, and the list can be folded away; on a narrow window and a phone it is one column: the list as rows, and the open session in the list's place with a way back | P0 | M1 |
| W12 | A session shows what its agent can show, not only text: tables, charts, a choice to make, and a page the agent made, in the session itself | P1 | M2 |

### Requests

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| R1 | Approvals show what will happen, where, and the agent's own choices, unchanged but for R6. Every choice is offered and none is cut short: one too long for a button (an "always", which says how much it covers) is named short on its button and given in the agent's words under the choices | P0 | M1 |
| R2 | Questions from the agent show as choices or a short answer field | P0 | M1 |
| R3 | A request can be answered from any device; the others update at once | P0 | M1 |
| R4 | A request reaches a phone that is asleep, through a notification service you configure | P0 | M3 |
| R5 | A request that can no longer be answered says so and offers to continue the session | P0 | M1 |
| R6 | For a command in Gannet's terminal, an agent's choice to stop asking about every command is never offered | P0 | M2 |
| R7 | "Always allow" for commands that start the same way, in one project, is a rule Gannet keeps. It only answers the agent's question for you, and is listed where it can be removed | P1 | M2 |

### Terminal

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| T1 | Each session has a terminal, reachable in one gesture. The agent's commands run in it, in a terminal the host owns: every command and its output as it is written, the same for every agent | P0 | M2 |
| T2 | Type into the running command from any device: answer it, or stop it alone. The agent is told a person did, and it is clear which device typed | P0 | M2 |
| T3 | The terminal keeps running when no device is watching, and a device that returns sees the current screen | P0 | M2 |
| T4 | Usable with a touch keyboard: control keys, arrows, paste | P0 | M2 |
| T5 | A shell of your own, in a session's folders or in any project, shared by your devices | P0 | M2 |
| T6 | Full-screen programs (editors, pagers, agent TUIs) display correctly | P1 | M5 |
| T7 | Commands in Gannet's terminal can write only in the session's folders, temporary folders and the caches their tools keep, on hosts that can enforce it. A command the limit stops says what it could not write, and a person can let that one command run without. The limit covers writing, not reading or the network | P0 | M2 |
| T8 | A session says when its running command has been quiet for a while: a command that waits for an answer looks like one that hangs | P1 | M2 |
| T9 | A program that must keep running while the agent works, such as a dev server, can be started, read and stopped by the agent. It shows in the terminal and stops with the session | P1 | M2 |
| T10 | Per project, commands can run in the agent's own shell instead. The terminal then shows what the agent ran, read-only and as live as the agent allows, and the agent's own sandbox and rules apply. An agent whose shell cannot be turned off gets the same | P0 | M2 |
| T11 | A code block in the agent's words can be copied, and a shell command in one run with a press: it runs in the session's folder, in a terminal tab every device sees and types into, and when it ends the agent hears how it ended and what it printed, and goes on from there | P1 | M2 |

### Results and review

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| V1 | A session that changed files has a Changes result: files, diffs, grouped by project | P0 | M1 |
| V2 | Changes is a page served by the host, opened on any device; Gannet has no diff view of its own | P0 | M1 |
| V3 | Undo a session's changes in every project it touched | P0 | M2 |
| V4 | Changes works in a folder that is not a repository | P1 | M4 |
| V5 | A file a session made is a result you can open and preview | P1 | M4 |
| V6 | Ask for a commit, a branch or a pull request in words; Gannet adds no buttons for them | P1 | M3 |
| V7 | Open a result elsewhere on the host's own screen: its page in the browser, or what it changed in an editor found on the host, each file where it first differs. The choice is remembered for the host. Gannet hands off to an editor and does not become one | P1 | M1 |

### Pages

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| A1 | An agent can hand back a folder of static files as a page | P1 | M4 |
| A2 | An agent can hand back a running program as a page | P2 | M4 |
| A3 | A page opens in the same frame as any result, with Keep, Share and Let go | P1 | M4 |
| A4 | A page has a lifespan, shown as time left; it is gone at the end unless kept | P1 | M4 |
| A5 | Pages are isolated from each other and from other programs on the host's network | P1 | M4 |
| A6 | A page can send a follow-up to the Line of its session | P2 | M4 |

### Growing

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| G1 | Gannet's own surfaces live in a project of their own; changing Gannet is a session in it | P0 | M3 |
| G2 | An agent can write a surface: a native part of the interface, placed in a named slot | P0 | M3 |
| G3 | Nothing is added without a request that says what the part is and what it may read and write | P0 | M3 |
| G4 | A surface reaches every paired device and runs there natively, signed by the host | P0 | M3 |
| G5 | A surface can use only what it was granted; it cannot grant itself more | P0 | M3 |
| G6 | Every surface is listed, marked as added, and removable in one step; its source is a Changes result | P0 | M3 |
| G7 | Gannet starts without any surfaces when asked to, and after one fails | P0 | M3 |
| G8 | Slots at first: above the sessions, a result kind's page, a command in the Line | P1 | M3 |
| G9 | Save a way of working as a recipe: a request, its projects and how much to ask | P1 | M4 |
| G10 | Gannet may suggest a change to itself from what you keep asking for; it never makes one unasked | P2 | M5 |
| G11 | A change to Gannet's own source goes upstream as a pull request, never into the running app | P2 | M6 |

### Share

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| S1 | Only a person can share a page; an agent cannot | P1 | M5 |
| S2 | A share is a public link to a frozen copy, with an expiry chosen at creation | P1 | M5 |
| S3 | Revoke a link at any time; see whether it has been opened | P1 | M5 |
| S4 | A running program can be shared only inside a sandbox | P2 | M5 |

### Devices

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| D1 | Pair a device by scanning a code shown on the host | P0 | M1 |
| D2 | Devices connect directly where the network allows and through a relay where it does not, with end-to-end encryption either way | P0 | M1 |
| D3 | See which devices are present; remove a device | P0 | M1 |
| D4 | Results open on any paired device, wherever the host is | P0 | M1 |
| D5 | Pair by typing a short code where there is no camera | P1 | M5 |
| D6 | Use a relay you run yourself | P1 | M6 |
| D7 | A device can offer its camera, photos or location to a session when asked | P2 | later |

### Hosts and agents

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| H1 | The host runs in the background and keeps working when the app window is closed | P0 | M1 |
| H2 | The host stays awake while a session is running | P0 | M2 |
| H3 | Installed agents are found automatically; choose a default | P0 | M1 |
| H4 | Claude Code, Codex and Gemini CLI work out of the box; any ACP agent can be added | P0 | M1 |
| H5 | macOS hosts first; Linux and Windows hosts | P0 / P1 | M1 / M5 |
| H6 | A headless host on a server, set up from its command line | P1 | M6 |
| H7 | One device can be paired with several hosts and shows their sessions together | P1 | M5 |
| H8 | An interrupted session resumes after the host restarts, where the agent supports it | P1 | M3 |

### Across hosts

One session is what the person sees. Underneath, each agent stays on one host,
with its own files.

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| X1 | Hosts can be paired with each other, as devices are with hosts | P1 | M5 |
| X2 | Each host tells its paired hosts its name, its operating system and its projects, so "the Windows" finds one | P1 | M5 |
| X3 | Reach: an agent can run a command in another host's terminal. It shows in the same session, marked with the host | P1 | M5 |
| X4 | Hand off: an agent can start a child session, on its own host or another, with a brief, and gets its result back | P1 | M5 |
| X5 | A child session shows under its parent with the host it runs on. Stopping the parent stops its children | P1 | M5 |
| X6 | The first time a project's sessions reach another host, a person approves it. The rule is kept per project and host, and is listed where it can be removed | P0 | M5 |
| X7 | Code reaches another host as a Git branch that host fetches. Hosts never share a file system | P1 | M5 |
| X8 | When two hosts fit a request, or none does, the agent asks | P1 | M5 |

### Settings and notifications

| ID | Requirement | P | M |
| --- | --- | --- | --- |
| N1 | Light and dark, following the system | P0 | M0 |
| N2 | Notify through ntfy or Bark when a session needs you or finishes | P0 | M3 |
| N3 | The app updates itself from signed releases | P1 | M6 |
| N4 | English first; Simplified Chinese and Japanese | P2 | M6 |
| N5 | Settings: light, dark or the system's; the computer's name; which agent takes the turns, among those installed or a command of one's own, and the agent's own choices, such as its model; the devices and computers paired; how the host is reached away from home. A host's settings are changed on its own screen and read on any device, but for the agent's own choices, which any device paired with it changes too, as it could already for each session it starts. The Agent page is about the computer the Line is on, and another computer is chosen there | P0 | M1 |

## 10. Security and privacy

- **Nothing leaves the host by default.** No telemetry, no cloud state, no
  sign-in.
- **Projects stay yours.** Gannet never copies a project off the host, and
  never commits or pushes unless a person asked in words.
- **A session sees only its projects.** Where the agent supports it, a session is
  confined to the folders it was given.
- **Commands run where you can see them.** By default an agent's commands
  run in a terminal the host owns, not in the agent's own shell. The agent's
  sandbox does not cover them there, so Gannet limits what they can write
  (T7). A project can keep the agent's own shell and its sandbox (T10).
- **Devices are trusted one at a time.** Pairing needs physical sight of the
  host's screen. A removed device can no longer connect.
- **The link between devices is end-to-end encrypted**, including when it
  passes through a relay.
- **Results are private by default.** A result page answers only its own
  devices. One page cannot read another's data, and a web page in a browser
  on the host cannot reach one.
- **Sharing is always a human act**, with an expiry, and can be revoked.
- **Gannet changes itself only with consent.** A surface is added by a
  person's approval, signed by the host, limited to what was granted, and
  listed where it can be removed. An agent cannot sign one or widen its grant.
  Gannet can always start without them.
- **Secrets stay in the system keychain** and are never passed on a command
  line.
- **Requests never bypass the agent's own rules.** Gannet shows the agent's
  choices as they are and never widens one. For commands in its own terminal
  it leaves out a choice that would cover every command, and can remember a
  narrower one for you (R6, R7).

## 11. Non-goals

- Replacing the agent. Gannet drives agents; it is not one.
- Replacing your editor or your Git client. Gannet has neither.
- Recreating T3 Code, Conductor or any other agent IDE in a different skin.
- Hosting pages for the long term. A kept page stays on your host.
- Teams and shared hosts. A host has one owner.

## 12. Success measures

Gannet collects nothing, so these are checked in our own daily use and in what
users report.

- First session running in an existing repository within two minutes of first
  launch.
- A change across several repositories made with one request and reviewed in
  one place.
- A request answered from a phone within ten seconds of its notification.
- Most sessions finished without opening the terminal.
- A week of use that included at least one task that was not code.
- A returning device shows the current state within two seconds.

## 13. Open questions

1. **Several projects, one agent session.** Agents differ in how they accept
   more than one folder. What is the fallback where an agent takes only one?
2. **Two sessions in one repository.** A second checkout keeps them apart
   (P7). How and when do its changes come back to the main working tree?
3. **Review outside Git.** How Changes and undo work in a plain folder: a
   snapshot before each turn, and how large a folder that can cover.
4. **Choosing projects by voice.** The chip works with a pointer. What is the
   spoken equivalent?
5. **Many projects.** How the picker and the list behave with fifty.
6. **Pages.** Lifespan length, where a kept page's data lives, and whether a
   page may start work with nobody watching.
7. **What a surface may call.** The interface Gannet offers its own surfaces
   is a public contract: too small and nothing useful can be grown, too large
   and the limits mean little.
8. **App stores.** Phones run surfaces as interpreted code delivered after
   install. Sideloaded and self-built apps are free to; store rules need
   checking before a store release.
9. **Borrowing from Noop.** Its tiers of risk, dated changelog with evidence,
   and revert by id fit Gannet's growth. Is learning how you decide in scope,
   or is that Noop's job?
10. **What is left of the terminal.** Spike S6 settled that commands run in
    Gannet's terminal by default, with the agent's own shell as a setting.
    Spike S7 settled the write limit on macOS. Still open: a fresh shell for
    each command (the first version) or one that lasts for the session; the
    limit on Linux; whether tool caches are shared or kept per session; and
    whether Codex, which loses its file editing and reviews every call,
    should default to its own shell. A long session on a real repository,
    with the limit on, will tell.
11. **The name.** It was chosen for throwaway apps, which are now one feature.
12. **Across hosts.** Whether it should come before M5, since it is part of
    why Gannet is worth building; how a branch reaches the other host
    without Gannet pushing to a remote unasked (P8); and how deep a tree of
    child sessions may go.
13. **What an agent can show.** Raised on 2026-11-28, on seeing a real agent's
    answer in a session as Markdown with a table. A session's answer should be
    whatever its agent can show, not only text: a chart, a form, a card a
    person can act on, as ChatGPT and Codex show them. Open: what the kinds
    are; which are drawn natively and which are a small page in the session
    itself; how each agent hands one over (ACP content, the tool server, the
    protocols for agent-made interfaces); what such a thing may do and
    read; and how it travels to a phone. The
    design pass of 2026-11-28 proposes four kinds (table, chart, choice,
    page card) and draws them in the prototype; spike S8 in the plan decides
    how each agent hands them over.
14. **Opening a result elsewhere.** Raised on 2026-11-28, on seeing Changes
    open in Gannet's own frame: should how a result opens be a setting,
    "like via Web browser, VSCode, Zed"? Settled the same day as V7 and
    built: the frame stays what a result opens in first, and from it the
    result opens in the browser or an editor found on the host, the last
    choice remembered. Still open: whether a result should be able to skip
    the frame and open straight in the chosen place; naming an editor
    Gannet does not know; and what the control is on a device that is not
    the host's own screen.

## 14. Release slices

| | Slice | Journeys it completes |
| --- | --- | --- |
| **M0** | Scaffold and design system | none |
| **M1** | Two devices, one agent, existing projects, requests, Changes | J1, J2, J4 while the app is open, J6 for one project, J10 |
| **M2** | Several projects in one session, several sessions at once, the terminal on Gannet's shell tool with its write limit, undo | J3, J5, J6 |
| **M3** | Growing: surfaces on every device; notifications; a second checkout | J4, J9 |
| **M4** | Not only code: plain folders, files, pages, recipes | J7, J8 without sharing |
| **M5** | Share, the sandbox for running pages, more hosts, full terminal fidelity | J8 |
| **M6** | Open-source release | all, for other people |
