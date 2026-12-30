#!/usr/bin/env python3
"""Compares what the MCP server says about a map with the files it builds.

usage: test_server.py <wow-mapgen binary> <client folder> [<new folder>]

Makes a hilly map with water, roads, buildings, objects and forests in a temporary project,
or in the new folder, which is kept. Reads the files without using the Rust code.
Exits with 1 if they disagree.
"""
import contextlib
import json
import math
import os
import random
import re
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import check

TILE = 1600 / 3
CHUNK = TILE / 16
MIDDLE = 32 * TILE
# Not "Test", which the client has a map of already.
MAP = "ServerTest"
TILES = [[31, 32], [32, 32], [31, 33], [32, 33], [33, 33]]
GROUND = "tileset/elwynn/"
MODELS = "world/azeroth/elwynn/passivedoodads/"
TREES = [MODELS + f"trees/elwynntree{t}.m2" for t in ("canopy01", "canopy02", "mid01")]
ROCK = MODELS + "cliffrocks/elwynncliffrock01.m2"
BUSH = MODELS + "bush/elwynnbush09.m2"
BUILDINGS = "world/wmo/azeroth/buildings/"
FARM, INN = BUILDINGS + "human_farm/farm.wmo", BUILDINGS + "goldshireinn/goldshireinn.wmo"
TOWER = BUILDINGS + "guardtower/guardtower.wmo"
ABBEY = BUILDINGS + "nsabbey/nsabbey.wmo"
ORC_INN = "world/wmo/kalimdor/buildings/orcinn/orcinn.wmo"
SHIP = "world/wmo/dungeon/md_shipwreck/shipwreck_d.wmo"
HEIGHTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src", "buildings.tsv")
ROAD = [[-60, 500], [-120, 260], [-400, -300]]

# Types of liquid in the files, and how deep players can stand.
NAMES = {2: "ocean", 5: "water", 7: "lava"}
SWIM = 0.75 * 2.03128

failed = []


def expect(good, what):
    print("ok    " if good else "FAILED", what)
    if not good:
        failed.append(what)


class Server:
    """A small MCP client. Shares nothing with the server's library."""

    def __init__(self, binary, client, root):
        self.process = subprocess.Popen([binary, "mcp", client, root], text=True,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.last = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "test", "version": "1"}})
        self.send({"method": "notifications/initialized"})

    def send(self, message):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.last += 1
        self.send({"id": self.last, "method": method, "params": params})
        while True:
            line = self.process.stdout.readline()
            if not line:
                sys.exit("the server stopped")
            reply = json.loads(line)
            if reply.get("id") == self.last:
                return reply

    def call(self, tool, **arguments):
        """The answer's text, and whether the call worked."""
        reply = self.request("tools/call", {"name": tool, "arguments": arguments})
        if "error" in reply:
            return json.dumps(reply["error"]), False
        text = "".join(c["text"] for c in reply["result"]["content"])
        return text, not reply["result"].get("isError", False)

    def ok(self, tool, **arguments):
        text, worked = self.call(tool, **arguments)
        if not worked:
            sys.exit(f"{tool} failed: {text}")
        return text

    def inspect(self, points, name=MAP):
        out = []
        for i in range(0, len(points), 50):
            out += self.ok("inspect", map=name, points=points[i:i + 50]).split("\n\n")
        return out


class Servers:
    """Several servers that share the points to inspect, since each call works
    out the whole map again."""

    def __init__(self, count, *arguments):
        self.all = [Server(*arguments) for _ in range(count)]

    def inspect(self, points, name=MAP):
        size = -(-len(points) // len(self.all))
        with ThreadPoolExecutor() as pool:
            parts = pool.map(lambda s, i: s.inspect(points[i:i + size], name),
                             self.all, range(0, len(points), size))
            return [text for part in parts for text in part]

    def map(self, items, work):
        """Does `work` with a server and each item, and returns the results in order."""
        count = len(self.all)
        with ThreadPoolExecutor() as pool:
            parts = list(pool.map(lambda i: [work(self.all[i], item) for item in items[i::count]],
                                  range(count)))
        return [parts[i % count][i // count] for i in range(len(items))]


def features(rng):
    def spot():
        while True:
            x, y = rng.uniform(-1060, 530), rng.uniform(-1060, 530)
            if [int(32 - y / TILE), int(32 - x / TILE)] in TILES:
                return [x, y]

    out = [{"kind": "noise", "height": 12, "scale": 150}]
    out += [{"kind": "hill", "at": spot(), "height": rng.uniform(-40, 70),
             "radius": rng.uniform(60, 200)} for _ in range(8)]
    out += [
        {"kind": "ridge", "points": [[0, 540], [30, -100], [0, -560]], "height": 80, "width": 70},
        {"kind": "paint", "texture": GROUND + "elwynnrock2base.blp", "slope": [25, 45]},
        {"kind": "paint", "texture": GROUND + "elwynnflowerbase.blp", "edge": 30,
         "area": [[-300, 200], [-300, -200], [-700, -200], [-500, 200]], "strength": 0.8},
        {"kind": "paint", "texture": GROUND + "elwynncobblestonebase.blp", "points": ROAD,
         "width": 8, "edge": 5},
    ]
    out += water()
    out += [{"kind": "object", "model": rng.choice(TREES + [ROCK, BUSH]), "at": spot(),
             "facing": rng.uniform(-360, 720), "scale": rng.uniform(0.5, 3)} for _ in range(100)]
    out += [
        {"kind": "scatter", "models": [{"model": ROCK}], "density": 1, "spacing": 25,
         "scale": [0.4, 1.5], "max_slope": 50},
        {"kind": "scatter", "models": [{"model": t} for t in TREES], "density": 12,
         "area": [[500, 500], [-1000, 500], [-1000, -1000], [-300, -300]], "edge": 40},
        {"kind": "scatter", "models": [{"model": BUSH}], "density": 15, "spacing": 2},
        # The first two reach into other tiles.
        {"kind": "building", "model": INN, "at": [-300, 5], "facing": 200, "furniture": "Set_A"},
        {"kind": "building", "model": FARM, "at": [-530, 100], "facing": 33, "raise": 1.5},
        {"kind": "building", "model": TOWER, "at": [-450, 330], "facing": 290},
        {"kind": "building", "model": SHIP, "at": [-900, 60], "facing": 70, "lean_front": 12,
         "lean_right": -25},
    ]
    return out


def water():
    """A sea, a river that runs into it, a lake and a pool of lava."""
    river = [[-600, 480, 24], [-740, 300, 12], [-900, 260, 0]]

    def course(raise_by):
        return [[x, y, z + raise_by] for x, y, z in river]

    def around(x, y, size):
        return [[x - size, y - size], [x - size, y + size], [x + size, y + size], [x + size, y - size]]

    return [
        {"kind": "level", "points": course(2), "width": 70, "edge": 40},
        {"kind": "level", "points": [[-1000, 560, -15], [-1000, -560, -15]], "width": 100,
         "edge": 60},
        {"kind": "level", "points": course(-4), "width": 10, "edge": 14},
        {"kind": "level", "points": [[-250, -250, 6]], "width": 120, "edge": 40},
        {"kind": "level", "points": [[-750, -250, 5]], "width": 60, "edge": 30},
        {"kind": "water", "liquid": "ocean"},
        {"kind": "water", "points": river, "width": 45},
        {"kind": "water", "height": 9, "area": around(-250, -250, 100)},
        {"kind": "water", "liquid": "lava", "height": 8, "area": around(-750, -250, 60)},
    ]


class Files:
    """The built tiles, decoded."""

    def __init__(self, root):
        # Heights, texture layers and object ids of each chunk, and the placed
        # models by their id, with the position in world coordinates.
        self.heights, self.layers, self.lists, self.models = {}, {}, {}, {}
        self.water, self.buildings, self.building_lists = {}, {}, {}
        # Rows and columns of a chunk's 8x8 squares where grass is turned off.
        self.bare = {}
        for tile in TILES:
            self.read(root, *tile)

    def read(self, root, tx, ty):
        d = check.read(root, "World", "Maps", MAP, f"{MAP}_{tx}_{ty}.adt")
        c = check.chunks(d, "ADT")
        textures = check.strings(d, c["MTEX"])
        names = check.unpack(f"{c['MMID'][1] // 4}I", d, c["MMID"][0])
        ids = []
        for at in range(c["MDDF"][0], sum(c["MDDF"]), 36):
            p = check.unpack("II3f3fHH", d, at)
            start = c["MMDX"][0] + names[p[0]]
            path = d[start:d.index(b"\0", start)].decode().replace("\\", "/")
            ids.append(p[1])
            self.models[p[1]] = (path, MIDDLE - p[4], MIDDLE - p[2], p[3], p[6] - 180, p[8] / 1024)
        files, buildings = check.unpack(f"{c['MWID'][1] // 4}I", d, c["MWID"][0]), []
        for at in range(c["MODF"][0], sum(c["MODF"]), 64):
            p = check.unpack("II3f3f6f4H", d, at)
            start = c["MWMO"][0] + files[p[0]]
            path = d[start:d.index(b"\0", start)].decode().replace("\\", "/")
            buildings.append(p[1])
            self.buildings[p[1]] = {
                "path": path, "at": (MIDDLE - p[4], MIDDLE - p[2], p[3]), "facing": p[6] - 180,
                "lean": (p[5], p[7]), "box": p[8:14], "set": p[15]}
        for (ix, iy), found in check.read_water(d, c, "ADT").items():
            self.water[tx, ty, ix, iy] = found
        for i in range(256):
            chunk = check.unpack("I", d, c["MCIN"][0] + 16 * i)[0]
            head = chunk + 8
            _, ix, iy, layers, refs, heights, _, layer, ref, alpha = check.unpack("10I", d, head)
            key = tx, ty, ix, iy
            base = check.unpack("f", d, head + 0x70)[0]
            self.heights[key] = [base + v for v in check.unpack("145f", d, chunk + heights + 8)]
            self.lists[key] = {ids[r] for r in check.unpack(f"{refs}I", d, chunk + ref + 8)}
            rows = check.unpack("8B", d, head + 0x50)
            self.bare[key] = {(r, k) for r in range(8) for k in range(8) if rows[r] >> k & 1}
            count = check.unpack("I", d, head + 0x38)[0]
            listed = check.unpack(f"{count}I", d, chunk + ref + 8 + 4 * refs)
            self.building_lists[key] = {buildings[r] for r in listed}
            found = [check.unpack("4I", d, chunk + layer + 8 + 16 * k) for k in range(layers)]
            self.layers[key] = [
                (textures[t].replace("\\", "/"),
                 d[chunk + alpha + 8 + at:chunk + alpha + 8 + at + 2048] if k else None)
                for k, (t, _, at, _) in enumerate(found)]

    @staticmethod
    def locate(x, y):
        """The chunk that holds a point, and yards south and east within it."""
        south, east = MIDDLE - x, MIDDLE - y
        row, col = int(south / CHUNK), int(east / CHUNK)
        key = col // 16, row // 16, col % 16, row % 16
        return key, south - row * CHUNK, east - col * CHUNK

    def height(self, x, y):
        key, south, east = self.locate(x, y)
        a, b = east / CHUNK * 8, south / CHUNK * 8
        col, row = min(int(a), 7), min(int(b), 7)
        u, v = a - col - 0.5, b - row - 0.5
        h, o = self.heights[key], row * 17 + col
        nw, ne, middle, sw, se = h[o], h[o + 1], h[o + 9], h[o + 17], h[o + 18]
        # A square is four triangles that meet in its middle.
        if abs(v) >= abs(u):
            (p, q), far, along = ((nw, ne) if v < 0 else (sw, se)), abs(v), u
        else:
            (p, q), far, along = ((nw, sw) if u < 0 else (ne, se)), abs(u), v
        f = along / far / 2 + 0.5 if far else 0.5
        return middle * (1 - 2 * far) + 2 * far * (p * (1 - f) + q * f)

    def depth(self, x, y):
        """The type of water at a point and its depth. (0, 0) if it is dry."""
        key, south, east = self.locate(x, y)
        found = self.water.get(key)
        a, b = east / CHUNK * 8, south / CHUNK * 8
        col, row = min(int(a), 7), min(int(b), 7)
        if not found or (row, col) not in found["wet"]:
            return 0, 0
        nw, ne, sw, se = (found["levels"][p] for p in check.around(row, col))
        u, v = a - col, b - row
        level = (nw * (1 - u) + ne * u) * (1 - v) + (sw * (1 - u) + se * u) * v
        depth = level - self.height(x, y)
        return (found["kind"], depth) if depth > 0 else (0, 0)

    def textures(self, key, row, col):
        """How much of each texture shows at one of a chunk's 64x64 texels."""
        shares = {}
        for name, alpha in self.layers[key]:
            i = row * 64 + col
            cover = 1 if alpha is None else (alpha[i // 2] >> 4 * (i % 2) & 15) / 15
            shares = {n: s * (1 - cover) for n, s in shares.items()}
            shares[name] = cover
        return shares


def random_points(files, seed):
    rng, points = random.Random(seed), []
    while len(points) < 1000:
        x, y = rng.uniform(-1060, 530), rng.uniform(-1060, 530)
        if files.locate(x, y)[0] in files.heights:
            points.append([x, y])
    return points


def compare_heights(server, files):
    points = random_points(files, 1)
    said = [float(re.search(r"ground at (-?[\d.]+)", t)[1]) for t in server.inspect(points)]
    worst = max(abs(z - files.height(*p)) for z, p in zip(said, points))
    return worst < 0.02, f"heights at 1000 points, off by {worst:.3f} yd at most"


def compare_water(server, files):
    """Depth, kind, and whether players swim, wade or burn there."""
    worst, wrong, seen = 0, 0, dict.fromkeys(NAMES, 0)
    points, rng = random_points(files, 3), random.Random(4)
    # The lake and the lava are small, so they get some of their own.
    for x, y in (-250, -250), (-750, -250):
        points += [[x + rng.uniform(-80, 80), y + rng.uniform(-80, 80)] for _ in range(300)]
    for point, text in zip(points, server.inspect(points)):
        kind, depth = files.depth(*point)
        said = re.search(r"  (water|ocean|lava) ([\d.]+) yd deep", text)
        if not said or not kind:
            # At the very edge, rounding decides.
            wrong += depth > 0.02 or bool(said and float(said[2]) > 0.02)
            continue
        seen[kind] += 1
        worst = max(worst, abs(float(said[2]) - depth))
        # Where a river meets the sea, its chunks are stored as water.
        wrong += said[1] != NAMES[kind] and (said[1], kind) != ("ocean", 5)
        if " is in the way" not in text and abs(depth - SWIM) > 0.02:
            wrong += ("players swim here" in text) != (kind != 7 and depth > SWIM)
            wrong += ("not walkable: lava" in text) != (kind == 7)
    return (worst < 0.02 and not wrong and min(seen.values()) > 50,
            f"water at {len(points)} points, {seen} by type, off by {worst:.3f} yd at most, {wrong} wrong")


def compare_textures(server, files):
    texels, want = [], []
    for x, y in random_points(files, 2):
        key, south, east = files.locate(x, y)
        row, col = int(south / CHUNK * 64), int(east / CHUNK * 64)
        # A hair inside the texel, so rounding can't end up next door.
        texels.append([MIDDLE - (key[1] * TILE + key[3] * CHUNK + row * CHUNK / 64) - 1e-6,
                       MIDDLE - (key[0] * TILE + key[2] * CHUNK + col * CHUNK / 64) - 1e-6])
        want.append(files.textures(key, row, col))
    worst, left_out = 0, 0
    for text, shares in zip(server.inspect(texels), want):
        said = {n: int(p) / 100 for n, p in re.findall(r"(tileset\S+) (\d+)%", text)}
        if said.keys() - shares.keys():
            left_out += 1  # too faint for the file, or too many for the chunk
            continue
        worst = max(worst, *(abs(said.get(n, 0) - s) for n, s in shares.items()))
    return (worst < 0.05 and left_out < 20,
            f"textures at 1000 points, off by {worst:.3f} at most, {left_out} skipped")


def compare_lists(files, client, binary):
    """Every chunk must list the models whose box touches it, and no others."""
    paths = sorted({m[0] for m in files.models.values()})
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run([binary, "extract", client, folder, *paths], check=True,
                       stdout=subprocess.DEVNULL)
        bounds = {p: struct.unpack_from("<6f", check.read(folder, p), 0xA0) for p in paths}
    want = {key: set() for key in files.lists}
    for uid, (path, x, y, _, facing, scale) in files.models.items():
        b, turn = bounds[path], math.radians(facing)
        corners = [(x + scale * (math.cos(turn) * f - math.sin(turn) * s),
                    y + scale * (math.sin(turn) * f + math.cos(turn) * s))
                   for f in (b[0], b[3]) for s in (b[1], b[4])]
        rows = [(MIDDLE - v) / CHUNK for v, _ in corners]
        cols = [(MIDDLE - v) / CHUNK for _, v in corners]
        for row in range(int(min(rows)), int(max(rows)) + 1):
            for col in range(int(min(cols)), int(max(cols)) + 1):
                want.get((col // 16, row // 16, col % 16, row % 16), set()).add(uid)
    wrong = sum(len(want[k] ^ files.lists[k]) for k in want)
    total = sum(map(len, want.values()))
    return wrong <= total / 1000, f"chunk lists, {wrong} of {total} entries wrong"


def turned(building, p):
    """A point of a building in world coordinates: leaning to the right, then to
    the front, then turned to where it faces."""
    x, y, z = p
    front, right = map(math.radians, building["lean"])
    y, z = y * math.cos(right) - z * math.sin(right), y * math.sin(right) + z * math.cos(right)
    x, z = x * math.cos(front) + z * math.sin(front), z * math.cos(front) - x * math.sin(front)
    turn, at = math.radians(building["facing"]), building["at"]
    return (at[0] + x * math.cos(turn) - y * math.sin(turn),
            at[1] + x * math.sin(turn) + y * math.cos(turn), at[2] + z)


def hull(points):
    """The convex outline of some points."""
    def half(points):
        out = []
        for x, y in points:
            while len(out) > 1:
                (ax, ay), (bx, by) = out[-2:]
                if (bx - ax) * (y - ay) - (by - ay) * (x - ax) > 0:
                    break
                out.pop()
            out.append((x, y))
        return out[:-1]
    points = sorted(set(points))
    return half(points) + half(points[::-1])


def apart(a, b):
    """Whether a side of one of two convex outlines has the other beyond it."""
    for one, other in (a, b), (b, a):
        for (px, py), (qx, qy) in zip(one, one[1:] + one[:1]):
            def side(points):
                return [(qx - px) * (y - py) - (qy - py) * (x - px) for x, y in points]
            inner, outer = side(one), side(other)
            if max(outer) < min(inner) or min(outer) > max(inner):
                return True
    return False


def parts(group):
    """Where the data of each part of one group of a building starts, and its size."""
    at, found = 12 + 8 + 68, {}
    while at + 8 <= len(group):
        size = check.unpack("I", group, at + 4)[0]
        found[check.magic(group, at)] = at + 8, size
        at += 8 + size
    return found


def vertices(group):
    """The corners of the walls in one group of a building."""
    at, size = parts(group).get("MOVT", (0, 0))
    return [check.unpack("3f", group, k) for k in range(at, at + size, 12)]


def triangles(group):
    """The triangles in one group of a building that players collide with."""
    found, corners = parts(group), vertices(group)
    if "MOPY" not in found:
        return []
    (kinds, size), (at, _) = found["MOPY"], found["MOVI"]
    out = []
    for i in range(size // 2):
        flags, material = group[kinds + 2 * i], group[kinds + 2 * i + 1]
        if flags & 8 or flags & 0x24 == 0x20 or material == 255:
            out.append([corners[k] for k in check.unpack("3H", group, at + 6 * i)])
    return out


def usual_heights():
    with open(HEIGHTS) as f:
        return {r[0]: float(r[1]) for r in (line.split("\t") for line in f)}


def read_buildings(client, binary, paths):
    """The root file of each building, and the files of its groups."""
    paths = sorted(paths)
    with tempfile.TemporaryDirectory() as folder:
        def extract(names):
            subprocess.run([binary, "extract", client, folder, *names], check=True,
                           stdout=subprocess.DEVNULL)
        extract(paths)
        roots = {p: check.read(folder, p) for p in paths}
        groups = {p: [f"{p[:-4]}_{i:03}.wmo" for i in range(check.unpack("I", d, 24)[0])]
                  for p, d in roots.items()}
        extract([g for some in groups.values() for g in some])
        return roots, {p: [check.read(folder, g) for g in some] for p, some in groups.items()}


def floor_spots(files, building, solid):
    """Spots of about a yard with a floor of the building near the ground: the
    chunk and its 8x8 square, and how far above the ground the floor is."""
    step = CHUNK / 32
    for triangle in solid:
        a, b, c = (turned(building, p) for p in triangle)
        u, v = [q - p for p, q in zip(a, b)], [q - p for p, q in zip(a, c)]
        up = u[0] * v[1] - u[1] * v[0]
        aside = math.hypot(u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2])
        if up <= 1e-9 or math.degrees(math.atan2(aside, up)) >= 50:
            continue
        rows, cols = ([(MIDDLE - p[k]) / step for p in (a, b, c)] for k in (0, 1))
        for row in range(int(min(rows)), int(max(rows)) + 1):
            for col in range(int(min(cols)), int(max(cols)) + 1):
                x, y = MIDDLE - (row + 0.5) * step, MIDDLE - (col + 0.5) * step
                s = ((x - a[0]) * v[1] - (y - a[1]) * v[0]) / up
                t = ((y - a[1]) * u[0] - (x - a[0]) * u[1]) / up
                key = files.locate(x, y)[0]
                if min(s, t, 1 - s - t) >= 0 and key in files.heights:
                    z = a[2] + s * u[2] + t * v[2]
                    yield (key, (row % 32 // 4, col % 32 // 4)), z - files.height(x, y)


def compare_buildings(files, client, binary):
    """Height, box, and which chunks list each building; that no tree stands in
    a wall; and that grass is turned off where it would come through a floor."""
    usual = usual_heights()
    roots, groups = read_buildings(client, binary, {b["path"] for b in files.buildings.values()})
    walls = {p: [v for g in some for v in vertices(g)] for p, some in groups.items()}
    solid = {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}
    wrong, nearest = [], math.inf
    trees = [m for m in files.models.values() if m[0] in TREES]
    for uid, b in files.buildings.items():
        # The header comes after the version, a chunk of 12 bytes.
        box = check.unpack("6f", roots[b["path"]], 20 + 36)
        ends = [turned(b, (x, y, z)) for x in box[::3] for y in box[1::3] for z in box[2::3]]
        want = [f(values) for f in (min, max)
                for values in ([MIDDLE - p[1] for p in ends], [p[2] for p in ends],
                               [MIDDLE - p[0] for p in ends])]
        if max(abs(v - w) for v, w in zip(b["box"], want)) > 0.05:
            wrong.append(f"box of {uid}")
        x, y, z = b["at"]
        if abs(z - files.height(x, y) - usual[b["path"]] - (1.5 if b["path"] == FARM else 0)) > 0.02:
            wrong.append(f"height of {uid}")
        outline = hull([p[:2] for p in ends])
        for (tx, ty, ix, iy), listed in files.building_lists.items():
            north, west = MIDDLE - ty * TILE - iy * CHUNK, MIDDLE - tx * TILE - ix * CHUNK
            south, east = north - CHUNK, west - CHUNK
            chunk = [(south, east), (north, east), (north, west), (south, west)]
            if apart(outline, chunk) == (uid in listed):
                wrong.append(f"{uid} in chunk {(tx, ty, ix, iy)}")
        near = [t for t in trees if math.hypot(t[1] - x, t[2] - y) < 80]
        for p in [turned(b, v) for v in walls[b["path"]]] if near else []:
            if files.locate(*p[:2])[0] in files.heights and p[2] > files.height(*p[:2]) + 0.1:
                nearest = min(nearest, *(math.hypot(t[1] - p[0], t[2] - p[1]) for t in near))
    # Squares that must be bare, and those that may be if rounding decides.
    must, may = set(), set()
    for b in files.buildings.values():
        for square, above in floor_spots(files, b, solid[b["path"]]):
            if -0.49 < above < 1.99:
                must.add(square)
            if -0.51 < above < 2.01:
                may.add(square)
    bare = {(key, square) for key, squares in files.bare.items() for square in squares}
    if must - bare:
        wrong.append(f"grass under a floor in {len(must - bare)} squares")
    # Furniture that stands outside has level parts too, which aren't in these files.
    if len(bare - may) > 0.05 * len(bare):
        wrong.append(f"no grass in {len(bare - may)} squares without a floor")
    leaning = sum(any(b["lean"]) for b in files.buildings.values())
    return (not wrong and len(files.buildings) == 4 and leaning == 1 and 1.5 < nearest < 40,
            f"{len(files.buildings)} buildings, {leaning} of them leaning, nearest tree "
            f"{nearest:.1f} yd from a wall, grass off in {len(bare)} squares, {len(bare - may)} of "
            f"them without a floor, wrong: {wrong[:5]}")


def test_buildings(server):
    """On a map of its own, with a slope and level ground."""
    at = {"map": "Village", "label": "build"}
    server.ok("create_map", **at, id=902, name="Village", tiles=[[31, 32]], base_height=20,
              base_texture=GROUND + "elwynngrassbase.blp")
    slope = {"kind": "level", "points": [[-500, 400, 0], [-50, 400, 180]], "width": 200, "edge": 10}
    farm = {"kind": "building", "model": FARM}
    said = server.ok("add_features", **at, features=[
        slope, {**farm, "at": [-250, 400]}, {**farm, "at": [-250, 100]},
        {"kind": "building", "model": INN, "at": [-400, 100]}])
    warnings = [line for line in said.splitlines() if line.startswith("WARNING")]
    expect(len(warnings) == 2 and warnings[0].startswith("WARNING building-2 ")
           and "coming through its floor" in warnings[0]
           and "building-4 has rooms" in warnings[1],
           "a farm on a slope and a cellar get a warning, and a farm on level ground doesn't")
    x, y, z, width = map(float, re.search(
        r"points \[\[(\S+), (\S+), (\S+)\]\] and width (\d+)", said).groups())
    pad = {"kind": "level", "points": [[x, y, z]], "width": width, "edge": 10}
    said = server.ok("add_features", **at, features=[pad])
    expect("WARNING building-2" not in said, "the level that the warning asks for fits the farm")

    inside = server.ok("inspect", map="Village", points=[[-400, 100]])
    said = server.ok("find_route", map="Village", **{"from": [-400, 40], "to": [-400, 100]})
    expect("under a roof: walkable, region 1" in inside and said.startswith("Yes"),
           "the inn is indoors, and a route leads into it")
    said, worked = server.call("find_route", map="Village", **{"from": [-400, 40], "to": [-400, 100, 90]})
    expect(not worked and "nothing to stand on" in said, "find_route refuses a height without a floor")
    said, worked = server.call("inspect", map="Village", points=[[-400]])
    expect(not worked and "[x, y, z]" in said, "inspect refuses half a point")
    outside = server.ok("inspect", map="Village", points=[[-400, 40]])
    expect("no grass, because" in inside and "(grass)" in outside, "grass grows beside the inn, not in it")
    for what, change, why in [
        ("a furniture set that isn't there", {"furniture": "Set_Z"}, "Set_A"),
        ("a part of a building", {"model": FARM[:-4] + "_000.wmo"}, "only a part"),
        ("a scaled building", {"scale": 2}, "scale"),
        ("a building as an object", {"kind": "object"}, "kind building"),
        ("a building the client doesn't have", {"model": "world/none.wmo"}, "no world/none"),
    ]:
        said, worked = server.call("add_features", **at,
                                   features=[{**farm, "at": [-100, 100], **change}])
        expect(not worked and why in said, f"add_features refuses {what}")
    listed = server.ok("find_assets", kind="building", words="human_farm/farm.wmo")
    expect("1 of 1 found" in listed and "Set_A (18 things)" in listed and "33 times" in listed,
           "find_assets lists the farm with its furniture")


class Walker:
    """Walks over the triangles of some buildings on level ground, to try the
    server's routes. Knows no furniture. The server allows steps of 0.9 yards,
    and on a slope its heights are up to 0.2 off."""
    BUCKET, STEP, SLACK = 2, 1.1, 0.6

    def __init__(self, ground, buildings, solid):
        self.ground, self.near = ground, {}
        for b in buildings:
            for triangle in solid[b["path"]]:
                t = [turned(b, p) for p in triangle]
                xs, ys = ([int(p[k] // self.BUCKET) for p in t] for k in (0, 1))
                for i in range(min(xs), max(xs) + 1):
                    for j in range(min(ys), max(ys) + 1):
                        self.near.setdefault((i, j), []).append(t)

    def around(self, x, y):
        return self.near.get((int(x // self.BUCKET), int(y // self.BUCKET)), [])

    def surfaces(self, x, y):
        """Height of everything above a point, and whether it can be stood on."""
        out = [(self.ground, True)]
        for a, b, c in self.around(x, y):
            u, v = [q - p for p, q in zip(a, b)], [q - p for p, q in zip(a, c)]
            up = u[0] * v[1] - u[1] * v[0]
            if abs(up) < 1e-9:
                continue
            s = ((x - a[0]) * v[1] - (y - a[1]) * v[0]) / up
            t = ((y - a[1]) * u[0] - (x - a[0]) * u[1]) / up
            if min(s, t, 1 - s - t) >= 0:
                aside = math.hypot(u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2])
                out.append((a[2] + s * u[2] + t * v[2], up > 0 and aside / up < math.tan(math.radians(50))))
        return sorted(out)

    def hits(self, p, q):
        """Whether something solid is between two points."""
        d = [b - a for a, b in zip(p, q)]
        for a, b, c in self.around(*p[:2]):
            u, v = [y - x for x, y in zip(a, b)], [y - x for x, y in zip(a, c)]
            h = [d[1] * v[2] - d[2] * v[1], d[2] * v[0] - d[0] * v[2], d[0] * v[1] - d[1] * v[0]]
            det = sum(x * y for x, y in zip(u, h))
            if abs(det) < 1e-12:
                continue
            w = [y - x for x, y in zip(a, p)]
            s = sum(x * y for x, y in zip(w, h)) / det
            k = [w[1] * u[2] - w[2] * u[1], w[2] * u[0] - w[0] * u[2], w[0] * u[1] - w[1] * u[0]]
            t = sum(x * y for x, y in zip(d, k)) / det
            along = sum(x * y for x, y in zip(v, k)) / det
            if s >= 0 and t >= 0 and s + t <= 1 and 0 <= along <= 1:
                return True
        return False

    def walk(self, points):
        """What goes wrong on the way, or None."""
        (x, y, z), lost = points[0], 0
        for (ax, ay, _), (bx, by, _) in zip(points, points[1:]):
            steps = max(1, round(math.hypot(bx - ax, by - ay) / 0.1))
            for i in range(1, steps + 1):
                nx, ny = ax + (bx - ax) * i / steps, ay + (by - ay) * i / steps
                floors = [h for h, stands in self.surfaces(nx, ny) if stands and abs(h - z) <= self.STEP]
                # Low steep edges are stepped over, also at a slant.
                lost = 0 if floors else lost + math.hypot(nx - x, ny - y)
                if lost > self.SLACK:
                    return f"no floor at {nx:.1f}, {ny:.1f}, {z:.1f}"
                height = max(floors, default=z)
                for body in (1.0, 1.7):
                    if self.hits((x, y, max(z, height) + body), (nx, ny, max(z, height) + body)):
                        return f"a wall at {nx:.1f}, {ny:.1f}, {z:.1f}"
                x, y, z = nx, ny, height
        # The last point is the middle of a column that may have an edge in it.
        ends = [h for dx in (-0.15, 0, 0.15) for dy in (-0.15, 0, 0.15)
                for h, _ in self.surfaces(x + dx, y + dy) if abs(h - z) <= self.STEP]
        off = min(abs(h - points[-1][2]) for h in [z, *ends])
        return f"ends {off:.1f} yd off in height" if off > 0.4 else None


def test_floors(servers, client, binary):
    """Compares the floors and routes that the server finds in some buildings
    with the triangles in their files."""
    ground, usual = 20, usual_heights()
    places = [(TOWER, [-100, 100], 0), (INN, [-100, 250], 17), (ABBEY, [-300, 150], 45),
              (ORC_INN, [-300, 350], 200), (FARM, [-430, 430], 90)]
    server = servers.all[0]
    said = server.ok("create_map", map="Floors", label="build", id=903, name="Floors",
                     tiles=[[31, 32]], base_height=ground, base_texture=GROUND + "elwynngrassbase.blp")
    said = server.ok("add_features", map="Floors", label="build", features=[
        {"kind": "building", "model": m, "at": at, "facing": facing} for m, at, facing in places])
    reached = [int(n) for n in re.findall(r"building-\d+: players can reach (\d+) sq yd", said)]
    expect(len(reached) == 5 and min(reached) > 80, f"all 5 buildings can be entered: {reached} sq yd")

    roots, groups = read_buildings(client, binary, {m for m, _, _ in places})
    solid = {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}
    buildings = [{"path": m, "at": (*at, ground + usual[m]), "facing": facing, "lean": (0, 0)}
                 for m, at, facing in places]
    walker = Walker(ground, buildings, solid)

    rng, points = random.Random(6), []
    for b in buildings:
        box = check.unpack("6f", roots[b["path"]], 20 + 36)
        for _ in range(120):
            p = turned(b, (rng.uniform(box[0], box[3]), rng.uniform(box[1], box[4]), 0))
            points.append([round(p[0], 2), round(p[1], 2)])
    line = re.compile(r"(?:floor of (\S+)|ground level) at (\S+) yd(?:, under a roof)?: (.*)")
    texts = servers.inspect(points, "Floors")
    listed = [[(m[1], float(m[2]), m[3]) for m in line.finditer(t)] for t in texts]
    # Away from the walls there is only the ground, which gets no list.
    listed = [floors or [(None, ground, "ground")] * ("\n  walkable" in t)
              for floors, t in zip(listed, texts)]

    # Every floor that is listed exists, and every roomy one is listed. A
    # column is a quarter of a yard wide, so on slopes heights are a bit off.
    total, made_up, roomy, missed, goals = 0, 0, 0, 0, []
    for (x, y), floors in zip(points, listed):
        near = [walker.surfaces(x + dx, y + dy) for dx in (-0.4, 0, 0.4) for dy in (-0.4, 0, 0.4)]
        for owner, z, about in floors:
            total += 1
            real = any(abs(h - z) < 0.3 for some in near for h, _ in some)
            made_up += not real
            if real and owner and about.startswith("walkable") and "close to" not in about:
                goals.append([x, y, z])
        for h, stands in near[4]:
            level = all(any(s and abs(o - h) < 0.1 for o, s in some)
                        and not any(h + 0.1 < o < h + 2.6 for o, _ in some) for some in near)
            if stands and level:
                roomy += 1
                missed += not any(abs(z - h) < 0.15 for _, z, _ in floors)
    # Furniture isn't in the building's own files.
    expect(total > 500 and roomy > 200 and made_up <= total * 0.03 and missed <= roomy * 0.03,
           f"{total} floors listed, {made_up} of them not in the files; {missed} of {roomy} roomy "
           "ones aren't listed")

    goals = rng.sample(goals, 60)
    faults, high = [], 0
    for goal, said in zip(goals, servers.map(goals, lambda s, g: s.ok(
            "find_route", map="Floors", **{"from": [-200, 480], "to": g}))):
        way = [tuple(map(float, m)) for m in re.findall(r"^  (\S+), (\S+), ([-\d.]+)", said, re.M)]
        fault = walker.walk(way) if said.startswith("Yes") else "no route"
        high += goal[2] > ground + 6
        if fault:
            faults.append((goal, fault))
    expect(not faults and high > 10,
           f"60 routes into buildings can be walked, {high} of them upstairs; faults: {faults[:4]}")


def road_distance(x, y):
    best = math.inf
    for (ax, ay), (bx, by) in zip(ROAD, ROAD[1:]):
        dx, dy = bx - ax, by - ay
        t = min(1, max(0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)))
        best = min(best, math.hypot(ax + t * dx - x, ay + t * dy - y))
    return best


def build(server, root):
    report = server.ok("build_map", map=MAP)
    expect(report.count("\nOK") == 2, "both checkers pass")
    return Files(os.path.join(root, "out", MAP))


def test_history(server, root, ids):
    """Ends with the map as it was first built."""
    path = os.path.join(root, "maps", MAP + ".json")

    def spec():
        with open(path) as f:
            return json.load(f)

    def write(new):
        with open(path, "w") as f:
            json.dump(new, f)

    def revisions():
        listed = server.ok("list_revisions", map=MAP)
        return re.findall(r'^revision (\d+) \([\d-]+ [\d:]+, "(.*?)"\): (.*)$', listed, re.M)

    def state(spec):
        """Everything but the count of ids, in order."""
        return json.dumps({k: v for k, v in spec.items() if k != "last_feature"})

    listed = revisions()
    expect([r[:2] for r in listed] == [("2", "tidy trees"), ("1", "lay out")],
           "calls with the same label are one revision, and refused ones are none")
    said = server.ok("compare", map=MAP, **{"from": 1})
    keys = [i.split("/")[1] for i in ids[:3]]
    expect(all(k in said for k in keys) and "Added" not in said and "Reordered" not in said,
           "compare shows the 3 trees")

    # Setting a list drops what it had, which is easy to do by mistake.
    tidy = spec()
    trees = ids[0].split("/")[0]
    server.ok("change_feature", map=MAP, label="allow trees on the road", id=trees,
              set={"allowed_on": ["level-15", "paint-12"]})
    kept = spec()
    server.ok("change_feature", map=MAP, label="allow trees on the river bed", id=trees,
              set={"allowed_on": ["level-13"]})
    said = server.ok("compare", map=MAP, **{"from": 3, "to": 4})
    expect("allowed_on: lost level-15, paint-12; gained level-13" in said,
           "compare shows what a list lost")
    server.ok("restore", map=MAP, revision=3)
    expect(spec() == kept, "restore brings it back")
    server.ok("restore", map=MAP, revision=4)
    expect(spec()["features"][trees]["allowed_on"] == ["level-13"], "and can be undone")
    said, worked = server.call("restore", map=MAP, revision=4)
    expect(not worked and "already the same" in said, "restore refuses to change nothing")
    said, worked = server.call("restore", map=MAP, revision=99)
    expect(not worked and "from 1 to 6" in said, "restore refuses a revision there isn't")

    # Ids stay taken after going back, also when the file itself goes back.
    hill = {"kind": "hill", "at": [0, 0], "height": 1, "radius": 20}
    count = spec()["last_feature"]
    server.ok("add_features", map=MAP, label="a hill", features=[hill])
    server.ok("restore", map=MAP, revision=6)
    said = server.ok("add_features", map=MAP, label="a hill", features=[hill])
    expect(f"Added hill-{count + 2}." in said, "an id isn't used again after a restore")
    write(tidy)
    said = server.ok("add_features", map=MAP, label="a hill", features=[hill])
    expect(f"Added hill-{count + 3}." in said, "nor after the file is replaced by an older one")
    listed = revisions()
    expect([r[1] for r in listed[:3]] == ["a hill", "the map file was edited directly", "a hill"],
           "the replaced file has a revision of its own")

    # Swap two features by hand.
    swapped = spec()
    order = list(swapped["features"].items())
    order[1], order[2] = order[2], order[1]
    write({**swapped, "features": dict(order)})
    server.ok("get_map", map=MAP)
    server.ok("get_map", map=MAP)
    newest, older = revisions()[:2]
    expect(newest[1] == "the map file was edited directly" and newest[2].startswith("reordered hill")
           and older[1] == "a hill", "a changed order in the file is one revision")

    server.ok("restore", map=MAP, revision=2)
    expect(state(spec()) == state(tidy), "a restored map is the same, order included")
    server.ok("restore", map=MAP, revision=1)


def main():
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    binary, client = os.path.abspath(sys.argv[1]), sys.argv[2]
    rng = random.Random(5)
    if len(sys.argv) == 4:
        os.mkdir(sys.argv[3])
    with (contextlib.nullcontext(os.path.abspath(sys.argv[3])) if len(sys.argv) == 4
          else tempfile.TemporaryDirectory()) as root:
        os.symlink(os.path.dirname(os.path.abspath(__file__)), os.path.join(root, "tools"))
        server = Server(binary, client, root)
        server.ok("create_map", map=MAP, label="lay out", id=901, name="Test", tiles=TILES,
                  base_height=20, base_texture=GROUND + "elwynngrassbase.blp")
        added = features(rng)
        summary = server.ok("add_features", map=MAP, label="lay out", features=added)
        before = build(server, root)
        # These only read, so they can run at the same time, on servers of their own.
        with ThreadPoolExecutor() as pool:
            work = [pool.submit(lambda f=f: f(Servers(4, binary, client, root), before))
                    for f in (compare_heights, compare_water, compare_textures)]
            work += [pool.submit(f, before, client, binary) for f in (compare_lists, compare_buildings)]
            village = pool.submit(test_buildings, Server(binary, client, root))
            floors = pool.submit(test_floors, Servers(4, binary, client, root), client, binary)
            for w in work:
                expect(*w.result())
            village.result()
            floors.result()

        things = {u: m for u, m in before.models.items() if u > len(added)}
        counts = [int(n) for n in re.findall(r"scatter-\d+: (\d+) things", summary)]
        expect(len(counts) == 3 and sum(counts) == len(things),
               f"{len(things)} scattered things, as the summary says")
        nearest = min(road_distance(m[1], m[2]) for m in things.values())
        expect(nearest >= 6 - 0.01, f"nothing scattered within {nearest:.1f} yd of the road's middle")

        wet = max(before.depth(m[1], m[2])[1] for m in things.values())
        expect(wet < 0.01, "nothing scattered stands in water")

        # Look up some trees in the files, and move one and remove two.
        chosen = rng.sample([m for m in things.values() if "canopy" in m[0]], 20)
        ids = []
        for text, model in zip(server.inspect([[m[1], m[2]] for m in chosen]), chosen):
            found = re.search(r"  0\.0 yd from (scatter\S+) \((\S+)\)", text)
            ids.append(found[1] if found and found[2] == model[0] else None)
        expect(None not in ids, "inspect finds 20 trees where the files have them")
        server.ok("change_feature", map=MAP, label="tidy trees", id=ids[0],
                  set={"at": [-200, 100], "scale": 2})
        server.ok("remove_features", map=MAP, label="tidy trees", ids=ids[1:3])
        after = build(server, root)
        old, new = set(before.models.values()), set(after.models.values())
        moved = [(round(m[1], 1), round(m[2], 1), m[5]) for m in new - old]
        expect(old - new == set(chosen[:3]) and moved == [(-200, 100, 2)],
               f"moving 1 tree and removing 2 leaves the other {len(old & new)} models alone")

        for what, tool, arguments in [
            ("a removed tree", "change_feature", {"id": ids[1], "set": {"scale": 1}}),
            ("a tree that was never there", "remove_features", {"ids": ["scatter-1/1.1"]}),
            ("to move a tree off the map", "change_feature", {"id": ids[4], "set": {"at": [9000, 0]}}),
            ("a model the client doesn't have", "change_feature",
             {"id": ids[4], "set": {"model": "world/none.m2"}}),
            ("the same tree twice", "remove_features", {"ids": [ids[3], ids[3]]}),
        ]:
            expect(not server.call(tool, map=MAP, label="bad", **arguments)[1], f"{tool} refuses {what}")
        # It has no _s file, so the client draws it bright green.
        green = GROUND + "elwynnrockbase.blp"
        said, worked = server.call("add_features", map=MAP, label="bad",
                                   features=[{"kind": "paint", "texture": green}])
        expect(not worked and "_s file" in said, "add_features refuses a texture without shine")
        listed = server.ok("find_assets", kind="texture", words="elwynnrock")
        expect("elwynnrock2base.blp" in listed and green not in listed, "find_assets leaves it out")

        test_history(server, root, ids)
        again = build(server, root)
        # The ids of scattered things in the files count on from the last feature's.
        expect(sorted(again.models.values()) == sorted(before.models.values())
               and again.heights == before.heights
               and again.buildings == before.buildings
               and again.layers == before.layers and again.water == before.water,
               "building the restored map gives the first build again")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
