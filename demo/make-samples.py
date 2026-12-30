#!/usr/bin/env python3
"""Make Lith's demo footage from nothing: three invented games, their sound, a sticker, a music
loop, and the list of games, favourites and Studio projects that the start scripts put in place.

    python3 demo/make-samples.py [OUTPUT]      (default: demo/out/samples)

Needs numpy and an ffmpeg with libx264, libx265 and libvorbis. Fixed seeds, so every run draws
the same pictures. --frames DIR writes one picture per clip instead, to look at the art."""

import argparse
import math
import multiprocessing
import os
import struct
import subprocess
import sys
import tempfile
import wave
import zlib
from pathlib import Path

try:
    import numpy as np
except ImportError:
    sys.exit("make-samples.py needs numpy")

FONT = Path(__file__).resolve().parent.parent / "crates/client/assets/fonts/Rubik-Bold.ttf"
RATE = 48000

# name, game, look, width, height, fps, seconds, days ago, time of day, favourite
CLIPS = [
    ("Last lap drift on the neon straight", "skyline", "sunset", 1920, 1080, 30, 14, 0, "19:42", True),
    ("Photo finish at midnight", "skyline", "midnight", 1280, 720, 60, 9, 2, "23:58", False),
    ("Dawn run with no brakes", "skyline", "dawn", 1280, 720, 30, 11, 14, "07:15", False),
    ("Ultrawide sunset cruise", "skyline", "rose", 2560, 1080, 30, 10, 5, "20:31", False),
    ("The gate finally opens", "ember", "gold", 1920, 1080, 30, 12, 0, "18:05", True),
    ("Duel under the red moon", "ember", "blood", 1280, 720, 60, 8, 1, "22:10", False),
    ("Frost fire at the north tower", "ember", "frost", 1280, 720, 30, 16, 9, "21:47", False),
    ("Long walk to the keep", "ember", "dusk", 1280, 720, 30, 20, 26, "16:20", False),
    ("Delivery to the amber ring", "orbit", "amber", 1920, 1080, 30, 13, 1, "20:03", True),
    ("Threading the ice moons", "orbit", "ice", 1280, 720, 60, 7, 5, "17:36", False),
    ("Close call in the violet drift", "orbit", "violet", 1280, 720, 30, 18, 20, "13:12", False),
]
GAMES = {"skyline": "Skyline Rally", "ember": "Ember Keep", "orbit": "Orbit Courier"}


# --- drawing -------------------------------------------------------------------------------------


def rgb(value):
    return np.array([(value >> 16) & 255, (value >> 8) & 255, value & 255], np.float32)


def gradient(width, height, stops):
    """A vertical gradient through (position 0..1, colour) stops."""
    at = np.linspace(0, 1, height)
    positions = [position for position, _ in stops]
    colors = np.stack([rgb(color) for _, color in stops])
    column = np.stack([np.interp(at, positions, colors[:, c]) for c in range(3)], 1)
    return np.repeat(column[:, None, :], width, 1).astype(np.float32)


def region(image, x0, y0, x1, y1):
    """The part of a box that lies in the picture, and the pixel centres in it."""
    height, width = image.shape[:2]
    x0, y0 = max(int(math.floor(x0)), 0), max(int(math.floor(y0)), 0)
    x1, y1 = min(int(math.ceil(x1)), width), min(int(math.ceil(y1)), height)
    if x0 >= x1 or y0 >= y1:
        return None
    ys, xs = np.mgrid[y0:y1, x0:x1].astype(np.float32)
    return image[y0:y1, x0:x1], xs + 0.5, ys + 0.5


def blend(part, color, cover):
    part += (color - part) * cover[..., None]


def poly(image, points, color, alpha=1.0):
    """Fill a polygon with soft edges."""
    xs_, ys_ = [p[0] for p in points], [p[1] for p in points]
    found = region(image, min(xs_), min(ys_), max(xs_), max(ys_))
    if found is None:
        return
    part, xs, ys = found
    cover = np.zeros(xs.shape, np.float32)
    for dy in (-0.33, 0.0, 0.33):
        for dx in (-0.33, 0.0, 0.33):
            inside = np.zeros(xs.shape, bool)
            for (ax, ay), (bx, by) in zip(points, points[1:] + points[:1]):
                if ay != by:
                    crosses = (ay > ys + dy) != (by > ys + dy)
                    inside ^= crosses & (xs + dx < ax + (ys + dy - ay) * (bx - ax) / (by - ay))
            cover += inside
    blend(part, color, cover / 9 * alpha)


def disc(image, x, y, radius, color, alpha=1.0, soft=1.0):
    found = region(image, x - radius - soft, y - radius - soft, x + radius + soft, y + radius + soft)
    if found is None:
        return
    part, xs, ys = found
    blend(part, color, np.clip((radius - np.hypot(xs - x, ys - y)) / soft + 0.5, 0, 1) * alpha)


def glow(image, x, y, radius, color, strength=1.0):
    """Add light that fades out over about twice the radius."""
    reach = radius * 2.2
    found = region(image, x - reach, y - reach, x + reach, y + reach)
    if found is None:
        return
    part, xs, ys = found
    falloff = np.exp(-((xs - x) ** 2 + (ys - y) ** 2) / (radius * radius))
    part += color * (falloff * strength)[..., None]


def noise(rng, width, height, cell):
    """Smooth random values 0..1 with features about `cell` pixels wide."""
    grid = rng.random((height // cell + 3, width // cell + 3)).astype(np.float32)
    y = np.arange(height, dtype=np.float32) / cell
    x = np.arange(width, dtype=np.float32) / cell
    yi, xi = y.astype(int), x.astype(int)
    fy, fx = y - yi, x - xi
    fy, fx = fy * fy * (3 - 2 * fy), fx * fx * (3 - 2 * fx)
    top = grid[yi][:, xi] * (1 - fx) + grid[yi][:, xi + 1] * fx
    bottom = grid[yi + 1][:, xi] * (1 - fx) + grid[yi + 1][:, xi + 1] * fx
    return top * (1 - fy[:, None]) + bottom * fy[:, None]


def vignette(width, height, strength=0.34):
    ys, xs = np.mgrid[0:height, 0:width].astype(np.float32)
    d = ((xs / width - 0.5) ** 2 + (ys / height - 0.5) ** 2) * 2
    return (1 - strength * d)[..., None].astype(np.float32)


# --- Skyline Rally: a synthwave road ---------------------------------------------------------------

SKYLINE = {
    "sunset": dict(sky=[(0, 0x0d0833), (0.45, 0x3b1270), (0.78, 0xc12f7c), (1, 0xff9a5c)],
                   sun=(0xffe27a, 0xff3d8b), far=0x3a1458, near=0x1b0a35, edge=0xff4fa3,
                   grid=0x35d6ff, ground=0x140728, car=0xffc43d, curve=0.16, sunx=0.5, stars=110, speed=212, lap="2/3"),
    "midnight": dict(sky=[(0, 0x02040f), (0.55, 0x071b42), (0.85, 0x0f5a78), (1, 0x52d6c4)],
                     sun=(0xeafcff, 0x58c8ee), far=0x0b2a4a, near=0x06132a, edge=0x35f0d0,
                     grid=0x6f7dff, ground=0x040b1c, car=0xf2f6ff, curve=-0.22, sunx=0.66, stars=320, speed=247, lap="3/3"),
    "dawn": dict(sky=[(0, 0x25306e), (0.5, 0x7a6bb5), (0.8, 0xf79a8b), (1, 0xffe0a3)],
                 sun=(0xfff6c9, 0xff9a4d), far=0x6b4a86, near=0x3b2759, edge=0xffd166,
                 grid=0xff8fb1, ground=0x2a1a40, car=0x2fd4c6, curve=-0.1, sunx=0.34, stars=30, speed=176, lap="1/3"),
    "rose": dict(sky=[(0, 0x1a0b3b), (0.45, 0x5b1a72), (0.8, 0xf0527a), (1, 0xffc27d)],
                 sun=(0xfff0a0, 0xff4d6d), far=0x4c1a5e, near=0x230c3c, edge=0xff7ac6,
                 grid=0x7af0ff, ground=0x18082c, car=0xe8435f, curve=0.12, sunx=0.5, stars=90, speed=143, lap="1/1"),
}


class Skyline:
    def __init__(self, width, height, look, rng):
        self.w, self.h, self.u = width, height, height / 720
        self.p = p = SKYLINE[look]
        u = self.u
        self.hz = hz = int(height * 0.54)
        image = np.zeros((height, width, 3), np.float32)
        image[:hz] = gradient(width, hz, p["sky"])
        for _ in range(p["stars"]):
            x, y = rng.random() * width, rng.random() ** 1.6 * hz * 0.62
            disc(image, x, y, (0.5 + rng.random() * 1.1) * u, rgb(0xffffff), 0.3 + rng.random() * 0.6)
        # The sun, cut by stripes that get wider towards the horizon.
        r, sx, sy = 150 * u, width * p["sunx"], hz - 95 * u
        glow(image, sx, sy, r * 1.25, rgb(p["sun"][1]), 0.32)
        part, xs, ys = region(image, sx - r - 1, sy - r - 1, sx + r + 1, min(sy + r + 1, hz))
        mix = np.clip((ys - (sy - r)) / (2 * r), 0, 1)[..., None]
        color = rgb(p["sun"][0]) * (1 - mix) + rgb(p["sun"][1]) * mix
        cover = np.clip(r - np.hypot(xs - sx, ys - sy) + 0.5, 0, 1)
        low = np.clip((ys - sy + 20 * u) / (r + 20 * u), 0, 1)
        cover *= ~((low > 0) & (((ys - sy) / (22 * u)) % 1 < low * 0.62))
        part += (color - part) * cover[..., None]
        for color, base, tall, step, shine in ((p["far"], hz, 150, 130, 0.55), (p["near"], hz, 85, 90, 0.9)):
            points = [(-step * u, base)]
            x = -step * u / 2
            while x < width + step * u:
                middle = abs(x - width / 2) / (width / 2)
                points.append((x, base - (14 + rng.random() * tall * (0.15 + 0.85 * middle)) * u))
                x += (0.4 + rng.random() * 0.8) * step * u
            points.append((width + step * u, base))
            poly(image, points, rgb(color))
            for (ax, ay), (bx, by) in zip(points[1:-2], points[2:-1]):
                poly(image, [(ax, ay), (bx, by), (bx, by + 2 * u), (ax, ay + 2 * u)], rgb(p["edge"]), shine * 0.7)
        # A city at both sides of the road.
        x = 0
        while x < width:
            middle = abs(x - width / 2) / (width / 2)
            wide = (22 + rng.random() * 34) * u
            if middle > 0.42:
                tall = (25 + rng.random() * 130 * (middle - 0.3)) * u
                poly(image, [(x, hz), (x, hz - tall), (x + wide, hz - tall), (x + wide, hz)], rgb(p["near"]) * 0.7)
                for wy in np.arange(hz - tall + 7 * u, hz - 5 * u, 11 * u):
                    for wx in np.arange(x + 5 * u, x + wide - 6 * u, 10 * u):
                        if rng.random() < 0.3:
                            warm = rgb(0xffd98a if rng.random() < 0.6 else p["grid"])
                            image[int(wy):int(wy + 4 * u) + 1, int(wx):int(wx + 4 * u) + 1] = warm
            x += wide + rng.random() * 8 * u
        self.back = image
        # The ground: for each pixel how deep in the picture it is.
        ys, xs = np.mgrid[hz:height, 0:width].astype(np.float32)
        self.gx, self.gy = xs + 0.5, ys - hz + 1.0
        self.depth = 260 * u / self.gy
        self.fog = np.clip(1 - self.gy / (70 * u), 0, 1)[..., None]
        self.lines = [rng.random() for _ in range(3)]
        self.shade = vignette(width, height)

    def center(self, y, t):
        """Middle of the road at a height, with a bend far away."""
        near = np.clip(y / (self.h - self.hz), 0, 1)
        bend = self.p["curve"] * (0.75 + 0.25 * math.sin(t * 0.5 + self.lines[0] * 6))
        return self.w / 2 + bend * self.w * (1 - near) ** 2

    def frame(self, t):
        p, u, w, hz = self.p, self.u, self.w, self.hz
        image = self.back.copy()
        ground = image[hz:]
        gy, gx, run = self.gy, self.gx, t * 9.0
        center = self.center(gy, t)
        half = gy * 1.55 + 5 * u
        off = np.abs(gx - center)
        ground[:] = rgb(p["ground"])
        # Grid beside the road: lines that run in and lines that come closer.
        side = (gx - center) / (gy * 1.55)
        across = np.abs((side / 0.55 + 0.5) % 1 - 0.5) * 0.55 * gy * 1.55
        along = np.abs((self.depth + run * 0.35 + 0.5) % 1 - 0.5) * gy * gy / (260 * u)
        lines = np.maximum(np.clip(1.4 * u - across, 0, 1), np.clip(1.6 * u - along, 0, 1))
        lines *= np.clip((gy - 16 * u) / (90 * u), 0, 1) * (off > half * 1.12)
        ground += rgb(p["grid"]) * (lines * 0.55)[..., None]
        road = np.clip(half - off + 0.5, 0, 1)
        stripe = ((self.depth * 2.2 + run) % 1 < 0.5)
        asphalt = rgb(p["ground"]) * 0.45 + 14 + stripe[..., None] * 6.0
        ground += (asphalt - ground) * road[..., None]
        edge = np.clip(1 - np.abs(off - half) / (1.5 * u + gy * 0.022), 0, 1)
        ground += (rgb(p["edge"]) - ground) * edge[..., None]
        dash = np.clip(2 * u + gy * 0.012 - np.abs(off - half / 3), 0, 1)
        dash *= (self.depth * 0.9 + run * 0.55) % 1 < 0.45
        ground += (rgb(0xfff4d8) - ground) * (dash * 0.9)[..., None]
        ground += (rgb(p["sky"][-1][1]) * 0.8 - ground) * self.fog * 0.75
        # Lamp posts pass on both sides.
        for i in range(9, -1, -1):
            z = ((i - run * 0.14) % 10) / 10 * 6 + 0.45
            y = 260 * u / z
            x = float(self.center(np.float32(y), t))
            for sign in (-1, 1):
                px = x + sign * (y * 1.55 * 1.3 + 8 * u)
                top, thick = hz + y - y * 2.1, max(y * 0.018, 0.7)
                fade = min(1.0, (6.45 - z) / 1.5)
                poly(image, [(px - thick, hz + y), (px - thick, top), (px + thick, top), (px + thick, hz + y)],
                     rgb(p["near"]) * 0.6, fade)
                glow(image, px - sign * y * 0.1, top, 3 * u + y * 0.07, rgb(p["edge"]), 0.75 * fade)
                disc(image, px - sign * y * 0.1, top, 1 + y * 0.018, rgb(0xfff4e0), fade)
        self.car(image, t)
        image *= self.shade
        return image

    def car(self, image, t):
        p, u = self.p, self.u
        x = self.w / 2 + math.sin(t * 1.1 + self.lines[1] * 6) * 110 * u
        y = self.h - 62 * u + math.sin(t * 23) * 1.2 * u
        lean = -math.cos(t * 1.1 + self.lines[1] * 6) * 8 * u

        def shape(points, color, alpha=1.0, roof=0.0):
            poly(image, [(x + px * u + lean * (-py / 90) * roof, y + py * u) for px, py in points], color, alpha)

        glow(image, x, y + 20 * u, 105 * u, rgb(p["grid"]), 0.3)
        shape([(-150, 24), (-128, 4), (128, 4), (150, 24)], rgb(0x05030a), 0.6)
        for side in (-1, 1):
            shape([(side * 134, -16), (side * 96, -16), (side * 98, 28), (side * 130, 28)], rgb(0x08060e))
        body = rgb(p["car"])
        shape([(-130, 12), (-138, -24), (-112, -40), (112, -40), (138, -24), (130, 12)], body * 0.78)
        shape([(-112, -40), (-98, -54), (98, -54), (112, -40)], body, roof=1)
        shape([(-88, -54), (-58, -90), (58, -90), (88, -54)], body * 0.9, roof=1)
        shape([(-70, -57), (-50, -83), (50, -83), (70, -57)], rgb(0x1a1440), roof=1)
        shape([(-48, -81), (-20, -81), (-44, -59), (-62, -59)], rgb(0x8fd8ff), 0.25, roof=1)
        shape([(-126, -28), (126, -28), (122, -8), (-122, -8)], rgb(0x140c1e))
        for side in (-1, 1):
            shape([(side * 114, -25), (side * 56, -25), (side * 56, -13), (side * 114, -13)], rgb(0xff2b4e))
            glow(image, x + side * 85 * u, y - 19 * u, 34 * u, rgb(0xff2b4e), 0.55)
        shape([(-30, -24), (30, -24), (30, -11), (-30, -11)], rgb(0xf6efe0), 0.9)

    def texts(self):
        u = self.u
        return [(f"%{{eif:{self.p['speed']}+23*sin(t*0.9)+9*sin(t*2.6):d}} km/h", 36, f"{44 * u}", f"h-{84 * u}"),
                (f"LAP {self.p['lap']}", 24, f"{44 * u}", f"{38 * u}")]


# --- Ember Keep: a castle at night ------------------------------------------------------------------

EMBER = {
    "gold": dict(sky=[(0, 0x0a0d1e), (0.55, 0x2b2140), (0.82, 0x8a3b35), (1, 0xe2823c)],
                 moon=0xffe9bd, moonx=0.22, stone=0x140f1c, far=0x3a2138, fire=0xff8a2b, spark=0xffa64d,
                 hero=0.16, shift=0.56, size=1.28, name="THE MAIN GATE"),
    "blood": dict(sky=[(0, 0x14040c), (0.5, 0x45101d), (0.82, 0x9c2426), (1, 0xd9633a)],
                  moon=0xff7a5c, moonx=0.74, stone=0x12060c, far=0x3d0f1c, fire=0xffa02b, spark=0xff6a3d,
                  hero=0.6, shift=0.34, size=0.95, name="THE OLD BRIDGE"),
    "frost": dict(sky=[(0, 0x040a17), (0.55, 0x0e2b47), (0.83, 0x2c6c84), (1, 0x8fd0c8)],
                  moon=0xe6f7ff, moonx=0.76, stone=0x08111f, far=0x14324a, fire=0x5fd8ff, spark=0xa6ecff,
                  hero=0.2, shift=0.63, size=1.1, name="THE NORTH TOWER"),
    "dusk": dict(sky=[(0, 0x1b1a45), (0.5, 0x5a3a6e), (0.8, 0xd0706a), (1, 0xffc47a)],
                 moon=0xfff2d6, moonx=0.82, stone=0x1b1226, far=0x56305a, fire=0xffb347, spark=0xffd27f,
                 hero=0.12, shift=0.7, size=0.72, name="THE HIGH ROAD"),
}


class Ember:
    def __init__(self, width, height, look, rng):
        self.w, self.h, self.u = width, height, height / 720
        self.p = p = EMBER[look]
        u = self.u
        image = gradient(width, height, p["sky"] + [(1.0001, p["sky"][-1][1])])
        image[:] = gradient(width, height, [(a * 0.78, c) for a, c in p["sky"]])
        for _ in range(160):
            disc(image, rng.random() * width, rng.random() * height * 0.4, (0.4 + rng.random()) * u,
                 rgb(0xfff6e8), 0.25 + rng.random() * 0.5)
        clouds = noise(rng, width, height, int(190 * u)) * 0.65 + noise(rng, width, height, int(55 * u)) * 0.35
        band = np.exp(-((np.linspace(0, 1, height) - 0.3) / 0.19) ** 2)[:, None]
        blend(image, rgb(p["far"]), np.clip((clouds - 0.45) * 2.4, 0, 1) * band * 0.75)
        mx, my, r = width * p["moonx"], height * 0.22, 74 * u
        glow(image, mx, my, r * 2.4, rgb(p["moon"]), 0.2)
        disc(image, mx, my, r, rgb(p["moon"]))
        for _ in range(14):
            a, d = rng.random() * 6.283, rng.random() ** 0.5 * r * 0.75
            disc(image, mx + math.cos(a) * d, my + math.sin(a) * d, (4 + rng.random() * 13) * u,
                 rgb(p["moon"]) * 0.82, 0.45, 6 * u)
        for base, tall, color in ((0.6, 0.26, rgb(p["far"])), (0.7, 0.2, rgb(p["far"]) * 0.45 + rgb(p["stone"]) * 0.55)):
            points = [(-50, height)]
            x = -50.0
            while x < width + 150 * u:
                points.append((x, height * (base - rng.random() * tall)))
                x += (50 + rng.random() * 110) * u
            points.append((x, height))
            poly(image, points, color)
        self.windows = []
        self.castle(image, rng, width * p["shift"], height * 0.76)
        # Cliff, bridge and the chasm below it.
        stone = rgb(p["stone"])
        image[int(height * 0.76):] = gradient(width, height - int(height * 0.76), [(0, p["far"]), (0.5, p["stone"]), (1, 0x030208)])
        deck = height * 0.8
        poly(image, [(0, deck), (width, deck), (width, deck + 44 * u), (0, deck + 44 * u)], stone * 0.85)
        poly(image, [(0, deck), (width, deck), (width, deck + 4 * u), (0, deck + 4 * u)], rgb(p["fire"]), 0.35)
        x = -40 * u
        while x < width:
            arch = [(x + 24 * u, height)]
            for i in range(13):
                a = math.pi - math.pi * i / 12
                arch.append((x + 130 * u + math.cos(a) * 106 * u, deck + 150 * u - math.sin(a) * 84 * u))
            arch.append((x + 236 * u, height))
            poly(image, [(x, deck + 44 * u), (x + 260 * u, deck + 44 * u), (x + 260 * u, height), (x, height)], stone * 0.62)
            poly(image, arch, rgb(p["far"]) * 0.5)
            x += 260 * u
        for px in np.arange(30 * u, width, 96 * u):
            poly(image, [(px, deck), (px, deck - 22 * u), (px + 26 * u, deck - 22 * u), (px + 26 * u, deck)], stone * 0.85)
        self.torches = [(width * f, deck - 66 * u) for f in (0.08, 0.3, 0.72, 0.93)]
        for tx, ty in self.torches:
            poly(image, [(tx - 4 * u, deck), (tx - 3 * u, ty), (tx + 3 * u, ty), (tx + 4 * u, deck)], stone * 0.7)
            poly(image, [(tx - 11 * u, ty - 4 * u), (tx + 11 * u, ty - 4 * u), (tx + 5 * u, ty + 9 * u), (tx - 5 * u, ty + 9 * u)], stone)
        self.deck = deck
        self.back = image
        mist = noise(rng, width * 2, int(190 * u), int(100 * u))
        fade = np.sin(np.linspace(0, math.pi, mist.shape[0]))[:, None] ** 2
        self.mist = (np.clip(mist - 0.28, 0, 1) * fade * 0.6).astype(np.float32)
        n = 170
        self.sparks = rng.random((n, 5)).astype(np.float32)
        self.shade = vignette(width, height, 0.55)

    def castle(self, image, rng, cx, ground):
        p, u = self.p, self.u
        u *= p["size"]
        stone, rim = rgb(p["stone"]), rgb(p["moon"])
        moon_left = p["moonx"] < p["shift"]

        def box(x, y, w, h, color):
            poly(image, [(x, y), (x + w, y), (x + w, y + h), (x, y + h)], color)

        def crenels(x, y, w, color):
            for px in np.arange(x, x + w - 8 * u, 22 * u):
                box(px, y - 13 * u, 13 * u, 14 * u, color)

        def window(x, y, w=12, h=24):
            x, y, w, h = x, y, w * u, h * u
            poly(image, [(x - w / 2, y + h), (x - w / 2, y), (x, y - w * 0.8), (x + w / 2, y), (x + w / 2, y + h)], rgb(p["fire"]))
            glow(image, x, y + h / 3, w * 1.5, rgb(p["fire"]), 0.3)
            self.windows.append((x, y + h / 3, w))

        def tower(x, w, h, roof, color):
            top = ground - h * u
            x0 = x - w * u / 2
            box(x0, top, w * u, h * u, color)
            edge = x0 if moon_left else x0 + w * u - 3 * u
            poly(image, [(edge, top), (edge + 3 * u, top), (edge + 3 * u, ground), (edge, ground)], rim, 0.2)
            box(x0 - 8 * u, top - 4 * u, w * u + 16 * u, 16 * u, color)
            if roof:
                tip = top - roof * u
                poly(image, [(x0 - 14 * u, top), (x, tip), (x0 + w * u + 14 * u, top)], color * 0.75)
                side = x0 - 14 * u if moon_left else x0 + w * u + 14 * u
                poly(image, [(side, top), (x, tip), (x, tip + 14 * u)], rim, 0.22)
                box(x - 1.5 * u, tip - 34 * u, 3 * u, 36 * u, color * 0.7)
                poly(image, [(x, tip - 34 * u), (x + 30 * u, tip - 27 * u), (x, tip - 18 * u)], rgb(p["fire"]) * 0.7)
            else:
                crenels(x0 - 8 * u, top - 4 * u, w * u + 24 * u, color)
            for wy in np.arange(top + 36 * u, ground - 90 * u, 68 * u):
                if rng.random() < 0.75:
                    window(x + (rng.random() - 0.5) * w * 0.4 * u, wy)

        tower(cx - 70 * u, 74, 350, 120, stone * 1.25)
        tower(cx + 120 * u, 54, 300, 105, stone * 1.25)
        box(cx - 260 * u, ground - 170 * u, 520 * u, 170 * u, stone)
        crenels(cx - 260 * u, ground - 170 * u, 520 * u, stone)
        for i in range(-3, 4):
            if abs(i) > 1:
                window(cx + i * 58 * u, ground - 118 * u, 11, 20)
        tower(cx - 262 * u, 96, 262, 100, stone)
        tower(cx + 262 * u, 96, 238, 0, stone)
        tower(cx + 26 * u, 110, 262, 140, stone)
        # The gate.
        gx = cx + 26 * u
        arch = [(gx - 40 * u, ground)]
        arch += [(gx - math.cos(math.pi * i / 12) * 40 * u, ground - 62 * u - math.sin(math.pi * i / 12) * 44 * u) for i in range(13)]
        arch.append((gx + 40 * u, ground))
        poly(image, arch, rgb(p["fire"]) * 0.85)
        glow(image, gx, ground - 40 * u, 66 * u, rgb(p["fire"]), 0.4)
        for i in range(-3, 4):
            box(gx + i * 11 * u - 1.5 * u, ground - 104 * u, 3 * u, 104 * u, stone)
        for y in (30, 62):
            box(gx - 40 * u, ground - y * u, 80 * u, 3 * u, stone)

    def frame(self, t):
        p, u, w = self.p, self.u, self.w
        image = self.back.copy()
        fire, spark = rgb(p["fire"]), rgb(p["spark"])
        for i, (x, y, size) in enumerate(self.windows):
            glow(image, x, y, size * 1.8, fire, 0.09 * (1 + math.sin(t * 3 + i * 2.1) * math.sin(t * 7.3 + i)))
        offset = int(t * 16 * u) % w
        y0 = int(self.h * 0.66)
        band = image[y0:y0 + self.mist.shape[0]]
        blend(band, rgb(p["sky"][-2][1]), self.mist[:band.shape[0], offset:offset + w])
        self.hero(image, t)
        for i, (x, y) in enumerate(self.torches):
            flick = math.sin(t * 13 + i * 3) * 0.5 + math.sin(t * 7.7 + i) * 0.5
            glow(image, x, y - 14 * u, (58 + 7 * flick) * u, fire, 0.33)
            for width, tall, color in ((15, 48, fire), (7, 24, spark * 0.6 + 100)):
                sway = math.sin(t * 9 + i + width) * 4 * u
                top = y - (tall + 7 * flick) * u
                poly(image, [(x - width * u, y - 7 * u), (x - width * 0.7 * u, y - 17 * u), (x + sway, top),
                             (x + width * 0.7 * u, y - 17 * u), (x + width * u, y - 7 * u), (x, y)], color)
        for i, (a, b, c, d, e) in enumerate(self.sparks):
            life = (t * (0.05 + d * 0.11) + c) % 1
            x = (a * w + math.sin(t * (0.6 + e) + i) * 34 * u + t * 16 * u) % w
            y = self.h * (1.02 - life * (0.55 + b * 0.5))
            bright = math.sin(life * math.pi) * (0.55 + 0.45 * math.sin(t * 6 + i))
            size = (1 + e * e * 2.6) * u
            glow(image, x, y, size * 3, spark, 0.34 * bright)
            disc(image, x, y, size * 0.7, spark * 0.85 + 35, min(1.0, bright + 0.15))
        image *= self.shade
        self.hud(image, t)
        return image

    def hero(self, image, t):
        """A small knight with a lantern who walks the bridge."""
        p, u = self.p, self.u
        x = self.w * p["hero"] + t * 17 * u
        step = math.sin(t * 6)
        y = self.deck - abs(step) * 2.5 * u
        dark = rgb(0x050308)

        def shape(points, color=dark):
            poly(image, [(x + px * u, y + py * u) for px, py in points], color)

        glow(image, x + 30 * u, y - 36 * u, 70 * u, rgb(p["fire"]), 0.34)
        for leg, swing in ((-7, step), (7, -step)):
            shape([(leg - 5, -30), (leg + 5, -30), (leg + 5 + swing * 9, 0), (leg - 4 + swing * 9, 0)])
        shape([(-9, -72), (11, -70), (15, -28), (-30 - step * 3, -18), (-20, -50)], rgb(p["fire"]) * 0.22)
        shape([(-11, -70), (11, -70), (13, -28), (-13, -28)])
        disc(image, x + u, y - 82 * u, 12 * u, dark)
        shape([(-1, -96), (-16, -104), (-9, -88)], rgb(p["fire"]) * 0.8)
        shape([(8, -62), (30, -52), (29, -46), (6, -52)])
        shape([(26, -46), (36, -46), (38, -28), (24, -28)])
        shape([(28, -43), (34, -43), (35, -31), (27, -31)], rgb(0xfff0c0))

    def hud(self, image, t):
        u = self.u
        for row, (color, level) in enumerate(((0xd8434f, 0.82 - 0.12 * (t > 4)), (0x58b98a, 0.7 + 0.25 * math.sin(t)))):
            x, y = 44 * u, self.h - (70 - row * 20) * u
            for fill, part, alpha in ((0x0b0810, 1.0, 0.6), (color, level, 0.95)):
                right = x + 260 * u * part
                poly(image, [(x, y), (right, y), (right - 7 * u, y + 12 * u), (x, y + 12 * u)], rgb(fill), alpha)

    def texts(self):
        u = self.u
        return [(self.p["name"], 22, f"{44 * u}", f"{38 * u}")]


# --- Orbit Courier: planets and a small ship -----------------------------------------------------------

ORBIT = {
    "amber": dict(space=0x070716, cloud=(0x5a2a6e, 0xc0582e), planet=(0xffc773, 0xb8502f, 0xffe4b0),
                  rim=0xffa45c, ring=0xf2d3a0, moon=0x9fb4d8, hull=0xf2ead8, trim=0xff7a45, flame=0x5ec8ff,
                  x=0.72, y=0.4, r=215, cargo="3/4", km=1840),
    "ice": dict(space=0x030a14, cloud=(0x12506b, 0x2a2f86), planet=(0xd6f6ff, 0x3b82c4, 0x9fe6ee),
                rim=0x7fe4ff, ring=0, moon=0xe8f4ff, hull=0xdfe8f5, trim=0x36c9a7, flame=0xffb04a,
                x=0.26, y=0.34, r=185, cargo="1/5", km=920),
    "violet": dict(space=0x0a0416, cloud=(0x6b1f7a, 0x2440a8), planet=(0xf0a6ff, 0x4b2a9c, 0xff86c2),
                   rim=0xd58cff, ring=0xc9b8ff, moon=0xffc9a8, hull=0xfff1de, trim=0xffc43d, flame=0xff6ad5,
                   x=0.6, y=0.62, r=170, cargo="4/4", km=2675),
}


class Orbit:
    def __init__(self, width, height, look, rng):
        self.w, self.h, self.u = width, height, height / 720
        self.p = p = ORBIT[look]
        u = self.u
        image = np.zeros((height, width, 3), np.float32) + rgb(p["space"])
        ys, xs = np.mgrid[0:height, 0:width].astype(np.float32)
        for i, color in enumerate(p["cloud"]):
            cloud = sum(noise(rng, width, height, max(int(c * u), 2)) * s for c, s in ((280, 0.55), (100, 0.3), (36, 0.15)))
            slope = (ys / height - 0.5) - (xs / width - 0.5) * (0.6 if i else -0.35) - (0.18 if i else -0.12)
            cover = np.clip((cloud - 0.42) * 2.4, 0, 1) * np.exp(-(slope / 0.3) ** 2)
            image += rgb(color) * (cover * 0.62)[..., None]
        self.back = image
        self.stars = [(rng.random((n, 3)).astype(np.float32), speed, size)
                      for n, speed, size in ((420, 6, 0.7), (130, 20, 1.2), (34, 58, 1.9))]
        self.planet = self.make_planet(rng)
        self.rocks = rng.random((9, 4)).astype(np.float32)
        self.phase = rng.random() * 6
        self.shade = vignette(width, height, 0.42)

    def make_planet(self, rng):
        """The planet with its ring, with an alpha channel, to be laid on the sky."""
        p, u = self.p, self.u
        r = p["r"] * u
        side = int(r * 4.4)
        ys, xs = np.mgrid[0:side, 0:side].astype(np.float32) + 0.5 - side / 2
        rho = np.hypot(xs, ys) / r
        nz = np.sqrt(np.clip(1 - rho * rho, 0, 1))
        light = np.clip((-0.55 * xs - 0.5 * ys) / r + 0.66 * nz, 0, 1)
        tilt = (ys * 0.95 + xs * 0.3) / r
        wobble = noise(rng, side, side, max(int(46 * u), 2))
        bands = tilt * (1 - 0.18 * nz) * 4.2 + wobble * 0.85 + noise(rng, side, side, max(int(13 * u), 2)) * 0.22
        a, b, c = (rgb(v) for v in p["planet"])
        color = b + (a - b) * (0.5 + 0.5 * np.sin(bands * 2.4))[..., None]
        color += (c - color) * (np.clip(np.sin(bands * 5.1 + 1.7), 0, 1) * 0.6)[..., None]
        color = color * (0.1 + 0.98 * light ** 0.85)[..., None]
        color += rgb(p["rim"]) * (np.clip(rho, 0, 1) ** 7 * (0.15 + light))[..., None] * 0.7
        body = np.clip((1 - rho) * r + 0.5, 0, 1)
        halo = np.exp(-((rho - 1) / 0.1) ** 2) * (rho > 1) * np.clip((-0.6 * xs - 0.55 * ys) / r + 0.45, 0, 1)
        alpha = np.maximum(body, halo * 0.75)
        color += (rgb(p["rim"]) - color) * (1 - body)[..., None]
        if p["ring"]:
            turn = 0.3
            rx, ry = xs * math.cos(turn) + ys * math.sin(turn), ys * math.cos(turn) - xs * math.sin(turn)
            d = np.hypot(rx, ry / 0.27) / r
            ring = np.clip((d - 1.28) * 30, 0, 1) * np.clip((2.08 - d) * 30, 0, 1)
            ring *= 0.55 + 0.35 * np.sin(d * 38) * np.sin(d * 13 + 1)
            ring *= np.abs(d - 1.72) > 0.035
            ring *= (ry > 0) | (body < 0.5)
            tone = rgb(p["ring"]) * (0.8 + 0.25 * np.sin(d * 21))[..., None]
            tone = tone * np.where((rx > 0.1 * r) & (ry < 0) & (d < 1.75), 0.4, 1.0)[..., None]
            color += (tone - color) * ring[..., None]
            alpha = alpha + ring * (1 - alpha)
        return color.astype(np.float32), alpha.astype(np.float32)

    def frame(self, t):
        p, u, w, h = self.p, self.u, self.w, self.h
        image = self.back.copy()
        for stars, speed, size in self.stars:
            x = (stars[:, 0] * w - t * speed * u) % w
            y = stars[:, 1] * h
            bright = 0.35 + 0.65 * stars[:, 2]
            if size < 1:
                image[y.astype(int), x.astype(int)] += (bright * 190)[:, None]
            else:
                for i in range(len(x)):
                    disc(image, x[i], y[i], size * u * bright[i], rgb(0xf4f6ff), bright[i])
                    if size > 1.5:
                        glow(image, x[i], y[i], 7 * u, rgb(0x8fb4ff), 0.2 * bright[i])
        color, alpha = self.planet
        side = alpha.shape[0]
        left, top = int(w * p["x"] - side / 2 - t * 3 * u), int(h * p["y"] - side / 2)
        x0, y0, x1, y1 = max(left, 0), max(top, 0), min(left + side, w), min(top + side, h)
        part = image[y0:y1, x0:x1]
        blend_part = alpha[y0 - top:y1 - top, x0 - left:x1 - left]
        part += (color[y0 - top:y1 - top, x0 - left:x1 - left] - part) * blend_part[..., None]
        # A moon that circles slowly.
        mx = w * p["x"] - math.cos(t * 0.09 + self.phase) * p["r"] * 1.9 * u
        my = h * p["y"] - p["r"] * 1.05 * u + math.sin(t * 0.09 + self.phase) * 30 * u
        moon = rgb(p["moon"])
        disc(image, mx, my, 34 * u, moon * 0.3)
        disc(image, mx - 6 * u, my - 6 * u, 27 * u, moon * 0.85, 1.0, 9 * u)
        disc(image, mx - 13 * u, my - 12 * u, 6 * u, moon * 0.6, 0.8, 3 * u)
        for i, (a, b, c, d) in enumerate(self.rocks):
            x = (a * w * 1.4 - t * (70 + d * 150) * u) % (w * 1.4) - w * 0.2
            y = b * h
            size = (9 + c * c * 34) * u
            turn = t * (d - 0.5) * 2 + i
            points = [(x + math.cos(turn + k * 0.9) * size * (0.7 + 0.3 * math.sin(k * 2.7 + i)),
                       y + math.sin(turn + k * 0.9) * size * (0.7 + 0.3 * math.sin(k * 1.9 + i))) for k in range(7)]
            poly(image, points, moon * 0.2 + rgb(p["space"]))
            poly(image, [points[3], points[4], points[5], (x, y)], moon * 0.5)
        self.ship(image, t)
        image *= self.shade
        return image

    def where(self, t):
        u = self.u
        return (self.w * 0.34 + math.sin(t * 0.7 + self.phase) * 90 * u,
                self.h * 0.6 + math.sin(t * 1.25 + self.phase * 2) * 80 * u)

    def ship(self, image, t):
        p, u = self.p, self.u
        x, y = self.where(t)
        tilt = math.cos(t * 1.25 + self.phase * 2) * 0.16
        flame = rgb(p["flame"])
        for i in range(46):
            age = i / 46
            _, ty = self.where(t - age * 0.55)
            glow(image, x - 70 * u - age * 330 * u, y + (ty - y) * 1.0 + 4 * u, (13 - 9 * age) * u, flame, 0.2 * (1 - age))

        def shape(points, color, alpha=1.0):
            c, s = math.cos(tilt), math.sin(tilt)
            poly(image, [(x + (px * c - py * s) * u, y + (px * s + py * c) * u) for px, py in points], color, alpha)

        flick = math.sin(t * 37) * 7 + math.sin(t * 23) * 4
        shape([(-62, -11), (-112 - flick, 2), (-62, 15)], flame, 0.9)
        shape([(-60, -5), (-88 - flick * 0.5, 2), (-60, 9)], rgb(0xffffff))
        hull, trim = rgb(p["hull"]), rgb(p["trim"])
        shape([(-30, -8), (-64, -46), (-40, -46), (16, -10)], trim * 0.8)
        shape([(-64, -18), (6, -24), (52, -10), (82, 4), (40, 18), (-64, 20)], hull)
        shape([(-64, 4), (82, 4), (40, 18), (-64, 20)], hull * 0.66)
        shape([(8, -22), (34, -18), (52, -8), (10, -6)], rgb(0x16233f))
        shape([(14, -19), (30, -16), (18, -10)], rgb(0x9fe6ff), 0.8)
        shape([(-48, -2), (26, -2), (20, 5), (-48, 5)], trim)
        shape([(-44, 10), (10, 8), (-30, 42), (-54, 42)], trim)
        shape([(-62, -30), (-24, -30), (-24, -17), (-62, -15)], trim * 0.55)

    def texts(self):
        u = self.u
        return [(f"CARGO {self.p['cargo']}", 24, f"{44 * u}", f"{38 * u}"),
                (f"%{{eif:{self.p['km']}-t*31:d}} km to dock", 30, f"{44 * u}", f"h-{78 * u}")]


SCENES = {"skyline": Skyline, "ember": Ember, "orbit": Orbit}


# --- sound -----------------------------------------------------------------------------------------


def lowpass(signal, length):
    """A moving average."""
    total = np.cumsum(np.concatenate([np.zeros(length), signal]))
    return ((total[length:] - total[:-length]) / length).astype(np.float32)


def tone(seconds, frequency, decay=0.0):
    t = np.arange(int(seconds * RATE)) / RATE
    return (np.sin(2 * math.pi * frequency * t) * np.exp(-t * decay) * np.minimum(1, t * 200)).astype(np.float32)


def place(track, at, sound, volume=1.0):
    start = int(at * RATE)
    part = sound[:max(0, len(track) - start)]
    track[start:start + len(part)] += part * volume


def desktop_sound(game, seconds, rng):
    n = int(seconds * RATE)
    t = np.arange(n) / RATE
    hiss = rng.standard_normal(n).astype(np.float32)
    if game == "skyline":
        # An engine that changes gear, and a bass line.
        pitch = 62 + 36 * ((t * 0.23) % 1) + 4 * np.sin(t * 7)
        phase = np.cumsum(pitch) / RATE * 2 * math.pi
        out = sum(np.sin(phase * k) / k for k in (1, 2, 3, 5)) * 0.14 + lowpass(hiss, 24) * 0.12
        for i, at in enumerate(np.arange(0, seconds, 0.3)):
            place(out, at, tone(0.28, (55, 55, 82.4, 65.4, 73.4)[i % 5] * 2, 9), 0.2)
    elif game == "ember":
        out = lowpass(hiss, 90) * (0.8 + 0.5 * np.sin(t * 0.8)) * 0.6
        for frequency in (110, 130.8, 164.8):
            out += np.sin(2 * math.pi * frequency * t + np.sin(t * 0.6) * 2) * 0.035
        for at in rng.random(int(seconds * 7)) * seconds:
            place(out, at, lowpass(rng.standard_normal(400).astype(np.float32), 3) * np.linspace(1, 0, 400) ** 3, 0.3)
        for at in np.arange(2.5, seconds - 2, 6.0):
            place(out, at, tone(3, 196, 1.3) + 0.5 * tone(3, 392 * 1.19, 2), 0.16)
    else:
        out = lowpass(hiss, 40) * 0.18
        for frequency in (98, 146.8, 220, 293.7):
            out += np.sin(2 * math.pi * frequency * t) * (0.03 + 0.015 * np.sin(t * frequency / 90))
        for i, at in enumerate(np.arange(0.5, seconds - 1, 1.9)):
            place(out, at, tone(0.9, (587, 784, 880, 1175)[(i * 3) % 4], 5), 0.11)
    fade = np.minimum(1, np.minimum(t, seconds - t) * 8)
    return np.clip(out * fade, -1, 1)


def voice(seconds, rng):
    """Someone who now and then says something that cannot be made out."""
    out = (lowpass(rng.standard_normal(int(seconds * RATE)).astype(np.float32), 30) * 0.02)
    at = 0.8 + rng.random()
    while at < seconds - 1.2:
        base = 120 + rng.random() * 60
        for _ in range(int(3 + rng.random() * 5)):
            length = 0.08 + rng.random() * 0.13
            if at + length >= seconds:
                break
            t = np.arange(int(length * RATE)) / RATE
            pitch = base * (1 + 0.15 * rng.random() - 1.2 * t * (rng.random() - 0.5))
            formant = 350 + rng.random() * 600
            syllable = sum(np.sin(2 * math.pi * pitch * k * t) * math.exp(-((pitch.mean() * k - formant) / 260) ** 2)
                           for k in range(1, 12))
            place(out, at, (syllable * np.sin(math.pi * t / length)).astype(np.float32), 0.14)
            at += length + 0.02
        at += 1.2 + rng.random() * 2.5
    return np.clip(out, -1, 1)


def write_wav(path, signal):
    with wave.open(str(path), "wb") as file:
        file.setnchannels(2)
        file.setsampwidth(2)
        file.setframerate(RATE)
        file.writeframes(np.repeat((signal * 30000).astype("<i2")[:, None], 2, 1).tobytes())


# --- files -----------------------------------------------------------------------------------------


def ffmpeg(*args, **kwargs):
    return subprocess.Popen(["ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-y", *args], **kwargs)


def finish(process, what):
    if process.wait() != 0:
        raise RuntimeError(f"ffmpeg failed for {what}")  # SystemExit would hang the pool


def picture(scene, t):
    return np.clip(scene.frame(t), 0, 255).astype(np.uint8)


def make_scene(index):
    name, game, look, width, height, *_ = CLIPS[index]
    return SCENES[game](width, height, look, np.random.default_rng(1000 + index))


def text_filters(scene, folder):
    """The words of the game's overlay and the mark that says this is no real footage."""
    u = scene.u
    texts = scene.texts() + [("Sample", 24, f"w-tw-{30 * u}", f"h-th-{24 * u}")]
    filters = []
    for i, (text, size, x, y) in enumerate(texts):
        # A file, so that nothing in the words needs escaping.
        (folder / f"text{i}.txt").write_text(text)
        alpha = 0.55 if text == "Sample" else 0.9
        filters.append(f"drawtext=fontfile=font.ttf:textfile=text{i}.txt:fontsize={size * u:.0f}:x={x}:y={y}"
                       f":fontcolor=white@{alpha}:shadowcolor=black@0.45:shadowx={max(1, round(2 * u))}:shadowy={max(1, round(2 * u))}")
    return ",".join(filters)


def render(job):
    index, out, frames_only = job
    name, game, look, width, height, fps, seconds, *_ = CLIPS[index]
    scene = make_scene(index)
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        (scratch / "font.ttf").write_bytes(FONT.read_bytes())
        filters = text_filters(scene, scratch)
        video = ["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{width}x{height}", "-r", str(fps), "-i", "-"]
        if frames_only:
            process = ffmpeg(*video, "-vf", filters, "-frames:v", "1", str(out / f"{name}.png"),
                             stdin=subprocess.PIPE, cwd=scratch)
            process.stdin.write(picture(scene, 0).tobytes())
        else:
            rng = np.random.default_rng(2000 + index)
            write_wav(scratch / "desktop.wav", desktop_sound(game, seconds, rng))
            write_wav(scratch / "voice.wav", voice(seconds, rng))
            # Lith names the tracks by their handler, and keeps HEVC under the tag hvc1.
            codec = (["-c:v", "libx265", "-preset", "fast", "-crf", "26", "-tag:v", "hvc1", "-x265-params", "log-level=error"]
                     if width == 2560 else ["-c:v", "libx264", "-preset", "medium", "-crf", "24", "-maxrate", "9M", "-bufsize", "18M"])
            process = ffmpeg(
                *video, "-i", "desktop.wav", "-i", "voice.wav", "-map", "0:v", "-map", "1:a", "-map", "2:a",
                "-vf", filters, *codec, "-pix_fmt", "yuv420p", "-g", str(2 * fps), "-threads", "3",
                "-c:a", "aac", "-b:a", "128k",
                "-metadata:s:a:0", "handler_name=Desktop audio", "-disposition:a:0", "default",
                "-metadata:s:a:1", "handler_name=Microphone", "-disposition:a:1", "0",
                "-fflags", "+bitexact", "-movflags", "+faststart", str(out / f"{name}.mp4"),
                stdin=subprocess.PIPE, cwd=scratch)
            for frame in range(seconds * fps):
                process.stdin.write(picture(scene, frame / fps).tobytes())
        process.stdin.close()
        finish(process, name)
    print(f"  {name}", flush=True)


def write_png(path, pixels):
    height, width = pixels.shape[:2]

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + pixels[y].tobytes() for y in range(height))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def sticker(path):
    """A gold star with a light rim, on nothing."""
    size = 512
    color = np.zeros((size, size, 3), np.float32)
    cover = np.zeros((size, size, 3), np.float32)

    def star(radius, fill):
        points = []
        for i in range(10):
            r = radius if i % 2 == 0 else radius * 0.5
            a = -math.pi / 2 + i * math.pi / 5 - 0.12
            points.append((256 + math.cos(a) * r, 270 + math.sin(a) * r))
        poly(color, points, rgb(fill))
        poly(cover, points, rgb(0xffffff))

    star(240, 0x2a1659)
    star(214, 0xfff6e0)
    star(176, 0xffb52e)
    star(120, 0xffd257)
    disc(color, 215, 222, 17, rgb(0xfff6e0))
    disc(color, 196, 262, 8, rgb(0xfff6e0))
    alpha = cover[..., 0] / 255
    # Colour was blended over black, so the soft edge has to be divided out again.
    straight = color / np.maximum(alpha, 1e-3)[..., None]
    write_png(path, np.dstack([np.clip(straight, 0, 255), alpha * 255]).astype(np.uint8))


def music(path):
    """Sixteen seconds in A minor that loop."""
    beat = 0.5
    out = np.zeros(16 * RATE, np.float32)
    chords = [(220.0, 261.6, 329.6), (174.6, 220.0, 261.6), (196.0, 261.6, 329.6), (196.0, 246.9, 293.7)]
    rng = np.random.default_rng(7)
    for bar, chord in enumerate(chords):
        start = bar * 8 * beat
        for frequency in chord:
            pad = tone(4.0, frequency) * np.sin(np.linspace(0, math.pi, 4 * RATE)) ** 0.5
            place(out, start, pad.astype(np.float32), 0.07)
        for step in range(16):
            at = start + step * beat / 2
            place(out, at, tone(0.3, chord[(0, 1, 2, 1)[step % 4]] * 2, 11), 0.12)
            if step % 2 == 0:
                place(out, at, tone(0.35, chord[0] / 2, 8), 0.22)
                place(out, at, tone(0.2, 55, 22), 0.4)
            else:
                hat = rng.standard_normal(2400).astype(np.float32)
                place(out, at, (hat - lowpass(hat, 4)) * np.linspace(1, 0, 2400) ** 4, 0.07)
    with tempfile.TemporaryDirectory() as scratch:
        write_wav(Path(scratch) / "loop.wav", np.clip(out, -1, 1))
        finish(ffmpeg("-i", f"{scratch}/loop.wav", "-c:a", "libvorbis", "-q:a", "4", "-fflags", "+bitexact", str(path)), "music")


def duration_ns(path):
    found = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", str(path)],
                           capture_output=True, text=True, check=True)
    return int(float(found.stdout) * 1e9)


# Studio projects. @CLIPS@ and @MEDIA@ are folders that the start scripts fill in.


def part(position, start, end, extra=None):
    text = f"\n[[clips]]\nposition_ns = {int(position * 1e9)}\nsource_in_ns = {int(start * 1e9)}\nsource_out_ns = {int(end * 1e9)}\n"
    if extra:
        name, length = extra
        text += f'\n[clips.extra]\npath = "@CLIPS@/{name}.mp4"\nduration_ns = {length}\nsound = 1\n'
    return text


def project(version, name, length, parts, rest=""):
    tracks = "".join(f'\n[[audio_tracks]]\nstream = {stream}\ntitle = "{title}"\nvolume = {volume}\nmuted = false\n'
                     for stream, title, volume in ((1, "Desktop audio", 100), (2, "Microphone", 80)))
    return (f'version = {version}\nmedia = "@CLIPS@/{name}.mp4"\nduration_ns = {length}\n'
            f"magnet = true\nsnap = true\nmaster_volume = 100\n{''.join(parts)}{tracks}{rest}")


def projects(out):
    first, gate, duel, ring = CLIPS[0][0], CLIPS[4][0], CLIPS[5][0], CLIPS[8][0]
    length = {name: duration_ns(out / "clips" / f"{name}.mp4") for name in (first, gate, duel, ring)}
    night = project(2, first, length[first], [
        part(0, 1, 5), part(4, 8, 12), part(8, 3, 8, (gate, length[gate])),
    ], f"""
[[creative.overlays]]
kind = "text"
text = "Best of the night"
start_ns = 0
end_ns = 3500000000
x = 600
y = 1300
font_size = 112

[[creative.overlays]]
kind = "image"
path = "@MEDIA@/sticker.png"
start_ns = 4000000000
end_ns = 7500000000
x = 8000
y = 800
width = 1500
opacity = 100

[creative.background_audio]
path = "@MEDIA@/loop.ogg"
position_ns = 0
source_in_ns = 0
source_out_ns = 13000000000
fade_in_ns = 1000000000
fade_out_ns = 2500000000
""")
    (out / "projects" / f"{first}.lithproj").write_text(night)
    (out / "projects" / f"{duel}.lithproj").write_text(project(1, duel, length[duel], [part(0, 1.5, 6.5)]))
    # Upright for a phone, with the planet in the middle.
    upright = project(3, ring, length[ring], [part(0, 2, 10)], """
[[creative.overlays]]
kind = "text"
text = "Special delivery"
start_ns = 500000000
end_ns = 4500000000
x = 1100
y = 1400
font_size = 96

[framing]
aspect = "tall"
fit = false
zoom = 100
x = 7000
y = 5000

[export]
size = 1080
quality = "good"
""")
    (out / "projects" / f"{ring}.lithproj").write_text(upright)


def main():
    arguments = argparse.ArgumentParser(description=__doc__)
    arguments.add_argument("output", nargs="?", default=Path(__file__).parent / "out/samples", type=Path)
    arguments.add_argument("--frames", type=Path, help="only write the first picture of each clip there")
    args = arguments.parse_args()
    workers = min(len(CLIPS), max(1, (os.cpu_count() or 2) // 2))
    if args.frames:
        args.frames.mkdir(parents=True, exist_ok=True)
        with multiprocessing.Pool(workers) as pool:
            pool.map(render, [(i, args.frames.resolve(), True) for i in range(len(CLIPS))])
        return
    out = args.output.resolve()
    for folder in ("clips", "media", "projects"):
        (out / folder).mkdir(parents=True, exist_ok=True)
    with multiprocessing.Pool(workers) as pool:
        # The longest first, so that the processes end together.
        order = sorted(range(len(CLIPS)), key=lambda i: -CLIPS[i][3] * CLIPS[i][4] * CLIPS[i][5] * CLIPS[i][6])
        pool.map(render, [(i, out / "clips", False) for i in order], chunksize=1)
    sticker(out / "media/sticker.png")
    music(out / "media/loop.ogg")
    projects(out)
    # Oldest first: Lith sorts by the time a file was made, so they are copied in this order.
    order = sorted(CLIPS, key=lambda c: (-c[7], c[8]))
    (out / "library.tsv").write_text("".join(
        f"{c[0]}\t{c[7]}\t{c[8]}\t{GAMES[c[1]]}\t{int(c[9])}\n" for c in order))
    total = sum(f.stat().st_size for f in out.rglob("*") if f.is_file())
    print(f"{len(CLIPS)} clips, {total / 1e6:.0f} MB in {out}")
    assert total < 150e6, "the samples must stay below 150 MB"


if __name__ == "__main__":
    main()
