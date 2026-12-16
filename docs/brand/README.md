# The mark

The **Polar** mark: two interlocking curved facets—a primary glacial arch meeting a refracted
companion wing along an exact 45° tangential cut, catching a whisper of warm solar dispersion.

![The Polar mark and its four colourways](plate.png)

The app's icon ships in four colourways, chosen in Settings, under Appearance, for each device:

| Icon | Tile | Primary wing | Companion wing |
|---|---|---|---|
| Midnight (packaged) | deep glacier cobalt | snow white | arctic cyan |
| Frost | crisp snow alabaster | deep navy | sky cyan |
| Glacier | arctic cerulean | snow white | glacier aqua |
| Obsidian | matte ink | snow white | cool steel ice |

## Where it lives

- `src/presence/app_icon.rs` holds the shared Polar vector geometry for Settings swatches and the
  macOS/Windows menu bar & system tray glyphs, and dispatches Dock/iOS icon changes.
- `src/ui/settings/choices.rs` and `src/screens/settings/general.rs` render the four Polar swatches
  in Settings.
- `src/presence/app_icon/<name>.png`: each icon as a Mac shows it, its tile on Apple's grid with a
  shadow like the Dock's other icons, for the Dock and for `scripts/build-macos.sh`.
  `src/presence/app_icon/midnight-windows.png`: Midnight as a PC shows it, rounded out to the
  picture's edges for `scripts/build-windows.ps1`.
  `src/presence/app_icon/midnight-square.png`: full bleed, for `nsh.json`'s `"icon"`, which a
  phone's system rounds itself. `packaging/ios/icons/`: the other three (`frost`, `glacier`,
  `obsidian`), full bleed, at the sizes an iPhone and an iPad look for.
- `docs/brand/icons.py` draws all of them from one Polar SVG definition: run it after any change to
  the mark or its colourways.

## On a phone

iOS changes an app's icon only to an alternate icon its Info.plist names
(`CFBundleAlternateIcons`), and NSH writes the icons' part of the Info.plist itself, from
`nsh.json`'s one `"icon"`, refusing one given in `ios.infoPlist`. So `scripts/run-ios.sh` and
`scripts/run-simulator.sh` add the other three after NSH has packaged the app:
`scripts/ios-icons.sh` puts their pictures (`packaging/ios/icons/`) beside the program, names them
in the Info.plist beside NSH's own, and signs the app again. The app offers the choice where they
are there; a build made any other way (`nsh run`) shows Midnight and does not offer it.
