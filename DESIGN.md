# Design rules

What holds everywhere in Icebow. What each feature looks like, with its motion inventory, is in [docs/design/features.md](docs/design/features.md). Change that file with the feature; change this one only when a rule changes.

## What is said

- Say what happened, not what was attempted: `Sent` only once the host has it, `Connected` only when it is known.
- A failure is always shown, says why, and offers the way on. It stays until the person acts on it.
- Confirm once. Where the result itself is in view, that is the confirmation.
- Mark exceptions, not health: a row that is fine carries no badge.
- Never say the same thing twice on one screen: not a title and its field, not a heading and its bar.
- A number says what it counts: `64% left`, not `64%` alone.
- What an agent or a person wrote as Markdown is shown as Markdown. A one-line preview of it leaves the marks out.
- Say where work happens when it is not where the person would look: another computer, a separate folder.

## What the person has

- Nothing written is lost: not to an update, a closed app, or a message that failed to send.
- The view does not move by itself once the person has scrolled away. It follows again when they return to the end or send something.
- What updates does so in place. Nothing below it shifts, and nothing half written, open or selected is reset.
- One `Variant::Primary` for each decision, or none where there is nothing to decide. What destroys asks a second time, in place.

## Reach

- What leaves the computer is private unless the person chooses otherwise, and closes by itself.
- Quota, sign-ins and settings belong to an account, not to a provider: two accounts are two rows, each naming its computer.

## Layout

- A panel that fills the window uses the width: a list beside what is chosen, not one column stretched. Text stays 660pt wide at most.
- Touch targets are at least 44pt on iOS and 48dp on Android, extended with `hit_slop` where the drawing is smaller.
- A corner inside another is concentric with it.
- `pb_keyboard()` sets the bottom padding: never put it on what has padding of its own.

## Colour

- Colours are tokens (`src/ui/tokens.rs`), and each has one meaning: orange waits for the person, green succeeded, red failed or destroys, the live colour is working or a link.
- Words have a contrast of 4.5 to 1 against what is behind them, in light and dark, also in the person's own accent colour. Colour is never the only sign.

## Motion

- Use the shared tokens (`INSTANT`, `BASE`, `SINK`) and the shared press feedback. Animate transforms and opacity; a change of layout glides only where it would otherwise jump.
- Every motion has a still version for reduced motion. List both in the feature's motion inventory.

## Reaching everything

- Whatever a pointer can do, the keyboard, the TV Remote and a screen reader can do: a label, a role, and a place in the focus order.
