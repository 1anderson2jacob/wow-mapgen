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
TREE = "world/wmo/dungeon/terokkar_trees/terokkar_tree_micro.wmo"
HUT = "world/wmo/outland/arokkoabuildings/arakkoahut.wmo"
SHELF = "world/generic/human/passive doodads/bookshelves/abbeyshelf01_unselectable.m2"
BRIDGE = "world/wmo/azeroth/collidable doodads/elwynn/widebridge/elwynnwidebridge.wmo"
PLANKS = "world/wmo/northrend/vrykulbuildings/vr_footbridge_01.wmo"
ROPE_BRIDGE = "world/wmo/azeroth/collidable doodads/stranglethorn/ropebridge/ropebridge.wmo"
BARREL = "world/generic/passivedoodads/barrel/barrel01.m2"
HEIGHTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src", "buildings.tsv")
MINE = "world/wmo/dungeon/md_goldmine/md_goldmine_1room.wmo"
CRYPT = "world/wmo/dungeon/md_cryptonerm/md_cryptonerm.wmo"
ROAD = [[-60, 500], [-120, 260], [-400, -300]]
# From a spring into the lake, over uneven ground.
STREAM = [[-180, -60, 20], [-200, -150, 9], [-250, -250, 9]]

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
        {"kind": "building", "model": FARM, "at": [-530, 100], "facing": 33, "raise": 1.5, "furniture": "Set_D"},
        {"kind": "building", "model": TOWER, "at": [-450, 330], "facing": 290},
        {"kind": "building", "model": SHIP, "at": [-900, 60], "facing": 70, "lean_front": 12,
         "lean_right": -25},
    ]
    # Goes into a copy of the farm. The farm's second set is chosen as well.
    out.append({"kind": "object", "model": BUSH, "at": [-531, 101], "on": f"building-{len(out) - 2}",
                "height": 4.5})
    return out


def water():
    """A sea, a river that runs into it, a lake with a river of the other kind, and a pool of lava."""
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
        {"kind": "river", "points": STREAM, "width": 20},
    ]


class Files:
    """The built tiles, decoded."""

    def __init__(self, root, name=MAP, tiles=TILES):
        # Heights, texture layers and object ids of each chunk, and the placed
        # models by their id, with the position in world coordinates.
        self.heights, self.layers, self.lists, self.models = {}, {}, {}, {}
        self.water, self.buildings, self.building_lists = {}, {}, {}
        # Furniture that was added to copies of buildings, by the building's id:
        # model, position, facing and scale, as for the models.
        self.root, self.pieces, self.copies = root, {}, {}
        with open(os.path.join(root, "..", "..", "maps", name + ".json")) as f:
            self.features = {int(k.split("-")[1]): v for k, v in json.load(f)["features"].items()}
        # Rows and columns of a chunk's 8x8 squares where grass is turned off.
        self.bare = {}
        # Rows and columns of a chunk's 4x4 squares where the ground is left out.
        self.holes = {}
        for tile in tiles:
            self.read(root, name, *tile)

    def read(self, root, name, tx, ty):
        d = check.read(root, "World", "Maps", name, f"{name}_{tx}_{ty}.adt")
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
            if path.startswith("world/wmo/mapgen/"):
                self.copies[p[1]] = path
                self.pieces[p[1]] = self.read_pieces(self.buildings[p[1]])
                self.buildings[p[1]]["path"] = self.features[p[1]]["model"]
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
            bits = check.unpack("H", d, head + 0x3C)[0]
            self.holes[key] = {(k // 4, k % 4) for k in range(16) if bits >> k & 1}
            count = check.unpack("I", d, head + 0x38)[0]
            listed = check.unpack(f"{count}I", d, chunk + ref + 8 + 4 * refs)
            self.building_lists[key] = {buildings[r] for r in listed}
            found = [check.unpack("4I", d, chunk + layer + 8 + 16 * k) for k in range(layers)]
            self.layers[key] = [
                (textures[t].replace("\\", "/"),
                 d[chunk + alpha + 8 + at:chunk + alpha + 8 + at + 2048] if k else None)
                for k, (t, _, at, _) in enumerate(found)]

    def read_pieces(self, building):
        d = check.read(self.root, "World", *building["path"].split("/")[1:])
        c = check.chunks(d, building["path"])
        start, count = check.unpack("II", d, c["MODS"][0] + 32 * building["set"] + 20)
        out = []
        for i in range(start, start + count):
            name, *numbers = check.unpack("I8f", d, c["MODD"][0] + 40 * i)
            (x, y, z, w), scale = numbers[3:7], numbers[7]
            at = c["MODN"][0] + name
            path = d[at:d.index(b"\0", at)].decode().replace("\\", "/").lower()[:-4] + ".m2"
            # Where its front and its top point.
            front = 1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w)
            top = 2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y)
            ends = [turned(building, v) for v in ((0, 0, 0), front, top)]
            front, top = ([q - p for p, q in zip(ends[0], e)] for e in ends[1:])
            facing = math.degrees(math.atan2(front[1], front[0]))
            if top[2] < 0.9999:
                facing = math.nan  # it isn't upright
            out.append((path, *turned(building, numbers[:3]), facing, scale))
        return out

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

    def is_open(self, x, y):
        """Whether the ground is left out at a point."""
        key, south, east = self.locate(x, y)
        return (int(south / CHUNK * 4), int(east / CHUNK * 4)) in self.holes[key]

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


def compare_river(server, files):
    """The river in the files: wet all the way, and dry on both banks outside of the lake."""
    shallow, leaks, said = math.inf, 0, server.all[0].ok("get_map", map=MAP)
    for (x, y, z), (x2, y2, z2) in zip(STREAM, STREAM[1:]):
        length = math.hypot(x2 - x, y2 - y)
        for i in range(101):
            a, b, level = (p + i / 100 * (q - p) for p, q in ((x, x2), (y, y2), (z, z2)))
            shallow = min(shallow, files.depth(a, b)[1])
            sides = [(a + s * (y2 - y) / length, b - s * (x2 - x) / length) for s in (-15, 15)]
            # The lake ends 100 yards from its middle, plus part of a square.
            leaks += sum(files.height(*p) < level or files.depth(*p)[1] > 0 for p in sides
                         if max(abs(p[0] + 250), abs(p[1] + 250)) > 105)
    cut = re.findall(r"river-\d+ (?:is cut|ends at|stops in).*", said)
    return shallow > SWIM and not leaks and not cut, \
        f"the river is {shallow:.1f} yd deep or more, {leaks} leaks, warnings: {cut}"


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
           and "building-4 has rooms below the ground" in warnings[1],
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
    expect("1 of 1 found" in listed and "Set_A (18 things)" in listed and "on stock maps 33x" in listed,
           "find_assets lists the farm with its furniture")


class Walker:
    """Walks over the triangles of some buildings on level ground, to try the
    server's routes. Knows no furniture. The server allows steps of 0.9 yards,
    and on a slope its heights are up to 0.2 off."""
    BUCKET, STEP, SLACK, BUMP = 2, 1.1, 0.6, 0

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
                floors = [h for h, stands in self.surfaces(nx, ny)
                          if abs(h - z) <= (self.STEP if stands else self.BUMP)]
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
    # Some are lifted a bit, so that no ground shows on their floors.
    lifts = {int(n): float(z) for n, z in re.findall(r"building-(\d+): .*stands (\S+) yd higher than usual", said)}
    buildings = [{"path": m, "at": (*at, ground + usual[m] + lifts.get(n, 0)), "facing": facing, "lean": (0, 0)}
                 for n, (m, at, facing) in enumerate(places, 1)]
    walker = Walker(ground, buildings, solid)

    rng, points = random.Random(6), []
    for b in buildings:
        box = check.unpack("6f", roots[b["path"]], 20 + 36)
        for _ in range(120):
            p = turned(b, (rng.uniform(box[0], box[3]), rng.uniform(box[1], box[4]), 0))
            points.append([round(p[0], 2), round(p[1], 2)])
    line = re.compile(r"(?:floor of (\S+)|ground level) at (\S+) yd(?: \(height \S+\))?"
                      r"(?:, under a roof)?: (.*)")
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


def thing(files, uid):
    """Path, position, facing and scale of a feature: as a model of the map, or
    as furniture in the copy of the building it stands on. None if it is in
    neither, or in both."""
    f = files.features[uid]
    found = [files.models[uid]] if uid in files.models else []
    on = int(f["on"].split("-")[1])
    wanted = files.buildings[on]["at"][2] + f["height"] + f.get("raise", 0)
    # There may be another on the floor above.
    near = [p for p in files.pieces.get(on, []) if p[0] == f["model"]
            and math.dist(p[1:3], f["at"]) < 0.02 and abs(p[3] - wanted) < 2.01]
    found += sorted(near, key=lambda p: abs(p[3] - wanted))[:1]
    return found[0] if len(found) == 1 else None


def compare_copy(files, uid, root, groups):
    """What is wrong with a copy of a building, next to the original's files."""
    folders, wrong = files.copies[uid].split("/")[1:], []
    new = check.read(files.root, "World", *folders)
    old, a, b = root, check.chunks(root, "original"), check.chunks(new, "copy")
    if list(a) != list(b):
        wrong.append("other parts")
    for part, (at, size) in a.items():
        start, length = b[part]
        one, two = bytearray(old[at:at + size]), bytearray(new[start:start + length])
        if part == "MOHD":
            one[16:28] = two[16:28]  # the counts, which check.py looks at
        if part == "MODS" and files.buildings[uid]["set"] == 0:
            one[20:28] = two[20:28]  # where the basic set is, which the end of this looks at
        if part not in ("MODS", "MODN", "MODD") and size != length or one != two[:size]:
            wrong.append(part)
    added = b["MODD"][1] // 40 - a["MODD"][1] // 40
    for i, g in enumerate(groups):
        copy = check.read(files.root, "World", *folders[:-1], f"{folders[-1][:-4]}_{i:03}.wmo")
        if g == copy:
            continue
        one, two = parts(g), parts(copy)
        for part in one.keys() | two.keys():
            (at, size), (start, length) = one.get(part, (0, 0)), two.get(part, (0, 0))
            if part == "MODR" and size < length <= size + 2 * added:
                length = size
            if g[at:at + size] != copy[start:start + length]:
                wrong.append(f"{part} of group {i}")
        # The size may change, and the flag that says whether there is furniture.
        flags = check.unpack("I", g, 28)[0] | 0x800 * ("MODR" in two)
        if g[:16] != copy[:16] or g[20:28] != copy[20:28] or g[32:88] != copy[32:88] \
                or flags != check.unpack("I", copy, 28)[0]:
            wrong.append(f"header of group {i}")

    # The furniture that was chosen is all there again, in the same rooms.
    def furniture(d, groups, number):
        c = check.chunks(d, "building")
        start, count = check.unpack("II", d, c["MODS"][0] + 32 * number + 20)
        rooms = {}
        for i, g in enumerate(groups):
            at, size = parts(g).get("MODR", (0, 0))
            for piece in check.unpack(f"{size // 2}H", g, at):
                rooms.setdefault(piece, set()).add(i)
        first = c["MODD"][0]
        return [(d[first + 40 * i:first + 40 * i + 40], rooms.get(i)) for i in range(start, start + count)]

    names = [e[:20].split(b"\0")[0].decode().lower() for e in (
        old[k:k + 32] for k in range(a["MODS"][0], sum(a["MODS"]), 32))]
    chosen = files.features[uid].get("furniture")
    before = furniture(old, groups, names.index(chosen.lower()) if chosen else 0)
    copies = [check.read(files.root, "World", *folders[:-1], f"{folders[-1][:-4]}_{i:03}.wmo")
              for i in range(len(groups))]
    if furniture(new, copies, files.buildings[uid]["set"])[:len(before)] != before:
        wrong.append("the furniture it had")
    return wrong


def unturned(building, p):
    """The opposite of `turned`, for a building that doesn't lean."""
    turn, at = math.radians(building["facing"]), building["at"]
    x, y = p[0] - at[0], p[1] - at[1]
    return (x * math.cos(turn) + y * math.sin(turn), y * math.cos(turn) - x * math.sin(turn),
            p[2] - at[2])


def is_wall(triangle):
    """Whether a triangle of an upright building is too steep to stand on."""
    a, b, c = triangle
    u, v = [q - p for p, q in zip(a, b)], [q - p for p, q in zip(a, c)]
    aside = math.hypot(u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2])
    return math.degrees(math.atan2(aside, abs(u[0] * v[1] - u[1] * v[0]))) >= 50


def solid_box(model):
    """The box around the triangles of a model that players collide with."""
    count, at = check.unpack("II", model, 0xE0)
    corners = [check.unpack("3f", model, at + 12 * i) for i in range(count)]
    return [f(p[k] for p in corners) for f in (min, max) for k in range(3)]


def in_walls(walker, box, at, facing, scale):
    """How far each side of a thing is inside the walls of a building, in small
    steps from its middle. `walker` should only know the walls."""
    turn, out = math.radians(facing), {}
    middle, half = ([(box[k + 3] + s * box[k]) / 2 for k in range(2)] for s in (1, -1))
    for side, axis, sign in ("front", 0, 1), ("back", 0, -1), ("left side", 1, 1), ("right side", 1, -1):
        reach, deepest = half[axis] * scale, 0
        for up in (box[2] + share * (box[5] - box[2]) for share in (0.1, 0.35, 0.65, 0.95)):
            for across in (-0.8, -0.4, 0, 0.4, 0.8) if up * scale >= 0.3 else ():
                def spot(way):
                    p = list(middle)
                    p[1 - axis] += across * half[1 - axis]
                    p[axis] += sign * way / scale
                    return (at[0] + scale * (p[0] * math.cos(turn) - p[1] * math.sin(turn)),
                            at[1] + scale * (p[0] * math.sin(turn) + p[1] * math.cos(turn)), at[2] + scale * up)
                steps = round(reach / 0.02)
                for i in range(steps):
                    if walker.hits(spot(reach * i / steps), spot(reach * (i + 1) / steps)):
                        deepest = max(deepest, reach * (1 - i / steps))
                        break
        out[side] = deepest
    return out


def compare_walls(warnings, things, walker, box, heights):
    """Compares the warnings about walls with what `in_walls` finds. `things` has
    the id, position, facing and scale of each. Follows the advice."""
    said = {m[1]: (m[2], float(m[3]), m[4]) for w in warnings for m in [re.match(
        r"WARNING (\S+) is partly in a wall of \S+: its (.+?) goes (\S+) yd into it; (.*)", w)] if m}
    wrong, moved = [], 0
    for key, at, facing, scale in things:
        found = in_walls(walker, box, (*at, heights[key]), facing, scale)
        limit = min(0.5, max(0.2, 0.3 * scale * min(box[3] - box[0], box[4] - box[1])))
        deepest = max(found.values())
        if key not in said:
            wrong += [key] * (deepest > min(0.5, 0.3 * scale * max(box[3] - box[0], box[4] - box[1])) + 0.05)
            continue
        side, yards, advice = said[key]
        wrong += [key] * (abs(found[side] - yards) > 0.08 or yards < limit - 0.05)
        free = re.match(r"at \[(\S+), (\S+)\] it would be free", advice)
        if free:
            place = float(free[1]), float(free[2])
            left = max(in_walls(walker, box, (*place, heights[key]), facing, scale).values())
            wrong += [key + " moved"] * (left > 0.55)
            moved += 1
    return len(said), moved, wrong


def test_things(server, root, client, binary):
    """Puts barrels on the floors of an abbey, and huts with barrels in them on
    a giant tree. Compares where they are in the files with the triangles below
    them, also after the abbey and the tree are moved and turned."""
    name, tile, ground, usual = "Things", [31, 32], 20, usual_heights()
    at = {"map": name, "label": "build"}
    path = os.path.join(root, "maps", name + ".json")
    server.ok("create_map", **at, id=904, name=name, tiles=[tile], base_height=ground,
              base_texture=GROUND + "elwynngrassbase.blp")
    server.ok("add_features", **at, features=[
        {"kind": "building", "model": ABBEY, "at": [-430, 430], "facing": 180},
        {"kind": "building", "model": TREE, "at": [-260, 150]}])

    def heights(points, building):
        """The heights that inspect gives for the roomy floors at some points."""
        pattern = rf"floor of {building} at \S+ yd \(height (\S+)\)(?:, under a roof)?: walkable, region 1$"
        return [(p, float(h)) for p, text in zip(points, server.inspect(points, name))
                for h in re.findall(pattern, text, re.M)]

    rng = random.Random(7)
    spots = [[round(rng.uniform(-470, -390), 1), round(rng.uniform(390, 470), 1)] for _ in range(300)]
    spots = heights(spots, "building-1")
    spots = rng.sample([s for s in spots if s[1] < 6], 20) + rng.sample([s for s in spots if s[1] > 6], 20)
    barrel = {"kind": "object", "model": BARREL}
    huts = [([-260, 269], 45), ([-162, 389], 74)]
    said = server.ok("add_features", **at, features=[
        *({**barrel, "at": p, "on": "building-1", "height": h, "facing": 30, "scale": 1.5} for p, h in spots),
        *({"kind": "building", "model": HUT, "at": p, "on": "building-2", "height": h} for p, h in huts)])
    first = 3 + len(spots)
    inside = [heights([p], f"building-{first + i}")[0] for i, (p, _) in enumerate(huts)]
    said = server.ok("add_features", **at, features=[
        {**barrel, "at": p, "on": f"building-{first + i}", "height": h, "raise": 0.5}
        for i, (p, h) in enumerate(inside)])
    # Some of the barrels are on stairs.
    # The tree's other trunks hang in the air here, which `test_trunks` is about.
    warnings = [line for line in said.splitlines() if line.startswith("WARNING")
                and " has a part that hangs " not in line]
    stairs = [w for w in warnings if re.match(r"WARNING object-\d+ stands on a \d+ degree slope", w)]
    stuck = [w for w in warnings if " is partly in a wall of " in w]
    expect(len(warnings) == len(stairs) + len(stuck) and len(stairs) < 5,
           f"things on floors get no warning, except {len(stairs)} on stairs and {len(stuck)} in walls")
    seen = server.ok("inspect", map=name, points=[huts[0][0]])
    expect(f"0.0 yd from object-{first + 2} ({BARREL}), on building-{first} at" in seen,
           "inspect says which building a thing is on")
    x, y = huts[1][0]
    said = server.ok("find_route", map=name, **{"from": [-50, 50], "to": [x + 3, y, ground + 80]})
    expect(said.startswith("Yes") and f"on a floor of building-{first + 1}" in said,
           "a route leads up the tree and into a hut on it")

    roots, groups = read_buildings(client, binary, {ABBEY, TREE, HUT})
    solid = {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}
    # Of each group of the abbey: whether it is an indoor room, and its floors.
    abbey = {"path": ABBEY, "at": (-430, 430, ground + usual[ABBEY]), "facing": 180, "lean": (0, 0)}
    rooms = [(check.unpack("I", g, 28)[0] & 0x2000, Walker(-math.inf, [abbey], {ABBEY: triangles(g)}))
             for g in groups[ABBEY]]

    def is_indoors(p, height):
        floors = [(abs(z - abbey["at"][2] - height), indoors) for indoors, room in rooms
                  for z, stands in room.surfaces(*p) if stands]
        return min(floors)[1] > 0

    want = {3 + i for i, spot in enumerate(spots) if is_indoors(*spot)}

    def off(files):
        """How far each thing is from the floor it should be on."""
        out = {}
        parts = {uid: Walker(-math.inf, [b], solid) for uid, b in files.buildings.items()}
        with open(path) as f:
            features = json.load(f)["features"]
        for key, f in features.items():
            if "on" not in f:
                continue
            uid, on = int(key.split("-")[1]), int(f["on"].split("-")[1])
            x, y, z = files.buildings[uid]["at"] if uid in files.buildings else thing(files, uid)[1:4]
            floors = [h for h, stands in parts[on].surfaces(x, y) if stands and h > -math.inf]
            wanted = files.buildings[on]["at"][2] + f["height"]
            floor = min(floors, key=lambda h: abs(h - wanted), default=math.inf)
            out[key] = abs(z - floor - f.get("raise", 0) - usual.get(f["model"], 0))
        return out

    def where(files):
        """Where each thing is, as seen from the building below it, and its facing."""
        out = {}
        with open(path) as f:
            features = json.load(f)["features"]
        for key, f in features.items():
            if "on" in f:
                uid, below = int(key.split("-")[1]), files.buildings[int(f["on"].split("-")[1])]
                m = None if uid in files.buildings else thing(files, uid)
                p, facing = (m[1:4], m[4]) if m else (files.buildings[uid]["at"], files.buildings[uid]["facing"])
                out[key] = *unturned(below, p), (facing - below["facing"]) % 360
        return out

    def result():
        report = server.ok("build_map", map=name)
        expect(report.count("\nOK") == 2, "both checkers pass with things on floors")
        return Files(os.path.join(root, "out", name), name, [tile])

    before = result()
    walker = Walker(-math.inf, [before.buildings[1]], {ABBEY: [t for t in solid[ABBEY] if is_wall(t)]})
    things = [(f"object-{3 + i}", p, 30, 1.5) for i, (p, _) in enumerate(spots)]
    # A bookshelf that stands with its end to a wall, where one was in the game.
    shelf = {"kind": "object", "model": SHELF, "at": [-419, 449], "facing": 180, "on": "building-1", "height": 9.1}
    said = server.ok("add_features", map=name, label="shelf", features=[shelf])
    key = re.search(r"Added (\S+)\.", said)[1]
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run([binary, "extract", client, folder, BARREL, SHELF], check=True, stdout=subprocess.DEVNULL)
        boxes = [solid_box(check.read(folder, m)) for m in (BARREL, SHELF)]
    heights = {k: thing(before, int(k.split("-")[1]))[3] for k, *_ in things}
    count, moved, wrong = compare_walls(stuck, things, walker, boxes[0], heights)
    expect(not wrong, f"{count} of 40 barrels stand in walls, {moved} are told where they fit; wrong: {wrong}")
    floor = before.buildings[1]["at"][2] + 9.1
    lines = [w for w in said.splitlines() if key + " is partly" in w]
    count, moved, wrong = compare_walls(lines, [(key, [-419, 449], 180, 1)], walker, boxes[1], {key: floor})
    expect((count, moved, wrong) == (1, 1, []) and "its back" in lines[0], f"a shelf in the wall gets a warning: {lines}")
    place = [float(v) for v in re.search(r"at \[(\S+), (\S+)\] it would", lines[0]).groups()]
    said = server.ok("change_feature", map=name, label="shelf", id=key, set={"at": place})
    expect(key + " is partly" not in said, "and none where the warning says that it fits")
    server.ok("remove_features", map=name, label="shelf", ids=[key])
    inside = {i for i in range(3, first) if i not in before.models}
    pieces = [thing(before, i) for i in inside]
    expect(inside == want and len(want) > 0 and len([p for p in before.pieces[1] if p[5] == 1.5]) == len(want)
           and None not in pieces and before.buildings[1]["set"] == 0
           and all(abs(p[4] - 30) < 0.01 and abs(p[5] - 1.5) < 1e-6 for p in pieces),
           f"the {len(want)} things in the abbey's indoor rooms are in a copy of it, the {len(spots) - len(want)} "
           "outside are on the map")
    wrong = compare_copy(before, 1, roots[ABBEY], groups[ABBEY])
    expect(list(before.copies) == [1] and not wrong, f"the copy is otherwise the same: {wrong}")
    pictures = check.read(before.root, "textures", "Minimap", "md5translate.trs").decode().lower().splitlines()
    lists = [{line[len(start):] for line in pictures if line.startswith(start)} for start in (
        "wmo\\azeroth\\buildings\\nsabbey\\nsabbey_", "wmo\\mapgen\\things-building-1_")]
    expect(lists[0] == lists[1] and len(lists[0]) > 10, f"the copy has the abbey's {len(lists[0])} minimap pictures")
    gaps = off(before)
    # Furniture isn't in the building's own files, so a barrel on it would seem off.
    wrong = {k: round(v, 2) for k, v in gaps.items() if v > 0.02}
    expect(len(gaps) == len(spots) + 4 and not wrong,
           f"{len(gaps)} things stand on their floors, except {wrong}")

    with open(path) as f:
        old = json.load(f)
    said = server.ok("change_feature", map=name, label="turn", id="building-1",
                     set={"at": [-420, 420], "facing": 217})
    expect(said.count("object-") >= len(spots) and "moved with it: object-3, " in said,
           "change_feature says what moved along")
    server.ok("change_feature", map=name, label="turn", id="building-2", set={"at": [-250, 160], "facing": 340})
    after = result()
    a, b = where(before), where(after)
    worst = max(abs(p - q) for k in a for p, q in zip(a[k][:3], b[k][:3]))
    turns = max(abs((a[k][3] - b[k][3] + 180) % 360 - 180) for k in a)
    expect(a.keys() == b.keys() and worst < 0.02 and turns < 0.01,
           f"{len(a)} things moved and turned with their buildings, off by {worst:.3f} yd at most")
    listed = re.findall(r"^revision (\d+)", server.ok("list_revisions", map=name), re.M)
    server.ok("restore", map=name, revision=int(listed[1]))
    with open(path) as f:
        expect(json.load(f) == old, "one restore puts the buildings and things back")

    said, worked = server.call("remove_features", map=name, label="bad", ids=["building-2"])
    expect(not worked and f"building-{first}, building-{first + 1} stand on it" in said,
           "remove_features refuses a building with something on it")
    server.ok("remove_features", map=name, label="clear", ids=[
        "building-2", *(f"building-{first + i}" for i in (0, 1)), *(f"object-{first + i}" for i in (2, 3))])
    for what, change, why in [
        ("a height without a building", {"on": None}, "go together"),
        ("a building that isn't there", {"on": "building-99"}, "isn't on the map"),
        ("an object to stand on", {"on": "object-4"}, "only on a building"),
    ]:
        said, worked = server.call("change_feature", map=name, label="bad", id="object-3", set=change)
        expect(not worked and why in said, f"change_feature refuses {what}")

    # A file edited by hand leaves the things where they were.
    with open(path) as f:
        spec = json.load(f)
    spec["features"]["building-1"]["at"] = [-150, 150]
    with open(path, "w") as f:
        json.dump(spec, f)
    said = server.ok("get_map", map=name)
    expect(said.count("hangs in the air: building-1 has no floor") == len(spots),
           "things whose building was moved by hand get a warning")


def test_trunks(server, root, client, binary):
    """A tree with three trunks whose feet are at different heights. Follows the
    warnings about that, and looks in the files whether the trunks are in the
    ground all around."""
    name, tile, ground = "Trunks", [31, 32], 20
    at = {"map": name, "label": "build"}
    server.ok("create_map", **at, id=905, name=name, tiles=[tile], base_height=ground,
              base_texture=GROUND + "elwynngrassbase.blp")
    said = server.ok("add_features", **at, features=[
        {"kind": "building", "model": TREE, "at": [-260, 150], "facing": 20}])
    advice = re.findall(r"WARNING building-1 has a part that hangs (\S+) yd .* points \[\[(\S+), (\S+), (\S+)\]\], "
                        r"width (\d+) and edge (\d+)", said)
    # Their feet are 12.61 and 35.75 yards above the origin, apart from some roots, and
    # the origin is 5.26 above the ground.
    heights = sorted(float(a[0]) for a in advice)
    expect(len(heights) == 2 and abs(heights[0] - 17.87) < 0.1 and abs(heights[1] - 41.01) < 0.1 and said.count("WARNING") == 2, f"two trunks hang above level ground: {heights} yd")
    advice.sort(key=lambda a: -float(a[3]))
    said = server.ok("add_features", **at, features=[
        {"kind": "level", "points": [[float(v) for v in a[1:4]]], "width": int(a[4]), "edge": int(a[5])} for a in advice])
    expect("WARNING" not in said, "the levels that the warnings ask for are enough")
    server.ok("build_map", map=name)
    files = Files(os.path.join(root, "out", name), name, [tile])
    _, groups = read_buildings(client, binary, {TREE})
    tree, lowest = files.buildings[1], {}
    for a, b, c in (t for g in groups[TREE] for t in triangles(g)):
        for p, q in (a, b), (b, c), (c, a):
            for i in range(8):
                x, y, z = (u + (v - u) * i / 8 for u, v in zip(p, q))
                for trunk, (tx, ty), radius in ("second", (100, 121), 24), ("third", (85, 222), 34):
                    if math.hypot(x - tx, y - ty) < radius:
                        key = trunk, int(math.degrees(math.atan2(y - ty, x - tx)) % 360 // 20)
                        lowest[key] = min(lowest.get(key, (math.inf,)), (z, x, y))
    depths = []
    for z, x, y in lowest.values():
        p = turned(tree, (x, y, z))
        depths.append(files.height(*p[:2]) - p[2])
    expect(len(depths) == 36 and min(depths) > 0.3,
           f"both trunks go {min(depths):.1f} to {max(depths):.1f} yd into the ground, in all directions")


class HillWalker(Walker):
    """A walker on the ground of a built map."""

    def __init__(self, files, solid):
        super().__init__(None, files.buildings.values(), solid)
        self.files = files

    def surfaces(self, x, y):
        self.ground = self.files.height(x, y)
        return super().surfaces(x, y)


class DigWalker(HillWalker):
    """One that also knows holes, and bumps into the ground everywhere else. The
    rough floors of mines have low bumps with steep sides."""
    BUMP = 0.4

    def surfaces(self, x, y):
        out = super().surfaces(x, y)
        if self.files.is_open(x, y):
            out.remove((self.ground, True))
        return out

    def hits(self, p, q):
        if not self.files.is_open(*q[:2]):
            # The body is a yard or more above the feet.
            above = self.files.height(*q[:2]) - (q[2] - 1)
            if self.STEP < above < 1.7:
                return True
        return super().hits(p, q)

    def between(self, p, q, z):
        """Whether a wall is between two points, for a body that stands at height `z`."""
        steps = [[a + (b - a) * i / 5 for a, b in zip(p, q)] for i in range(6)]
        return any(self.hits((*a, z + up), (*b, z + up))
                   for a, b in zip(steps, steps[1:]) for up in (0.4, 1, 1.7))


def test_holes(servers, root, client, binary):
    """A cellar, a mine in a hill and a crypt, each with holes in the ground."""
    name, tile, server = "Below", [31, 32], servers.all[0]
    at = {"map": name, "label": "dig"}
    server.ok("create_map", **at, id=908, name=name, tiles=[tile], base_height=20,
              base_texture=GROUND + "elwynngrassbase.blp")
    listed = server.ok("find_assets", kind="building", words="md_goldmine_1room")
    mouth = re.search(r"cave: mouth front (\d+) left (\d+), opens front, ground -(\S+), hill (\d+) behind", listed)
    expect(mouth, "find_assets says where a mine has its mouth, and how high its hill has to be")
    front, left, lower, back = map(float, mouth.groups())
    x, y = -400, 150
    said = server.ok("add_features", **at, features=[
        {"kind": "building", "model": INN, "at": [-153, 420], "facing": 30},
        {"kind": "building", "model": MINE, "at": [x, y]}])
    warnings = [line for line in said.splitlines() if line.startswith("WARNING")]
    fit = re.search(r"WARNING building-1 has rooms below the ground.*"
                    r"With at \[(\S+), (\S+)\](?: and facing (\d+))? it fits", said)
    buried = re.search(r"WARNING building-2 can't be entered: its mouth at (\S+), (\S+) is (\S+) yd below", said)
    expect(len(warnings) == 2 and fit and buried and abs(float(buried[3]) - lower) < 0.2
           and math.dist((float(buried[1]), float(buried[2])), (x + front, y + left)) < 1.5,
           "a cellar whose hole would stick out and a mine on level ground get a warning")

    # The advice for the inn, a hill for the mine as find_assets describes it, and
    # then whatever the warnings say.
    server.ok("change_feature", **at, id="building-1", set={
        "at": [float(fit[1]), float(fit[2])], "facing": float(fit[3] or 30)})
    server.ok("remove_features", **at, ids=["building-2"])
    foot = x + front - back
    said = server.ok("add_features", **at, features=[
        {"kind": "level", "points": [[foot, y, 20], [foot - 40, y, 64], [foot - 110, y, 64]],
         "width": 110, "edge": 20},
        # On a slope, the ground at its origin isn't as high as the mine needs.
        {"kind": "building", "model": MINE, "at": [x, y], "raise": round(lower - 1.1 * (foot - x), 1)},
        {"kind": "building", "model": CRYPT, "at": [-150, 150]},
        {"kind": "scatter", "models": [{"model": BUSH}], "density": 100, "spacing": 1.5}])
    for uid, ax, ay, facing in re.findall(
            r"WARNING (building-\d+) has rooms.*?With at \[(\S+), (\S+)\](?: and facing (\d+))? it fits", said):
        said = server.ok("change_feature", **at, id=uid, set={
            "at": [float(ax), float(ay)], **({"facing": float(facing)} if facing else {})})
    said = server.ok("get_map", map=name)
    said_before = said
    leads = re.findall(r"(building-\d+): players can reach .*; .*holes? in the ground leads? into it", said)
    expect("WARNING" not in said and leads == ["building-1", "building-4", "building-5"],
           "with that advice, all three can be entered through holes, without a warning")

    server.ok("build_map", map=name)
    files = Files(os.path.join(root, "out", name), name, [tile])
    _, groups = read_buildings(client, binary, {INN, MINE, CRYPT})
    solid = {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}
    walker = DigWalker(files, solid)
    holes = [(key, hole) for key, some in files.holes.items() for hole in some]
    # Players fall where there is nothing to land on, if they can get there: from a
    # floor beside it, without a wall between.
    side, beside = CHUNK / 4 / 20, {}
    for number, ((tx, ty, ix, iy), (row, col)) in enumerate(holes):
        north = MIDDLE - ty * TILE - iy * CHUNK - row * CHUNK / 4
        west = MIDDLE - tx * TILE - ix * CHUNK - col * CHUNK / 4
        for i in range(20 * 20):
            p = north - (i // 20 + 0.5) * side, west - (i % 20 + 0.5) * side
            lowest = min((z for z, _ in walker.surfaces(*p)), default=math.inf)
            if lowest < files.height(*p) + 1:
                continue
            for dx, dy in (side, 0), (-side, 0), (0, side), (0, -side):
                q = p[0] + dx, p[1] + dy
                for z, stands in walker.surfaces(*q):
                    if stands and z + walker.STEP < lowest and not walker.between(q, p, z):
                        beside.setdefault((round(q[0], 2), round(q[1], 2)), []).append((number, i, z))
    falls, spots = [set() for _ in holes], list(beside)
    for q, text in zip(spots, servers.inspect(spots, name) if spots else []):
        for number, i, z in beside[q]:
            if any(abs(float(h) - z) < 0.3 for h in re.findall(r" at (\S+) yd[^\n]*: walkable, region 1", text)):
                falls[number].add(i)
    gaps = [round(len(some) * side ** 2, 1) for some in falls]
    expect(len(holes) >= 3 and max(gaps) < 1,
           f"in the files, players can fall through {gaps} sq yd of the {len(holes)} holes")
    # Ground that lies in a room or on its stairs: above a floor, with nothing between.
    lying = {}
    for uid in (1, 5):
        b, count = files.buildings[uid], 0
        south, north = (int((MIDDLE - b["box"][k]) / 0.4) for k in (5, 2))
        east, west = (int((MIDDLE - b["box"][k]) / 0.4) for k in (3, 0))
        for i in range(south, north):
            for j in range(east, west):
                p = i * 0.4, j * 0.4
                if files.is_open(*p):
                    continue
                ground = files.height(*p)
                all_ = [q for q in walker.surfaces(*p) if q != (walker.ground, True)]
                below = [q for q in all_ if q[0] < ground]
                above = [q for q in all_ if q[0] >= ground]
                count += bool(below and above and below[-1][1] and ground - below[-1][0] > 1.2)
        lying[uid] = round(count * 0.16, 1)
    expect(max(lying.values()) < 2.5, f"in the files, no ground is left in the inn or the crypt: {lying} sq yd")
    # The hall of the inn is sunken. Whoever stands on ground in there is outdoors to
    # the client, which then stops drawing the inn.
    b, count, gaps = files.buildings[1], 0, []
    for i in range(-30, 31):
        for j in range(-30, 31):
            p = turned(b, (i / 2, j / 2, 0))[:2]
            level = [h - files.height(*p) for h, stands in walker.surfaces(*p) if stands and h != walker.ground]
            gaps += [min(level, key=abs)] if level and min(map(abs, level)) < 0.6 else []
    expect(len(gaps) > 300 and min(gaps) > 0.05 and "stands 0.26 yd higher than usual" in said_before,
           f"the inn is lifted, and its {len(gaps)} spots of floor are {min(gaps):.2f} yd or more above the ground")
    grown = [m for m in files.models.values() if files.is_open(m[1], m[2])]
    bare = all({(2 * r + i, 2 * c + j) for i in (0, 1) for j in (0, 1)} <= files.bare[key]
               for key, (r, c) in holes)
    expect(len(files.models) > 1000 and not grown and bare, "no bush and no grass grows in them")

    # The lowest floors that the server says can be walked on.
    rng, faults, depths = random.Random(9), [], []
    for uid in (1, 4, 5):
        b = files.buildings[uid]
        spots = [[round(rng.uniform(MIDDLE - b["box"][5], MIDDLE - b["box"][2]), 2),
                  round(rng.uniform(MIDDLE - b["box"][3], MIDDLE - b["box"][0]), 2)] for _ in range(160)]
        goals = []
        for p, text in zip(spots, servers.inspect(spots, name)):
            for z in re.findall(rf"floor of building-{uid} at (\S+) yd \(height \S+\), under a roof: "
                                r"walkable, region 1$", text, re.M):
                # Not on top of furniture, which isn't in the building's own files.
                if float(z) < files.height(*p) - 3 and any(
                        stands and abs(h - float(z)) < 0.3 for h, stands in walker.surfaces(*p)):
                    goals.append([*p, float(z)])
        goals = sorted(goals, key=lambda g: g[2])[:4] + rng.sample(goals, min(8, len(goals)))
        depths.append(round(max((files.height(*g[:2]) - g[2] for g in goals), default=0), 1))
        for goal, said in zip(goals, servers.map(goals, lambda s, g: s.ok(
                "find_route", map=name, **{"from": [-60, 280], "to": g}))):
            way = [tuple(map(float, m)) for m in re.findall(r"^  (\S+), (\S+), ([-\d.]+)", said, re.M)]
            fault = walker.walk(way) if said.startswith("Yes") else "no route"
            if fault:
                faults.append((goal, fault))
    expect(not faults and min(depths) > 5,
           f"routes lead {depths} yd below the ground and can be walked in the files; faults: {faults[:4]}")

    key, (row, col) = holes[0]
    spot = [round(MIDDLE - key[1] * TILE - key[3] * CHUNK - (row + 0.5) * CHUNK / 4, 1),
            round(MIDDLE - key[0] * TILE - key[2] * CHUNK - (col + 0.5) * CHUNK / 4, 1)]
    said = server.ok("add_features", **at, features=[{"kind": "object", "model": BARREL, "at": spot}])
    expect(re.search(r"WARNING object-\d+ stands where the ground is open", said),
           "a barrel over a hole gets a warning")

    said = server.ok("change_feature", **at, id="building-1", set={"filled": True})
    expect("building-1: players can reach" in said and "building-1 has" not in said
           and not re.search(r"building-1: .*hole", said), "a filled cellar gets no hole and no warning")
    text = server.ok("inspect", map=name, points=[[-150, 150]])
    expect("under a roof" in text, "the others stay as they are")


def test_bridges(server, root, client, binary):
    """Bridges over a river and a gorge, one of them with a higher bank."""
    name, tile = "Bridges", [31, 32]
    at = {"map": name, "label": "build"}
    server.ok("create_map", **at, id=906, name=name, tiles=[tile], base_height=20,
              base_texture=GROUND + "elwynngrassbase.blp")
    bridge = {"kind": "building", "model": BRIDGE}
    said = server.ok("add_features", **at, features=[
        {"kind": "level", "points": [[-150, 600, 12.8], [-150, -100, 12.8]], "width": 16, "edge": 3},
        {"kind": "water", "points": [[-150, 600, 16], [-150, -100, 16]], "width": 26},
        {"kind": "level", "points": [[-380, 600, -20], [-380, -100, -20]], "width": 82, "edge": 5},
        {"kind": "level", "points": [[-175, 100, 21.8]], "width": 28, "edge": 1},
        {**bridge, "between": [[-137, 300], [-163, 300]]},
        {**bridge, "between": [[-163, 100], [-137, 100]]},
        {"kind": "building", "model": ROPE_BRIDGE, "between": [[-330.2, 200], [-429.8, 200]]},
        {"kind": "object", "model": BARREL, "at": [-150, 102], "on": "building-6", "height": 1}])
    expect("WARNING" not in said and said.count("players can walk across it") == 3
           and re.search(r"building-6: a bridge 2\d\.\d yd long, tilted by (3\.[5-9]|4\.[0-4]) degrees", said),
           "three bridges between their banks can be crossed, one of them tilted, without a warning")

    server.ok("build_map", map=name)
    files = Files(os.path.join(root, "out", name), name, [tile])
    _, groups = read_buildings(client, binary, {BRIDGE, ROPE_BRIDGE})
    solid = {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}
    walker, gaps = HillWalker(files, solid), []
    for x, y, way in (-137, 300, -1), (-163, 300, 1), (-163, 100, 1), (-137, 100, -1), \
                     (-330.2, 200, -1), (-429.8, 200, 1):
        ground = files.height(x, y)
        # A yard and a half on, the lowest thing to stand on that isn't the ground.
        floors = [h for h, stands in walker.surfaces(x + 1.5 * way, y)[0:]
                  if stands and h != walker.ground and abs(h - ground) < 5]
        gaps.append(round(min((h - ground for h in floors), key=abs), 2) if floors else None)
    expect(None not in gaps and max(map(abs, gaps)) < 0.9,
           f"in the files, all 6 ends are on their banks: {gaps} yd above the ground")

    def way(a, b, **more):
        said = server.ok("find_route", map=name, **{"from": a, "to": b}, **more)
        return said, [tuple(map(float, m)) for m in re.findall(r"^  (\S+), (\S+), ([-\d.]+)", said, re.M)]

    faults = []
    for a, b in ([-130, 300], [-170, 300]), ([-170, 100], [-130, 100]), ([-325, 200], [-435, 200]):
        said, points = way(a, b, swim=False)
        fault = walker.walk(points) if said.startswith("Yes") else "no route"
        length = sum(math.dist(p[:2], q[:2]) for p, q in zip(points, points[1:]))
        if fault or length > 1.15 * math.dist(a, b):
            faults.append((a, fault, length))
    expect(not faults, f"routes lead over them and can be walked in the files; faults: {faults}")
    said, points = way([-150, 330, 16], [-150, 270, 16])
    # The swimmer's head is above the water, and its feet a yard and a half below.
    stuck = [(p, q) for p, q in zip(points, points[1:]) for up in (-1.4, -0.7, 0, 0.4)
             if any(walker.hits([a + (b - a) * i / 200 + (up if k == 2 else 0) for k, (a, b) in enumerate(zip(p, q))],
                                [a + (b - a) * (i + 1) / 200 + (up if k == 2 else 0) for k, (a, b) in enumerate(zip(p, q))])
                    for i in range(200))]
    length = sum(math.dist(p, q) for p, q in zip(points, points[1:]))
    expect(said.startswith("Yes: 0 yd on foot") and length < 66 and all(p[2] < 16.1 for p in points) and not stuck,
           f"players swim {length:.0f} yd under the bridge, with nothing solid in the way: {stuck}")

    # The barrel stays on the deck when the tilt, the place and the direction change.
    def barrel():
        # Beside it, because the server lists its top where it stands.
        text = server.ok("inspect", map=name, points=[[spot[0], spot[1] + 1.5, 21]])
        place = float(re.search(r"from object-8 .*, on building-6 at (\S+) yd", text)[1])
        floors = [float(z) for z in re.findall(r"floor of building-6 at (\S+) yd", text)]
        return min(abs(z - place) for z in floors)
    spot, off = [-150, 102], []
    off.append(barrel())
    server.ok("change_feature", **at, id="level-4", set={"points": [[-175, 100, 18.5]]})
    off.append(barrel())
    said = server.ok("change_feature", **at, id="building-6", set={"between": [[-137, 400], [-163, 400]]})
    spot = [-150, 398]
    off.append(barrel())
    expect("moved with it: object-8" in said and max(off) < 0.15 and "WARNING" not in said,
           f"a barrel on a bridge moves, turns and tilts with it: {off} yd off")

    said = server.ok("add_features", **at, features=[{**bridge, "between": [[-290, 450], [-250, 450]]}])
    warning = re.search(r"WARNING building-9 is 26\.0 yd long .*7\.0 yd short at each end;.*fit better: (\S.*?\.wmo)", said)
    expect(warning, "a bridge that is too short gets a warning")
    said = server.ok("change_feature", **at, id="building-9", set={"model": warning[1] if warning else BRIDGE})
    expect("yd short" not in said, "one that the warning names doesn't")

    server.ok("remove_features", **at, ids=["building-9"])
    server.ok("change_feature", **at, id="level-4", set={"points": [[-175, 100, 26]]})
    said = server.ok("add_features", **at, features=[{**bridge, "between": [[-137, 100], [-163, 100]]}])
    warning = re.search(r"WARNING building-10 would need a tilt of 1\d\.\d degrees.* width (\d+) would help: "
                        r"with points \[\[(\S+), (\S+), (\S+)\]\] to raise the lower bank", said)
    expect(warning and "can't walk across" in said, "a bank that is too high gets a warning")
    if warning:
        width, *point = map(float, warning.groups())
        said = server.ok("add_features", **at, features=[{"kind": "level", "points": [point], "width": width, "edge": 1}])
        expect("need a tilt" not in said and "can't walk across" not in said,
               "the level that the warning asks for is enough")

    # A river bed that is too low for the posts, which reach 8.1 yards below the ends.
    server.ok("remove_features", **at, ids=["building-10"])
    said = server.ok("change_feature", **at, id="level-1", set={"points": [[-150, 600, 8], [-150, -100, 8]]})
    warning = re.search(r"WARNING building-5 has piers .* up to (\S+) yd above it, .* them (\S+) yd high", said)
    expect(warning and 3.3 < float(warning[1]) < 4.3 and said.count("has piers") == 2 and "building-7 has piers" not in said,
           "posts that don't reach the river bed get a warning, and a rope bridge doesn't")
    bed = float(warning[2]) if warning else 0
    said = server.ok("change_feature", **at, id="level-1", set={"points": [[-150, 600, bed], [-150, -100, bed]]})
    expect("has piers" not in said, "the height that the warning asks for is enough")

    # Its deck isn't level across, so ground would show between its first planks.
    server.ok("create_map", map="Planks", label="build", id=907, name="Planks", tiles=[tile], base_height=20,
              base_texture=GROUND + "elwynngrassbase.blp")
    server.ok("add_features", map="Planks", label="build", features=[
        {"kind": "level", "points": [[-150, 600, 13], [-150, -100, 13]], "width": 16, "edge": 3},
        {"kind": "building", "model": PLANKS, "between": [[-136.7, 450], [-163.3, 450]]},
        {"kind": "building", "model": BRIDGE, "between": [[-137, 330], [-163, 330]]}])
    server.ok("build_map", map="Planks")
    files = Files(os.path.join(root, "out", "Planks"), "Planks", [tile])
    _, groups = read_buildings(client, binary, {PLANKS, BRIDGE})
    walker, above = HillWalker(files, {p: [t for g in some for t in triangles(g)] for p, some in groups.items()}), []
    for y in 450, 330:
        for x, way in (-137.2, -1), (-162.8, 1):
            for i in range(6):
                for j in range(-12, 13):
                    spot = x + way * i / 4, y + j / 4
                    floors = [h for h, stands in walker.surfaces(*spot) if stands and h != walker.ground]
                    above += [max(floors) - walker.ground] if floors else []
    expect(len(above) > 500 and 0.03 < min(above) < 0.2,
           f"no ground shows between the first planks, which are at least {min(above):.2f} yd above it")

    for what, change, why in [
        ("a bridge with a place of its own", {"between": [[0, 0], [30, 0]], "at": [0, 0], "facing": 9}, "leave out at, facing"),
        ("a building without a place", {}, "between"),
        ("a bridge of 3 yards", {"between": [[0, 0], [3, 0]]}, "5 yards apart"),
    ]:
        said, worked = server.call("add_features", **at, features=[{**bridge, **change}])
        expect(not worked and why in said, f"add_features refuses {what}")
    said = server.ok("add_features", **at, features=[{"kind": "building", "model": ROPE_BRIDGE, "at": [-250, 500]}])
    expect("is a bridge whose ends are" in said, "a bridge placed by its origin gets a hint")
    listed = server.ok("find_assets", kind="building", words="elwynnwidebridge")
    expect("bridge 26.0 long" in listed and "piers 8" in listed and "most N yd below its ends" in listed,
           "find_assets says how long a bridge is, and how far its piers reach")

    # The game shows things under a yard only within 30 yards of the camera.
    sizes = {}
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run([binary, "extract", client, folder, BARREL], check=True, stdout=subprocess.DEVNULL)
        box = check.unpack("6f", check.read(folder, BARREL), 0xA0)
    longest = max(box[k + 3] - box[k] for k in range(3))
    server.ok("add_features", map="Planks", label="barrels", features=[
        {"kind": "object", "model": BARREL, "at": [-50, 100 + 10 * i], "scale": scale}
        for i, scale in enumerate((1, 0.95, 1.2, 0.5))])
    server.ok("build_map", map="Planks")
    for _, x, y, *_, scale in Files(os.path.join(root, "out", "Planks"), "Planks", [tile]).models.values():
        sizes[round((y - 100) / 10)] = scale * longest
    expect(longest < 1 and all(1.02 < sizes[i] < 1.04 for i in (0, 1))
           and abs(sizes[2] - 1.2 * longest) < 0.01 and abs(sizes[3] - 0.5 * longest) < 0.01,
           f"barrels just under a yard are a bit larger in the files, others aren't: {sizes}")
    listed = server.ok("find_assets", kind="model", words="passivedoodads/bottle")
    listed += server.ok("find_assets", kind="model", words="bottle01")
    barrel = server.ok("find_assets", kind="model", words="passivedoodads/barrel/barrel01")
    expect("within 30 yd of the camera" in listed and re.search(r"bottle\S*: .*, tiny \d", listed)
           and "tiny" not in barrel, "find_assets says that a bottle doesn't show from afar")

    # Rocks made for a cliff, in the open and with their open front in a steep slope.
    open_rock, closed_rock = MODELS + "cliffrocks/elwynncliffrock03.m2", ROCK
    listed = server.ok("find_assets", kind="model", words="elwynn cliffrocks")
    marks = re.findall(r"(elwynncliffrock0\d)\.m2: .*, open front \d+", listed)
    expect(marks == [f"elwynncliffrock0{i}" for i in (3, 4, 5)], f"find_assets marks the open rocks: {marks}")
    said = server.ok("add_features", map="Planks", label="rocks", features=[
        {"kind": "level", "points": [[-420, 300, 0], [-470, 300, 70], [-520, 300, 70]], "width": 300, "edge": 5},
        {"kind": "object", "model": open_rock, "at": [-100, 300]},
        {"kind": "object", "model": closed_rock, "at": [-100, 350]},
        {"kind": "object", "model": open_rock, "at": [-452, 300], "facing": 180, "scale": 0.8, "raise": -4},
        {"kind": "object", "model": open_rock, "at": [-452, 350], "scale": 0.8, "raise": -4}])
    shown = re.findall(r"WARNING (\S+) \((\S+)\) shows its open side", said)
    ids = re.findall(r"object-\d+", said.splitlines()[0])
    expect([i for i, _ in shown] == [ids[0], ids[3]],
           f"rocks show their open side on level ground and the wrong way round, but not set in: {shown}")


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


def test_trees(server, root, added, summary, before, rng):
    """The scattered things of the first map, changes to them, and undoing those."""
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
                    for f in (compare_heights, compare_water, compare_river, compare_textures)]
            work += [pool.submit(f, before, client, binary) for f in (compare_lists, compare_buildings)]
            village = pool.submit(test_buildings, Server(binary, client, root))
            floors = pool.submit(test_floors, Servers(4, binary, client, root), client, binary)
            things = pool.submit(test_things, Server(binary, client, root), root, client, binary)
            holes = pool.submit(test_holes, Servers(4, binary, client, root), root, client, binary)
            bridges = pool.submit(test_bridges, Server(binary, client, root), root, client, binary)
            trunks = pool.submit(test_trunks, Server(binary, client, root), root, client, binary)
            for w in work:
                expect(*w.result())
            # Nothing else reads that map from here on.
            test_trees(server, root, added, summary, before, rng)
            village.result()
            floors.result()
            things.result()
            trunks.result()
            bridges.result()
            holes.result()
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
