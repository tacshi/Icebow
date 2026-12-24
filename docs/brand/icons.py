"""Draws every picture of Icebow's icon: an agent under its icebow, at its bench.

    pip install numpy scipy pillow
    python docs/brand/icons.py            # all four colourways, about ten minutes
    python docs/brand/icons.py frost      # only the ones named
"""

import multiprocessing
import sys
from pathlib import Path

import numpy as np
from PIL import Image

import glass as g

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "src" / "presence" / "app_icon"
IOS = ROOT / "packaging" / "ios" / "icons"

DEFAULT = "glacier"
IOS_SIZES = {"60x60@2x": 120, "60x60@3x": 180, "76x76@2x~ipad": 152, "83.5x83.5@2x~ipad": 167}

# The scene, shared with src/presence/app_icon.rs and packaging/ios/widgets/IcebowMark.swift.
CENTRE_X, CENTRE_Y = 512, 620
BOW, BODY = 400, 284
BENCH, BENCH_LIP = 724, 34
EYES, EYE_Y, EYE_W, EYE_H = (472, 602), 554, 34, 59
HANDS, HAND_Y, HAND_W, HAND_H = (316, 708), 746, 68, 55

SPECTRUM = [(0, "#2FB4FF"), (0.2, "#5CE4FF"), (0.42, "#A2FAE0"), (0.6, "#FFF5BC"), (0.78, "#FFB98C"), (1, "#FF66AA")]
ICE = ["#FFFFFF", "#EEF4FF", "#9DC0FF"]

# sky: scattered points of a mesh gradient; aura: the glow round the bow, and how strong it is;
# body, bench: top to bottom; density: how much of its own colour the bench has.
ICONS = {
    "glacier": {
        "sky": ["#2413A8", "#4417C4", "#8A45FF", "#0F4CF2", "#2A35EA", "#08A8FF", "#1FB6FF", "#C46DFF"],
        "aura": ("#5FA8FF", 0.36),
        "bow": SPECTRUM,
        "body": ICE,
        "bench": ["#C9EEFF", "#6CD3FF", "#1FA2FF"],
        "lip": ("#FFFFFF", "#D6F3FF"),
        "density": 0.62,
        "shade": "#14087A",
        "eye": ("#1B0E57", "#4A2FB8"),
    },
    "midnight": {
        "sky": ["#060B22", "#0B1033", "#1C2A6E", "#0A2350", "#0F1F57", "#0C4C86", "#14508F", "#3B3596"],
        "aura": ("#2F74D8", 0.42),
        "bow": SPECTRUM,
        "body": ICE,
        "bench": ["#5F9BD8", "#245C9E", "#0F2F66"],
        "lip": ("#E8F7FF", "#8FC8F5"),
        "density": 0.66,
        "shade": "#02051A",
        "eye": ("#0A1033", "#27408F"),
    },
    "frost": {
        "sky": ["#DDEBFF", "#E8E2FF", "#E3D6FF", "#C3E0FF", "#D4E6FF", "#AEE4FF", "#BFE8FF", "#F0D3FF"],
        "aura": ("#FFFFFF", 0.55),
        "bow": SPECTRUM,
        "body": ["#FFFFFF", "#F6FAFF", "#C3D9FF"],
        "bench": ["#FFFFFF", "#E3F4FF", "#A9DDFF"],
        "lip": ("#FFFFFF", "#F2FAFF"),
        "density": 0.62,
        "shade": "#5B7FD0",
        "eye": ("#1B1E57", "#3F55C4"),
    },
    "obsidian": {
        "sky": ["#17181D", "#1D1E25", "#33353F", "#22242B", "#26282F", "#3A3D47", "#3C3F49", "#4A4C57"],
        "aura": ("#7C8496", 0.34),
        "bow": [(0, "#5E6675"), (0.35, "#A7AFBD"), (0.65, "#E9ECF2"), (1, "#AEB5C2")],
        "body": ["#FFFFFF", "#EDEFF4", "#A9B0BE"],
        "bench": ["#8A909D", "#565B67", "#2C2F37"],
        "lip": ("#FFFFFF", "#C3C8D2"),
        "density": 0.66,
        "shade": "#050507",
        "eye": ("#0E0F13", "#3A3D47"),
    },
}

SKY_POINTS = [
    (60, 0, 1.1),
    (960, 0, 1),
    (1010, 420, 0.9),
    (20, 470, 1),
    (512, 330, 0.9),
    (80, 1000, 1),
    (512, 900, 0.8),
    (1000, 980, 1),
]

MAC_INSET = 100
# macOS draws its own apps' tiles with corners that ease out of the straight edges, each a
# quarter superellipse a third of the tile wide. These two numbers were measured from the icons
# the Dock shows beside Icebow's, so its tile reads as one of them.
MAC_CORNER, MAC_CORNER_POWER = 1 / 3, 2.7
WINDOWS_CORNER, WINDOWS_CORNER_POWER = 0.27, 2.4


def down(colours):
    return list(zip((0, 0.5, 1), colours))


def sky(grid, c):
    img = g.blur(grid, g.mesh(grid, [(*point, code) for point, code in zip(SKY_POINTS, c["sky"])]), 50)
    code, strength = c["aura"]
    beyond = np.maximum(np.hypot(grid.x - CENTRE_X, grid.y - CENTRE_Y) - BOW, 0)
    glow = np.exp(-((beyond / 80) ** 1.2)) * strength
    return 1 - (1 - np.clip(img, 0, 1)) * (1 - glow[..., None] * g.colour(code))


def agent(grid, img, c):
    """The icebow, and the agent of ice under it."""
    bow = g.dome(grid, CENTRE_X, CENTRE_Y, BOW)
    spectrum = g.ramp((bow + BOW - BODY) / (BOW - BODY), c["bow"])
    img = g.shadow(grid, img, bow, 14, 44, c["shade"], 0.42)
    img = g.glass(grid, img, bow, spectrum, 0.95, edge=44)

    body = g.dome(grid, CENTRE_X, CENTRE_Y, BODY)
    fall = (grid.y - CENTRE_Y + BODY) / (BODY * 1.42) + (grid.x - CENTRE_X) / BODY * 0.10
    img = g.shadow(grid, img, body, 2, 20, c["shade"], 0.42)
    img = g.glass(grid, img, body, g.ramp(np.clip(fall, 0, 1), down(c["body"])), 0.98, edge=90)

    ink = g.ramp((grid.y - EYE_Y + EYE_H) / (2 * EYE_H), list(zip((0, 1), c["eye"])))
    for x in EYES:
        eye = g.ellipse(grid, x, EYE_Y, EYE_W, EYE_H, 3)
        img = g.paint(grid, img, eye - 4, g.WHITE, 0.5)
        img = g.paint(grid, img, eye, ink)
    return img


def bench(grid, img, c):
    """The bench across the tile: a lit top, and a clear front the bow shows through."""
    front = g.box(grid, CENTRE_X, BENCH + 400, 800, 400, 10)
    behind = g.vivid(g.blur(grid, img, 12), 1.45)
    img = g.mix(g.shadow(grid, img, front, -16, 26, c["shade"], 0.50), behind, g.coverage(grid, front))
    tint = g.ramp((grid.y - BENCH) / (g.SIDE - BENCH) + (grid.x - CENTRE_X) / g.SIDE * 0.1, down(c["bench"]))
    img = g.glass(grid, img, front, tint, c["density"], frost=22, bend=0, edge=50, rim=0.8, lift=0.05, shade=0)

    below = grid.y - BENCH - BENCH_LIP
    img = g.mix(img, g.colour(c["shade"]), np.exp(-np.maximum(below, 0) / 26) * (below > 0) * 0.34)
    lit, dim = c["lip"]
    top = g.ramp((grid.x - 60) / 904, [(0, dim), (0.42, lit), (1, dim)])
    img = g.paint(grid, img, g.box(grid, CENTRE_X, BENCH + BENCH_LIP / 2, 800, BENCH_LIP / 2, 6), top, 0.90)
    return g.paint(grid, img, g.box(grid, CENTRE_X, BENCH + 2.5, 800, 2.5, 2), g.WHITE, 0.9)


def hands(grid, img, c):
    ice = g.ramp(np.clip((grid.y - HAND_Y + HAND_H) / (2 * HAND_H), 0, 1), list(zip((0, 0.55, 1), c["body"])))
    for x in HANDS:
        hand = g.ellipse(grid, x, HAND_Y, HAND_W, HAND_H, 7 if x > CENTRE_X else -7)
        img = g.shadow(grid, img, hand, 20, 17, c["shade"], 0.55)
        img = g.glass(grid, img, hand, ice, 0.98, edge=48, rim_width=5)
    return img


def tile(grid, scene, inset, corner, power):
    """The scene cut to a system's tile, its edge catching light; inset, it casts a shadow too."""
    body = g.SIDE - 2 * inset
    edge = round(inset * grid.scale)
    small = scene.resize((grid.px - 2 * edge,) * 2, Image.LANCZOS)
    canvas = np.zeros((grid.px, grid.px, 3), np.float32)
    canvas[edge : grid.px - edge, edge : grid.px - edge] = g.to_linear(np.asarray(small, np.float32) / 255)

    d = g.squircle(grid, body / 2, body * corner, power)
    _, ny = g.normals(grid, d, 2)
    s = body / g.SIDE
    line = np.exp(-(((d + 2.6 * s) / (2.6 * s)) ** 2)) + np.exp(np.minimum(d, 0) / (11 * s)) * 0.32
    strength = 0.30 + 0.55 * np.clip(-ny, 0, 1) ** 1.5 + 0.40 * np.clip(ny, 0, 1) ** 2
    rgb = g.to_srgb(g.mix(canvas, g.WHITE, np.clip(line * strength, 0, 1)))
    alpha = g.coverage(grid, d)
    if inset:
        cast = np.roll(g.blur(grid, alpha, 17), round(11 * grid.scale), 0) * 0.30
        whole = alpha + cast * (1 - alpha)
        rgb, alpha = rgb * (alpha / np.maximum(whole, 1e-6))[..., None], whole
    return Image.fromarray((np.dstack([np.clip(rgb, 0, 1), alpha]) * 255 + 0.5).astype(np.uint8))


def save(img, path, px=g.SIDE):
    path.parent.mkdir(parents=True, exist_ok=True)
    img.resize((px, px), Image.LANCZOS).save(path, optimize=True)


def draw(name):
    c = ICONS[name]
    grid = g.Grid(2 * g.SIDE)
    scene = g.picture(hands(grid, bench(grid, agent(grid, sky(grid, c), c), c), c))
    save(tile(grid, scene, MAC_INSET, MAC_CORNER, MAC_CORNER_POWER), OUT / f"{name}.png")
    if name == DEFAULT:
        save(tile(grid, scene, 0, WINDOWS_CORNER, WINDOWS_CORNER_POWER), OUT / f"{name}-windows.png")
        save(scene, OUT / f"{name}-square.png")
    else:
        for size, px in IOS_SIZES.items():
            save(scene, IOS / f"{name}{size}.png", px)
    return name


if __name__ == "__main__":
    # Each in a process of its own: one at this size takes gigabytes, given back when it ends.
    with multiprocessing.get_context("spawn").Pool(1, maxtasksperchild=1) as pool:
        for done in pool.imap(draw, sys.argv[1:] or list(ICONS)):
            print(done, flush=True)
