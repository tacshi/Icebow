"""A small renderer of frosted glass from signed distance fields.

Every measure is in the 1024x1024 coordinates of the icon, whatever the size drawn. Colours are
linear light, and gradients run through OKLab so that they stay clean between far-apart hues.
"""

import numpy as np
from PIL import Image
from scipy.ndimage import gaussian_filter, map_coordinates, shift

SIDE = 1024
WHITE = np.ones(3, np.float32)

TO_LMS = np.array(
    [
        [0.4122214708, 0.5363325363, 0.0514459929],
        [0.2119034982, 0.6806995451, 0.1073969566],
        [0.0883024619, 0.2817188376, 0.6299787005],
    ],
    np.float32,
)
TO_LAB = np.array(
    [
        [0.2104542553, 0.7936177850, -0.0040720468],
        [1.9779984951, -2.4285922050, 0.4505937099],
        [0.0259040371, 0.7827717662, -0.8086757660],
    ],
    np.float32,
)
FROM_LMS, FROM_LAB = np.linalg.inv(TO_LMS), np.linalg.inv(TO_LAB)


class Grid:
    """The pixels of a square picture, each knowing where it lies in the icon."""

    def __init__(self, px):
        self.px = px
        self.scale = px / SIDE
        along = (np.arange(px, dtype=np.float32) + 0.5) / self.scale
        self.x, self.y = np.meshgrid(along, along)


def to_linear(c):
    c = np.asarray(c, np.float32)
    return np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)


def to_srgb(c):
    c = np.clip(c, 0, 1)
    return np.where(c <= 0.0031308, c * 12.92, 1.055 * c ** (1 / 2.4) - 0.055)


def colour(code):
    return to_linear([int(code[i : i + 2], 16) / 255 for i in (1, 3, 5)])


def to_oklab(c):
    return np.cbrt(np.maximum(c @ TO_LMS.T, 0)) @ TO_LAB.T


def from_oklab(lab):
    return np.maximum(((lab @ FROM_LAB.T) ** 3) @ FROM_LMS.T, 0).astype(np.float32)


def mix(a, b, t):
    t = np.asarray(t)
    return a + (b - a) * (t[..., None] if t.ndim == 2 else t)


def ramp(t, stops):
    """The colour at `t` along `stops`, each a place and a colour."""
    places = [place for place, _ in stops]
    lab = np.array([to_oklab(colour(code)) for _, code in stops])
    return from_oklab(np.stack([np.interp(t, places, lab[:, i]) for i in range(3)], -1).astype(np.float32))


def mesh(grid, points, power=1.7):
    """A gradient between scattered points, each `(x, y, weight, colour)`."""
    total, weights = 0, 0
    for x, y, weight, code in points:
        near = weight / ((((grid.x - x) ** 2 + (grid.y - y) ** 2) / SIDE**2 + 0.035) ** power)
        total = total + near[..., None] * to_oklab(colour(code))
        weights = weights + near
    return from_oklab((total / weights[..., None]).astype(np.float32))


def vivid(img, by):
    lab = to_oklab(np.maximum(img, 0))
    lab[..., 1:] *= by
    return from_oklab(lab)


def blur(grid, a, radius):
    sigma = radius * grid.scale
    return gaussian_filter(a, (sigma, sigma) + (0,) * (a.ndim - 2), mode="nearest")


# Distance fields: below nought inside the shape.


def box(grid, x, y, half_w, half_h, r):
    qx, qy = np.abs(grid.x - x) - half_w + r, np.abs(grid.y - y) - half_h + r
    return np.hypot(np.maximum(qx, 0), np.maximum(qy, 0)) + np.minimum(np.maximum(qx, qy), 0) - r


def squircle(grid, half, r, power):
    """A centred square whose corners are quarter superellipses `r` wide."""
    qx, qy = np.abs(grid.x - SIDE / 2) - half + r, np.abs(grid.y - SIDE / 2) - half + r
    corner = (np.maximum(qx, 0) ** power + np.maximum(qy, 0) ** power) ** (1 / power)
    return corner + np.minimum(np.maximum(qx, qy), 0) - r


def dome(grid, x, y, r):
    """A half disc on (x, y) whose sides run straight down out of the picture."""
    return np.where(grid.y < y, np.hypot(grid.x - x, grid.y - y), np.abs(grid.x - x)) - r


def ellipse(grid, x, y, a, b, degrees=0):
    turn = np.deg2rad(degrees)
    c, s = np.cos(turn), np.sin(turn)
    u, v = (grid.x - x) * c + (grid.y - y) * s, -(grid.x - x) * s + (grid.y - y) * c
    k = np.hypot(u / a, v / b)
    return k * (k - 1) / (np.hypot(u / a**2, v / b**2) + 1e-9)


def coverage(grid, d):
    return np.clip(0.5 - d * grid.scale, 0, 1)


def normals(grid, d, soft):
    gy, gx = np.gradient(blur(grid, d.astype(np.float32), soft))
    length = np.hypot(gx, gy) + 1e-6
    return gx / length, gy / length


def paint(grid, img, d, fill, opacity=1):
    return mix(img, fill, coverage(grid, d) * opacity)


def shadow(grid, img, d, drop, radius, tint, opacity):
    cast = shift(blur(grid, coverage(grid, d), radius), (round(drop * grid.scale), 0), order=0, mode="nearest")
    return mix(img, colour(tint) * 0.6, cast * opacity)


def glass(grid, img, d, tint, density, frost=26, bend=46, edge=70, rim=1.0, rim_width=6, lift=0.10, shade=0.06):
    """Lays a slab of frosted glass over `img`: what is behind it blurs, bends at the rounded
    edge and takes on `tint`, and a light from the upper left catches its rim."""
    nx, ny = normals(grid, d, 3)
    push = (1 - np.clip(-d / edge, 0, 1)) ** 2.4 * bend * grid.scale
    rows, cols = np.mgrid[0 : grid.px, 0 : grid.px].astype(np.float32)
    behind = blur(grid, img, frost)
    at = [rows - ny * push, cols - nx * push]
    behind = np.stack([map_coordinates(behind[..., i], at, order=1, mode="nearest") for i in range(3)], -1)
    body = mix(behind, tint, density)

    lit = nx * -0.55 + ny * -0.83
    near_edge = (1 - np.clip(-d / (edge * 0.9), 0, 1)) ** 2
    body = mix(body, colour("#2A1590") * 0.5, near_edge * np.clip(-lit, 0, 1) * shade)
    body = body + (near_edge * np.clip(lit, 0, 1) * lift)[..., None]
    line = np.exp(-(((d + rim_width * 0.55) / (rim_width * 0.5)) ** 2))
    spill = np.exp(np.minimum(d, 0) / (rim_width * 3.2)) * 0.30
    strength = (0.30 + 0.70 * np.clip(lit, 0, 1) ** 1.3 + 0.42 * np.clip(-lit, 0, 1) ** 2.2) * rim
    body = mix(body, WHITE, np.clip((line + spill) * strength, 0, 1))
    return mix(img, body, coverage(grid, d))


def picture(img):
    return Image.fromarray((to_srgb(img) * 255 + 0.5).astype(np.uint8))
