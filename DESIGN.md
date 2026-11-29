# Tern design

Draft 3, 2026-11-28. Taken from the interactive prototype in
`prototype/index.html`. It becomes the source of truth once the NSH app
exists; until then the prototype and this file must agree.

## Structure

An inbox of sessions, one line, three surfaces. A phone and a narrow window
show one column. A wide window (820pt and up) shows two panes: the inbox, and
the open session beside it. This was decided in the design pass of 2026-11-28;
before it the rule was one column everywhere.

- **Top bar.** On a computer it is the window's own title bar, not a row
  under one: the window's buttons, then the host; in the middle the title of
  the open session, which is the session the Line continues ("Tern" when none is
  open); at the end a plus that closes the open session so the next thing said
  starts a new one, the Projects button with a count, and the presence
  cluster (one glyph per device, the one in your hand tinted). Everything at
  the bar's end is one height, 28pt on a computer and 34pt on a phone, and a
  rounded rectangle: the cluster is not a pill. On a phone the same bar is
  the screen's top row, without the title. On a phone, in one column, while a
  session is open, a back arrow stands at the bar's start: the way back to the list.
  There the list and the open session are the system's own pages, so its own
  way back works too: on a phone, a swipe from the screen's left edge.
  A device that has not paired has no plus: it has no session to start.
  As built (2026-11-29) the bar's end holds the plus (and in one column
  Settings), and every button with no words on it says what it is for while
  the pointer rests on it. The bar's start names the computer the Line
  speaks to, with its dot and a chevron, and a few words when it cannot be
  heard ("ROCKYPC  Out of reach"): the `ComputerPicker`. Where there are two
  panes, Settings stands at the bottom left, at the foot of the list at the
  side, and where that list is folded away or not there yet (a device not
  yet paired) at the same place in the window, so that it never moves.
  **Back and forward.** On a computer two chevrons stand at the bar's start,
  after the list's toggle, as a browser's do: back and forward through what
  was open, a session or none, however it came to be open (its row, a session
  just started, a notification, the plus). Somewhere new after going back
  forgets what was ahead, and a session no longer there is passed over. Each
  is dimmed while there is nowhere to go. Back first closes what lies over the
  sessions with a way back of its own (Settings, a result, its files), and
  forward waits until nothing does. Their keys are a browser's: Command and a
  bracket on a Mac, and elsewhere Control and a bracket or Alt and an arrow.
  A mouse's own back and forward buttons do the same anywhere over the window.
  In one column on a computer Escape leaves the open session for the list,
  closing what lies over it first, unless a field is being typed in or a
  popover is open; where the list stands beside the session it does nothing.
  In one column they are the way back to the list, and there is no other arrow.
  **One list for every computer.** A device that sees several computers has
  their sessions in one inbox, newest activity first, and each session says which
  computer it is on before its folders ("The studio PC · tide-tables"), in
  its row and when it is open. A device that sees one says nothing of which.
  One session is open at a time. The Line speaks to one computer: the open
  session's, or with none open the one the next session will run on. The
  bar names it, and choosing another there moves the Line to it: a session
  open is left, for a new one there. The where chip then offers that
  computer's folders. What is typed stays when another computer is chosen.
  **One pairing, every computer.** A device paired with one of a person's
  computers comes to see the others that one is paired with, with no code
  of theirs: that computer vouches for it there, and the device says "This
  device now sees ROCKYPC too." A device removed on the computer that vouched
  for it is let go by the others too; one removed on another computer by
  its owner stays removed there, until it is paired there with a code.
  **What goes with what is said.** A paper clip beside Send opens the
  system's file chooser; files let go over the Line are taken too, and the
  Line shows its focus ring while they are held over it. Pasted into the
  Line, files are taken as well: files copied in a file manager are attached
  where they are, and their names are not typed; a screenshot or a copied
  picture becomes a file of its own, "Pasted image.png" ("Pasted image
  2.png" beside another), kept on the device until it is taken off, or for a
  day; the host keeps its own copy of what is sent. Copied words go in as
  words, and a picture that comes with them is left out: it is the copying
  app's picture of the words, as an office suite copies, unless the words are
  only the picture's address. What is too large to paste (over 64 MB) says
  so, and that the paper clip attaches it.
  Each thing that goes along is a tile over what is typed, on the Line's own
  edge where its chips stand: a picture shows itself, cut to a square, and a
  file, a folder or a session is a card with its glyph on a small square,
  its name, and under it what it is ("PNG · 6.0 KB", "Folder", "Session",
  and which computer where a device sees several). A picture that cannot be
  read is a file's card. A round cross at each tile's top corner takes it off.
  Typing "@" and a few letters lists, over what is typed, the other
  sessions of the computer the Line speaks to whose request has those letters
  ("Point at another session"); pressing one, or Return for the first, takes
  the "@" out of the sentence and adds the session as a tile with an "@" glyph.
  The open session is never offered. Where a device sees several computers the
  sessions of all of them are offered, each saying which it is on, and one of
  another computer is carried to the agent by the device. Sent, the session says "Attached …" and
  "Pointed at …" as steps. To a computer elsewhere the files are sent
  first, and the Line waits ("Sending the file…").
  **What an agent says on its way** stands among its steps, where it said
  it: its own words at 13pt in the page's ink, Markdown shown as such, with
  no dot, between the quiet dotted lines of what it did. Its last message
  still leads the session, in full. What it is thinking shows by the names it
  gives its thoughts, as Codex does ("Checking required guidance"), each a
  step of its own; its thoughts themselves stay its own.
  **The agent's own settings**, in Settings under Agent: what the agent
  lets its owner choose, by its own names (Model, Effort, Mode), a row each
  with the agent's sentence about it and a chooser at its end. The chooser
  says what is chosen, or with nothing chosen what the agent has, and lists
  the agent's choices behind it with a tick on that one. Before the agent has taken a turn the
  group says they will show once it has. On a device elsewhere they are
  read, not chosen.
  **A session's own settings.** Where the agent offers anything to choose, a
  sliders button stands before the paper clip on the Line. Behind it, "For
  this session" (or "For the next session") lists each of the agent's options with
  what it is at; pressing one shows what it can be set to, the first being
  "As in Settings", and choosing goes back to the list. The button turns
  teal while the session has a choice of its own. Settings keeps the choice for
  every session; this is for one. The options are those of the session's own
  agent, or with none open those of the agent chosen for the next session.
  **Which agent.** Where the computer the Line speaks to has more than one
  agent installed, an agent chip stands after the where chip: the agent the
  next session goes to, the one Settings has until another is chosen. A
  session keeps the agent it began with, so with one open there is no chip:
  its line under the title names its agent. In the phone form the chip is the
  agent's logo alone, so that where the session runs stays whole beside it.
  **Work passed between sessions.** An agent may start a session or say
  something to one, on this computer or another, once the person allows it
  on a request card ("Start a session on this computer in web and api with
  Codex to do this?", "Pass this to “Fix the tax totals” on The studio
  PC?"; Yes, "Yes, always", No). The session it starts says who asked as its
  first step; what it says to a session stands over its words in that
  session in quiet ink: "From the agent of “…” on The Mac".
  **What was attached** is a tag on the session's line with a paper clip, beside
  Changes and Files: the file's name, or "2 attached". It opens the same
  frame as Files, named "Attached", where each file is a row to save and a
  picture is shown under its name, whole, no taller than 320pt, on any device
  that sees the session. A folder that was attached where it is has a row with
  a folder glyph and where it is, and nothing to save.
  **The bar's end** reads plus, and in one column Settings: what starts
  something leads. **The list at the side** of a wide window is there as soon as there
  is a host to say something to, with sessions or without, so the first session
  moves nothing; only a screen with no host to hear has none.
  **An agent asks another computer** through a request on its session, as it
  asks anything: "Ask The studio PC to do this?", what it would say there in
  full, where the session runs ("On this computer, in tide-tables"), and Ask,
  "Ask, always" and Don't ask, with what "always" stands for written under
  them. What comes of it are steps of that session in Tern's words, and the
  other computer's own session in the list. In Settings, under Devices, a
  computer that is asked without asking says so under its row, with "Ask me
  first".
  The host is named: "This computer" on its own screen, and on any other
  device the name its machine's owner gave it, which it says as it greets
  a device and the device keeps ("Your host" until it has heard).
- **Sessions, as an inbox.** The home surface, across every project, grouped
  by what a session asks of you, newest activity first inside a group:
  *Needs you* (sulphur, only while something waits), *Working* (always
  there, so "is anything running?" has an answer to read; it says "Nothing
  is running" when empty), *Done* (ended, and not yet looked at) and
  *Settled* (looked at and left; folded to one line with a count, and the
  open session shows through the fold), and last *Archived* (put away, folded
  the same way). The two folds stand at the bottom of the list, over its
  foot, apart from the groups above them; once those fill the list, the folds
  follow them down it. A session settles when a person has had it open after it
  ended and then leaves it, or when they settle it from its row's menu: a
  secondary click on a computer, a held finger on a phone, which offers
  "Settle" and "Archive" for a session that is done, "Archive" for one that is
  settled, and "Bring back" for one put away. Each session is a status glyph, the
  request as its title, the projects it runs in, and one status sentence:
  a row, the same row in every form, pressed anywhere on it and never
  opening in place. On a phone its type is a step larger (16pt title, 14pt
  sentence), for a thumb at arm's length.
- **The open session.** It has the room to itself, with no card around it. In
  two panes it fills the pane beside the inbox, and its row in the inbox is
  only marked. In one column it takes the inbox's place: pressing a row goes
  to the session, and the bar's back arrow returns to the list. Until
  2026-11-28 a session in one column opened in place, on a card; a list whose
  rows grow into cards stops being a list. Open, a session shows its latest turn: what the agent showed (below),
  its steps, its results, and a request if one waits; while it runs, the
  Line's send button is its Stop. With none open the pane says what the Line is for, and under
  that what there is to go back to: up to three projects, the one worked in
  last first, each a way to start in it (pressing one makes it where the
  next request runs and puts the cursor in the Line), and the four sessions
  that moved last, as the list's own rows. A host with neither says only
  the words.
- **What an agent shows.** Its words as Markdown, and cards among them. A
  card is one of: a table, a chart, a choice a person makes (its buttons are
  the agent's own; the choice is the host's, so every device shows it made
  and by which device), and a page the agent made, shown small in the session
  with Open to give it the Result frame. Tables, charts and choices are
  drawn natively. A page card is the agent's own interface, in the same
  isolation as any page. A card never makes its session wider: a table too wide
  for a phone scrolls inside its card.
- **Asking about a selection.** Text a session shows can be selected: its
  answer, a table's cell, a step. A selection grows a small ink button at
  its top, "Ask about this". Pressing it puts the selected words in the
  Line as a quote (a bar at its edge, two lines at most, a button to drop
  it) and the cursor after it; the Line then invites "Ask about this…".
  Sent, the question and the quote continue that session, whichever was open,
  and the open session shows them above the agent's answer. The agent is sent
  both. Nothing is asked about a button's label or a request's choices.
- **A prediction in the Line.** When the open session's agent has predicted
  what will be said next, the Line shows it as ghost text in the field itself, where the
  invitation would be: all of it while nothing is typed, the rest of it
  while what is typed begins it. Tab takes it, and a small keycap at the
  field's end says so; on a phone a "Use" button stands there. Anything
  else typed replaces it. It is never sent by itself, and it steps aside
  for a quote. This replaces the suggested request that stood as a button
  above the Line.
- **The list's toggle.** In two panes, a button after the window's buttons
  folds the inbox away and gives the open session the window, in the one
  column's measure. It is not shown where there is one column.
- **Surfaces.** Parts Tern made for this person. The first slot is above
  the sessions: a card in the same column with a dashed edge, its title, a "Made
  for you" tag and a remove button. A dashed edge always means "added, not
  shipped".
- **The Line.** Pinned to the bottom of sessions, present whenever the device
  has a host, heard just now or not. A composer:
  what you say on top, and under it a row with the where chip (on which
  computer, where there are several, and in which folders) and, where there
  is a choice, the agent chip at one end, and the terminal and send at the
  other. With nothing typed, send
  becomes Stop while the open session's turn is going, and otherwise talk
  on a phone; once something is typed it is send again, and what is sent
  waits for the turn. The same on a computer and a phone: on a phone that
  row is also where it says which project the open session is connected to.
  A device that has not paired has no Line: its screen is the pairing and
  nothing else.
- **The keyboard, on a phone.** It lifts the Line, which stands whole on
  it, both rows; the bar stays where it is and the body gives up the room.
  A tap on nothing, or a drag down in a list, lets the keyboard go; a tap
  on a row or a field does what it says.
- **Result frame.** Covers sessions and the Line. A thin bar (back, the result's
  glyph, its name and where it lives) and the result below it, full bleed. A
  page adds its lifespan ring and Keep, Share, Let go. On a phone it takes
  the whole screen: it lies over the app's bar too, so there is one bar and
  one way back, and nothing under it moves as it comes in. Its bar stands on the page's own ground with a line under
  it, so it runs up into the status bar without a seam. In a narrow window on a computer the window's bar stays, without
  its own back arrow while a result is open.
- **Terminal drawer.** Rises from the bottom over whatever is showing,
  including a result. It has two views, switched in its bar. *Agent* is the
  terminal a session's agent runs its commands in. Tern owns it, so each
  command shows as it runs, and when one waits or runs away a person can
  type into it or stop it alone with Ctrl-C. Otherwise its foot says what it
  is and carries Stop for the session. *Your shell* is a shell of your own on
  the host, in the session's folders, shared by every paired device. The bar
  always says where things stand: the session's state, or which device typed
  last. Opened from a session, the drawer shows that session's terminal. In a
  project set to the agent's own shell, *Agent* is a record and takes no
  typing, and says so.
- **Sheets.** Where to work (the where picker), Projects, Devices and
  Share. A centered card on a computer, a bottom sheet on a phone.
- **Settings.** Covers the sessions and the Line as a result does, from the
  gear in the bar or Command and comma. A thin bar (back, "Settings"), the
  sections by name (at the side in two panes, with a glyph each; a row
  across the top in one column, scrolling sideways if it must), and the
  section that is open, set to a 560pt measure. Nothing is on a card: a
  section is a heading, a sentence, and groups of rows under small names
  with a line above each group. The sections: *General* (the computer's
  name; where handed files are saved), *Appearance* (System, Light, Dark;
  and the app's icon, one of four, which the Dock shows while Tern is
  open, or a phone's home screen in a build that carries them),
  *Agent* (which agent takes the turns: Choose for me, each agent Tern
  knows by its logo and name with Installed or Not installed, or a command
  of one's own),
  *Permissions* (what the computer's system has to allow before an agent
  can use it: on a Mac Accessibility, Screen Recording and Full Disk Access,
  each with "Allowed" and a tick in teal, or "Allow…", which shows macOS's
  own question and opens System Settings where it is allowed, and under it
  what to turn on there; the host's own screen asks again every two seconds
  while the section is open, so a switch turned in System Settings shows at
  once; on Windows, the screen and the mouse and keyboard, allowed with
  nothing to press),
  *Devices* (the phones that see this computer, and "Add a device…", which
  shows a pairing code; the computers it is paired with, each one row though
  each sees the other, and "Add a computer…", which takes the other
  computer's eight digits or, from another network, its long code; how it is
  reached away from home) and *About*. A device whose hosts are all elsewhere has no
  General, reads Agent and Permissions without changing them, and has *Computers* in place of
  Devices. A host's settings are the host's: its own screen changes them.
- **Files a session hands over.** A chip on the open session's project line beside
  Changes (a file glyph and the file's name, or "3 files to save"). Opened,
  it covers the sessions in the Result frame: one sentence that says where
  Save puts a file, then a row a file (name, size) with Save at its end,
  which becomes "Saving…" and then "Show in folder" (Share on a phone), and
  "Save all" in the bar when there are several.
- **Banner and toast.** A request arriving on a phone drops in from the top
  and leaves on its own. A toast confirms an action above the Line and may
  carry Undo.

### What must not appear

Tern must not read as an agent IDE. No list of threads per project, no
transcript of messages and tool calls, no file tree, no editor, no diff
panel, no model picker in the main view. Review of changes is a page the
host serves, shown in the Result frame like any other result.

Two panes are allowed since the design pass of 2026-11-28, and the inbox is
taken from T3 Code on purpose: it is a good idea. What keeps the screen
Tern's is what the panes hold. The list is sessions across every project by
what they ask of you, not threads under a project. The pane is a session's
answer, steps and results, not a transcript with a diff beside it. If either
pane starts to hold the other thing, redraw it.

## Targets

Computer (macOS first, then Windows and Linux) and phone (iOS, Android), from
one layout. The column is at most 660pt wide and centers in a wider window.
Below 520pt the app is in its phone form: 40pt controls, 16pt input text,
sheets from the bottom, labels dropped from
the top bar's and the Result frame's buttons, a request card as wide as its
session, the drawer at 80% height with a row of terminal keys under your shell.

## Visual language

Ink on paper. A warm paper ground, near-black ink, and color only where it
means something: sulphur for what waits for you, teal for what is running,
red for what destroys. The one commit on a surface is ink, not a color, so a
glance at the screen finds the yellow thing first. Few outlines: regions are
told apart by fill and space, a hairline only where two fills would touch.
Shadow only on what floats or is open (the Line, the open session, sheets,
toasts, the banner). The terminal is dark in both themes.

This look replaced the first one (a sage ground, sulphur buttons, outlines
everywhere) on 2026-11-28, after it was judged against two others in the
prototype.

| Token | Light | Dark | Role |
| --- | --- | --- | --- |
| `background`, `foreground` | `#FAF9F6`, `#1B1B18` | `#141413`, `#ECEBE6` | Paper and ink |
| `card` | `#FFFFFF` | `#1D1D1B` | The open session, the Line, sheets, a result's glyph tile |
| `muted`, `muted-foreground` | `#F1EFEA`, `#6B6A63` | `#272725`, `#A3A29A` | Filled regions (a result tile, the where chip) and supporting text |
| `border` | `#E4E1D9` | `#31312E` | Hairlines and the edge of an outlined control |
| `primary` (+ `-hover`) | `#1B1B18`, `#35352F` | `#ECEBE6`, `#FFFFFF` | The one commit on a surface |
| `primary-foreground` | `#FFFFFF` | `#141413` | Text on `primary` |
| `attention` | `#EFC52E` | `#F2D45C` | Something waits for you: the waiting glyph, a kept page's ring, the request banner |
| `attention-wash` | `#FBF1CD` | `#3A3416` | The request card, a row to check |
| `attention-ink` | `#765800` | `#F2D45C` | Sulphur as text ("Needs you") |
| `live`, `live-wash` | `#0E7C6B`, `#DDF1EC` | `#5FD0C5`, `#153532` | Running: the spinner, the live step, a page's time left, this device, a ticked project |
| `success` | `#2F7D4F` | `#7CCB9A` | A finished session's check |
| `destructive` | `#B4281E` | `#FF8A80` | Let go, Deny, Revoke, Undo, a lifespan nearly out |
| `ring` | `#0E7C6B` | `#5FD0C5` | Keyboard focus |
| `scrim` | ink at 34% | black at 50% | Behind a sheet |
| `toast`, `toast-foreground`, `toast-action` | `#1B1B18`, `#FAF9F6`, `#EFC52E` | `#ECEBE6`, `#141413`, `#765800` | Toasts invert the page |
| `term`, `term-foreground`, `term-dim` | `#171715`, `#E6E5DF`, `#97968D` | `#0C0C0B`, same, same | The terminal |
| `term-agent`, `term-you`, `term-ok`, `term-bad` | `#6FD3C8`, `#F2D45C`, `#7CCB9A`, `#FF9A91` | same | The agent's commands, yours, passes, failures |
| `add-wash`, `del-wash` | `#DFF3E5`, `#FBE3E0` | `#17382A`, `#43201F` | Diff lines on the Changes page |

These are in `theme.json` under the same names. No color literal appears in
page or component code.

- **Color has jobs.** `primary` is never yellow and `attention` is never a
  button. If nothing on a screen waits for the person, nothing on it is
  yellow.
- **Radius:** four steps, and an inner radius is the outer one minus the gap
  between them, so nested corners stay concentric. `radius-sm` 7 for inset
  parts (a glyph's tile, a command). `radius` 10 for controls. `radius-lg`
  14 for containers (the open session, a result, a request, sheets).
  `radius-xl` 20 for the Line, whose 10pt inset meets its controls' 10. A
  full round is only for small marks one line high: pills, tags, toasts,
  status glyphs. Nothing two lines high, and no control, is a pill.
- **The mark:** a live dot held over the Line: a pill, and over its right
  half a dot, on a tile (`docs/brand/`). The app's icon is the mark in one
  of four colourings, the same by day and by night: *Ink* (a teal dot on
  ink, the one Tern is packaged with), *Sea* (sun on teal), *Sun* (teal on
  sulphur) and *Night* (sun on ink). They are `icon-*` in `theme.json`; the
  icon's sulphur is a picture's colour, not a sign that something waits.
  So is the terracotta of Claude's spark (see Icons).
- **Type:** Geist for the interface; Archivo for the wordmark,
  sheet titles and headings on first-party pages (22pt bold); JetBrains Mono
  for the terminal, commands and paths only. All three ship with the app
  (`assets/fonts/`), so every platform shows the same faces. 16pt semibold session titles, 14pt body, 13pt steps
  and button labels, 12pt metadata and project lines, 11pt captions. 15pt
  in the Line, 16pt there on a phone. Two weights in the interface: regular
  and semibold. Times and counts use tabular figures. Ligatures are off in
  the terminal and in diffs.
- **Spacing:** the 4pt scale. One page inset shared by the top bar, the
  sessions column and the Line: 16pt on every device (10pt in a narrow window
  crowded the Line against the window's corners). 14pt inside a session, a
  request and a result tile's end; 30pt from a session's glyph to everything
  under its title; 12pt between parts of a session; 8pt between results. A
  session's glyph and time sit on the first line of its title when the title
  wraps. What you type in the Line lines up with the where chip's label
  under it. A mark drawn around a shape stands clear of it: the pairing
  viewfinder's corners sit 14pt outside its pane and follow their own curve.
- **Density:** 34pt controls on a computer (30pt small), 40pt on a phone
  (34pt small); a request's choices are 40pt, and 44pt and full width on a
  phone. No control is thinner than 30pt; a result on a session's project line
  is not a control in a bar but a tag in a line of text, and is 22pt.
- **Icons:** Lucide outlines, 1.75 stroke, 14–18pt. A repository is a branch
  glyph, a plain folder a folder glyph. An agent Tern knows is its maker's
  logo wherever it is named, filled and drawn as its maker draws it: Claude
  Code is Claude's spark in its terracotta, Codex OpenAI's blossom in the
  ink of where it sits. Any other agent is the agent glyph. An icon-only button is a rounded
  square, never a circle.
- **Focus:** a 2pt `ring` outline, offset 2pt. The Line shows focus on its
  own edge with a soft halo. Inside the terminal the outline is `term-you`.

## The `ui` layer

`src/ui/` is the only place `nsh_base` controls are styled. Its files are the design's values and the controls and parts drawn from them; a piece that belongs to one part lives in that part's folder (`devices/qr.rs`, `line/picker.rs`). Built in M0, and
shown in every variant on the gallery screen (`make shots`): `button`,
`IconButton`, `Line`, `WhereChip`, `StatusGlyph`, `SessionRow`, `StepList`,
`RequestCard`, `ResultChip` with `LifeRing`, `Pill`, and the suggested
request (a quiet outlined button above the Line). The home screen (M1) added
`Frame`, `Feed`, `Notice`, `HostMark`, `CodeTile` and the plain `Toast`. The
rest arrive with the screens that need them. The whole set:

| Component | Variants and states |
| --- | --- |
| `button`, `IconButton` | Default (outlined), Primary (ink), Danger × Sm, Md, Lg; hover wash, pressed (0.97 / 0.94), disabled, on. Icon buttons are rounded squares |
| `Line` | A composer. Empty, typing, listening; send, talk, or Stop while a turn is going and nothing is typed; focus halo; no host (nothing sends, what is typed stays). A long request wraps and the Line grows with it, to five lines; Return sends and the Line keeps the focus. With nothing to put under what is typed, it is one row: the text, and send beside it at the foot |
| `Bar` | 44pt. The window's title bar on a computer: it drags the window, keeps clear of the window's buttons, and holds a lead (the host mark), a title in the middle of the window, and a trail of small 28pt icon buttons |
| `Frame`, `Feed` | A screen that fills its window: its bar, a body, the Line as its foot, and a toast floating over the foot. The feed is the body as one scrolling column |
| `Answer`, `Said` | What the agent said when a turn ended, in full, as Markdown shown natively (tables, code, lists), selectable. Above it, in semibold, what the person said to continue the session. An open session shows its latest turn: said, answer, steps |
| `Notice` | What the body says when there is nothing to list: a heading, a sentence, and at most one thing under them, all to one 320pt measure, so a field there is as wide as the words above it and has room at its sides on a phone. Nothing here yet (with three things a newcomer might say, as `Suggestion`s: pressed, one is in the Line to change or send, and nothing is sent for it); no host on this computer, which the app starts by itself, with nothing pressed and no terminal: "Starting Tern's host…" in the quiet words of a wait while it starts, and if it did not, "Tern's host did not start" with the reason and "Try again"; the host cannot be reached (with the reason). It scrolls if it must, so a tap beside a field in it lets the keyboard go |
| `Home`, `Listing`, `TileRow` | The pane with no session open: a notice's heading and sentence, and under them short lists, each under its name, set to one 440pt measure and read from its edge. "Projects" holds tile rows (repository or folder glyph on a tile, name, path on one line); "Recent" holds session rows. A tile row is the where picker's row too |
| `Stack`, `Stacked` | One column's body as the system's pages: the list under, the open session over it, neither with a header of its own. Going back is the system's (a swipe from the left edge on a phone) as well as the bar's |
| `HostMark` | A dot (teal while the computer is heard, grey while it is not), its name, and a few words when it cannot be heard. The dot sits in a session glyph's slot, so the name starts where session titles do |
| `ComputerPicker` | In the bar's start, once the device has a host: the `HostMark` of the computer the Line speaks to (the name it gives itself) and a chevron, pressed to open a list under it. Under "Computers", each computer the device sees: its dot on a tile's width, its name, "This computer" or why it cannot be heard under it, and a tick on the one chosen; choosing one moves the Line there and closes the list. Under them "Add a computer…", as in Settings, Devices; the list closes once the two are paired. On a host's own screen, under a rule, "Devices": its devices, as `Devices` lists them, with "Add a device…" |
| `CodeTile` | A command or a path on a small tile, selectable: in a request, in a notice |
| `WhereChip` | A button in the Line's lower row, as tall as its other controls (34pt; 40pt on a phone), 280pt at most: the folders chosen on the computer the bar names (none, one, "first +n"). With a session open, words in its place say where that one runs ("Runs in storefront") and nothing is pressed |
| `PlaceMark` | In the chip's place while a session is open, when where it runs is settled: a folder glyph and the same words in muted ink ("Runs on The studio PC, in storefront" to a screen reader), at the chip's height, with no fill and no chevron. Nothing about it looks pressable, because nothing happens |
| `WherePicker` | Opens from the where chip, upward, under "Where to work": a checklist of the projects of the computer the bar names (repository or folder glyph, name, path, a tick), a quiet button to forget one, and Add a folder. On the computer the folder is on, that is the system's own picker; on a phone or another computer, the `FolderBrowser` takes the checklist's place. It stays open while projects are ticked; none ticked is no folder. No projects yet says what a project is |
| `FolderBrowser` | In the picker's place, at its width: Back and the name of the folder it is in ("Choose a folder" among the places to begin from), then that folder's folders as tile rows (repository or folder glyph, name, "A project already" under one that is, a chevron), each opening, 320pt tall at most and scrolling. Back goes up a folder, from the top of a disk to the places, and from them to the checklist. Under them, in the folder it is in, "Add web", the one commit; added, the project is ticked and the checklist is back. "Looking…" while the computer is asked, "No folders in here.", or why the computer could not look, in its words |
| `AgentChip` | After the where chip, at its height and fill: the logo and name of the agent the next session goes to and a chevron, 280pt at most. In the phone form the logo and the chevron alone, "Agent: Codex" to a screen reader. Only where the computer has more than one agent installed, and no session is open |
| `AgentPicker` | Opens from the agent chip, upward, under "Which agent": each agent installed on the computer as a tile row (its logo, name, "As in Settings" or its version under it, a tick on the one chosen). Choosing one closes it; choosing the one Settings has is no choice of the session's own |
| `ProjectList` | Repository or folder glyph, name, path, how many sessions are running there; Add a folder |
| `SurfaceSlot` | Holds a grown surface: dashed edge, title, "Made for you", remove; `List` and `Row` for what surfaces show |
| `StatusGlyph` | Running (spinner), waiting (sulphur dot with halo), done (check), stopped (square) |
| `SessionRow` | Listed (a row pressed anywhere, one-line title and sentence, the open session's row marked; a step larger on a phone) and opened (the room to itself, whole); running, waiting, done, stopped; its project line: where it runs, then a dot and the logo and name of the agent that took its latest turn |
| `StepList` | Past steps muted; the live step in `foreground` with a teal dot |
| `RequestCard` | Title, command, where, the agent's own choices on one line, each a button with a short name. A choice for more than this once says how much it covers, which is a sentence and not a button: its button says "always" ("Yes, always" beside a plain "Yes", else "Always allow"), and the agent's words stand in full on a line under the choices. Nothing is cut with an ellipsis; a name that cannot be shortened takes the next line. For a command, "always" names how the command starts and never covers every command; stacked on a phone. It leads the open session, and the session's sentence steps aside for it. Outside the limit: the command, the agent's reason, what could not be written; Run once without the limit, No |
| `ResultChip` | One line, on the session's project line: that line says where, so the chip says only what ("5 files", a file's name, a page's name and time left; "2 files in storefront-web" when not every project changed). A glyph and those words: changes (plus-minus), file, page (a small lifespan ring). 22pt, a tag in a line of text, and 28pt on a phone for a finger; filled, a rounded rectangle, never a pill and never outlined. In two panes it is in the open session's pane and not in the list. It was a two-line tile on a row of its own, which said the projects twice and took a row to do it |
| `LifeRing` | A page's time left as an arc; kept (full, sulphur, pin); low (red) |
| `Devices`, `pairing` | On the host's own screen, in the bar's `ComputerPicker` and in Settings: the devices it trusts (name, "Here now" in teal or "Away"), each with a remove button, and "Add a device…". A device's name is a field that looks like its name until it is pointed at or typed in: the host's owner gives it the name they know it by, with Return, since a phone or a tablet can say only "iPhone" or "iPad". "Add a device…" becomes the pairing code: a sentence ("On the other device, type this code into Tern, or scan it. It works on this network, once, for five minutes."), the eight digits in two groups (`1234 5678`, 30pt semibold, tabular, selectable, read one digit at a time to a screen reader), the same as a `QrCode` 176pt across, centred, and under it "Copy a long code" and "New code" side by side, with "A long code pairs a computer on another network." under them. The code goes when a device pairs or its five minutes are up. On a device with no host, and in "Add a computer…": eight cells for the digits in two groups of four (nsh-base's `OtpInput`), which take digits only and bring up a phone's number pad, and Pair under them. The last digit typed pairs too. While a code is being tried, the button says "Pairing…" and waits. Where the build has a scanner, Scan stands beside Pair: it puts the `Viewfinder` in the cells' place, with "No code in view yet" and Cancel under it, until a pairing code is read. If the camera may not be used, or there is none, the cells are back with a sentence under them that says so. Where it has none, "Paste a long code" stands under Pair, and says so under it when the clipboard holds none. Nothing else is on that screen: no Line and no plus until the device has a host. A device its host lets go is back at this screen, with none of that host's sessions |
| `QrCode` | Text as a QR code for a camera: black on white whatever the theme, with the four-module quiet margin, on a tile with small corners. The least error correction, since a screen is clean and larger squares read from further. Named for whoever cannot see it. The pairing code's holds only `tern1:` and the digits, so its squares are few and large |
| `OpenIn` | At the end of a result's bar: one control in two parts at one height. "Open in Browser" opens where a person chose last; the chevron lists the other places with a tick on that one. Choosing opens there and becomes what the button says. With one place it is one part |
| `ResultFrame` | Bar and body; a page adds Keep, Share, Let go. Built for Changes: back, the result's glyph on a tile, its name, what of ("2 files · tide-tables"), and `OpenIn`; the body is a web view on the page the host serves, so the Changes page is HTML with the same tokens, in the system's light or dark. Until the page has loaded the web view is not drawn (it is a white sheet until then): the body is the app's ground, with "Opening…" in its middle once the wait is worth remarking. The page starts with the files: it has no heading and no sentence of its own, since the bar above it and the window's title already say what it is, how much, and what was asked |
| `TerminalDrawer` | Agent: running, gone quiet, waiting for you, finished, stopped, nothing yet; a line to type into the running command with `^C`, or a note with Stop; read-only when the project uses the agent's own shell. Your shell: shared by your devices, you typed last, another device typed last; key row on a phone |
| `Sheet` | Centered card or bottom sheet; scrim |
| `Segmented` | A few ways side by side on a muted track, the chosen one raised: light or dark. Later the share expiry choice |
| `Swatches`, `Mark` | One icon among a few, each drawn as it looks: the mark on its tile, 52pt, with a hairline at its edge so an ink icon keeps its shape on a dark page, its name under it, and a 2pt teal ring 3pt outside the one chosen, its corners following the icon's. Named "Sea, chosen" for whoever cannot see it |
| `SettingsFrame`, `Part` | Settings' cover: bar, sections by name (side list or top row), and the open section in a scrolling 560pt measure |
| `Setting`, `GroupOf`, `Note` | A row that names one thing to choose, with a sentence and its control at the row's end (under the words on a phone); a group of rows under a small name with a line above; a muted sentence where nothing is chosen |
| `Ways` | One way among several where each needs a sentence: a round mark filled for the chosen one, a name (after its logo, for an agent), a sentence, and a few words at the end ("Installed") that give way to the name. A way that cannot be chosen is shown dimmed |
| `Allowances` | What a computer's system allows a program, a row each: its name and a sentence, and at the row's end "Allowed" after a tick in teal, or its own button ("Allow…"), or "Not allowed" or "Not known" in muted words where there is nothing to press. While it is not allowed, how to allow it is a note under the row |
| `KeptField` | A line of text and a Save button that waits until what is typed differs; Return keeps it too |
| `Listed`, `RowButton` | A row that names something there is one of (a computer, a handed file): glyph on a tile, name, a line under it that turns teal when live, and a small button at its end |
| `AlongRow`, `AttachButton`, `OfferList` | Over what is typed in the Line, on its inner edge. Tiles for what goes with it, 56pt tall (64 on a phone), 8pt apart: a picture a square of itself, cut to fill, medium corner and a hairline; a file, folder or session a muted card in the medium corner, a 32pt glyph square on the card's own fill, the name (13pt semibold) over what it is (12pt, muted), cut at 240pt. On each tile's top corner a round 20pt cross (24, reaching 44, on a phone) on the card's fill with a hairline. The paper clip button, at the Line's control height beside Send. The sessions an "@" offers: a card on the Line's ground with "Point at another session" and rows of an "@", the request and when it last moved, the first marked as the one Return takes |
| `OptionsMenu` | On the Line before the paper clip, only while the agent offers something: a sliders button at the Line's control height, teal while this session has a choice of its own; behind it a 300pt list in two steps, the options each with what it is at, then one option's choices with a tick, the first "As in Settings" |
| `Picture` | A picture where it is listed: whole, never cropped, as wide as its column, 320pt tall at most, on the muted ground with the medium corner until it has loaded |
| `Pick` | One thing among a list too long to lay out, at a setting's end: a 30pt button on the card's ground with a hairline, what is chosen and a chevron, 240pt at most; behind it a 280pt list of names, each with a few muted words under it and a tick on the one chosen |
| `Hint` | What an icon-only button is for, on an ink tile under it while the pointer rests there. Never on a phone |
| `PresenceCluster` | This device, another device here, a device away |
| `Viewfinder` | A 240pt square: a pane the camera's picture fills, and four corner marks 14pt outside it on their own curve; ink with nothing in view, teal once a pairing code is read (the digits' QR code, or a long code). The picture is the system's own view (`tern.scanner`, built for iOS) |
| `Toast`, `Banner` | Plain, with Undo; the request banner |
| `Pill`, `Badge`, `KeyCap` | The terminal's state, counts, terminal keys |

A look a screen needs becomes a variant here first.

## Motion tokens

`INSTANT` 120ms (hover washes, colors), `FAST` 180ms (presses), `BASE` 260ms
(surfaces entering and leaving), `ARRIVE` 520ms (a result, a request or a
banner arriving), `FADE` 900ms (a lifespan ring moving). Two curves: `OUT`
`cubic-bezier(.2, .8, .2, 1)` for surfaces, and `SPRING`
`cubic-bezier(.3, 1.45, .5, 1)`, a small overshoot, for things that arrive on
their own. Pressed buttons scale to 0.97, icon buttons to 0.94.

With reduced motion nothing slides, scales or overshoots: surfaces cross-fade
in 100ms, the spinner is a still ring, presses do not scale. Color and opacity
changes stay.

## Motion inventory

### sessions

| Change | Motion | Reduced |
| --- | --- | --- |
| A session is added | Drops in 10pt from above and fades in, `BASE` | Fades in |
| A session opens | It fades in where it stands, `BASE`: beside the list, or in the list's place. Its row takes its mark, `INSTANT` | Same |
| A step is added | The line fades in, `BASE`; the teal dot moves to it | Same |
| A session is running | The glyph's arc turns, 0.9s a turn; stops while the script is paused | A still ring |
| Running → waiting | The glyph becomes the sulphur dot; "Needs you" takes `attention-ink` | Same |
| The list scrolls under the Line | The last 18pt fade out | Same |

### The Line and projects

| Change | Motion | Reduced |
| --- | --- | --- |
| The projects change | The chip's text changes in place | Same |
| A suggestion is used | The request fills the input and the chip changes with it | Same |
| Talk | Four bars move in the send button while listening | Still bars |
| A folder is added | Its row joins the list; a toast confirms | Same |
| Something goes along (attached, pasted, pointed at) | Its tile grows from 0.9 and fades in, `BASE`, `OUT` | Appears |
| A picture's tile loads | The picture fades in over the muted square, `INSTANT` | Same |
| A tile is taken off | It leaves at once; the tiles after it and what is typed glide into place, `BASE`, ease in and out | Jumps |
| A tile's cross | Hover washes it, `INSTANT`; pressed it darkens and scales to 0.94 | No scale |

### Surfaces

| Change | Motion | Reduced |
| --- | --- | --- |
| A surface is added | The card grows from 0.96 with `SPRING`, `ARRIVE`, on every device at once | Fades in |
| It is removed | Leaves at once; a toast offers Undo | Same |

### Requests

| Change | Motion | Reduced |
| --- | --- | --- |
| A request arrives | The card grows from 0.96 with `SPRING`, `ARRIVE` | Fades in |
| It arrives on a phone | The banner drops from above the screen with `SPRING`, and leaves on its own after 4.5s | Fades in |
| It is answered on any device | The card and banner leave at once on every device; a step records who answered | Same |

### Results

| Change | Motion | Reduced |
| --- | --- | --- |
| A result arrives | The chip grows from 0.6 and rises 10pt with `SPRING`, `ARRIVE` | Fades in |
| A result opens | The frame rises 18pt, grows from 0.985 and fades in, `BASE`, `OUT` | Cross-fades |
| Its page is on its way | Nothing for 400 ms, so that a short wait shows nothing; then "Opening…" fades in over 400 ms, `OUT`. The page replaces it at once when it has loaded | Same |
| It closes | The reverse | Cross-fades |
| A page's time passes | The ring's arc shortens, `FADE`; under 8% it turns red | Jumps |
| Keep | The ring fills and turns sulphur; a pin replaces the initial | Instant |
| Let go | The chip leaves at once; a toast offers Undo | Same |

### Terminal

| Change | Motion | Reduced |
| --- | --- | --- |
| Open / close | The drawer slides from the bottom edge, `BASE`, `OUT` | Cross-fades |
| Output arrives | Lines append; the view stays pinned to the end | Same |
| Agent ↔ Your shell | The body swaps at once; the chosen tab fills, `INSTANT`; your shell takes the cursor | Same |
| A session waits, stops or ends | The pill changes text; it is teal only while the session is live. Stop leaves with it | Same |
| A command goes quiet | The pill turns sulphur and says so; the note at the foot gives way to a line to type into, which takes the cursor. The session's sentence says the same | Same |
| A person types into a command | The line arrives with the device's name beside it; the typing line gives way to the note again | Same |
| Another device types in your shell | The line arrives with that device's name beside it; the pill turns sulphur and names the device | Same |

### Sheets, toast, pairing

| Change | Motion | Reduced |
| --- | --- | --- |
| A sheet opens on a computer | Fades in and settles up 4%, `BASE`; the scrim fades in | Cross-fades |
| A sheet opens on a phone | Slides from the bottom edge, `BASE` | Cross-fades |
| A toast arrives | Rises 14pt and fades in, `BASE`; leaves after 4s | Fades in |
| A code comes into view | In the app's viewfinder the corner marks turn from ink to teal, `BASE`, and the caption under them says "Pairing…". A code that is not a pairing code changes nothing. Read by the phone's own camera instead, the system offers to open Tern | Same |
| A device is paired | Its glyph in the presence cluster goes from 30% to full, `BASE` | Instant |

## Words

Plain and literal. Status is a sentence a person would say. The same word
for the same thing everywhere:

| Word | Used for | Not |
| --- | --- | --- |
| Session | A request and what came of it. The agent has a session of its own inside it, its "agent session" | Thread, chat, Work, task |
| Project | A folder Tern works in, repository or not | Workspace, repo (when it may not be one) |
| Result | What a session leaves for you to open | Artifact, output, attachment |
| Changes | The files a session changed | Diff, patch |
| Page | A small page or app a session made | Artifact, preview |
| Keep / Let go | Pin a page / delete it now | Save, archive, remove |
| Surface | A part of Tern that Tern made for you | Plugin, extension, widget |
| Made for you | The mark on anything added, not shipped | Custom, generated |
| Host / Device | The machine doing the work / a screen onto it | Server, client |
| Computer | A machine that is a host, where a person picks among machines or is told where something is: the Line's chip, a session's row, Settings, the pairing screen ("Pair with your computer") | Host, in those places; server, node |
| Attach / Point at | A file goes with what is said: attached. Another session goes with it: pointed at, with "@" | Upload, mention, reference, tag |
| Ask (a computer) | An agent asks another computer to do something, and a person is asked whether it may | Delegate, dispatch, remote, hand off |
| Tern's host | The program on a computer that does the work and keeps it going | Daemon, service, backend |
| Hand over / Save | A session hands a file over; a person saves it on the device in their hand | Download, export, send, transfer |
| Agent (in the terminal) | The terminal a session's agent runs its commands in | Console, log, output |
| Your shell | The shell on the host that is only yours | The agent's shell |
| Gone quiet | A running command that has printed nothing for a while | Hung, stuck, frozen, waiting (Tern cannot tell) |
| Stop / `^C` | Stop ends the session. `^C` ends one command and the session goes on | Cancel, kill, abort |
| Write limit | What keeps a command's writing inside the session's folders | Sandbox, jail, permissions |
| Typed last | Which device last typed in your shell | Owner, control, lock |

## Open design questions

1. **Many projects.** The picker and the Projects sheet with fifty entries:
   search, recents, groups.
2. **A long project list on a session.** Three names fit; ten do not.
3. **Many sessions.** How done sessions fade from the list, filtering by project,
   and what search looks like in a product with one input.
4. **The summon window** on a computer: the Line alone, floating over other
   apps.
5. **Several hosts** in one list: how a session shows where it runs.
6. **Full-screen terminal programs** on a phone, and the key row they need.
7. **A first-run screen** that finds projects and has no sessions yet.
8. **More slots for surfaces.** A result kind's page and a command in the Line
   are planned; what each looks like, and how many surfaces a column can
   carry before it stops being calm.
9. **Typing into a command that is not waiting.** The prototype offers the
   typing line only when a command has gone quiet. Whether it is always
   there while a command runs, and how a phone shows it without stealing
   the screen.
10. **Where commands run**, as a setting on a project: how the choice
    between Tern's terminal and the agent's own shell is worded, and how
    the drawer shows a record that arrives late in the second case.
