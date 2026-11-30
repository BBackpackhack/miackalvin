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
import struct
import wave
import zlib
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
DECO_DIR = ROOT / "decorations"
SOUND_DIR = ROOT / "sounds"

SIZE = 128
FRAMES = 24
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


def neon_ring(t: float) -> Canvas:
    c = Canvas()
    pulse = 0.75 + 0.25 * math.sin(TAU * t)
    c.add(hexc("#00e5ff"), glow_ring(BAND - 3, 4.5) * 0.55 * pulse)
    c.add(hexc("#ff2bd6"), glow_ring(BAND + 3.5, 4.0) * 0.5 * (1.75 - pulse))
    c.over(hexc("#b8fbff"), ring(BAND - 3, 1.6) * 0.95)
    c.over(hexc("#ffc2f4"), ring(BAND + 3.5, 1.3) * 0.9)
    # Bright arc chasing around the ring.
    head = TAU * t
    diff = np.mod(TH - head, TAU)
    tail = np.exp(-diff / 1.3) * (diff < TAU * 0.9)
    c.add(hexc("#ffffff"), ring(BAND - 3, 2.6, 1.2) * tail)
    hx, hy = polar(head, BAND - 3)
    c.add(hexc("#e8feff"), glow_dot(hx, hy, 3.2))
    return c


def sparkles(t: float) -> Canvas:
    c = Canvas()
    rng = np.random.default_rng(7)
    c.add(hexc("#ffe9a8"), glow_ring(BAND, 5.0) * 0.18)
    c.over(hexc("#fff3c4"), ring(BAND, 0.9) * 0.45)
    n = 11
    for k in range(n):
        ang = TAU * k / n + rng.uniform(-0.18, 0.18)
        rad = BAND + rng.uniform(-5.5, 5.5)
        phase = rng.uniform(0, 1)
        speed = rng.choice([1, 2])
        tw = 0.5 - 0.5 * math.cos(TAU * (t * speed + phase))
        size = (3.6 + rng.uniform(0, 4.0)) * (0.3 + 0.7 * tw)
        x, y = polar(ang, rad)
        col = hexc(["#ffffff", "#ffe27a", "#bfe8ff"][k % 3])
        c.add(col, sparkle(x, y, size, rot=0.3 * k) * (0.25 + 0.75 * tw))
    return c


def flames(t: float) -> Canvas:
    c = Canvas()
    base = AVATAR_R - 1
    # Flame height as a periodic function of angle and time.
    h = np.zeros_like(TH)
    for freq, amp, spd, ph in [(5, 2.6, 1, 0.3), (9, 2.0, 2, 1.7), (14, 1.4, 3, 2.9), (21, 0.9, 4, 0.8)]:
        h += amp * np.sin(freq * TH + TAU * spd * t + ph)
    h += np.sin(3 * TH - TAU * t) * 1.5
    height = np.clip(9.0 + h, 3.0, 15.5)
    rel = (RR - base) / height
    body = np.clip(1 - rel, 0, 1) * (RR >= base - 2)
    inner_fade = smooth(base - 3, base + 1, RR)
    inten = body * inner_fade
    col = np.zeros((SIZE, SIZE, 3))
    hot, mid, cool = hexc("#fff4b0"), hexc("#ff9a1f"), hexc("#e2231a")
    w_hot = np.clip((inten - 0.55) / 0.45, 0, 1)[..., None]
    w_mid = np.clip((inten - 0.15) / 0.4, 0, 1)[..., None]
    col = np.asarray(cool) * (1 - w_mid) + np.asarray(mid) * w_mid
    col = col * (1 - w_hot) + np.asarray(hot) * w_hot
    c.over(col, smooth(0.02, 0.35, inten) * 0.95)
    c.add(hexc("#ff6a00"), glow_ring(base + 2, 4.0) * 0.35)
    # Embers.
    rng = np.random.default_rng(11)
    for k in range(9):
        ang = rng.uniform(0, TAU)
        ph = rng.uniform(0, 1)
        life = (t + ph) % 1.0
        rad = base + 6 + life * 12
        x, y = polar(ang + life * 0.3, rad)
        c.add(hexc("#ffd27a"), glow_dot(x, y, 1.1) * (1 - life))
    return c


def sakura(t: float) -> Canvas:
    c = Canvas()
    c.add(hexc("#ffc4dc"), glow_ring(BAND, 6.0) * 0.22)
    c.over(hexc("#f7a6c8"), ring(BAND + 1, 1.0) * 0.35)
    n = 9
    rng = np.random.default_rng(3)
    for k in range(n):
        ang = TAU * k / n + TAU * t / n * 1.0  # one slot per loop → seamless
        wob = math.sin(TAU * (t + k / n)) * 2.5
        x, y = polar(ang, BAND + wob)
        rot = ang + TAU * t + k
        size = 5.4 + (k % 3) * 0.9
        petal = ellipse(x, y, size, size * 0.62, rot)
        tipx, tipy = x + math.cos(rot) * size * 1.02, y + math.sin(rot) * size * 1.02
        notch = disc(tipx, tipy, size * 0.32, 0.7)
        shape = np.clip(petal - notch, 0, 1)
        base_col = hexc(["#ffb7d5", "#ff9ec7", "#ffd1e4"][k % 3])
        c.over(base_col, shape * 0.95)
        c.over(hexc("#ffffff"), ellipse(x - math.cos(rot) * 1.2, y - math.sin(rot) * 1.2, size * 0.35, size * 0.18, rot) * 0.45 * shape)
        c.over(hexc("#e86a9a"), disc(x - math.cos(rot) * size * 0.55, y - math.sin(rot) * size * 0.55, 0.9) * 0.8)
    _ = rng
    return c


def frost(t: float) -> Canvas:
    c = Canvas()
    shimmer = 0.5 + 0.5 * np.sin(4 * TH - TAU * t)
    c.add(hexc("#bfe9ff"), glow_ring(BAND - 1, 5.5) * (0.25 + 0.2 * shimmer))
    c.over(hexc("#e8f8ff"), ring(BAND - 1, 1.4) * 0.8)
    # Ice spikes pointing outwards.
    n = 24
    for k in range(n):
        ang = TAU * k / n
        ln = 4.5 + 3.0 * ((k * 7) % 5) / 4
        ax, ay = polar(ang, BAND - 1)
        bx, by = polar(ang, BAND - 1 + ln)
        c.over(hexc("#d9f3ff"), segment(ax, ay, bx, by, 1.1) * 0.75)
    # Snowflakes that rotate and twinkle.
    m = 6
    for k in range(m):
        ang = TAU * k / m + 0.26
        x, y = polar(ang, BAND + 0.5)
        tw = 0.6 + 0.4 * math.cos(TAU * (t + k / m))
        rot = TAU * t / 3 * (1 if k % 2 else -1)
        arm = 5.2
        shape = np.zeros_like(RR)
        for j in range(6):
            a = rot + TAU * j / 6
            ex, ey = x + math.cos(a) * arm, y + math.sin(a) * arm
            shape = np.maximum(shape, segment(x, y, ex, ey, 1.2))
            mx, my = x + math.cos(a) * arm * 0.55, y + math.sin(a) * arm * 0.55
            for side in (-1, 1):
                b = a + side * 0.75
                shape = np.maximum(shape, segment(mx, my, mx + math.cos(b) * 2.2, my + math.sin(b) * 2.2, 0.9))
        c.over(hexc("#ffffff"), shape * tw)
        c.add(hexc("#9fdcff"), glow_dot(x, y, 4.0) * 0.35 * tw)
    return c


HEART = [
    "..XX.XX..",
    ".XooXooX.",
    "XowoooooX",
    "XoooooooX",
    ".XoooooX.",
    "..XoooX..",
    "...XoX...",
    "....X....",
]


def pixel_hearts(t: float) -> Canvas:
    c = Canvas()
    rgba = np.zeros((SIZE, SIZE, 4))
    n = 8
    cell = 2
    cols = {"X": hexc("#8f1a3a"), "o": hexc("#ff4f7e"), "w": hexc("#ffd6e2")}
    alt = {"X": hexc("#7a1f63"), "o": hexc("#ff7ac8"), "w": hexc("#ffe3f6")}
    for k in range(n):
        ang = TAU * k / n + TAU * t / n
        bob = round(math.sin(TAU * (t * 2 + k / n)) * 2)
        x, y = polar(ang, BAND + bob)
        palette = cols if k % 2 == 0 else alt
        w = len(HEART[0]) * cell
        h = len(HEART) * cell
        ox, oy = int(round(x - w / 2)), int(round(y - h / 2))
        for r, row in enumerate(HEART):
            for q, ch in enumerate(row):
                if ch == ".":
                    continue
                y0, x0 = oy + r * cell, ox + q * cell
                if 0 <= y0 and y0 + cell <= SIZE and 0 <= x0 and x0 + cell <= SIZE:
                    rgba[y0 : y0 + cell, x0 : x0 + cell, :3] = palette[ch]
                    rgba[y0 : y0 + cell, x0 : x0 + cell, 3] = 1.0
    # Dotted pixel ring underneath.
    dots = np.zeros_like(RR)
    for k in range(48):
        ang = TAU * k / 48
        x, y = polar(ang, BAND)
        xi, yi = int(round(x)), int(round(y))
        dots[yi : yi + 2, xi : xi + 2] = 0.55 if (k + int(t * 48)) % 4 else 0.95
    c.over(hexc("#ff8fb1"), dots)
    c.over(rgba[..., :3], rgba[..., 3])
    return c


def orbiting_stars(t: float) -> Canvas:
    c = Canvas()
    c.add(hexc("#ffd76a"), glow_ring(BAND, 3.5) * 0.15)
    c.over(hexc("#ffe8a6"), ring(BAND, 0.8) * 0.35)
    stars = [(1, 6.2, 0.0, "#ffd24a"), (2, 4.4, 2.1, "#fff1b8"), (-1, 5.0, 4.0, "#ffb84a")]
    for laps, size, offset, colr in stars:
        head = TAU * t * laps + offset
        # Trail.
        for j in range(1, 10):
            back = head - math.copysign(0.07 * j, laps)
            tx, ty = polar(back, BAND)
            c.add(hexc(colr), glow_dot(tx, ty, 2.6 - j * 0.16) * (0.55 * (1 - j / 10)))
        x, y = polar(head, BAND)
        c.add(hexc(colr), glow_dot(x, y, size * 0.9) * 0.45)
        c.over(hexc(colr), star5(x, y, size, head * 1.5))
        c.over(hexc("#ffffff"), star5(x, y, size * 0.45, head * 1.5) * 0.6)
    return c


def rainbow_glow(t: float) -> Canvas:
    c = Canvas()
    hue = TH / TAU + t
    col = hsv(hue, 0.75, 1.0)
    breathe = 0.85 + 0.15 * math.sin(TAU * t * 2)
    c.over(col, glow_ring(BAND, 6.5) * 0.55 * breathe)
    c.over(hsv(hue + 0.08, 0.35, 1.0), ring(BAND, 2.0) * 0.85)
    c.add(hexc("#ffffff"), ring(BAND, 0.8) * 0.35)
    return c


DECORATIONS = [
    ("neon-ring", neon_ring),
    ("sparkles", sparkles),
    ("flames", flames),
    ("sakura", sakura),
    ("frost", frost),
    ("pixel-hearts", pixel_hearts),
    ("orbiting-stars", orbiting_stars),
    ("rainbow-glow", rainbow_glow),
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
    for name, fn in SOUNDS:
        x = normalise(fn())
        assert len(x) / SR <= 3.0, name
        path = SOUND_DIR / f"{name}.wav"
        write_wav(path, x)
        print(f"{path.relative_to(ROOT.parent.parent)}  {len(x) / SR:.2f}s  {path.stat().st_size / 1024:.1f} KiB")


if __name__ == "__main__":
    main()
