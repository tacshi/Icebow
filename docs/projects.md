# Projects

Draft 1, 2026-11-28.

A project is a folder that already exists on the host. Tern works in it
where it is. A session runs in none, one or several projects, and several sessions
run at once. This file says how folders are registered, how one agent gets
several of them, how sessions are kept apart, and how Tern knows what a turn
changed and can undo it, in repositories and in plain folders.

Related: [architecture.md](architecture.md), [agent-adapter.md](agent-adapter.md),
[results.md](results.md), [threat-model.md](threat-model.md).

## What Tern does to a project

The whole list, so there is no doubt:

| Tern does | Tern does not |
| --- | --- |
| Remember the folder's path | Copy, move or rename it (P1) |
| Let an agent read and change files in it | Stage, commit, branch, merge, rebase or push, unless a person asks in words (P8, V6) |
| Write snapshot objects under `refs/tern/` in a repository | Touch any branch, `HEAD`, the index or the stash |
| Add a separate checkout for a second session (P7) | Change the main checkout to make room |
| Keep its own records under `~/.tern/` | Leave files of its own inside the folder |

When a person asks for a commit, a branch or a pull request, the agent does
it with its own tools, as it would in a terminal. Tern adds no button for
any of them (V6).

## Registering

- **Adding** (P1): the person picks a folder, or ticks one Tern suggested.
  The daemon stores the path, a name (the folder's name, changeable), and
  whether it is a Git repository. On the host's own screen the folder is
  picked with the system's own picker. A device elsewhere, a phone above
  all, has no picker for another computer's files: the host lists its
  folders to it (`folders.list`, [protocol.md](protocol.md)), from places to
  begin (home, the folders in it where code is often kept, the folders the
  projects are in, each disk on Windows) down through any folder the host
  can read, and the device adds the one chosen. A folder the host's system
  will not let it read says so; on a Mac, one its owner has not yet let Tern
  into (Documents, Desktop, Downloads, a disk plugged in) asks them on the
  Mac's own screen, and the device is told to answer it there.
- **Named by an agent**: an agent that starts a session in folders by their
  paths ([across-hosts.md](across-hosts.md), "Errands") makes each a project
  if it is not one, once the person has said it may.
- **Paths** are kept as the host's system writes them, links followed: on
  Windows that is `C:\src\web`, not the `\\?\C:\src\web` that finding where a
  folder really is gives there. Home is `HOME`, or on Windows `USERPROFILE`.
- **Suggesting** (P2): the daemon looks for repositories under folders the
  person points it at, a few levels deep, and for folders the installed
  agents have worked in before. Suggestions are only shown. Nothing is added
  without a tick.
- **Removing** (P9): deletes Tern's record, its snapshot refs in that
  repository, and any separate checkouts it made there. The folder is
  otherwise untouched.
- **Settings** (P10): per project, the default agent, how much it asks, and
  where its commands run: Tern's terminal (the default) or the agent's own
  shell, and any more folders its commands may write
  ([agent-adapter.md](agent-adapter.md)).
- **A moved or missing folder**: the project is shown as missing, with a way
  to point at its new place. Sessions that ran there keep their history.

## One session, several projects

A session names its projects when it starts (L3, P3, P11). All of them go to
one agent session, so the agent can read across them and change them
together.

| The agent | Tern gives it |
| --- | --- |
| Takes several folders | Each project's folder, the first as the working directory |
| Takes one folder | A folder made for the session, `~/.tern/sessions/<session>/`, holding one link per project, named after it. The agent works in that folder |

The fallback is plain and has costs: tools that refuse to follow links see
less, and paths in the agent's messages run through the session's folder.
Tern rewrites those paths when it shows them. Which agents need the
fallback is for spike S2.

The agent is told, in the text Tern adds to its system prompt, which
folders it has and that it should stay inside them. Where the agent can
confine itself to given folders, the adapter asks it to (PRD, security).

## Several sessions at once

Sessions in different projects do not meet (P6). Two sessions in the same
repository would write over each other, so the second gets its own checkout
(P7, M3).

- When a session starts in a repository where another session is running, the
  daemon adds a Git worktree at `~/.tern/checkouts/<project>/<session>/`,
  detached at the current commit. No branch is created.
- The agent of the second session runs there. Its Changes page compares that
  checkout with its own starting point.
- Uncommitted changes in the main checkout are not carried over. The session
  says so in its first step.
- When the session ends, its changes stay in its checkout. The person brings
  them over from the Changes page ("Apply to the project folder"), which
  applies them as a patch and reports any file that no longer matches.
- Checkouts of finished sessions are removed when the session leaves the list, or
  when the person lets it go.

How applying should behave when it conflicts, and whether it should ever be
automatic, is PRD open question 2. The first version never applies on its
own.

A plain folder has no worktrees. A second session in the same plain folder is
told to wait, and the person may start it anyway.

## What a turn changed

Before each turn, for each project of the session, the daemon records the
state of the files. After the turn it compares. That comparison is the
Changes result ([results.md](results.md)) and the basis of undo.

### In a repository

The record is a snapshot commit under a hidden ref:

```
refs/tern/turns/<work>/<turn>/before
refs/tern/turns/<work>/<turn>/after
```

`<turn>` counts the session's turns from 1 and outlasts any one agent's process.

- It is made with an index file of Tern's own, in `~/.tern/tmp`, so the
  repository's index and `HEAD` are not written. The index starts as a copy
  of the repository's, which tells git which files it already knows, so only
  files changed since are read; where the copy cannot be used, every file is
  read instead.
- It holds the working tree as it is: tracked files with their uncommitted
  changes, and untracked files that are not ignored.
- It is on no branch, shows in no ordinary log, and is not pushed, because
  nothing under `refs/tern/` is in a default push. A listing of every ref
  there is (`git log --all`, a mirror push) does show it.
- It is a commit of nobody's: its author is "Tern", not the person.
- The turn's "before" is taken when the person has spoken and before the
  agent hears, and its "after" when the agent says the turn is over, one
  turn at a time. So what the person had changed before a turn is not the
  turn's, and what they change between turns is nobody's.
- Refs of a session are deleted when the session leaves the list. Git's own
  clean-up then drops the objects.

This is T3 Code's checkpoint idea, kept small. One note on wording: these
are commit objects, though on no branch. P8 says Tern leaves commits
alone, by which it means the project's history. That should be said
precisely in the PRD.

### In a plain folder

The same mechanism with the repository kept elsewhere (V4, M4): a Git
directory of Tern's own at `~/.tern/shadow/<project>.git` whose work
tree is the folder. Nothing is written into the folder.

Limits, to be set at M4 (PRD open question 3): files over a size are left
out of snapshots and listed as "not tracked"; a folder over a total size is
tracked by name and time only, and its Changes page says so.

### With no folder

A session with no project gets a folder of its own, `~/.tern/scratch/<session>/`
(P5, M4). It is tracked like a plain folder and removed with the session.

## Undo

Undo puts every project of a session back to the state before a turn (V3, M2).

1. For each project, list the files the turn changed: snapshot before
   against snapshot after.
2. Check that each of those files still matches the "after" snapshot. If a
   file was changed again since, by the person or by another session, stop and
   show which. Nothing has been touched yet.
3. Restore changed and deleted files from the "before" snapshot, and remove
   files the turn added.
4. Record the undo as an item on the session.

Undo works across projects as one action: all are checked first, then all
are restored. It does not undo effects outside the files: a package
installed globally, a message sent, a database migrated. The Changes page
says "files" for that reason.

Undo does not touch the agent's memory of the conversation. If the session
continues, the agent is told that its last turn's changes were undone.

## Paths and names

- A project's name is unique on a host. Two folders named `web` get
  `web` and `web (clients)` by their parent folder, changeable.
- Items and results store project ids, not paths, so a renamed or moved
  project keeps its history.
- A session shows its project names under its title, in the order chosen
  (P11). DESIGN.md has the open question of how ten names fit.

## Tern's own project

One project exists on every host from the start: `~/.tern/self/`, a
repository of Tern's own surfaces and recipes (G1). A session there is how
Tern changes itself. It is an ordinary project in every way above, with
one difference: the daemon commits in it, because its history is the record
of what Tern has grown ([growing.md](growing.md)).

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| Which agents take several folders; how well the folder of links works | S2 |
| Bringing a separate checkout's changes back (PRD open question 2) | M3 |
| Size limits for plain folders (PRD open question 3) | M4 |
| Fifty projects: suggestions, search, groups (PRD open question 5) | M2, with the picker |
| Limiting what commands in Tern's terminal can write | Settled on macOS by S7; built at M2 |
| Confining an agent's own tools to its folders where the agent cannot do it itself | M5, with the sandbox |
