# Projects

Draft 1, 2026-11-28.

A project is a folder that already exists on the host. Mayfly works in it
where it is. A Work runs in none, one or several projects, and several Works
run at once. This file says how folders are registered, how one agent gets
several of them, how Works are kept apart, and how Mayfly knows what a turn
changed and can undo it, in repositories and in plain folders.

Related: [architecture.md](architecture.md), [agent-adapter.md](agent-adapter.md),
[results.md](results.md), [threat-model.md](threat-model.md).

## What Mayfly does to a project

The whole list, so there is no doubt:

| Mayfly does | Mayfly does not |
| --- | --- |
| Remember the folder's path | Copy, move or rename it (P1) |
| Let an agent read and change files in it | Stage, commit, branch, merge, rebase or push, unless a person asks in words (P8, V6) |
| Write snapshot objects under `refs/mayfly/` in a repository | Touch any branch, `HEAD`, the index or the stash |
| Add a separate checkout for a second Work (P7) | Change the main checkout to make room |
| Keep its own records under `~/.mayfly/` | Leave files of its own inside the folder |

When a person asks for a commit, a branch or a pull request, the agent does
it with its own tools, as it would in a terminal. Mayfly adds no button for
any of them (V6).

## Registering

- **Adding** (P1): the person picks a folder, or ticks one Mayfly suggested.
  The daemon stores the path, a name (the folder's name, changeable), and
  whether it is a Git repository.
- **Suggesting** (P2): the daemon looks for repositories under folders the
  person points it at, a few levels deep, and for folders the installed
  agents have worked in before. Suggestions are only shown. Nothing is added
  without a tick.
- **Removing** (P9): deletes Mayfly's record, its snapshot refs in that
  repository, and any separate checkouts it made there. The folder is
  otherwise untouched.
- **Settings** (P10): per project, the default agent, how much it asks, and
  where its commands run: Mayfly's terminal (the default) or the agent's own
  shell, and any more folders its commands may write
  ([agent-adapter.md](agent-adapter.md)).
- **A moved or missing folder**: the project is shown as missing, with a way
  to point at its new place. Works that ran there keep their history.

## One Work, several projects

A Work names its projects when it starts (L3, P3, P11). All of them go to
one agent session, so the agent can read across them and change them
together.

| The agent | Mayfly gives it |
| --- | --- |
| Takes several folders | Each project's folder, the first as the working directory |
| Takes one folder | A folder made for the Work, `~/.mayfly/works/<work>/`, holding one link per project, named after it. The agent works in that folder |

The fallback is plain and has costs: tools that refuse to follow links see
less, and paths in the agent's messages run through the Work's folder.
Mayfly rewrites those paths when it shows them. Which agents need the
fallback is for spike S2.

The agent is told, in the text Mayfly adds to its system prompt, which
folders it has and that it should stay inside them. Where the agent can
confine itself to given folders, the adapter asks it to (PRD, security).

## Several Works at once

Works in different projects do not meet (P6). Two Works in the same
repository would write over each other, so the second gets its own checkout
(P7, M3).

- When a Work starts in a repository where another Work is running, the
  daemon adds a Git worktree at `~/.mayfly/checkouts/<project>/<work>/`,
  detached at the current commit. No branch is created.
- The agent of the second Work runs there. Its Changes page compares that
  checkout with its own starting point.
- Uncommitted changes in the main checkout are not carried over. The Work
  says so in its first step.
- When the Work ends, its changes stay in its checkout. The person brings
  them over from the Changes page ("Apply to the project folder"), which
  applies them as a patch and reports any file that no longer matches.
- Checkouts of finished Works are removed when the Work leaves the list, or
  when the person lets it go.

How applying should behave when it conflicts, and whether it should ever be
automatic, is PRD open question 2. The first version never applies on its
own.

A plain folder has no worktrees. A second Work in the same plain folder is
told to wait, and the person may start it anyway.

## What a turn changed

Before each turn, for each project of the Work, the daemon records the
state of the files. After the turn it compares. That comparison is the
Changes result ([results.md](results.md)) and the basis of undo.

### In a repository

The record is a snapshot commit under a hidden ref:

```
refs/mayfly/turns/<work>/<turn>/before
refs/mayfly/turns/<work>/<turn>/after
```

`<turn>` counts the Work's turns from 1 and outlasts any one agent's process.

- It is made with an index file of Mayfly's own, in `~/.mayfly/tmp`, so the
  repository's index and `HEAD` are not written. The index starts as a copy
  of the repository's, which tells git which files it already knows, so only
  files changed since are read; where the copy cannot be used, every file is
  read instead.
- It holds the working tree as it is: tracked files with their uncommitted
  changes, and untracked files that are not ignored.
- It is on no branch, shows in no ordinary log, and is not pushed, because
  nothing under `refs/mayfly/` is in a default push. A listing of every ref
  there is (`git log --all`, a mirror push) does show it.
- It is a commit of nobody's: its author is "Mayfly", not the person.
- The turn's "before" is taken when the person has spoken and before the
  agent hears, and its "after" when the agent says the turn is over, one
  turn at a time. So what the person had changed before a turn is not the
  turn's, and what they change between turns is nobody's.
- Refs of a Work are deleted when the Work leaves the list. Git's own
  clean-up then drops the objects.

This is T3 Code's checkpoint idea, kept small. One note on wording: these
are commit objects, though on no branch. P8 says Mayfly leaves commits
alone, by which it means the project's history. That should be said
precisely in the PRD.

### In a plain folder

The same mechanism with the repository kept elsewhere (V4, M4): a Git
directory of Mayfly's own at `~/.mayfly/shadow/<project>.git` whose work
tree is the folder. Nothing is written into the folder.

Limits, to be set at M4 (PRD open question 3): files over a size are left
out of snapshots and listed as "not tracked"; a folder over a total size is
tracked by name and time only, and its Changes page says so.

### With no folder

A Work with no project gets a folder of its own, `~/.mayfly/scratch/<work>/`
(P5, M4). It is tracked like a plain folder and removed with the Work.

## Undo

Undo puts every project of a Work back to the state before a turn (V3, M2).

1. For each project, list the files the turn changed: snapshot before
   against snapshot after.
2. Check that each of those files still matches the "after" snapshot. If a
   file was changed again since, by the person or by another Work, stop and
   show which. Nothing has been touched yet.
3. Restore changed and deleted files from the "before" snapshot, and remove
   files the turn added.
4. Record the undo as an item on the Work.

Undo works across projects as one action: all are checked first, then all
are restored. It does not undo effects outside the files: a package
installed globally, a message sent, a database migrated. The Changes page
says "files" for that reason.

Undo does not touch the agent's memory of the conversation. If the Work
continues, the agent is told that its last turn's changes were undone.

## Paths and names

- A project's name is unique on a host. Two folders named `web` get
  `web` and `web (clients)` by their parent folder, changeable.
- Items and results store project ids, not paths, so a renamed or moved
  project keeps its history.
- A Work shows its project names under its title, in the order chosen
  (P11). DESIGN.md has the open question of how ten names fit.

## Mayfly's own project

One project exists on every host from the start: `~/.mayfly/self/`, a
repository of Mayfly's own surfaces and recipes (G1). A Work there is how
Mayfly changes itself. It is an ordinary project in every way above, with
one difference: the daemon commits in it, because its history is the record
of what Mayfly has grown ([growing.md](growing.md)).

## Open, and what decides it

| Question | Decided by |
| --- | --- |
| Which agents take several folders; how well the folder of links works | S2 |
| Bringing a separate checkout's changes back (PRD open question 2) | M3 |
| Size limits for plain folders (PRD open question 3) | M4 |
| Fifty projects: suggestions, search, groups (PRD open question 5) | M2, with the picker |
| Limiting what commands in Mayfly's terminal can write | Settled on macOS by S7; built at M2 |
| Confining an agent's own tools to its folders where the agent cannot do it itself | M5, with the sandbox |
