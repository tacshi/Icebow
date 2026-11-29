# Typefaces

The three typefaces Tern ships (DESIGN.md, "Type"). Each is a variable
font under the SIL Open Font License 1.1, and its `OFL.txt` sits beside it
and ships with the app.

| Folder | Family | Used for | From |
| --- | --- | --- | --- |
| `geist/` | Geist | The interface | `ofl/geist/Geist[wght].ttf` |
| `archivo/` | Archivo | The wordmark, sheet titles, headings | `ofl/archivo/Archivo[wdth,wght].ttf` |
| `jetbrains-mono/` | JetBrains Mono | The terminal, commands, paths | `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` |

Fetched from the `main` branch of
<https://github.com/google/fonts>, and renamed without the axis list so the
paths are plain: Geist and JetBrains Mono on 2026-11-28, Archivo on
2026-11-29, when it took Bricolage Grotesque's place. The files are unchanged.

NSH registers every font under `assets/` before the first frame
(`registry.assets(assets!())` in `src/lib.rs`). `theme.json` names the
interface and monospace families; a test in `src/ui/text.rs` fails if a name
there stops matching the family inside the file.
