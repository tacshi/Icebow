import os
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "src", "app_icon")
IOS = os.path.join(ROOT, "packaging", "ios", "icons")

IOS_SIZES = {"60x60@2x": 120, "60x60@3x": 180, "76x76@2x~ipad": 152, "83.5x83.5@2x~ipad": 167}

INK, PAPER, LIVE, SEA, SUN = "#1B1B18", "#FAF9F6", "#5FD0C5", "#0E7C6B", "#EFC52E"

ICONS = {
    "ink": (INK, PAPER, LIVE),
    "sea": (SEA, PAPER, SUN),
    "sun": (SUN, INK, SEA),
    "night": (INK, PAPER, SUN),
}


def mark(line, dot):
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


MAC_INSET = 100
WINDOWS_INSET = 0


def desktop(tile, line, dot, inset):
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
