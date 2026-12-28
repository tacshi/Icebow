# The mark

An agent under its **icebow**, at its bench: a dome of ice with two eyes glancing at the work, the
pale bow that light makes in ice crystals standing over it, and both hands on a workbench of glass
that the bow shows through.

![The mark, its four colourways and its one-colour glyph](plate.png)

The app's icon ships in four colourways, chosen in Settings, under Appearance, for each device:

| Icon | Sky | Bow | Bench |
|---|---|---|---|
| Glacier (packaged) | ultramarine into violet | ice blue to rose | bright ice |
| Midnight | polar night | ice blue to rose | deep water |
| Frost | morning snow | ice blue to rose | clear ice |
| Obsidian | graphite | silver | smoked glass |

In the menu bar and the system tray the mark is one colour, and the bow alone takes the colour of
what the sessions are doing: blue while one runs, amber when one needs the person.

## Where it lives

- `docs/brand/icons.py` draws every picture below from one scene, with the glass of
  `docs/brand/glass.py`: run it after any change to the scene or its colourways. It needs Python
  with numpy, scipy and pillow.
- `src/presence/app_icon/<name>.png`: each icon as a Mac shows it, its tile on Apple's grid with a
  shadow like the Dock's other icons, for the Dock and for `scripts/build-macos.sh`.
  `src/presence/app_icon/glacier-windows.png`: Glacier as a PC shows it, rounded out to the
  picture's edges for `scripts/build-windows.ps1`.
  `src/presence/app_icon/glacier-square.png`: full bleed, for `nsh.json`'s `"icon"`, which a
  phone's system rounds itself. `packaging/ios/icons/`: the other three (`midnight`, `frost`,
  `obsidian`), full bleed, at the sizes an iPhone and an iPad look for.
- `src/presence/app_icon.rs` draws the same scene flat, without the glass, for the swatches in
  Settings, holds the one-colour glyph of the macOS menu bar and the Windows system tray, and
  changes the icon in the Dock and on iOS.
- `src/ui/icons/character.rs` draws the agent at its bench on its own, for the `No project` rows.
- `packaging/ios/widgets/IcebowMark.swift` draws both, flat scene and glyph, for the iOS widgets.

## On a phone

iOS changes an app's icon only to an alternate icon its Info.plist names
(`CFBundleAlternateIcons`), and NSH writes the icons' part of the Info.plist itself, from
`nsh.json`'s one `"icon"`, refusing one given in `ios.infoPlist`. So `scripts/run-ios.sh` and
`scripts/run-simulator.sh` add the other three after NSH has packaged the app:
`scripts/ios-icons.sh` puts their pictures (`packaging/ios/icons/`) beside the program, names them
in the Info.plist beside NSH's own, and signs the app again. The app offers the choice where they
are there; a build made any other way (`nsh run`) shows Glacier and does not offer it.
