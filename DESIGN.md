# Completion review

Keep review details inline under the answer. Use shared press feedback and the existing command drawer entrance for evidence. Acceptance updates in place without navigating away or moving the session.

# Recovery of turns that stop by themselves

Show a waiting retry in the existing stopped strip under the conversation, with Retry now as the primary action and Don't retry beside it, both with shared press feedback. The retry starting replaces the strip with the live working row, and giving up turns the strip back into Resume with the failover card below it. State changes happen in place, without extra movement, also in reduced motion.

# TV Remote hint strip

Keep the docked hint strip in place behind modal overlays (`cover_layer`) so opening or closing palettes, sheets, or the TV Remote Guide never shifts the workspace beneath the scrim. When the strip itself expands or collapses across remote modes, glide its clipped slot height with a scoped `LayoutAnimation` (`SINK` ease-out opening, `INSTANT` ease-in closing) while fading its content over `INSTANT`; update zone and shortcut copy in place while open. In reduced motion, height and visibility update at once without fade or layout motion.

# Sidebar Sessions | Rex tabs

When a Rex server is configured, a two-segment `Sessions | Rex` tab switcher sits at the top of the sidebar above Search, replacing the top-bar `New Rex session` button and separating task-scoped Alton sessions from persistent server-grouped Rex sessions.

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
| Horizontal tab swipe drag on iPad Rex | Direct 1:1 GPU translation via `AnimatedValue` (`bind_translate_x`) driven by `pan_values` | 1:1 follow, instant commit |
| Swipe commit exit / snap-back | `AnimatedValue::timing` (`swipe_exit`) on commit; `AnimatedValue::spring` (`swipe_spring`) on cancel | Jumps immediately |
| Transient top-right spatial minimap HUD | `Motion` (`minimap_enters` / `minimap_leaves`) + active tile color transition (`INSTANT`, ease-out) | Instant show/hide |
| Touch pane header & dock button press | Color transition & `press_scale(true)` (`INSTANT`, ease-out) | No scale, instant wash |

# Phone capsule composer

On single-pane phones (`!is_desktop() && !panes()`), the bottom composer collapses into a 44pt floating capsule (`22pt` radius, concentric with the `32pt` inline Talk/Stop/Send circles) paired with a `38pt` external circular `+` button (`44pt`/`48dp` touch targets via `hit_slop`). Attachments, agent/model options, and the context compaction sheet combine into one native platform menu on `+` (with a quiet top-right status dot when context reaches 70%+), while open-session host/project/branch context moves into a single-line subtitle beneath the system navigation bar title and new-session folder/branch chips appear compactly above the capsule only while composing.

## Motion inventory

| Change | Tool & tokens | Reduced motion |
| --- | --- | --- |
| External `+` button & inline capsule Talk/Stop/Send press | Background wash & `press_scale(true)` (`INSTANT`, ease-out) | No scale, instant wash |
| Capsule focus border & listening destructive border tint | Border color transition (`INSTANT`, ease-out) | Instant |
| Voice dictation waveform bars inside 32pt `Done` pill | Height transition (`INSTANT`, ease-out) driven by `voice_level` | Static idle bar heights |
| `+` native menu & Context `FormSheet` presentation | Native system menu & `ModalPresentation::FormSheet` sheet physics | Platform reduced-motion presentation |
| Context warning dot on `+` (>= 70% / >= 88%) | Updates in place alongside accessible label | Instant |



