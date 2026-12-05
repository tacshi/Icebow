# The mark

A live dot held over the Line: a body poised over a calm surface before the turn,
and the app's own two parts, what is alive over where you say what you want.
A pill, and over its right half a dot, on a tile.

![The mark and its four icons](plate.png)

The app's icon is the mark in one of four colourings, chosen in Settings,
under Appearance, for each device:

| Icon | Tile | Line | Dot |
|---|---|---|---|
| Ink (packaged) | ink | paper | teal |
| Sea | teal | paper | sun |
| Sun | sun | ink | teal |
| Night | ink | paper | sun |

The colours are `icon-*` in `theme.json`, the same by day and by night.

## Where it lives

- `src/ui/settings.rs` draws the mark in the app (Settings shows each icon as it
  looks); `src/presence/app_icon.rs` names the four and gives the Dock the one chosen.
- `src/presence/app_icon/<name>.png`: each icon as a Mac shows it, its tile on Apple's grid
  with a shadow like the Dock's other icons, for the Dock and for
  `scripts/build-macos.sh`. `src/presence/app_icon/ink-windows.png`: Ink as a PC shows it,
  its tile rounded out to the picture's edges like the icons beside it on a
  taskbar, for `scripts/build-windows.ps1`.
  `src/presence/app_icon/ink-square.png`: full bleed, for `nsh.json`'s
  `"icon"`, which a phone's system rounds itself. `packaging/ios/icons/`: the other
  three, full bleed, at the sizes an iPhone and an iPad look for.
- `docs/brand/icons.py` draws all of them from one drawing: run it after a
  change to the mark or its colours.
- `philosophy.md`: what the mark is meant to feel like.

## On a phone

iOS changes an app's icon only to an alternate icon its Info.plist names
(`CFBundleAlternateIcons`), and NSH writes the icons' part of the Info.plist
itself, from `nsh.json`'s one `"icon"`, refusing one given in `ios.infoPlist`.
So `scripts/run-ios.sh` and `scripts/run-simulator.sh` add the other three
after NSH has packaged the app: `scripts/ios-icons.sh` puts their pictures
(`packaging/ios/icons/`) beside the program, names them in the Info.plist
beside NSH's own, and signs the app again. The app offers the choice where
they are there; a build made any other way (`nsh run`) shows Ink and does not
offer it.
