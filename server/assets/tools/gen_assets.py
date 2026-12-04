#!/usr/bin/env python3
"""Generate Miackalvin's built-in avatar decorations and default soundboard sounds.

Everything here is synthesised from scratch (no samples, no third-party art):

* ``server/assets/decorations/*.png`` - looping APNG rings (128x128, RGBA,
  transparent) drawn with signed-distance shapes. The avatar sits in the
  middle ~81 % (the client draws decorations at ``inset: -12%``), so the art
  lives in the outer annulus.
* ``server/assets/sounds/*.wav`` - short 16-bit mono clips (22.05 kHz, < 3 s)
  built from oscillators, filtered noise and envelopes.

Output is deterministic (fixed RNG seeds). Requires Python 3.9+ and numpy.

    python3 server/assets/tools/gen_assets.py

The server embeds the generated files (``server/src/seed.rs``) and stores them
on first boot when the decoration / default-sound tables are empty.
"""

from __future__ import annotations

import math
import sys
import struct
import wave
import zlib
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
DECO_DIR = ROOT / "decorations"
SOUND_DIR = ROOT / "sounds"

SIZE = 160
FRAMES = 30
FRAME_MS = 60
C = (SIZE - 1) / 2.0
# Avatar radius inside the decoration square (image is 124 % of the avatar).
AVATAR_R = SIZE / 2 / 1.24

# ─────────────────────────────── APNG writer ───────────────────────────────


def _chunk(kind: bytes, data: bytes) -> bytes:
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    )


def _filtered(img: np.ndarray) -> bytes:
    """Rows with an adaptive PNG filter (min-sum-of-absolute-differences)."""
    a = img.astype(np.int16)
    out = bytearray()
    for y in range(a.shape[0]):
        row = a[y]
        prev = a[y - 1] if y > 0 else np.zeros_like(row)
        left = np.zeros_like(row)
        left[1:] = row[:-1]
        ul = np.zeros_like(row)
        ul[1:] = prev[:-1]
        p = left + prev - ul
        pa, pb, pc = np.abs(p - left), np.abs(p - prev), np.abs(p - ul)
        paeth = np.where((pa <= pb) & (pa <= pc), left, np.where(pb <= pc, prev, ul))
        cands = [
            (0, row % 256),
            (1, (row - left) % 256),
            (2, (row - prev) % 256),
            (3, (row - (left + prev) // 2) % 256),
            (4, (row - paeth) % 256),
        ]
        kind, data = min(cands, key=lambda c: int(np.sum(np.minimum(c[1], 256 - c[1]))))
        out.append(kind)
        out += data.astype(np.uint8).tobytes()
    return bytes(out)


def quantise(img: np.ndarray) -> np.ndarray:
    """Snap channels to a coarser grid: invisible on glows, ~40 % smaller files."""
    o = img.astype(np.int32)
    o[..., 3] = np.clip(np.round(o[..., 3] / 4) * 4, 0, 255)
    o[..., :3] = np.clip(np.round(o[..., :3] / 8) * 8, 0, 255)
    o[o[..., 3] == 0] = 0
    return o.astype(np.uint8)


def write_apng(path: Path, frames: list[np.ndarray], delay_ms: int) -> None:
    h, w, _ = frames[0].shape
    png = bytearray(b"\x89PNG\r\n\x1a\n")
    png += _chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    png += _chunk(b"acTL", struct.pack(">II", len(frames), 0))
    seq = 0
    for i, f in enumerate(frames):
        # dispose_op = 1 (clear to transparent), blend_op = 0 (source)
        fctl = struct.pack(">IIIIIHHBB", seq, w, h, 0, 0, delay_ms, 1000, 1, 0)
        png += _chunk(b"fcTL", fctl)
        seq += 1
        data = zlib.compress(_filtered(f), 9)
        if i == 0:
            png += _chunk(b"IDAT", data)
        else:
            png += _chunk(b"fdAT", struct.pack(">I", seq) + data)
            seq += 1
    png += _chunk(b"IEND", b"")
    path.write_bytes(bytes(png))


# ─────────────────────────────── drawing kit ───────────────────────────────

YY, XX = np.mgrid[0:SIZE, 0:SIZE].astype(np.float64)
DX = XX - C
DY = YY - C
RR = np.hypot(DX, DY)
TH = np.arctan2(DY, DX)


class Canvas:
    """Premultiplied RGBA float canvas with 'over' compositing."""

    def __init__(self) -> None:
        self.rgb = np.zeros((SIZE, SIZE, 3))
        self.a = np.zeros((SIZE, SIZE))

    def over(self, color, alpha: np.ndarray) -> None:
        alpha = np.clip(alpha, 0.0, 1.0)
        col = np.asarray(color, dtype=np.float64)
        if col.ndim == 1:
            col = col[None, None, :]
        self.rgb = col * alpha[..., None] + self.rgb * (1 - alpha[..., None])
        self.a = alpha + self.a * (1 - alpha)

    def add(self, color, alpha: np.ndarray) -> None:
        """Additive glow (clamped)."""
        alpha = np.clip(alpha, 0.0, 1.0)
        col = np.asarray(color, dtype=np.float64)
        if col.ndim == 1:
            col = col[None, None, :]
        self.rgb = np.minimum(self.rgb + col * alpha[..., None], 1.0)
        self.a = np.minimum(self.a + alpha, 1.0)

    def to_rgba8(self) -> np.ndarray:
        a = np.clip(self.a, 0, 1)
        safe = np.where(a > 1e-6, a, 1.0)
        rgb = np.clip(self.rgb / safe[..., None], 0, 1)
        out = np.zeros((SIZE, SIZE, 4), dtype=np.uint8)
        out[..., :3] = np.round(rgb * 255).astype(np.uint8)
        out[..., 3] = np.round(a * 255).astype(np.uint8)
        out[out[..., 3] == 0] = 0
        return out


def hexc(h: str):
    h = h.lstrip("#")
    return [int(h[i : i + 2], 16) / 255.0 for i in (0, 2, 4)]


def smooth(edge0, edge1, x):
    t = np.clip((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3 - 2 * t)


def ring(radius: float, width: float, aa: float = 1.0) -> np.ndarray:
    d = np.abs(RR - radius) - width / 2
    return 1 - smooth(-aa, aa, d)


def glow_ring(radius: float, sigma: float) -> np.ndarray:
    return np.exp(-(((RR - radius) / sigma) ** 2))


def disc(x: float, y: float, r: float, aa: float = 1.0) -> np.ndarray:
    d = np.hypot(XX - x, YY - y) - r
    return 1 - smooth(-aa, aa, d)


def glow_dot(x: float, y: float, sigma: float) -> np.ndarray:
    return np.exp(-((XX - x) ** 2 + (YY - y) ** 2) / (sigma * sigma))


def polar(angle: float, radius: float):
    return C + math.cos(angle) * radius, C + math.sin(angle) * radius


def sparkle(x: float, y: float, size: float, rot: float = 0.0) -> np.ndarray:
    """Four-pointed twinkle: two crossed thin exponential arms + core."""
    u = (XX - x) * math.cos(rot) + (YY - y) * math.sin(rot)
    v = -(XX - x) * math.sin(rot) + (YY - y) * math.cos(rot)
    s = max(size, 0.01)
    arms = np.maximum(
        np.exp(-np.abs(u) / (0.9 * s) - np.abs(v) / (0.12 * s)),
        np.exp(-np.abs(v) / (0.9 * s) - np.abs(u) / (0.12 * s)),
    )
    core = np.exp(-(u * u + v * v) / (0.18 * s * s + 0.4))
    return np.clip(arms * 1.4 + core, 0, 1)


def star5(x: float, y: float, r: float, rot: float, aa: float = 0.9) -> np.ndarray:
    """Filled five-pointed star (polar SDF approximation)."""
    px, py = XX - x, YY - y
    ang = np.arctan2(py, px) - rot
    dist = np.hypot(px, py)
    k = 2 * math.pi / 5
    a = np.mod(ang + math.pi / 2, k) - k / 2
    inner = r * 0.45
    # Radius of the star outline in direction `a` (linear between tip and notch).
    t = np.abs(a) / (k / 2)
    edge = r * (1 - t) + inner * t
    return 1 - smooth(-aa, aa, dist - edge)


def segment(ax, ay, bx, by, w, aa=0.8) -> np.ndarray:
    pax, pay = XX - ax, YY - ay
    bax, bay = bx - ax, by - ay
    h = np.clip((pax * bax + pay * bay) / (bax * bax + bay * bay + 1e-9), 0, 1)
    d = np.hypot(pax - bax * h, pay - bay * h) - w / 2
    return 1 - smooth(-aa, aa, d)


def ellipse(x, y, a, b, rot, aa=0.9) -> np.ndarray:
    u = (XX - x) * math.cos(rot) + (YY - y) * math.sin(rot)
    v = -(XX - x) * math.sin(rot) + (YY - y) * math.cos(rot)
    k = np.sqrt((u / a) ** 2 + (v / b) ** 2)
    d = (k - 1) * min(a, b)
    return 1 - smooth(-aa, aa, d)


def hsv(h, s, v):
    """Vectorised HSV → RGB (h in turns)."""
    h = np.mod(h, 1.0) * 6
    i = np.floor(h).astype(int) % 6
    f = h - np.floor(h)
    p = v * (1 - s)
    q = v * (1 - s * f)
    t = v * (1 - s * (1 - f))
    r = np.choose(i, [v, q, p, p, t, v])
    g = np.choose(i, [t, v, v, q, p, p])
    b = np.choose(i, [p, p, t, v, v, q])
    return np.stack([r, g, b], axis=-1)


TAU = 2 * math.pi
BAND = (AVATAR_R + SIZE / 2) / 2  # middle of the free annulus (~57.8)

# ─────────────────────────────── decorations ───────────────────────────────
#
# Sizes below are written for a 128 px canvas and scaled by U, so SIZE can
# change without redrawing anything. Every animation loops seamlessly over
# t ∈ [0, 1) (integer frequencies only).

U = SIZE / 128.0
TOP = -math.pi / 2  # angle of 12 o'clock


def polygon(pts, aa: float = 0.9, grow: float = 0.0) -> np.ndarray:
    """Filled (possibly concave) polygon, anti-aliased; `grow` rounds corners."""
    n = len(pts)
    d = np.full(RR.shape, np.inf)
    inside = np.zeros(RR.shape, dtype=bool)
    for i in range(n):
        ax, ay = pts[i]
        bx, by = pts[(i + 1) % n]
        pax, pay = XX - ax, YY - ay
        bax, bay = bx - ax, by - ay
        h = np.clip((pax * bax + pay * bay) / (bax * bax + bay * bay + 1e-9), 0, 1)
        d = np.minimum(d, np.hypot(pax - bax * h, pay - bay * h))
        cond = ((ay > YY) != (by > YY)) & (XX < (bx - ax) * (YY - ay) / (by - ay + 1e-12) + ax)
        inside ^= cond
    sd = np.where(inside, -d, d) - grow
    return 1 - smooth(-aa, aa, sd)


def rot_pts(pts, cx, cy, ang):
    ca, sa = math.cos(ang), math.sin(ang)
    return [(cx + (x - cx) * ca - (y - cy) * sa, cy + (x - cx) * sa + (y - cy) * ca) for x, y in pts]


def lerp_col(a, b, t):
    a, b = np.asarray(a), np.asarray(b)
    t = np.asarray(t)[..., None] if np.ndim(t) else t
    return a * (1 - t) + b * t


def vgrad(y0: float, y1: float, top, bottom) -> np.ndarray:
    """Vertical colour gradient over the canvas."""
    k = np.clip((YY - y0) / (y1 - y0 + 1e-9), 0, 1)
    return lerp_col(hexc(top), hexc(bottom), k)


def tube(points, w0: float, w1: float):
    """Polygon outline of a tapered stroke along a polyline."""
    left, right = [], []
    n = len(points)
    for i, (x, y) in enumerate(points):
        px, py = points[max(i - 1, 0)]
        nx, ny = points[min(i + 1, n - 1)]
        tx, ty = nx - px, ny - py
        ln = math.hypot(tx, ty) or 1.0
        ox, oy = -ty / ln, tx / ln
        w = (w0 + (w1 - w0) * i / (n - 1)) / 2
        left.append((x + ox * w, y + oy * w))
        right.append((x - ox * w, y - oy * w))
    return left + right[::-1]


EDGE = AVATAR_R  # avatar rim radius
OUT = SIZE / 2 - 1.0  # outermost usable radius


def aurora_halo(t: float) -> Canvas:
    """A ribbon of northern lights whose curtains ripple outward."""
    c = Canvas()
    wave = 1.3 * U * np.sin(3 * TH + TAU * t) + 0.8 * U * np.sin(5 * TH - TAU * 2 * t)
    base = EDGE + 3.5 * U + wave
    k = 0.5 + 0.5 * np.sin(TH + TAU * t)
    k2 = 0.5 + 0.5 * np.sin(2 * TH - TAU * t + 1.0)
    col = lerp_col(lerp_col(hexc("#33ffa6"), hexc("#3ad7ff"), k), hexc("#b27bff"), k2 * 0.7)
    above = RR - base
    streak = 0.55 + 0.45 * np.sin(46 * TH + 6 * np.sin(3 * TH - TAU * t))
    curtain = np.exp(-np.clip(above, 0, None) / (7.5 * U)) * (above > -1.5 * U) * streak
    c.add(col, curtain * 0.75)
    c.add(col, np.exp(-((above / (2.2 * U)) ** 2)) * 0.9)
    c.add(hexc("#e9fff6"), np.exp(-((above / (0.8 * U)) ** 2)) * 0.55)
    c.add(col, glow_ring(EDGE, 3.5 * U) * 0.25)
    return c


def royal_crown(t: float) -> Canvas:
    """A tilted golden crown with jewels and a travelling glint."""
    c = Canvas()
    cx, base_y = C + 4 * U, C - EDGE + 13 * U
    w, h = 24 * U, 21 * U
    top = base_y - h
    pts = [
        (cx - w, base_y), (cx - w - 2 * U, top + 4 * U), (cx - w * 0.5, top + 9 * U),
        (cx, top), (cx + w * 0.5, top + 9 * U), (cx + w + 2 * U, top + 4 * U), (cx + w, base_y),
    ]
    tilt = 0.2 + 0.03 * math.sin(TAU * t)
    pivot = (cx, base_y)
    pts = rot_pts(pts, *pivot, tilt)
    band = rot_pts([(cx - w, base_y), (cx - w, base_y - 5 * U), (cx + w, base_y - 5 * U), (cx + w, base_y)], *pivot, tilt)
    shape = polygon(pts, grow=0.6 * U)
    gold = vgrad(top - 2 * U, base_y + 6 * U, "#fff3a8", "#c9851a")
    c.add(hexc("#ffcc4d"), polygon(pts, aa=4 * U, grow=3 * U) * 0.35)
    c.over(hexc("#7a4a08"), polygon(pts, grow=1.6 * U))
    c.over(gold, shape)
    c.over(vgrad(top, base_y, "#ffe27a", "#b06a10"), polygon(band, grow=0.4 * U) * 0.9)
    # Glint: a diagonal band sweeping across the metal once per loop.
    s = (XX + YY * 0.6) / SIZE
    sweep = np.exp(-(((s - (t * 2.2 - 0.6)) / 0.025) ** 2))
    c.add(hexc("#ffffff"), sweep * shape * 0.8)
    # Jewels on the band and on the tips.
    jewels = [(-0.55, "#ff2d55"), (0.0, "#3d8bff"), (0.55, "#22e08a")]
    for j, (fx, colr) in enumerate(jewels):
        jx, jy = rot_pts([(cx + fx * w, base_y - 2.5 * U)], *pivot, tilt)[0]
        c.over(hexc("#5a3005"), disc(jx, jy, 2.9 * U))
        c.over(hexc(colr), disc(jx, jy, 2.2 * U))
        c.over(hexc("#ffffff"), disc(jx - 0.7 * U, jy - 0.8 * U, 0.8 * U) * 0.8)
        tw = max(0.0, math.sin(TAU * (t + j / 3)))
        c.add(hexc("#ffffff"), sparkle(jx + 1 * U, jy - 1 * U, 4.5 * U * tw, 0.4) * tw)
    for tip in (pts[1], pts[3], pts[5]):
        c.over(hexc("#fff8d6"), disc(tip[0], tip[1], 1.8 * U))
    return c


def cat_ears(t: float) -> Canvas:
    """Fluffy cat ears; the right one twitches."""
    c = Canvas()
    for side in (-1, 1):
        ang = TOP + side * 0.58
        bx, by = polar(ang, EDGE - 10 * U)
        tip_dir = ang - side * 0.32
        tx, ty = bx + math.cos(tip_dir) * 21 * U, by + math.sin(tip_dir) * 21 * U
        tang = (-math.sin(ang), math.cos(ang))
        half = 11.5 * U
        twitch = 0.0
        if side == 1:
            p = (t * 2) % 1.0
            twitch = 0.22 * math.sin(TAU * p * 2) * math.exp(-p * 6) if p < 0.5 else 0.0
        outer = [(bx - tang[0] * half, by - tang[1] * half), (tx, ty), (bx + tang[0] * half, by + tang[1] * half)]
        outer = rot_pts(outer, bx, by, twitch)
        ix, iy = polar(ang, EDGE - 6 * U)
        inner = [
            (ix - tang[0] * half * 0.5, iy - tang[1] * half * 0.5),
            (bx + (tx - bx) * 0.86, by + (ty - by) * 0.86),
            (ix + tang[0] * half * 0.5, iy + tang[1] * half * 0.5),
        ]
        inner = rot_pts(inner, bx, by, twitch)
        c.over(hexc("#2a2230"), polygon(outer, grow=2.6 * U) * 0.9)
        c.over(vgrad(0, C, "#fbf4ee", "#d9cfd8"), polygon(outer, grow=1.6 * U))
        c.over(vgrad(0, C, "#ffb3cf", "#ff7aa8"), polygon(inner, grow=1.0 * U))
        # Fur tufts.
        for k in range(3):
            fx = ix + tang[0] * (k - 1) * 3 * U
            fy = iy + tang[1] * (k - 1) * 3 * U
            ex, ey = polar(ang + (k - 1) * 0.06, EDGE + 4 * U)
            p = rot_pts([(fx, fy), (ex, ey)], bx, by, twitch)
            c.over(hexc("#ffffff"), segment(*p[0], *p[1], 1.2 * U) * 0.85)
    return c


def storm_surge(t: float) -> Canvas:
    """Crackling lightning racing around the avatar."""
    c = Canvas()
    f = int(round(t * FRAMES))
    rng = np.random.default_rng(1000 + f)
    pulse = 0.6 + 0.4 * math.sin(TAU * t * 3)
    c.add(hexc("#3f7bff"), glow_ring(EDGE + 4 * U, 5 * U) * 0.35 * pulse)
    c.over(hexc("#bcd6ff"), ring(EDGE + 4 * U, 0.9 * U) * 0.5)
    for b in range(3):
        start = TAU * (t + b / 3) + rng.uniform(-0.3, 0.3)
        span = rng.uniform(0.9, 1.6)
        n = 16
        pts = []
        r = EDGE + 4 * U
        for i in range(n):
            r = np.clip(r + rng.uniform(-3, 3) * U, EDGE + 0.5 * U, OUT - 2 * U)
            pts.append(polar(start + span * i / (n - 1), r))
        bolt = np.zeros_like(RR)
        for i in range(n - 1):
            bolt = np.maximum(bolt, segment(*pts[i], *pts[i + 1], 1.3 * U, 0.7 * U))
        glow = np.zeros_like(RR)
        for x, y in pts[::2]:
            glow = np.maximum(glow, glow_dot(x, y, 4.5 * U))
        # A branch forking off.
        k = int(rng.integers(3, n - 4))
        bx, by = pts[k]
        ex, ey = polar(start + span * k / (n - 1) + rng.uniform(-0.25, 0.25), OUT - 1 * U)
        mx, my = (bx + ex) / 2 + rng.uniform(-3, 3) * U, (by + ey) / 2 + rng.uniform(-3, 3) * U
        branch = np.maximum(segment(bx, by, mx, my, 0.8 * U), segment(mx, my, ex, ey, 0.6 * U))
        flick = rng.uniform(0.6, 1.0)
        c.add(hexc("#4da3ff"), glow * 0.55 * flick)
        c.add(hexc("#8fe3ff"), branch * 0.8 * flick)
        c.over(hexc("#ffffff"), bolt * flick)
    return c


def blossom_wreath(t: float) -> Canvas:
    """A swaying vine of leaves and five-petal blossoms."""
    c = Canvas()
    sway = 0.06 * math.sin(TAU * t)
    vine_r = EDGE + 5 * U
    vine = 1 - smooth(-0.8, 0.8, np.abs(RR - (vine_r + 1.2 * U * np.sin(9 * (TH - sway)))) - 0.9 * U)
    c.over(hexc("#2f7a3e"), vine)
    for k in range(20):
        a = TAU * k / 20 + sway + 0.08
        side = 1 if k % 2 else -1
        x, y = polar(a, vine_r + side * 3.2 * U)
        flutter = 0.15 * math.sin(TAU * (t * 2 + k / 7))
        c.over(hexc("#3fae55") if k % 3 else hexc("#5fd06f"), ellipse(x, y, 4.2 * U, 1.9 * U, a + side * 0.9 + flutter))
        c.over(hexc("#bff5c4"), segment(x, y, *polar(a + side * 0.02, vine_r + side * 5 * U), 0.5 * U) * 0.4)
    for k in range(7):
        a = TAU * k / 7 + sway - 0.2
        x, y = polar(a, vine_r)
        spin = a + TAU * t / 5 * (1 if k % 2 else -1)
        pal = [("#ffc3dc", "#ff8ab8"), ("#fff6fb", "#ffc6dd"), ("#ffd8a8", "#ff9f6b")][k % 3]
        for p in range(5):
            pa = spin + TAU * p / 5
            px, py = x + math.cos(pa) * 3.6 * U, y + math.sin(pa) * 3.6 * U
            c.over(hexc(pal[1]), ellipse(px, py, 3.9 * U, 2.9 * U, pa))
            c.over(hexc(pal[0]), ellipse(px, py, 3.1 * U, 2.2 * U, pa))
        c.over(hexc("#ffd23f"), disc(x, y, 2.2 * U))
        c.over(hexc("#ff9f1c"), disc(x + 0.5 * U, y + 0.5 * U, 1.0 * U) * 0.7)
    # A petal drifting off the wreath.
    p = t
    dx, dy = polar(TOP + 0.9 + p * 1.2, vine_r + p * 8 * U)
    c.over(hexc("#ffb7d5"), ellipse(dx, dy, 2.6 * U, 1.6 * U, TAU * p * 2) * (1 - p))
    return c


def hologram(t: float) -> Canvas:
    """A futuristic HUD: segmented rings rotating against each other."""
    c = Canvas()
    cyan, pink = hexc("#3df5ff"), hexc("#ff4fd8")
    r1, r2 = EDGE + 3.5 * U, EDGE + 8.5 * U
    rot1, rot2 = TAU * t, -TAU * t
    seg1 = (np.mod((TH - rot1) * 12 / TAU, 1.0) < 0.72).astype(float)
    c.over(cyan, ring(r1, 1.6 * U) * seg1 * 0.9)
    ticks = (np.mod((TH - rot2) * 60 / TAU, 1.0) < 0.3).astype(float)
    c.over(cyan, ring(r2, 2.4 * U) * ticks * 0.65)
    # A bright gauge arc sweeping round.
    d = np.mod(TH - TAU * 2 * t, TAU)
    arc = (d < 1.4).astype(float) * (0.4 + 0.6 * d / 1.4)
    c.add(hexc("#c8fdff"), ring(r2 + 3.5 * U, 1.0 * U) * arc)
    c.add(cyan, glow_ring(r1, 3.5 * U) * 0.3)
    # Marker brackets.
    for k in range(4):
        a = TAU * k / 4 + TAU / 8 - rot1 / 2
        x0, y0 = polar(a - 0.12, OUT - 2 * U)
        x1, y1 = polar(a + 0.12, OUT - 2 * U)
        c.over(pink, segment(x0, y0, x1, y1, 1.4 * U) * 0.95)
    # Scanline sweeping down, masked to the annulus.
    sy = (t * 1.0) * SIZE
    scan = np.exp(-(((YY - sy) / (2.5 * U)) ** 2)) * (RR > EDGE) * (RR < OUT)
    c.add(cyan, scan * 0.45)
    return c


def angel_halo(t: float) -> Canvas:
    """A floating golden halo with feathered wings at the sides."""
    c = Canvas()
    bob = 1.4 * U * math.sin(TAU * t)
    hy = 7.5 * U + bob
    u = (XX - C) / (22 * U)
    v = (YY - hy) / (5.2 * U)
    rr = np.sqrt(u * u + v * v)
    band = 1 - smooth(-0.9, 0.9, (np.abs(rr - 1) * 5.2 * U) - 1.5 * U)
    c.add(hexc("#ffd75e"), np.exp(-(((rr - 1) * 5.2 * U / (3.5 * U)) ** 2)) * 0.5)
    c.over(vgrad(hy - 6 * U, hy + 6 * U, "#fffbe0", "#f2b630"), band)
    c.add(hexc("#ffffff"), sparkle(C + 15 * U, hy - 3 * U, 5 * U * (0.5 + 0.5 * math.sin(TAU * t * 2)), 0.3) * 0.9)
    c.add(hexc("#ffe39a"), glow_ring(EDGE + 1.5 * U, 3.5 * U) * (0.3 + 0.1 * math.sin(TAU * t * 2)))
    c.over(hexc("#fff2c2"), ring(EDGE + 1.5 * U, 0.8 * U) * 0.6)
    # Feathers drifting down past the sides, rocking as they fall.
    for k in range(4):
        life = (t + k / 4) % 1.0
        side = 1 if k % 2 else -1
        a = (0.0 if side == 1 else math.pi) + side * (-0.7 + 1.4 * life)
        x, y = polar(a, EDGE + 6 * U + 2 * U * math.sin(TAU * life))
        rock = 0.6 * math.sin(TAU * life * 2) + side * 0.6
        fade = math.sin(math.pi * life)
        c.over(hexc("#c9d5e8"), ellipse(x, y, 5.6 * U, 2.6 * U, rock) * fade)
        c.over(hexc("#ffffff"), ellipse(x - 0.3 * U, y - 0.3 * U, 4.8 * U, 1.9 * U, rock) * fade)
        ex, ey = x + math.cos(rock) * 6.5 * U, y + math.sin(rock) * 6.5 * U
        sx, sy = x - math.cos(rock) * 4.5 * U, y - math.sin(rock) * 4.5 * U
        c.over(hexc("#a8b6cc"), segment(sx, sy, ex, ey, 0.7 * U) * fade)
    return c


def devil_horns(t: float) -> Canvas:
    """Curved crimson horns with a smouldering glow."""
    c = Canvas()
    heat = 0.75 + 0.25 * math.sin(TAU * t)
    for side in (-1, 1):
        ang = TOP + side * 0.55
        pts = []
        for i in range(12):
            s = i / 11
            a = ang + side * (0.18 * s - 0.28 * s * s)
            r = EDGE - 10 * U + s * (OUT - EDGE + 9 * U)
            pts.append(polar(a, r))
        outline = tube(pts, 15 * U, 0.6 * U)
        c.add(hexc("#ff2a1a"), polygon(outline, aa=4 * U, grow=3.5 * U) * 0.45 * heat)
        c.over(hexc("#3a0508"), polygon(outline, grow=1.3 * U))
        c.over(vgrad(0, C - EDGE + 10 * U, "#ff5a3c", "#a3101c"), polygon(outline, grow=0.3 * U))
        hl = tube(pts[2:10], 2.0 * U, 0.4 * U)
        hl = [(x - side * 1.4 * U, y - 0.6 * U) for x, y in hl]
        c.over(hexc("#ffb19c"), polygon(hl) * 0.6)
    rng = np.random.default_rng(66)
    for k in range(6):
        ph = rng.uniform(0, 1)
        life = (t + ph) % 1.0
        a = TOP + rng.uniform(-0.9, 0.9)
        x, y = polar(a, EDGE + 2 * U + life * 10 * U)
        c.add(hexc("#ff9a3c"), glow_dot(x, y, 1.3 * U) * (1 - life) * 0.9)
    return c


def prism_ring(t: float) -> Canvas:
    """A faceted crystal ring refracting a rotating rainbow."""
    c = Canvas()
    n = 12
    rot = TAU * t / n  # one facet per loop: seamless
    rel = np.mod(TH - rot, TAU / n) - math.pi / n
    R = EDGE + 6 * U
    rpoly = R * math.cos(math.pi / n) / np.cos(rel)
    facet = np.floor(np.mod(TH - rot, TAU) / (TAU / n))
    shade = 0.78 + 0.22 * np.cos(facet * 2.1 + TAU * t)
    col = hsv(TH / TAU - t, 0.55, 1.0) * shade[..., None]
    band = 1 - smooth(-0.9, 0.9, np.abs(RR - rpoly) - 3.2 * U)
    c.add(hsv(TH / TAU - t, 0.8, 1.0), np.exp(-(((RR - rpoly) / (5 * U)) ** 2)) * 0.35)
    c.over(col, band * 0.92)
    c.over(hexc("#ffffff"), (1 - smooth(-0.7, 0.7, np.abs(RR - rpoly + 2.2 * U) - 0.45 * U)) * 0.55)
    edges = np.abs(rel) > (math.pi / n - 0.025)
    c.over(hexc("#ffffff"), band * edges * 0.6)
    for k in range(3):
        a = rot + TAU * (k * 4) / n + math.pi / n * 0 + TAU * k / 3 * 0
        x, y = polar(a, R / math.cos(0))
        tw = 0.5 + 0.5 * math.sin(TAU * (t * 2 + k / 3))
        c.add(hexc("#ffffff"), sparkle(x, y, 6.5 * U * tw, 0.6) * tw)
    return c


def galaxy_orbit(t: float) -> Canvas:
    """A nebula band with twinkling stars and an orbiting ringed planet."""
    c = Canvas()
    band = EDGE + 6 * U
    neb = 0.55 + 0.45 * np.sin(3 * TH + TAU * t) * np.sin(5 * TH - 0.7)
    col = lerp_col(hexc("#6a3dff"), hexc("#ff5fc8"), 0.5 + 0.5 * np.sin(2 * TH + 1.3))
    c.add(col, np.exp(-(((RR - band) / (5.5 * U)) ** 2)) * neb * 0.6)
    c.add(hexc("#53b8ff"), np.exp(-(((RR - band - 2 * U) / (2.5 * U)) ** 2)) * (1 - neb) * 0.45)
    rng = np.random.default_rng(42)
    for k in range(22):
        a = rng.uniform(0, TAU)
        r = rng.uniform(EDGE + 1 * U, OUT - 1 * U)
        x, y = polar(a, r)
        tw = 0.5 + 0.5 * math.sin(TAU * (t * rng.integers(1, 3) + rng.uniform(0, 1)))
        c.add(hexc("#ffffff"), glow_dot(x, y, 0.75 * U) * (0.3 + 0.7 * tw))
        if k % 5 == 0:
            c.add(hexc("#dfe8ff"), sparkle(x, y, 3.5 * U * tw, 0.0) * tw)
    a = TAU * t + TOP
    px, py = polar(a, band)
    c.add(hexc("#ffb36b"), glow_dot(px, py, 6 * U) * 0.35)
    lit = np.clip(1 - (np.hypot(XX - px + 1.5 * U, YY - py + 1.5 * U) / (6 * U)), 0, 1)
    c.over(lerp_col(hexc("#b4501f"), hexc("#ffd49a"), lit), disc(px, py, 4.6 * U))
    ringp = ellipse(px, py, 8.5 * U, 2.4 * U, -0.4, 0.6) - ellipse(px, py, 6.8 * U, 1.4 * U, -0.4, 0.6)
    front = (YY - py) * math.cos(-0.4) - (XX - px) * math.sin(-0.4) > 0
    c.over(hexc("#ffe6c4"), np.clip(ringp, 0, 1) * np.where(front | (np.hypot(XX - px, YY - py) > 4.6 * U), 0.9, 0.0))
    mx, my = polar(-TAU * t * 2 + 1.0, band + 1 * U)
    c.over(hexc("#d7e3ff"), disc(mx, my, 1.8 * U))
    return c


DECORATIONS = [
    ("aurora-halo", aurora_halo),
    ("royal-crown", royal_crown),
    ("cat-ears", cat_ears),
    ("storm-surge", storm_surge),
    ("blossom-wreath", blossom_wreath),
    ("hologram", hologram),
    ("angel-halo", angel_halo),
    ("devil-horns", devil_horns),
    ("prism-ring", prism_ring),
    ("galaxy-orbit", galaxy_orbit),
]

# ─────────────────────────────────── audio ──────────────────────────────────

SR = 22050


def t_axis(secs: float) -> np.ndarray:
    return np.arange(int(SR * secs)) / SR


def env_adsr(n: int, a: float, d: float, s: float, r: float) -> np.ndarray:
    """Attack/decay/sustain-level/release (seconds; release at the end)."""
    e = np.full(n, s)
    na, nd, nr = int(a * SR), int(d * SR), int(r * SR)
    if na:
        e[:na] = np.linspace(0, 1, na)
    if nd:
        e[na : na + nd] = np.linspace(1, s, min(nd, max(0, n - na)))[: max(0, min(nd, n - na))]
    if nr:
        e[-nr:] *= np.linspace(1, 0, nr)
    return e


def osc_saw(freq: np.ndarray) -> np.ndarray:
    phase = np.cumsum(freq) / SR
    # Band-limited-ish saw: sum of harmonics up to 7 kHz.
    out = np.zeros_like(phase)
    base = float(np.max(freq))
    k_max = max(1, int(7000 / base))
    for k in range(1, k_max + 1):
        out += np.sin(TAU * k * phase) / k
    return out * (2 / math.pi)


def osc_sine(freq) -> np.ndarray:
    freq = np.asarray(freq, dtype=np.float64)
    return np.sin(TAU * np.cumsum(freq) / SR)


def onepole_lp(x: np.ndarray, cutoff) -> np.ndarray:
    y = np.zeros_like(x)
    cut = np.broadcast_to(np.asarray(cutoff, dtype=np.float64), x.shape)
    a = 1 - np.exp(-TAU * cut / SR)
    acc = 0.0
    for i in range(len(x)):
        acc += a[i] * (x[i] - acc)
        y[i] = acc
    return y


def onepole_hp(x: np.ndarray, cutoff: float) -> np.ndarray:
    return x - onepole_lp(x, cutoff)


def bandpass(x: np.ndarray, center, q: float) -> np.ndarray:
    """RBJ biquad band-pass with (optionally time-varying) centre frequency."""
    cen = np.broadcast_to(np.asarray(center, dtype=np.float64), x.shape)
    y = np.zeros_like(x)
    x1 = x2 = y1 = y2 = 0.0
    for i in range(len(x)):
        w0 = TAU * min(cen[i], SR * 0.45) / SR
        alpha = math.sin(w0) / (2 * q)
        cw = math.cos(w0)
        b0, b2 = alpha, -alpha
        a0, a1, a2 = 1 + alpha, -2 * cw, 1 - alpha
        out = (b0 * x[i] + b2 * x2 - a1 * y1 - a2 * y2) / a0
        x2, x1 = x1, x[i]
        y2, y1 = y1, out
        y[i] = out
    return y


def normalise(x: np.ndarray, peak_db: float = -1.0) -> np.ndarray:
    x = x - np.mean(x)
    m = np.max(np.abs(x)) or 1.0
    x = x / m * (10 ** (peak_db / 20))
    # 5 ms fades so nothing clicks.
    f = int(0.005 * SR)
    x[:f] *= np.linspace(0, 1, f)
    x[-f:] *= np.linspace(1, 0, f)
    return x


def write_wav(path: Path, x: np.ndarray) -> None:
    pcm = np.clip(np.round(x * 32767), -32768, 32767).astype("<i2")
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(SR)
        w.writeframes(pcm.tobytes())


def party_horn() -> np.ndarray:
    """Brassy three-note chord blast with a droop at the end."""
    secs = 1.7
    t = t_axis(secs)
    n = len(t)
    droop = 1 - 0.06 * smooth(1.25, secs, t)
    out = np.zeros(n)
    for f in (415.3, 523.25, 622.25):  # Ab4 C5 Eb5
        for det in (-0.35, 0.0, 0.4):
            out += osc_saw(np.full(n, f + det) * droop)
    out = np.tanh(out * 0.5) * env_adsr(n, 0.015, 0.12, 0.85, 0.12)
    # Three short stabs then a held note.
    gate = np.ones(n)
    for start, end in ((0.18, 0.24), (0.42, 0.48)):
        gate[int(start * SR) : int(end * SR)] = 0.15
    gate = onepole_lp(gate, 60)
    return onepole_lp(out * gate, 3800)


def ba_dum_tss() -> np.ndarray:
    secs = 1.9
    t = t_axis(secs)
    out = np.zeros(len(t))
    rng = np.random.default_rng(5)

    def tom(start: float, f0: float, f1: float, amp: float) -> None:
        i = int(start * SR)
        m = int(0.35 * SR)
        tt = np.arange(m) / SR
        freq = f1 + (f0 - f1) * np.exp(-tt * 18)
        body = osc_sine(freq) * np.exp(-tt * 9)
        click = rng.standard_normal(m) * np.exp(-tt * 180) * 0.4
        out[i : i + m] += (body + click) * amp

    tom(0.05, 230, 150, 0.9)
    tom(0.33, 180, 115, 1.0)
    i = int(0.62 * SR)
    m = len(t) - i
    tt = np.arange(m) / SR
    hiss = onepole_hp(rng.standard_normal(m), 5200)
    shimmer = hiss * (np.exp(-tt * 2.4) * 0.8 + np.exp(-tt * 30) * 0.6)
    ring_ = sum(np.sin(TAU * f * tt) for f in (3150, 4270, 5830)) * np.exp(-tt * 3.5) * 0.05
    out[i:] += shimmer * 0.55 + ring_
    return out


def chime() -> np.ndarray:
    """Two-note bell (ding-dong) from inharmonic partials."""
    secs = 2.4
    t = t_axis(secs)
    out = np.zeros(len(t))
    partials = [(1.0, 1.0, 1.6), (2.76, 0.45, 2.6), (5.4, 0.25, 4.0), (8.93, 0.12, 6.0)]
    for start, f0, amp in ((0.0, 987.77, 1.0), (0.55, 783.99, 0.95)):
        i = int(start * SR)
        tt = t[: len(t) - i]
        note = np.zeros(len(tt))
        for ratio, a, dec in partials:
            note += a * np.sin(TAU * f0 * ratio * tt) * np.exp(-tt * dec)
        note *= 1 - np.exp(-tt * 400)
        out[i:] += note * amp
    return out


def crickets() -> np.ndarray:
    secs = 2.6
    t = t_axis(secs)
    out = np.zeros(len(t))
    rng = np.random.default_rng(9)
    for voice, (carrier, period, offset) in enumerate(((4600, 0.52, 0.02), (4150, 0.61, 0.27))):
        start = offset
        while start + 0.12 < secs - 0.05:
            for p in range(3):
                i = int((start + p * 0.035) * SR)
                m = int(0.024 * SR)
                tt = np.arange(m) / SR
                envp = np.sin(math.pi * tt / tt[-1]) ** 2
                tone = np.sin(TAU * carrier * tt) * (1 + 0.3 * np.sin(TAU * 350 * tt))
                out[i : i + m] += tone * envp * (0.6 if voice else 0.8)
            start += period + rng.uniform(-0.03, 0.03)
    night = onepole_lp(rng.standard_normal(len(t)), 400) * 0.02
    return out + night


def womp_womp() -> np.ndarray:
    """Descending muted-brass phrase with a wobbly last note."""
    notes = [(233.08, 0.42), (220.0, 0.42), (207.65, 0.42), (196.0, 1.25)]
    total = sum(d for _, d in notes) + 0.05
    t = t_axis(total)
    freq = np.zeros(len(t))
    gate = np.zeros(len(t))
    pos = 0.0
    for k, (f, d) in enumerate(notes):
        i, j = int(pos * SR), int((pos + d) * SR)
        seg = np.arange(j - i) / SR
        vib = 1 + (0.03 * np.sin(TAU * 5.5 * seg) * smooth(0.1, 0.4, seg) if k == 3 else 0)
        bend = 1 - (0.05 * smooth(0.6, 1.2, seg) if k == 3 else 0)
        freq[i:j] = f * vib * bend
        g = np.ones(j - i)
        g[: int(0.03 * SR)] = np.linspace(0, 1, int(0.03 * SR))
        g[-int(0.05 * SR) :] *= np.linspace(1, 0.2 if k < 3 else 0, int(0.05 * SR))
        gate[i:j] = g
        pos += d
    freq[freq == 0] = 196.0
    tone = osc_saw(freq)
    # "Wah" mute: cutoff follows each note's envelope.
    cutoff = 500 + 1600 * gate
    return np.tanh(onepole_lp(tone, cutoff) * 1.6) * gate


def applause() -> np.ndarray:
    secs = 2.8
    t = t_axis(secs)
    out = np.zeros(len(t))
    rng = np.random.default_rng(21)
    density = np.exp(-(((t - 1.1) / 0.9) ** 2))  # swell then fade
    n_claps = 520
    times = np.sort(rng.uniform(0.0, secs - 0.05, n_claps * 3))
    keep = rng.uniform(0, 1, len(times)) < np.interp(times, t, density)
    for start in times[keep][:n_claps]:
        i = int(start * SR)
        m = int(0.028 * SR)
        tt = np.arange(m) / SR
        burst = rng.standard_normal(m) * np.exp(-tt * rng.uniform(140, 260))
        out[i : i + m] += burst * rng.uniform(0.3, 1.0)
    out = bandpass(out, 1700, 0.6) + onepole_hp(out, 2500) * 0.3
    return out


def whoosh() -> np.ndarray:
    secs = 1.1
    t = t_axis(secs)
    rng = np.random.default_rng(13)
    noise = rng.standard_normal(len(t))
    sweep = 300 * (12 ** (t / secs))
    shaped = bandpass(noise, sweep, 1.8)
    env = np.sin(math.pi * np.clip(t / secs, 0, 1)) ** 1.6
    return shaped * env


def pop() -> np.ndarray:
    secs = 0.32
    t = t_axis(secs)
    freq = 180 + 1100 * np.exp(-t * 90)
    body = osc_sine(freq) * np.exp(-t * 22)
    rng = np.random.default_rng(17)
    click = rng.standard_normal(len(t)) * np.exp(-t * 900) * 0.5
    return body + click


SOUNDS = [
    ("party-horn", party_horn),
    ("ba-dum-tss", ba_dum_tss),
    ("chime", chime),
    ("crickets", crickets),
    ("womp-womp", womp_womp),
    ("applause", applause),
    ("whoosh", whoosh),
    ("pop", pop),
]


def main() -> None:
    DECO_DIR.mkdir(parents=True, exist_ok=True)
    SOUND_DIR.mkdir(parents=True, exist_ok=True)
    for name, fn in DECORATIONS:
        frames = [quantise(fn(i / FRAMES).to_rgba8()) for i in range(FRAMES)]
        path = DECO_DIR / f"{name}.png"
        write_apng(path, frames, FRAME_MS)
        print(f"{path.relative_to(ROOT.parent.parent)}  {path.stat().st_size / 1024:.1f} KiB")
    if "--decorations-only" in sys.argv:
        return
    for name, fn in SOUNDS:
        x = normalise(fn())
        assert len(x) / SR <= 3.0, name
        path = SOUND_DIR / f"{name}.wav"
        write_wav(path, x)
        print(f"{path.relative_to(ROOT.parent.parent)}  {len(x) / SR:.2f}s  {path.stat().st_size / 1024:.1f} KiB")


if __name__ == "__main__":
    main()
