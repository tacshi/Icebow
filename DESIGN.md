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

