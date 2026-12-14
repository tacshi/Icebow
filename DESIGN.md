# Goals in the session inbox

Use the shared button hover and press feedback for disclosure, goal edits and session navigation. Keep expanded details inline so the surrounding inbox stays accessible. Use the existing session navigation transition when opening linked work. In reduced motion, preserve state changes without movement.

# Completion review

Keep review details inline under the answer. Use shared press feedback and the existing command drawer entrance for evidence. Acceptance updates in place without navigating away or moving the session.

# Recovery of turns that stop by themselves

Show a waiting retry in the existing stopped strip under the conversation, with Retry now as the primary action and Don't retry beside it, both with shared press feedback. The retry starting replaces the strip with the live working row, and giving up turns the strip back into Resume with the failover card below it. State changes happen in place, without extra movement, also in reduced motion.

# TV Remote hint strip

Keep the docked hint strip in place behind modal overlays (`cover_layer`) so opening or closing palettes, sheets, or the TV Remote Guide never shifts the workspace beneath the scrim. When the strip itself expands or collapses across remote modes, glide its clipped slot height with a scoped `LayoutAnimation` (`SINK` ease-out opening, `INSTANT` ease-in closing) while fading its content over `INSTANT`; update zone and shortcut copy in place while open. In reduced motion, height and visibility update at once without fade or layout motion.
