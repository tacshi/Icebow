# Completion review

Keep review details inline under the answer. Use shared press feedback and the existing command drawer entrance for evidence. Acceptance updates in place without navigating away or moving the session.

# Recovery of turns that stop by themselves

Show a waiting retry in the existing stopped strip under the conversation, with Retry now as the primary action and Don't retry beside it, both with shared press feedback. The retry starting replaces the strip with the live working row, and giving up turns the strip back into Resume with the failover card below it. State changes happen in place, without extra movement, also in reduced motion.

# Quiet-turn stall monitor

When a running turn goes quiet past its warning threshold (5 min for silent tools/idle turns, 45 s after an unacknowledged user steer), show a left-accented attention card (`stall_warning_strip`) under the live feed naming the quiet step, elapsed quiet duration, and auto-recovery countdown, with `Keep waiting` (primary), `Ask agent` (when a status check-in is available), `Restart`, and `Stop` beside it. Tint the session row's live indicator and `Quiet Xm` status label to `Ink::Attention` / `Ink::AttentionText` so quiet turns stand out in the Working list on desktop and mobile.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Quiet-turn warning banner appear / clear | Appears and clears in place without shifting conversation history | Instant |
| `Keep waiting`, `Ask agent`, `Restart` & `Stop` button hover & press | Shared `action_button` / `button` wash & `press_scale` (`INSTANT`, ease-out) | No scale, instant wash |
| Sidebar row dot & `Quiet Xm` status tint (`Live` ↔ `Attention`) | Updates in place (`Ink::Live` ↔ `Ink::Attention` / `Ink::AttentionText`) | Instant |

# TV Remote hint strip

Keep the docked hint strip in place behind modal overlays (`cover_layer`) so opening or closing palettes, sheets, or the TV Remote Guide never shifts the workspace beneath the scrim. When the strip itself expands or collapses across remote modes, glide its clipped slot height with a scoped `LayoutAnimation` (`SINK` ease-out opening, `INSTANT` ease-in closing) while fading its content over `INSTANT`; update zone and shortcut copy in place while open. In reduced motion, height and visibility update at once without fade or layout motion.

# Sidebar Sessions | Rex tabs

When a Rex server is configured, a two-segment `Sessions | Rex` tab switcher separates task-scoped Icebow sessions from persistent server-grouped Rex sessions (replacing the top-bar `New Rex session` button). On desktop it sits at the top of the sidebar above Search; on phones and tablets it sits inside the system navigation bar's title slot (`nav_bar_tabs`, a compact 216×34pt pill centered inside a 44pt/48dp touch band) so the bar does not repeat `"Sessions"` / `"Rex"` above the switcher, falling back to a plain/status title (`nav_bar_title`) when no Rex server is configured or hosts are offline.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Tab hover & active press | Color transition (`INSTANT`, ease-out) | Instant |
| Active tab selection background (`Sessions` ↔ `Rex`) | Single sliding `SegmentActive` pill via `AnimatedValue::timing` (`SINK`, ease-in-out) across the measured track | Jumps immediately |
| Rex tab badge count / tone (`Blocked` / `Working` / total) | No motion (updates in place) | Instant |
| Sidebar list swap (`Sessions` ↔ `Rex`) | No motion (immediate list swap without layout jump) | Instant |
| Server header `+` button hover & press | Shared `small_icon_button` hover wash and press scale (`INSTANT`, ease-out) | No scale, instant wash |
| Compact Rex session row hover, selection & press | Background wash & idle opacity transition (`INSTANT`, ease-out) matching `SessionRow` | Instant |
| Mobile/tablet bottom-right FAB swap (`New session` ↔ `New Rex`) | Instant swap in place matching active tab | Instant |

# iPad Rex split panes, swipe tabs, and touch targets

On multi-pane tablet layouts (`!is_desktop() && panes()`), splitting or zooming hides the top context strip just like desktop, moving tab switching and `+` into the 52pt frosted bottom dock (`terminal_tab_dock`) while enlarging split pane header targets to 36pt visual / 44pt hit slop inside a 44pt header. Swiping horizontally across the Rex terminal workspace pages between session windows with the transient spatial minimap HUD, and hardware keyboards support `Cmd+T` and `Cmd+D`.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Horizontal tab swipe drag on touch Rex & Terminal pagers | Direct 1:1 GPU translation via `AnimatedValue` (`bind_translate_x`) driven by `pan_values`, with immediate prev/next panes laid out side by side across `PAGER_PAGE_GAP` (`12pt`) | 1:1 follow, instant commit |
| Swipe commit settle / snap-back | `AnimatedValue::spring` (`pager_spring`, critically damped `BASE`) on commit; `AnimatedValue::spring` (`swipe_spring`) on cancel | Jumps immediately |
| Transient top-right spatial minimap HUD | `Motion` (`minimap_enters` / `minimap_leaves`) + active tile color transition (`INSTANT`, ease-out) | Instant show/hide |
| Touch pane header & dock button press | Color transition & `press_scale(true)` (`INSTANT`, ease-out) | No scale, instant wash |

# Remote Screen Control

The Screen viewer puts the live remote screen front and center. On desktop, it supports direct click, double-click, right-click, middle-click, live dragging, smooth scrolling, touchpad pinch-to-zoom (with sharp host-side cropping), and full hardware keyboard/shortcut forwarding (with global Icebow shortcut suspension while capturing) alongside a quiet bottom control strip for inline text typing, sticky modifiers, quick keys, and clipboard sharing. On mobile, it defaults to Virtual Trackpad mode (switchable with Direct Touch) with a crisp virtual cursor, pinch-to-zoom + auto-pan, a collapsible floating thumb-zone HUD (mode toggle, Drag-Lock, Right-Click, Live Keyboard, Shortcuts, Clipboard), a live-streaming keyboard bar with CJK/IME support, and subtle haptic feedback.

**Where it opens from.** The session toolbar is about the work on show, so its Screen button opens only the screen of the computer the open session or Rex pane runs on, named in its tooltip, and is gone while that is this computer. A computer whose system is asking takes the button over, with the orange dot. Every other screen is reached from the list beside Settings and GitHub at the foot of the sidebar (always a list, even of one, so that a press never connects by surprise) and from the Command Palette (`View RockyMac’s screen`). Where the sidebar is hidden on a tablet, or the window is too narrow for it, the list moves to the bar and gives way to the session's Screen button. Phones keep Screen in the computer menu.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Tap / click feedback ring on remote screen | Opacity & scale transition (`INSTANT`, ease-out) fading out after tap; primary tint for right-click | Opacity-only flash, no scale |
| Drag origin dot & live pointer ring | Opacity & scale transition (`INSTANT`, ease-out) following pointer in real time | Instant appear/disappear, no scale |
| Touch long-press (right-click) hold ring | Opacity & scale transition (`INSTANT`, ease-out) | Instant appear/disappear, no scale |
| Virtual trackpad cursor & drag-lock halo | Instant 1:1 pointer tracking with primary halo fade (`INSTANT`, ease-out) while drag-locked | Instant halo show/hide |
| Pinch-to-zoom viewport & zoom reset pill | Direct 1:1 gesture-driven framing with instant host-side sharp crop swap; reset pill hover/press (`INSTANT`, ease-out) | No extra zoom bounce; instant pill state |
| Mobile thumb-zone HUD & live keyboard bar | Collapsible floating labeled pill & keyboard-docked bar using shared `pressable` / `small_icon_button` / `corner_icon_button_of` / `button` (`INSTANT`, ease-out) | Instant show/hide, no scale |
| Controls guide (`How to control`) | Desktop: shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit); Mobile: centered card over subtle scrim | Instant open/close |
| Clipboard & Shortcuts popover menus | Shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit from trigger) | Instant open/close |
| Sticky modifier & one-shot right-click keycaps | Shared `key_toggle_button` primary fill & press scale (`INSTANT`, ease-out) | Instant fill, no scale |
| Clipboard status feedback pill | Opacity transition (`INSTANT`, ease-out) in place | Instant show/hide |
| Screens list from the sidebar foot or narrow bar | Shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit) | Instant open/close |
| Toolbar & control-strip buttons | Shared `button` / `small_icon_button` / `key_button` hover wash & press scale (`INSTANT`, ease-out) | No scale, instant wash |

# Phone capsule composer

On single-pane phones (`!is_desktop() && !panes()`), the bottom composer collapses into a floating capsule matching the bottom tools dock height (`52pt` on iOS / `58dp` on Android, `26pt`/`29dp` radius, concentric with the `38pt`/`42dp` inline Talk/Stop/Send circles) paired with a matching `52pt`/`58dp` external circular `+` button (`44pt`/`48dp` touch targets via `hit_slop` on inline actions). Attachments, agent/model options, and the context compaction sheet combine into one native platform menu on `+` (with a quiet top-right status dot when context reaches 70%+), while open-session host/project/branch context moves into a single-line subtitle beneath the system navigation bar title and new-session folder/branch chips appear compactly above the capsule only while composing.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| External `+` button & inline capsule Talk/Stop/Send press | Background wash & `press_scale(true)` (`INSTANT`, ease-out) | No scale, instant wash |
| Capsule focus border & listening destructive border tint | Border color transition (`INSTANT`, ease-out) | Instant |
| Voice dictation waveform bars inside inline `Done` pill | Height transition (`INSTANT`, ease-out) driven by `voice_level` | Static idle bar heights |
| `+` native menu & Context `FormSheet` presentation | Native system menu & `ModalPresentation::FormSheet` sheet physics | Platform reduced-motion presentation |
| Context warning dot on `+` (>= 70% / >= 88%) | Updates in place alongside accessible label | Instant |

# Zero-shift attachment placeholders

Attachments sent above a user bubble reserve their exact `64×64` thumbnail (`THUMBNAIL`, `Corner::Medium`, `1px` `border` on `muted`) or `56pt`/`64pt` file-card slot immediately from submit through host metadata and remote image load so the bubble and working steps below never shift downward. On the sending device, local image previews appear immediately under a subtle `background`-tinted scrim with `muted_ring` while uploading to a remote host, and file cards show `muted_ring` + `"Uploading…"` until confirmed. On other devices or cold opens before `Update::Attached` returns, known picture slots and Turn 1 attachments render bordered `muted` placeholders with `Icon::Photo` or skeleton bars in place.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Uploading attachment ring (image scrim & file card well) | Shared `muted_ring` (`MotionPreset::Spin`) | Static arc |
| Pending placeholder tile & skeleton bars (awaiting URL / decode) | `motion::glows()` opacity breath (`1100ms` alternate) | Static muted surface & glyph |
| Upload scrim clearing once upload finishes | Opacity transition (`INSTANT`, ease-out) | Instant |
| Placeholder / local preview → loaded remote thumbnail | Image `fade_duration(180.0)` over stable `(index, name)` frame | Instant (`0ms`) |
| Uploading / pending file card → confirmed file card | In-place icon & subtitle swap without layout shift | Instant |

# Mobile pull-down Command Palette

On phones and touch tablets (`!is_desktop()`), the pinned top `Search` bar above the sessions list is replaced by a Spotlight-style pull-down gesture on the sessions scroll view (`column_list_with_pull` on phones, `side_list_with_pull` on tablets). Pulling past the top of the list reveals a centered `64×32pt` rounded-full `⌘` pill inside the exposed gap; crossing the `56pt` threshold shifts the pill into the `primary` accent fill (`primary_foreground` glyph) and releasing triggers a light haptic impact (`HapticImpact::Light`) and opens the Command Palette (`palette::Mode::All`). The palette adapts to touch viewports: it sits cleanly below the top safe area and shrinks dynamically above `keyboard_height()`, places an explicit `×` close button on the `50pt` search row, moves the `All | Repos | Commands` segmented control onto its own row beneath the search input, omits the desktop keyboard-shortcut footer and shortcut keycaps, uses `44pt` touch-friendly rows (two-line repo rows so narrow phones never squish paths), and hides desktop-only commands (`OpenShortcuts`, and split/zoom/glance on single-pane phones).

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Pull-down `⌘` pill reveal & vertical tracking (`pull` `0..120pt`) | Direct 1:1 GPU `AnimatedValue` bound to `Scroll::pull_value` (`bind_opacity`, `bind_translate_y`, `bind_scale`) | 1:1 opacity & translate tracking, no scale (`1.0`) |
| Pull-down pill arming past `56pt` threshold (`muted` → `primary`) | Direct 1:1 GPU `AnimatedValue` crossfade (`bind_opacity` over `[46..56pt]`) | Same 1:1 threshold fill swap |
| Scroll release settle after opening palette | Native `Scroll::refreshing` reset (`32ms` handoff → UIKit/Android spring return to `0`) | Instant / platform reduced-motion return |
| Command Palette card & scrim enter / exit | Existing `overlay_presence` (`palette_opens` `SINK` ease-out, `palette_closes` `INSTANT` ease-in; scrim `BASE`/`SINK`) | Instant show/hide |
| Palette `All | Repos | Commands` scope switch | Shared `segmented` sliding indicator (`SINK`, ease-in-out) | Jumps immediately |
| Palette close (`×`) & result row press | Shared `small_icon_button` / `pressable` wash & `press_scale` (`INSTANT`, ease-out) | No scale, instant wash |

# Open-session context folders

In an active non-archived session, the bottom-left place chip (`session_place_chip`) becomes an interactive trigger for `SessionContextPicker` (an anchored popover on desktop, a `FormSheet` on touch tablets, and a `"Session folders…"` entry in the phone `+` menu opening the same `FormSheet`). Any host project—including the session's initial or worktree-backed folders—toggles in-place without closing the picker, and removing the last project falls back to `"No project"` (`home/general`). While a turn is running, a muted caption notes that search and permissions update immediately and the agent's workspace refreshes via `session/resume` / `session/load` once the turn finishes.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| `session_place_chip` hover wash, selected fill & press | Background/foreground transition & `press_scale(false)` (`INSTANT`, ease-out) | No scale, instant wash |
| `SessionContextPicker` popover enter / exit (desktop) | Shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit from trigger) | Instant open/close |
| `SessionContextPicker` sheet presentation (tablet & phone) | Native `ModalPresentation::FormSheet` sheet physics | Platform reduced-motion presentation |
| Folder row hover, active tint & selected pill remove press | Background transition & `press_scale(false)` (`INSTANT`, ease-out) | No scale, instant tint |

# Computer File Picker

When composing toward a remote computer (`host.elsewhere()`, including all phones/tablets and desktop sessions targeting another paired host), the `Attach` menu adds a direct **`From <Host>…`** row (`Icon::Computer` / `desktopcomputer`) alongside the device-local file picker (`On this iPhone` / `On this iPad` / `On this Mac`) and `Photos and videos`. Selecting it opens `RemoteFilePicker`—a native `ModalPresentation::FormSheet` on mobile/tablet and a centered modal dialog (`540pt` max width) on desktop—landing on quick places (current session folders, Desktop, Downloads, Documents, Home, Projects) with live filtering, `Recent` / `A–Z` sorting, a `Hidden` dotfiles toggle, and cross-folder multi-select for both files and folders. Pictured files (PNG/JPEG/GIF/WebP/HEIC) preview before anything is confirmed: the host registers each pictured entry behind the open session's file door when it lists the folder (`FileEntry.preview` under the listing's `from`), the row shows the picture itself in its tile in place of the generic glyph, and pressing the thumbnail (`Look at …`) opens the existing full-screen picture viewer over the folder's pictures without choosing or unchoosing the row, whose own press still toggles selection. The folder toolbar's path is shortened from the host's home (`~/Downloads`) and ellipsizes in the room its `Places`/`Recent`/`Hidden` pills leave it, never running under them at a phone width. Chosen items attach to the composer with a host subtitle (`EXT · Size · Host`) and stage directly on the host via `Saying.host_files` with zero network upload.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| `RemoteFilePicker` sheet presentation (mobile & tablet) | Native `ModalPresentation::FormSheet` sheet physics | Platform reduced-motion presentation |
| `RemoteFilePicker` modal dialog & scrim (desktop) | `ModalAnimation::Fade` over `Ink::Scrim` (`0.45`) backdrop | Instant open/close |
| File/folder row hover, selected tint & check circle fill | Background, border & foreground transition + `press_scale(false)` (`INSTANT`, ease-out) | No scale, instant tint |
| Pictured row thumbnail (`Look at …`) hover & press, thumbnail loading | Quiet `muted` wash (`INSTANT`, ease-out); picture `fade_duration(180.0)` over the muted tile | Instant wash; instant picture swap |
| Sort (`Recent` ↔ `A–Z`), `Hidden`, `Places` & selected chip press | Background/foreground transition & `press_scale(false)` (`INSTANT`, ease-out) | No scale, instant wash |
| Attached remote cards entering `along_row` | Existing `motion::along_arrives()` & layout glide (`BASE`) on removal | Instant appear/remove |

# Mobile Terminal Direction Wheel

The circular Direction Wheel beside the mobile terminal soft-key pill (`key_direction_wheel` / `terminal-direction-wheel`) keeps its layout hit box fixed at the platform touch target (`44pt` iOS / `48dp` Android, expanded with vertical `hit_slop` for thumb reach) and stays statically layered (`z_index(10)`) above sibling pills so touch tracking never reorders native views mid-gesture. Drag sampling applies Rex-like calm deadzone hysteresis (`10pt` engage / `6pt` release), diagonal axis stickiness (`1.55×`), and same-direction re-engage cooldown (`180ms`) so slight thumb tremor never triggers stray arrows or accidental history jumps, paired with a gentle quadratic pull-to-speed curve (`280ms` precision → `120ms` max pull across `64pt`) and a comfortable single-flick initial repeat delay (`420ms`→`340ms` from neutral, `360ms`→`290ms` on direction switch). Every emitted arrow maps 1:1 to a haptic cue (`HapticImpact::Light` on directional lock, axis switch, or quadrant tap; `Haptic::Selection` on sustained auto-repeat ticks).

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Wheel dial engagement bloom (`idle` ↔ `engaged`) | Inner frosted dial scales `1.0` → `1.22` (`INSTANT`, ease-out) with primary inner wash/border transition | Instant tint & border, no scale (`1.0`) |
| Center puck tracking during drag | Direct 1:1 GPU `AnimatedValue` (`bind_translate_x` / `bind_translate_y`, circularly clamped to `10.5pt`) with `transition_colors` (`INSTANT`) + soft primary halo ring | Same 1:1 position tracking, instant color |
| Center puck snap-back on release / terminate | Snappy thumbstick `AnimatedValue::spring` (`stiffness: 380`, `damping: 28`) back to `(0, 0)` | Jumps immediately to `(0, 0)` |
| Quadrant tap directional nudge & chevron flash | Brief `5.5pt` puck kick springing immediately home + `130ms` active chevron accent flash (`INSTANT`, ease-out) | `130ms` active chevron tint only, no puck kick |
| Active vs. inactive cardinal rim chevrons | Active chevron shifts to `primary` (`1.0`) and scales `1.22`; siblings dim to `muted_foreground` (`0.28`) (`INSTANT`, ease-out) | Instant color emphasis, no scale |
| Above-thumb floating directional indicator (`engaged && active_dir`) | Persistent non-interactive `30×30pt` `primary` circular badge (`opacity`, `scale`, `translate_y` over `INSTANT`, ease-out; chevron swaps in place without re-entering; subtle `1.12` turbo scale at high pull) | Instant show/hide and in-place chevron swap, no scale/slide |

# Dragging Tabs into Panes and Panes into Tabs

On desktop, the built-in Terminal and Rex move tabs and panes into each other the same way (`src/ui/widgets/pane_stage/tab_drag.rs`):

- **Tab into a pane:** dragging a tab (`terminal-tab-<id>`, `rex-pane-tab-<id>`) down over the pane stage splits the hovered tiled pane along its nearest edge and moves the whole tab there. The source tab dims (`opacity(0.55)`), the ghost pill (`terminal-drag-ghost`, `rex-drag-ghost`) follows the pointer 1:1, and the drop preview (`terminal-drop-preview`, `rex-drop-preview`) highlights the target half. A tab cannot be split into itself, so when the *shown* tab reaches the stage, the tab beside it takes the stage to be split. A lone tab does not drag.
- **Pane into a tab:** dragging a tiled pane's pill (`terminal-pane-drag-<id>`, `rex-pane-drag-<id>`) above the stage's top edge, within its width, shows a `New tab` mark at the end of the tabs (`terminal-new-tab-mark`, `rex-new-tab-mark`). Letting go there gives the pane its own tab and shows it.
- **Cancelling:** `Escape`, or letting go anywhere else, changes nothing and shows the dragged tab again if it had left the stage.
- **Without dragging:** a tab's right-click menu offers `Move to split right`, `Move to split down` (on tabs that are not shown) and `Close tab`.

Built-in Terminal views stay mounted throughout. Rex tabs move with `Call::RexMergeWindow` and `Call::RexBreakPane`; the list changes at once and holds until Rex confirms it. Rex has no call that gives an existing pane a new window, so the daemon opens one with a stand-in shell, moves the pane beside it, and closes the stand-in.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Source tab dimming on drag start & end | Opacity (`1.0` ↔ `0.55`) via `transition_colors` (`INSTANT`, ease-out) | Instant opacity change |
| Drag ghost pill tracking pointer (`terminal-drag-ghost`) | Direct 1:1 GPU `AnimatedValue` (`bind_translate_x` / `bind_translate_y`) clamped inside stage bounds | Same 1:1 pointer tracking |
| Directional split preview overlay (`terminal-drop-preview`) | Immediate target half rect & label update on zone boundary crossing using `theme().ring` border/wash | Same immediate zone switch |

# Terminal Cursor Blink

Both built-in Terminal and Rex panes share `nsh_base::Terminal`'s native cursor blink controller (`TerminalCursorBlink`), driven by a single per-terminal `AnimatedValue` (`bind_opacity`) and `Animation::keyframes` step loop (`530ms` half-period, `500ms` solid hold after typing or cursor movement). Blinking runs only while the terminal is focused, visible, active (`Lifecycle::Active`), not composing IME text, and allowed by both the user's `Blink terminal cursor` preference (`Settings → Appearance`, on by default) and terminal escape sequences (`CSI ? 12 h/l`, DECSCUSR `CSI 0..=6 SP q`, `ESC c`). Unfocused panes, hidden hardware cursors (`DECTCEM` off), and disabled settings stop the animation and leave visible cursors steady at full opacity.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Active terminal cursor blink (`terminal-cursor`) | Native `AnimatedValue` (`bind_opacity`) driven by `Animation::sequence([delay(500ms / 530ms), keyframes(1060ms, Steps(1, JumpEnd), infinite)])`; snaps solid (`1.0`) on input or cursor move and stops at `1.0` on blur/background/steady mode | Steady at `opacity(1.0)`, no animation |
| `Blink terminal cursor` toggle in Settings → Appearance | Shared `ui::toggle` switch motion (`INSTANT`, ease-out) | Instant toggle state |

# Rex Stacked Tool Icons

Rex tab rows in the sidebar and mobile list mirror the Rex client's stacked app-badge deck: each pane resolves its running foreground tool (Homebrew, Claude, Codex, Cargo, Docker, Git, Neovim, Node.js, Python, Go, Ruby, Swift, SSH, Kubernetes, Database, etc.) from `com.superlogical.terminal.process` (with ancestor inspection for wrappers like `brew` → `ruby`/`curl` or `claude` → `node`) and renders up to three vertically stacked rounded-square badges inside a fixed leading slot (`26×26pt` desktop, `36×36pt` touch) with the active/primary pane in front and sibling panes peeking above behind a row-surface cutout ring. Split pane headers and desktop top-bar window tabs show the running tool's crisp monochrome glyph beside its clean name when the terminal title is generic.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Front/back badge stack swap on process or pane-focus change | Updates in place inside the fixed `26×26pt` / `36×36pt` leading slot without shifting row text | Instant |
| Cutout ring border tint on row selection | Follows row surface color via `transition_colors` (`INSTANT`, ease-out) | Instant |
| Pane header tool glyph ↔ drag handle (`Icon::Move`) | Shared `pane_lead_icon` opacity cross-fade (`INSTANT`, ease-out) on hover / drag | Instant swap |

# Settings → Instructions

In `Your own words`, choosing a provider reveals its model picker. Changing providers resets the model to `All models`. Both pickers stay fixed until the user saves or cancels a draft. The preview combines global, provider and model text in that order, including the draft. Each scope syncs independently and remains editable by ID if a paired computer stops advertising it.

Provider instructions join the system prompt at session creation. Icebow reads the active model’s current instructions when sending each request, including steering and queued follow-ups. Edits and deletions apply to the next request in running sessions.

# Settings → Connectors

`Settings → Connectors` (`src/screens/settings/connectors/mod.rs`) presents one account list that syncs across all paired computers—no per-computer switcher, no token jargon, no permanently exposed forms. Non-secret connection metadata and deletion tombstones sync via `SharedConfig` LWW rules while credentials stay strictly inside each host's OS Keychain (`SecretVault`) and relay in memory over encrypted `icebow/2` when paired hosts are both online.

- **Page.** A single `Connected` `group_of` card (with an empty-state note when nothing is connected) lists every connection as a whole-row `tile_row` (`provider_tile`, name, one detail line, chevron) that opens its manage dialog, followed by an `Add connection…` `tile_row` (`glyph_tile(Icon::Plus)`). An optional `Suggested` card offers sign-ins Icebow already found (GitLab CLI). There is no catalog wall on the page and no service appears twice.
- **Badges are exceptions only.** Healthy rows carry no badge. Rows show `Reconnect` / `Needs key` (attention), or `Off` (muted, GitHub turned off). `ConnectorStatus::Unknown` never claims "Connected". Syncing rows name the offline computer ("Waiting for RockyPC to come online").
- **Add connection picker.** A `dialog_frame` with a search field and sections: `Code hosts` (GitHub, GitLab, Codeberg, Bitbucket, GitLab on your own server, Gitea, Forgejo — public hosts already connected are hidden), `Apps` (one-click ready), `Apps that need a one-time setup` (no built-in sign-in app yet; the dialog explains it), then a last `Another service` row for any browser sign-in.
- **Sign-in paths.** Apps and public code hosts use browser sign-in when a sign-in app is available (built in, or registered once and synced). Otherwise apps show a one-time setup: a link to the provider's developer site, the copyable callback address `http://127.0.0.1`, and `Client ID` / `Client secret`. Code hosts without browser sign-in fall back to pasting a key from the host, with a guided `Open …` link. GitHub signs in inside Icebow through GitHub CLI's browser flow: a large copyable one-time code, the GitHub page opened automatically, and the dialog updating by itself when sign-in completes.
- **Dialogs.** The title is the service or the action; the line under it is only the account or host, and is left out otherwise. The body never repeats either. Exactly one `Variant::Primary` per decision surface, or none when there is no decision; the dialog close button replaces `Done`/`Close`/`Cancel`, and `Cancel` only steps back inside a dialog. Disconnect is a two-step inline confirm (`Disconnect…` → `Disconnect everywhere`) that states it removes the connection from all paired computers. Every action is keyboard reachable (`nav_focus_in_trap` in dialogs, `nav_focus_in_scope` on the page). Permission labels say in full what they allow ("Send email as you"), with no separate warning.
- **Logos.** Connection, picker, and Suggested rows lead with full-color `ProviderLogo` badges on the shared muted `provider_tile` surface instead of generic line icons: GitHub (white octocat on dark), GitLab (multicolor tanuki), Codeberg (white mark on blue), Bitbucket (white bucket on blue), Gitea (white cup on green) and Forgejo (white mark on orange) as separate picker rows, Google (multicolor G), Microsoft (four-color squares), Linear (white mark on indigo), Slack (multicolor hash), Notion (black N on its own white tile, so it reads in dark themes), Atlassian (blue gradient mark), Figma (multicolor mark on dark), Discord (white Clyde on blurple). Connected Gitea/Forgejo servers fall back to `glyph_tile(Icon::Code)` because one `ForgeKind` covers both and neither logo would be honest, unknown services fall back to `glyph_tile(Icon::Globe)`, and `Add connection…` keeps `Icon::Plus`.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Connect / Manage modal or sheet enter & dismiss | Shared `dialog_frame` (`ModalAnimation::Fade` on desktop, native `PageSheet` detents on mobile/tablet) | Instant show/hide |
| Connection rows, picker rows & primary CTAs | Shared `tile_row` hover/press wash and `ui::button` (`INSTANT`, ease-out, `press_scale`) | Instant state change, no scale |
| Picker search filtering | Rows mount/unmount in place as the query changes | Instant |
| Disconnect confirm step & GitHub one-time code | In-place swap inside the same `dialog_frame` body | Instant |
| GitHub integration toggle & disclosure chevron | Shared `ui::toggle` (`INSTANT`, ease-out) and in-place chevron swap (`Icon::ChevronRight` ↔ `Icon::ChevronDown`) | Instant |
| Pending sign-in banner & inline verification/error feedback | In-place conditional mount inside `dialog_frame` / card using semantic tokens (`Ink::LiveWash`, `Ink::AttentionWash`, `theme().destructive`) | Instant |

# Unified Stage Header & Results Handed/Attached

When multiple Right Stage surfaces are open, surfaces that do not carry an interactive leading bar of their own (`Files`, `Handed`, `File`, `Canvas`, `Plan`, `GitHub`, `Session`) collapse into the single `stage-switcher` row (`34pt` desktop / `44pt` touch) instead of mounting a redundant sub-header below it. Active surface tools hoist to the right side of the switcher bar separated from Stage window controls (`Split`, `Fill/Dock`, `Close`) by a `1px` vertical hairline (`theme().border` at `0.6` opacity), while surfaces with dedicated toolbars (`Terminal` shell strip, `Preview` URL bar, `Simulator` device picker) opt into a sub-bar via `Surface::needs_sub_header()`.

`Handed` and `Attached` files move out of the `Files` surface into the session `Results` tray (opening a dedicated `HandedSurface` tab), leaving `Files` focused strictly on workspace code (`Folder` and `Changes`). When `Files` has only `Folder`, its active switcher tab shows `Files`; when changes exist, its active `Ink::Selection` pill expands inline into a concentric `Folder | Changes N` segmented control (`5pt` inner radius inside the `Corner::Small` outer pill with `Ink::SegmentActive` selection fill), collapsing back to `Files` with a count badge when inactive. In narrow/docked multi-tabbed mode, opening a file from `Folder` renders its local back/path/actions bar directly above the file body so Row 2 remains stable.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Stage switcher tab selection & hover | `transition_colors` (`INSTANT`, ease-out) on `Ink::Selection` pill & text | Instant |
| Active `Files` inline scope segment (`Folder` ↔ `Changes`) | `transition_colors` (`INSTANT`, ease-out) on `Ink::SegmentActive` fill & text | Instant |
| Hoisted surface tools & hairline divider swap on tab switch | In-place swap inside `stage-switcher` without vertical layout shift | Instant |
| Switcher horizontal overflow fade | Native `Scroll::fading_edge_length` (`12pt` both edges) | Same static edge fade |

# Cross-Machine Merged Projects

Repositories checked out on multiple paired computers merge into a single project row in **Where to run** (`src/screens/sessions/pages.rs`) and the Command Palette (`src/screens/palette/mod.rs`) whenever their canonical git forge remote (`forge_host` + `forge_repo` or `github_repo`) matches across distinct hosts. Non-git local folders and secondary checkouts on the same computer stay separate, and **All projects** (`WherePicker`) remains the per-machine escape hatch for choosing an exact local path or adding a folder.

Merged rows keep a stable `repo:<host>/<repo>` identity key so switching machines in the composer's `MachinePicker` updates the active target in place (`RockyMac · +1 computer` ↔ `ROCKYPC · +1 computer`) without reordering or unmounting the row, while `MachinePicker` labels computers holding a matching checkout (`Has <Project>` / `Offline · Has <Project>`). Within a merged group, the default target prefers the currently picked copy, then an online computer (graceful offline fallback), then an explicitly pinned computer, then the most recently used copy. In the Command Palette, empty and repo-name queries collapse duplicates into one merged row while explicit computer or path queries (`icebow rockypc`, `E:\projects`) resolve directly to that machine's copy.

**Pull requests and issues** (`src/screens/github/repos.rs`) lists the repositories of every paired computer, one row per merged repository, and stays available while any computer has one to browse. The connected current computer's copy answers for a repository it has; another computer is asked only when it has a repository none before it has, so a shared one costs no second forge request. Their answers come together newest first as they arrive, with each pull request or issue listed once, and opening one (or starting a session from it) uses the computer that listed it. A computer that is offline or could not list is named in the note above the list while the others' rows stay. A pull request or issue linked to a session opens in the Stage on that session's computer, else on a connected one with a checkout of its repository, and in the browser only when there is none; it still closes with the session it was opened from.

**Cloud repos** in the composer and the Command Palette (`src/desk/cloud.rs`) are those of the code hosts connected on any paired computer, each once. A session on one starts on the current computer when it has a checkout or can list it, else on the computer that listed it, which its subtitle then names. A computer signed in only to accounts another one has is not asked again. The palette leaves out a repository any computer has checked out, as its project row is there already.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Merged project row hover, press & selection (`picked_tile_row`) | Existing `Ink::Selection` fill, live check opacity, hover wash & `press_scale` (`INSTANT`, ease-out) | Instant state swap, no scale |
| Target machine update when switching `MachinePicker` | In-place subtitle & mark update over stable `repo:<host>/<repo>` key without list jump | Instant |
| `MachinePicker` open/close with `Has <Project>` subtitles | Existing `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit) on desktop; native `FormSheet` on mobile/tablet | Instant / platform reduced-motion |
| Command Palette merged repo filtering & explicit-host resolution | Existing `Ink::Selection` highlight and in-place row updates as query changes | Instant |

# Cross-Host Provider Mentions & Sidecars

`@provider` autocomplete (`Desk::providers` in `src/desk/composer.rs`) merges enabled providers across all online paired computers—preferring the active host's copy when healthy and surfacing remote-only providers (or healthier remote fallbacks when the local copy is signed out or quota-spent) with a quiet computer name (`Claude Code · ROCKYPC · …`). On a blank **New session** in `No project` or a merged multi-machine project, selecting a remote-only provider from `@` or the `+` agent menu routes directly onto that computer while keeping the matching project selected.

Inside an open session (or a host-exclusive project), invoking a remote `@provider` runs a true cross-host Right Stage sidecar over `icebow/2`: the parent daemon packs conversation history and live git diffs (`build_sidecar_context_pack` / incremental follow-up deltas), forwards `Call::Consult` to the peer (automatically attaching the peer's matching repo mirror or checkout when present), binds the remote child in `session_roles`, and proxies `read_sidecar`, `list_sidecars`, `read_main`, and mid-sentence `@provider` context seamlessly. User-invoked `@provider` sidecars (local and remote) default to `Workspace` permissions with Guardian and a shared-workspace collision guard (escalating local sidecar file/command mutations to a normal approval prompt while the parent session is actively running in the same folder), while autonomous agent `consult` calls retain `Read-only` as their internal default. In the composer, `SidecarRouteBar` names the peer (`ROCKYPC · Right pane`) and lets users choose Context packed modes without a redundant Access toggle. Read-only sidecars (such as autonomous `consult` sessions) still expose `SidecarAccessPicker` on the inline `Item::Role` card and Right Stage Session header, plus `SidecarBlockedBar` above the sidecar reply bar whenever a Read-only turn hits blocked actions—upgrading permissions in place via `Call::SetSidecarAccess` without resetting history and optionally retrying immediately.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| `@provider` autocomplete list with remote computer subtitle | Existing mention popover & `Ink::Selection` highlight | Instant |
| `SidecarRouteBar` peer label & Access popover | Existing `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit) on desktop; native system menu on mobile | Instant / platform reduced-motion |
| Inline cross-host `Item::Role` card status & Right Stage open | Existing `automated_card` press feedback (`INSTANT`, ease-out) & Right Stage dock/sheet reveal | Instant, no scale |
| Live `SidecarAccessPicker` chip (Role card & Right Stage header) | `transition_colors` (`INSTANT`), `press_scale` (`INSTANT`, ease-out), in-place icon/label swap, and `animate_popover` (`BASE` enter / `INSTANT` exit) on desktop; native `system_menu` on mobile | Instant, no scale |
| Contextual `SidecarBlockedBar` above sidecar reply bar | Shared `words_rise()` (`BASE`, ease-out) on enter; blocked count and reason update in place; shared `button` / `small_icon_button` press feedback | Instant, no scale |

# Model picker and effort slider

The composer's agent chip opens one column: search, the providers as named tabs, the models of the tab, the effort of the model in use, then Mode and other settings. Each tab says what its account has left (and the computer, when it is another one). Opening a tab only looks at its models; the session changes provider when a model is picked there, and a check on the other tab says whose session it is meanwhile. A provider that has listed no models yet is taken on press, so it can list them. The star tab keeps pinned models across providers.

Effort is a slider over the levels the agent offers, in its order, with each level's name pressable below. A drag asks for nothing until it is let go. A `Default` among the levels is not a step: `Use default` goes back to it, and a mark under the rail shows where the agent starts once the thumb has left it. A model without effort says so in the same place, so the models above do not move. The chip shows the level as small rising bars. The `@provider` sidecar picker uses the same slider and stays open while it is set. Phones and tablets keep the native system menu.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Picker popover enter / exit | Shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit from the chip) | Instant open/close |
| Provider tab hover / press / selection | `transition_all` (`INSTANT`, ease-out), `press_scale` | Instant, no scale |
| Effort thumb and fill | Follow the pointer directly, no animation | Same |
| Level name hover & selection | `transition_all` (`INSTANT`, ease-out) | Instant state change |

# Canvas Send-to-Chat Feedback

A send (`window.icebow.emit("send", ...)`) is confirmed once the host says it is in the chat, not when it leaves, and never by changing the author's own words.

- **At the click:** the control clicked pulses with a `2px` outline (`window.__icebowNotifySent`), green for sent and red for not sent.
- **Beneath the Canvas (`canvas-sent-strip`):** where the chat is hidden (`Presentation::Full` or `Presentation::Sheet`) the strip follows the send (`Sending…`, then `Sent to chat` with a `×N` count for sends in a row) and offers `Back to chat`. Beside the chat the message itself is the confirmation, so nothing more is shown.
- **What did not arrive** always shows, beside the chat too: `Not sent`, why, and `Retry`. It stays until it is retried or dismissed.
- **A Canvas of no session** writes into the message of the open one. With none open it says so instead of doing nothing.
- **Toasts over a Fullscreen or Sheet Stage:** `toast_in_cover` puts `host.say(...)` toasts in the top cover layer.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Clicked Canvas control pulse (`[data-icebow-sent]`) | CSS keyframe (`520ms`, `cubic-bezier(0.2, 0.8, 0.2, 1)`) scale `0.97` → `1.0` + `2px` ring | Static `2px` outline |
| Confirmation strip (`canvas-sent-strip`) enter | Shared `words_rise()` (`BASE`, ease-out); words and `×N` update in place | Instant |
| `Retry`, `Back to chat` & `Dismiss` | Shared button hover wash & `press_scale` (`INSTANT`, ease-out) | No scale, instant wash |

# Reply bar in the Stage

A side session, a sidecar and a team member have the same bar under their feed (`composer/reply.rs`). It is the Line, with the same card, controls, attachments, paste and drop, and it holds a message of its own: what is written in the main Line stays there.

- **Its hint** is always `Reply to this session…`. The task stays in the feed as the first message. A session's title is its task until it has a name, so a hint with the title in it reads as text that cannot be edited.
- **The agent, model and effort** stand beside `+`, where the main Line has them, also when the Stage shows several tabs. They are only to be read: no chevron and no press. In a narrow Stage the model's name shortens and the effort stays. The header over the feed does not say them again.
- **Room:** 16pt at the sides and below, and no rule above.
- **What was not sent** goes back in the bar it was written in, words and files, with the reason said. Words and files wait for each session while the Stage shows another.
- `Escape` gives the keyboard back.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Attachments, `Send` and `Stop` | As in the main Line | As in the main Line |

# Team Panel

Docked, the Team panel is one column: `Members` or `Board`, and a member opened over them. Filling the window (`Presentation::Full`) it is a list beside what is chosen, so the team stays in view while one member is read.

- **The side list** holds the Board with its newest line and an `N new` count, then the members under what they need: `Needs you`, `Working`, `Failed`, `Done`. Empty groups are left out. It is 300pt wide, drags between 240 and 420, and goes back with a double click.
- **Something is always chosen:** at first the member that most needs the person, or the Board for a team with none.
- **The heading** names what is chosen, its state, and `Stop` while it works on this computer. Posts and their field stay 660pt wide at most, for lines to be easy to read.
- A member's feed, the Board and a half-written post stay as they are while the team's state updates.
- **Pull requests** a member made show as chips in its row and in the heading. The unfinished ones also show under the Line of the session that leads the team, after its own; more than three there are one `N team PRs` chip that opens the panel. They come from the member's own session, so one on a computer this device is not paired with shows none.
- The panel's icon is `Icon::People`. `Icon::Fork` is for forking a session and for subagents.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Side row hover & selection | `transition_colors` (`INSTANT`, ease-out) on `Ink::Selection` | Instant |
| Choosing a member or the Board | Swaps in place | Instant |
| Resizing the side list | Follows the pointer | Same |

# Plugin card blocks

A plugin posts data and every client draws it (`ui/session/turn/card_blocks.rs`). Under the card's Markdown, in the plugin's order, above its actions:

- **List:** a title, a quieter line under it, and a detail at the row's end, ruled between rows. A tone other than neutral adds a dot.
- **Table:** each column as wide as its longest cell (56 to 240pt), scrolled sideways when the card is narrower. Numeric columns line up at the end.
- **Fields:** a text field under its name; a select and a toggle at the end of their name's row.
- While a required field is blank it says `Required`, and the submitting action is disabled. Other actions are not.
- What was typed or chosen stays through card updates, a change of session, a send that failed and the app closing (`<home>/card_inputs.json`, one for each computer).
- The host refuses a submit that is missing a field, and says why.
- **TV Remote**, on the active card: up and down light a field, and past the last one scroll on. Left and right turn a select or a toggle, `OK` turns it or gives a text field the keyboard, the mic dictates into a lit text field, holding `OK` submits, and back puts the light out.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Toggle thumb and track | The settings toggle's `transition_transform` / `transition_colors` | Instant |
| Blocks arriving or updating, `Required` coming and going | Swaps in place | Same |
| The remote's light moving between fields | Swaps in place | Same |

# Managed Cloud Repositories

Repositories from connected code hosts (GitHub, GitLab, Codeberg, Gitea/Forgejo, Bitbucket) can be selected directly in `WherePicker` (`src/ui/line/picker/mod.rs`, `src/ui/line/picker/cloud.rs`) and the Command Palette (`src/screens/palette/mod.rs`) without cloning them into a user folder first, gated on the target host advertising `Feature::ManagedRepos` in `Hello`.

- **Always-visible entry & dedicated view:** In `WherePicker`, a fixed `Browse cloud repos…` row sits beside `Add a folder…` outside the scrolling folder list, so long local folder lists never push it out of sight and local rows above the fold never shift. When ready, its muted subtitle lists connected hosts (or the currently chosen cloud repo, or live match/search hints when typing in the folder search box, carrying the query straight across). With no code host connected, the row stays visible and opens a clear empty state whose primary `Connect a code host` button jumps to `Settings → Connectors`; on hosts too old for `Feature::ManagedRepos` or offline with no cache, the row explains briefly why instead of vanishing.
- **Dedicated Cloud repos browser without badges:** Pressing `Browse cloud repos…` switches the picker in place (like `Devices` and `FolderBrowser`, on desktop popovers and mobile sheets alike) to a view with `← Cloud repos`, `Refresh`, `Search repositories`, and full keyboard navigation (`↑`/`↓`, `Enter`, `Escape` clearing search then returning to Folders). Uncloned repositories appear first, leading with `forge_tile` (full-color `ProviderLogo` for unambiguous hosts, `Icon::Code` for Gitea/Forgejo or unknown hosts) and a single muted `owner · host` subtitle, with no `CLOUD` pill. Repositories already present on the active computer appear below under a quiet `Already on <Computer>` / `Already on this computer` header so they are never silently missing, and picking one selects the existing local checkout without re-cloning. A host-side cache (~200 recent repos per host) makes typing instant, with a 300ms debounced remote search (`forge.repos` with `search_remote: true`) firing for queries of 2+ characters even when partial cached matches exist (and for 1-character misses). In the Command Palette, `Browse cloud repos` opens `Repos` mode with `Code hosts` first (or `Settings → Connectors` when no code host is connected), and `Repos` mode triggers the same partial-match remote search.
- **Non-blocking fetch & durable retry:** Selecting a cloud repo sets the draft target immediately so the person can type and send right away. `icebowd` lazily fetches a partial clone (`git clone --filter=blob:none --no-checkout`) under `<ICEBOW_HOME>/repos/<host>/<leaf>-<hash8>` with a `!`-prefixed repo-local `icebowd git-credential` helper, detaches `HEAD` at `origin/HEAD` while removing the locked local default branch, registers the repo as a `managed` `Project`, and always creates a linked session worktree (reporting a quiet moment if `icebow.json` setup hooks were skipped). Any failure or daemon restart mid-fetch persists `PrepareFailure` and shows inline `Retry` (`sessions.retryPrepare`) and, on auth errors, `Reconnect <Forge>` in the stopped session strip without duplicating turn 1's message.
- **Cross-machine switching & honest location:** Switching `MachinePicker` resolves a cloud-repo target to a matching checkout on the target computer when present, preserves the cloud target when the target advertises `Feature::ManagedRepos` and has that forge connected (`Will fetch <name>`), and never sends `Saying.repos` to older hosts. Open-session place chips label managed copies as `Managed copy on <Computer>`.
- **Safe manual cleanup:** `Settings → Projects` separates user `Folders` from `Managed repos`, showing disk usage and an in-place two-step `Remove…` → `Cancel` / `Delete local copy` confirmation that blocks while active sessions run and warns explicitly about linked worktrees, uncommitted edits, unpushed commits (including detached HEADs), and stashes.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| `WherePicker` / `MachinePicker` open & close | Existing `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit) on desktop; native `FormSheet` on mobile | Instant / platform reduced motion |
| Fixed `Browse cloud repos…` & `Add a folder…` footer rows | Existing `tile_row` hover wash (`INSTANT`, ease-out) | Instant state swap |
| `Folders` ↔ `Cloud repos` / `Devices` / `Browsing` view switch | Swaps in place inside the popover/sheet without jumping the trigger anchor | Same |
| Cloud repo row hover, keyboard highlight (`Ink::Selection`) & selection | `transition_all` (`INSTANT`, ease-out) | Instant state swap |
| `Back`, `Refresh`, `Retry` & `Connect a code host` actions | Shared `small_icon_button` / `ui::button` hover wash & `press_scale` (`INSTANT`, ease-out) | Instant, no scale |
| Remote-search / refresh status line & error banner | In-place mount/update above the list without shifting the search field or header | Instant |
| Timeline `Busy` progress label (`Fetching…` → `Preparing worktree…`) | In-place text update inside existing `Busy` strip (no layout shift) | Same static update |
| Timeline inline `PrepareFailure` strip actions (`Retry` / `Reconnect`) | In-place conditional mount using shared `ui::button` / `icon_action_button` (`INSTANT`, `press_scale`) | Instant, no scale |
| `Settings → Projects` managed repo inline `Remove…` ↔ confirm step | In-place action & warning swap inside the same `Managed repos` card | Instant |

# Pictures a step looked at

A step that looked at a picture shows its thumbnail on the row, in place of the file's glyph; a step that names no file (a tool's screenshot) shows it beside the row. The picture is the copy the host kept when the step ran, so a file written over or deleted since changes nothing. While the steps are shown each picture belongs to its row; folded, the work keeps its strip of large pictures. The person's own attachment looked at again shows on its row only.

With a pointer, resting on the thumbnail shows a card above it (`Placement::Top`, `300ms`, at once while another was just open) with the picture, its name and its path; the card flips below where there is no room and stays inside the window. Phones and tablets have no card. Pressing the thumbnail, the chip or the card's picture opens the picture in the stage, headed `As seen at this step · 2 of 3`, with the stretch's others to turn to and `Open the file as it is now`; pressing it there opens the full-screen picture viewer.

A step that looked at a picture none was kept of says `no copy kept`, and pressing it opens the file as before.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Preview card opening and closing | None: it appears and goes at once after its delay | Same |
| Thumbnail and stage picture loading | Image view's own load over the `muted` tile (stage: `fade_duration(180.0)`) | Instant |

# Interface language (i18n)

Icebow ships bundled locale catalogs in `locales/` (`en`, `zh-Hans`, `zh-Hant`, `ja`, `ko`, `fr`, `es`) integrated with NSH's reactive `i18n` layer (`set_locale`, `Translations`, native menu localization, and CJK text-shaping locale). The `Language` picker sits at the top of `Settings → General → App` on every platform (desktop, tablet, and phone), showing each explicit language in its own native name alongside a localized subtitle when it differs, plus `System` to follow the OS language. Changing the language updates all reactive labels, segmented controls, tabs, tray/Dock menus, and native Edit/Window menus in place without losing state or restarting.

Sentences the host writes in English (step notes, live status, request cards, permission and instruction names, common agent option words) are matched against the `host.*` catalog entries and said in the chosen language at display time (`said()` in `src/prefs/i18n/host_words.rs`), so sessions kept before follow the language too. Text written by people or agents, instruction bodies sent to agents, and prompts and replies addressed to agents stay as written.

The `Notifications` switch sits in `Settings → General → App`, below `Language`, on every platform.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Language picker popover / native menu open & close | Shared `pick` (`PickStyle::Standard`: popover `BASE` ease-out enter, `INSTANT` ease-in exit on desktop; native system menu on touch) | Instant open/close |
| Live text and control re-localization after selecting a language | Updates in place without remounting or shifting scroll position | Instant |

# Parallel Agent Tree (Inline Subagents & Team Roster)

Delegated parallel subagents (`subagents_card` in `src/ui/session/turn/subagents.rs`) and multi-session teams (`TeamSurface` in `src/screens/sessions/team.rs`) share one unified quiet card (`src/ui/session/parallel_tree.rs`) matching `todos_card`, backed by persisted bounded sub-step history and start/finish timestamps (`StepSubagent.steps`, `started_ms`, `finished_ms`, and `TeamMember.created_ms`):

- **Single unified card surface & subtle top-edge sheen:** Replaces nested double cards, inverted header squares, and redundant footers with one `theme().card` surface (`Corner::Medium`, `1px` `theme().border`, `overflow_hidden`). While any agent is active, a subtle `1.5px` GPU top-edge live sheen (`EDGE_SHEEN_WGSL`) glides quietly along the card's upper border and unmounts cleanly once all agents settle.
- **Smart single-agent vs. parallel cluster layout:** When a single delegated subagent runs, its role promotes directly to the card's top row with one `crisp_ring`, a localized quiet subtitle (`Subagent · Running` or metadata, transitioning to the 1-line outcome on finish), a single `tabular_nums` elapsed timer, and a disclosure chevron when expandable. When 2+ subagents run in parallel (or in the Team roster), a compact hairline-divided cluster header (`Icon::Fork` / `Icon::People`, title, inline tone-tinted summary, cluster wall-clock elapsed time) sits above inset-hairline-separated rows (`36pt` text spine).
- **Straight hairline step rails (no dangling elbows or empty skeletons):** Real streamed sub-steps render along a clean `1px` vertical hairline rail aligned directly beneath the `16pt` leading status mark center (`19.5pt` rail, `36pt` text spine). Running agents with no streamed sub-steps stay quiet as a single clean row with no second spinner or pulsing blank skeleton bar.
- **Smooth completion & drill-down:** When an agent finishes, its `crisp_ring` settles cleanly into `Icon::Check` (`Ink::Success`) or `Icon::Close` (`destructive`), streamed sub-steps fold away smoothly after a brief `300ms` beat into the 1-line outcome subtitle, and tapping any row expands its full step trail plus structured `BRIEF` / `RESULT` drawer (aligned to the `36pt` spine).

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Card top-edge live sheen (`top_edge_sheen`) while any agent is active | GPU `shader_effect` (`EDGE_SHEEN_WGSL`, `1.5px` top strip over `Ink::Live`), mounted via `line_arrives` only while active | Quiet static `1.5px` hairline (`Ink::Live` at `0.32` opacity) |
| Live agent status mark (`crisp_ring` → `Check` / `Close`) | `crisp_ring` (`MotionPreset::Spin`) while running; crisp `tree_mark_settles` (`200ms`, ease-out, scale `0.76→1.0` + opacity `0→1`) on live settle | Static arc while running; instant swap on settle |
| Sub-step row arrival on straight rail | `motion::tree_row_arrives` (opacity `0→1`, `TranslateY` `4→0`, `BASE`, ease-out) | Instant appear |
| Rail & header glyph tone shift (`Live` → `Success` / `Attention` / `Failed`) | `transition_colors` (`BASE`, ease-out) | Instant color swap |
| Active sub-step label luminance sweep | GPU `shader_effect` (`SHIMMER_WGSL`, calm `0.45` highlight over `sample_content`, active step only) | Static `foreground` text |
| Branch completion auto-collapse & manual toggle | Updates layout in place (no `LayoutAnimation` jump); revealed Brief/Result drawer fades in with `line_arrives` (`BASE`, ease-out), matching `step_drawer` and `todos_card` | Instant expand/collapse |
| Live per-agent & cluster header elapsed timer (`0.3s` → `14m 42s`) | No motion (in-place `tabular_nums()` update at 100ms while active, frozen on settle) | Same |
| Cluster header, agent row, Copy & Stop button hover/press | Shared button/pressable hover wash & `press_scale` (`INSTANT`, ease-out) | Instant wash, no scale |

# Official Rex Client Parity (Drag `+`, Pairing, Minimap, Stability & Performance)

Adopts the core interaction, reliability, and performance designs from the official Rex client across Icebow's Rex panel, Network settings, terminal, and composer:

- **Unified draggable `+` (`rex-plus-button`):** In the desktop Rex sessions search row and mobile/tablet Rex dock, tapping or keyboard-activating `+` opens a menu (`New Tab`, `New Session`, `Add Server`), while dragging `+` past 10 pt highlights hovered session pill cards (`+ Tab in <session>`) or host headers (`+ Session on <host>`) and drops to create immediately (canceling cleanly if released back over the `+` button).
- **QR / `rex://pair` pairing, auto-filled name & suggested icon, multi-address SSH fallback, and SSH login links:** `rex://` is registered alongside `icebow1` (`nsh.json`, Android), and all `rex://pair` deep links and QR scans show an explicit confirmation modal listing every primary and fallback address before calling `Call::RexAddHost` (waiting for the daemon's real response). Paired phones/devices can add and edit Rex hosts (`Call::RexAddHost` / `Call::RexUpdateHost`) while removal stays host-local. Auto-fill honors `welcome.server_name` / `welcome.server_icon` before falling back to `suggest_rex_host_icon`, `update_host` validates endpoints atomically and preserves per-fallback ports, `Copy CLI`/`Copy MCP` confirm via toast, and SSH login banners (including 15 s Tailscale SSH approval timeouts and multi-address fallbacks) preserve `https://` links with tappable buttons and a primary `Open` button when a single safe `https://` link is present.
- **Sessions list stability & auto-scroll:** Rex servers and sessions stay in stable order in `All` (populated sessions alphabetically above empty sessions, preventing status-change jumps), collapsing a session updates in place without global layout animation, pill edge corners track `idx`/`len` reactively when tabs close, row text shrinks inside `overflow_hidden` cards, and user-initiated session/tab creations (`Host::started_session`, `RexCache.start_seq` / `added_seq`) auto-scroll into view via `ElementRef::reveal`.
- **Pane minimap, lazy mounting, resize dedup & mobile polish:** `TerminalMiniPane` draws floating windows distinctly over tiled panes and always lifts the focused pane on top (excluding minimized layers); multi-pane sessions parallelize daemon metadata RPCs, cache `session.attach`, skip redundant `terminal.format` on healthy streams (failing safely if all metadata RPCs error), and lazy-mount Ghostty terminals to active ±1 neighbors; tab switches skip redundant PTY resizes across lazy unmount/unwatch cycles via `RexTerminalFeed.last_known_server_sizes` and daemon `is_already_sized`; iPad split panes fit alt-screen programs above the keyboard while shells follow the cursor; iPhone right-swipe on pane 0 returns to sessions; terminal rows clip edge cells cleanly; composer prose honors iOS smart punctuation and keeps Send reliable during IME composition and turn transitions; and iOS menu buttons explicitly dismiss open context menus on detach/rotation. *(Direct cross-host pane bypass #9 is deferred until Rex publishes the cross-host block wire fields; OSC 7 only reports CWD `file://hostname/path`.)*

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Drag `+` floating ghost pill (`rex-plus-drag-overlay`) | Direct 1:1 GPU `AnimatedValue` (`bind_translate_x` / `bind_translate_y`) converted into overlay-local coordinates, centered & clamped inside viewport bounds (`68pt` finger clearance on touch, `16pt` on desktop) + `Haptic::Selection` on target hover | Same 1:1 pointer tracking |
| Drag `+` target highlight on session card / host header | In-place border (`theme().ring`) & subtle wash highlight | Instant |
| `+` quick menu popover | Shared `animate_popover` (`BASE` ease-out enter, `INSTANT` ease-in exit) | Instant open/close |
| Session group collapse / expand & tab close | Updates in place without global layout jump | Instant |
| Newly created session auto-scroll | `ElementRef::reveal` (`ScrollAlignment::Nearest`, `animated(!reduce_motion())`) | Instant jump |
| Minimap floating pane elevation & focused z-lift | Instant z-order & `transition_colors` (`INSTANT`, ease-out) | Instant |

# Icebow's own updates

A packaged Icebow looks for a newer release shortly after it starts and twice a day after that (`src/updates.rs`). Nothing is said while there is nothing to know. A release found is one line at the foot of the desktop sidebar (`update_strip`), which opens `Settings → About`: there its version and notes, `Skip this version` and one Primary, `Update`. A release downloaded installs as Icebow quits, or at once with `Restart Icebow`. `Install updates automatically` brings a release without asking. Only a look the person asked for says that it failed or that there is nothing newer. After an update the same line says so once, and `What's new` in About keeps the notes of the version that runs.

The host goes on from before an update (`src/desk/host_update.rs`). While nothing runs in it, Icebow starts it again at the new version by itself. While an agent works, waits for an answer or a terminal is open, it is left alone: the sidebar line and a row in About say so and what a restart ends.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| Update line at the foot of the sidebar appearing, changing its words and going | No motion (mounts, updates and unmounts in place) | Same |
| Update line hover & press | Shared strip wash (`INSTANT`, ease-out), as the offline computers line | Instant |
| How much of a release has come | In-place text update | Same |
