import math
import os
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "src", "presence", "app_icon")
IOS = os.path.join(ROOT, "packaging", "ios", "icons")

IOS_SIZES = {"60x60@2x": 120, "60x60@3x": 180, "76x76@2x~ipad": 152, "83.5x83.5@2x~ipad": 167}

# Exact Polar geometry in 1024x1024 coordinates:
# Shared inner arch circle, offset left/right outer arcs, exact 45-deg tangential bevel cut,
# and symmetric +/-21-deg architectural base terminals.
CYAN_PATH = (
    "M 578.33,356.49 A 338.12,338.12 0 0,1 846.83,735.12 "
    "L 711.78,683.76 A 201.16,201.16 0 0,0 369.76,565.06 Z"
)
SHADOW_PATH = "M 677.45,257.36 L 712.26,292.17 L 324.56,679.86 L 289.76,645.06 Z"
BEVEL_PATH = (
    "M 637.45,297.36 L 637.45,316.28 L 430.22,523.52 "
    "A 201.16,201.16 0 0,0 369.76,565.06 Z"
)
WHITE_PATH = (
    "M 175.02,735.12 A 383.06,383.06 0 0,1 637.45,297.36 "
    "L 369.76,565.06 A 201.16,201.16 0 0,0 312.22,683.76 Z"
)

ICONS = {
    "midnight": {
        "bg0": "#0E2444",
        "bg1": "#081730",
        "bg2": "#050E1E",
        "glow": "#22579A",
        "glow_op": "0.24",
        "wl0": "#FFFFFF",
        "wl1": "#EEF5FB",
        "wr0": "#67DBFF",
        "wr1": "#36B8EB",
        "shadow": "#10679E",
        "shadow_op": "0.34",
        "bev0": "#6EE2FF",
        "bev1": "#F7C59E",
        "bev2": "#BEEBFF",
        "rim": "rgba(255,255,255,0.12)",
    },
    "frost": {
        "bg0": "#F8FBFF",
        "bg1": "#EEF4FA",
        "bg2": "#E3ECF6",
        "glow": "#B8DCFA",
        "glow_op": "0.32",
        "wl0": "#122B4F",
        "wl1": "#0A1B35",
        "wr0": "#3BC3F3",
        "wr1": "#1C97D8",
        "shadow": "#094270",
        "shadow_op": "0.28",
        "bev0": "#7CE4FF",
        "bev1": "#F6B483",
        "bev2": "#6AD3F8",
        "rim": "rgba(15,28,52,0.10)",
    },
    "glacier": {
        "bg0": "#1876C9",
        "bg1": "#0E5296",
        "bg2": "#09376B",
        "glow": "#64D2FF",
        "glow_op": "0.24",
        "wl0": "#FFFFFF",
        "wl1": "#EDF7FF",
        "wr0": "#8CE8FF",
        "wr1": "#4CC7F4",
        "shadow": "#0B588C",
        "shadow_op": "0.32",
        "bev0": "#B2F2FF",
        "bev1": "#FFD0A8",
        "bev2": "#A8ECFF",
        "rim": "rgba(255,255,255,0.16)",
    },
    "obsidian": {
        "bg0": "#191C24",
        "bg1": "#11131A",
        "bg2": "#0B0C11",
        "glow": "#3C465E",
        "glow_op": "0.20",
        "wl0": "#FFFFFF",
        "wl1": "#E8EDF5",
        "wr0": "#9AA8BE",
        "wr1": "#738299",
        "shadow": "#242B38",
        "shadow_op": "0.42",
        "bev0": "#D2E2FA",
        "bev1": "#F0CBAE",
        "bev2": "#BCCCE2",
        "rim": "rgba(255,255,255,0.12)",
    },
}

MAC_INSET = 100
WINDOWS_INSET = 0

# macOS draws its own apps' tiles with corners that ease out of the straight edges, each a
# quarter superellipse a third of the tile wide. These two numbers, and the shadow, were
# measured from the icons the Dock shows beside Icebow's, so its tile reads as one of them.
MAC_CORNER = 1 / 3
MAC_CORNER_POWER = 2.7
MAC_SHADOW = '<feDropShadow dx="0" dy="8" stdDeviation="16" flood-color="#000" flood-opacity="0.24"/>'


def polar_defs(c):
    return (
        f'<linearGradient id="bg" x1="0.2" y1="0" x2="0.6" y2="1">'
        f'<stop offset="0" stop-color="{c["bg0"]}"/>'
        f'<stop offset="0.52" stop-color="{c["bg1"]}"/>'
        f'<stop offset="1" stop-color="{c["bg2"]}"/></linearGradient>'
        f'<radialGradient id="glow" cx="0.5" cy="0.34" r="0.62">'
        f'<stop offset="0" stop-color="{c["glow"]}" stop-opacity="{c["glow_op"]}"/>'
        f'<stop offset="1" stop-color="{c["glow"]}" stop-opacity="0"/></radialGradient>'
        f'<linearGradient id="wingL" x1="0.15" y1="0.1" x2="0.85" y2="0.95">'
        f'<stop offset="0" stop-color="{c["wl0"]}"/>'
        f'<stop offset="1" stop-color="{c["wl1"]}"/></linearGradient>'
        f'<linearGradient id="wingR" x1="0.25" y1="0.1" x2="0.85" y2="0.95">'
        f'<stop offset="0" stop-color="{c["wr0"]}"/>'
        f'<stop offset="1" stop-color="{c["wr1"]}"/></linearGradient>'
        f'<linearGradient id="bevel" x1="637.5" y1="297.4" x2="430.2" y2="523.5" gradientUnits="userSpaceOnUse">'
        f'<stop offset="0" stop-color="{c["bev0"]}"/>'
        f'<stop offset="0.22" stop-color="{c["bev0"]}"/>'
        f'<stop offset="0.58" stop-color="{c["bev1"]}"/>'
        f'<stop offset="0.92" stop-color="{c["bev2"]}"/>'
        f'<stop offset="1" stop-color="{c["bev2"]}"/></linearGradient>'
        f'<clipPath id="clipR"><path d="{CYAN_PATH}"/></clipPath>'
    )


def polar_scene(c):
    return (
        '<rect width="1024" height="1024" fill="url(#bg)"/>'
        '<rect width="1024" height="1024" fill="url(#glow)"/>'
        f'<path d="{CYAN_PATH}" fill="url(#wingR)"/>'
        f'<path d="{SHADOW_PATH}" fill="{c["shadow"]}" opacity="{c["shadow_op"]}" clip-path="url(#clipR)"/>'
        f'<path d="{BEVEL_PATH}" fill="url(#bevel)"/>'
        f'<path d="{WHITE_PATH}" fill="url(#wingL)"/>'
    )


def full_bleed(c):
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        f"<defs>{polar_defs(c)}</defs>{polar_scene(c)}</svg>"
    )


def mac_tile_path(inset, side, steps=64):
    body = side - 2 * inset
    reach = body * MAC_CORNER
    near, far = inset + reach, inset + body - reach
    points = []
    for cx, cy, sx, sy in [(far, near, 1, -1), (far, far, 1, 1), (near, far, -1, 1), (near, near, -1, -1)]:
        quarter = [(i / steps) * math.pi / 2 for i in range(steps + 1)]
        if sx != sy:
            quarter.reverse()
        for t in quarter:
            x = reach * math.cos(t) ** (2 / MAC_CORNER_POWER)
            y = reach * math.sin(t) ** (2 / MAC_CORNER_POWER)
            points.append(f"{cx + sx * x:.2f} {cy + sy * y:.2f}")
    return f'M {" L ".join(points)} Z'


def desktop(c, inset):
    side = 1024
    body = side - 2 * inset
    scale = body / 1024.0
    if inset:
        tile_d = mac_tile_path(inset, side)
        defs = (
            f'<defs>{polar_defs(c)}'
            f'<filter id="s" x="-20%" y="-20%" width="140%" height="140%">{MAC_SHADOW}</filter>'
            f'<clipPath id="tile"><path d="{tile_d}"/></clipPath></defs>'
        )
        shadow = f'<path d="{tile_d}" fill="{c["bg1"]}" filter="url(#s)"/>'
        rim = f'<path d="{tile_d}" fill="none" stroke="{c["rim"]}" stroke-width="2"/>'
    else:
        r = f"{side * 0.2237:.1f}"
        defs = f'<defs>{polar_defs(c)}<clipPath id="tile"><rect width="{side}" height="{side}" rx="{r}"/></clipPath></defs>'
        shadow = ""
        rim = ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}">{defs}{shadow}'
        f'<g clip-path="url(#tile)"><g transform="translate({inset} {inset}) scale({scale:.6f})">'
        f'{polar_scene(c)}</g></g>{rim}</svg>'
    )


def render(svg, out, px=1024):
    os.makedirs(os.path.dirname(out), exist_ok=True)
    subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), "-o", out], input=svg.encode(), check=True)


if __name__ == "__main__":
    for name, colours in ICONS.items():
        render(desktop(colours, MAC_INSET), os.path.join(OUT, f"{name}.png"))
        if name != "midnight":
            for size, px in IOS_SIZES.items():
                render(full_bleed(colours), os.path.join(IOS, f"{name}{size}.png"), px)
    render(desktop(ICONS["midnight"], WINDOWS_INSET), os.path.join(OUT, "midnight-windows.png"))
    render(full_bleed(ICONS["midnight"]), os.path.join(OUT, "midnight-square.png"))
