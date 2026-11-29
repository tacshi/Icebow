"""Draws Tern's app icons: a live dot held over the Line, on a tile, in four colourings.

    python3 docs/brand/icons.py

writes, from the one drawing below:

    src/app_icon/<name>.png        1024 px on Apple's grid, a tile inset with a shadow like the
                                   Dock's other icons: the Dock (src/app_icon/macos.rs) and
                                   scripts/build-macos.sh
    src/app_icon/ink-windows.png   1024 px, the tile rounded out to its edges like the icons
                                   beside it on a taskbar, for scripts/build-windows.ps1
    src/app_icon/ink-square.png    1024 px, full bleed, for nsh.json's "icon": a phone's system
                                   rounds it itself
    packaging/ios/icons/<name><size>.png
                                   the other three, full bleed, at each size iOS looks for: the
                                   alternate icons scripts/ios-icons.sh puts in an iPhone build

It needs rsvg-convert (librsvg). The colours are theme.json's `icon-*`, and the drawing is the
one `src/ui/settings.rs` lays out.
"""

import os
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "src", "app_icon")
IOS = os.path.join(ROOT, "packaging", "ios", "icons")

# The names and sizes iOS looks for an icon file under, as Xcode writes them: an iPhone's home
# screen at 2x and 3x, an iPad's and an iPad Pro's at 2x.
IOS_SIZES = {"60x60@2x": 120, "60x60@3x": 180, "76x76@2x~ipad": 152, "83.5x83.5@2x~ipad": 167}

INK, PAPER, LIVE, SEA, SUN = "#1B1B18", "#FAF9F6", "#5FD0C5", "#0E7C6B", "#EFC52E"

# Each icon: its tile, the Line, and the dot (src/app_icon.rs, `AppIcon::colours`).
ICONS = {
    "ink": (INK, PAPER, LIVE),
    "sea": (SEA, PAPER, SUN),
    "sun": (SUN, INK, SEA),
    "night": (INK, PAPER, SUN),
}


def mark(line, dot):
    """On a 64-unit square, at 90% about its centre: the Line, and over its right half the dot."""
    return (
        '<g transform="translate(32 32) scale(0.9) translate(-32 -32)">'
        f'<rect x="9" y="39" width="46" height="9" rx="4.5" fill="{line}"/>'
        f'<circle cx="42" cy="23.5" r="8" fill="{dot}"/></g>'
    )


def full_bleed(tile, line, dot):
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">'
        f'<rect width="64" height="64" fill="{tile}"/>{mark(line, dot)}</svg>'
    )


# How far a computer's tile stands in from each side of its 1024 px canvas. A Mac's Dock draws
# every icon on Apple's grid, an 824 px tile with room around it for a shadow; Windows' taskbar
# draws its icons out to their edges.
MAC_INSET = 100
WINDOWS_INSET = 0


def desktop(tile, line, dot, inset):
    """A computer's icon: the tile `inset` px in from the canvas's edges, with the corners of the
    icon shape Settings shows (`ICON_CORNER` in src/ui/settings.rs), and a soft shadow below it
    where there is room for one."""
    side = 1024
    body = side - 2 * inset
    shadow, cast = "", ""
    if inset:
        shadow = (
            '<defs><filter id="s" x="-20%" y="-20%" width="140%" height="140%">'
            '<feDropShadow dx="0" dy="10" stdDeviation="12" flood-color="#000" flood-opacity="0.3"/></filter></defs>'
        )
        cast = ' filter="url(#s)"'
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}">{shadow}'
        f'<rect x="{inset}" y="{inset}" width="{body}" height="{body}" rx="{body * 0.2237:.1f}" fill="{tile}"{cast}/>'
        f'<g transform="translate({inset} {inset}) scale({body / 64})">{mark(line, dot)}</g></svg>'
    )


def render(svg, out, px=1024):
    os.makedirs(os.path.dirname(out), exist_ok=True)
    subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), "-o", out], input=svg.encode(), check=True)


for name, colours in ICONS.items():
    render(desktop(*colours, MAC_INSET), os.path.join(OUT, f"{name}.png"))
    if name != "ink":
        for size, px in IOS_SIZES.items():
            render(full_bleed(*colours), os.path.join(IOS, f"{name}{size}.png"), px)
render(desktop(*ICONS["ink"], WINDOWS_INSET), os.path.join(OUT, "ink-windows.png"))
render(full_bleed(*ICONS["ink"]), os.path.join(OUT, "ink-square.png"))
