#!/usr/bin/env python3
"""Checks a generated map without using the Rust code or its libraries.

usage: check.py <project folder> <map name>

Reads the map's files as raw bytes, so a fault in the writer can't hide itself.
Also works on files extracted from the client, which shows whether a check is
right in the first place. Exits with 1 if anything is wrong.
"""
import contextlib
import io
import math
import os
import struct
import sys
from multiprocessing import Pool

TILE = 533.33333
CHUNK = TILE / 16
CELL = TILE / 128
WALKABLE = math.tan(math.radians(50))
# How each liquid on Blizzard's ground is stored: with depths only (2), heights
# and depths (0), or heights and texture coordinates (1).
OCEAN, LAVA = 2, 7
# Shares of faulty water that Blizzard's own tiles stay under.
WATER_DRY, WATER_DARK = 0.02, 0.15
FORMATS = {1: 0, OCEAN: 2, 5: 0, LAVA: 1, 81: 0, 181: 0}

errors = []


def err(message):
    errors.append(message)


def read(*parts):
    with open(os.path.join(*parts), "rb") as f:
        return f.read()


def unpack(fmt, data, at):
    return struct.unpack_from("<" + fmt, data, at)


def magic(data, at):
    return data[at:at + 4][::-1].decode("latin1")


def chunks(data, name):
    """Top-level chunks as {magic: (offset of payload, size)}, first of each."""
    found, at = {}, 0
    while at + 8 <= len(data):
        size = unpack("I", data, at + 4)[0]
        found.setdefault(magic(data, at), (at + 8, size))
        at += 8 + size
    if at != len(data):
        err(f"{name}: chunks end at {at}, file ends at {len(data)}")
    return found


def strings(data, span):
    return [s.decode("latin1") for s in data[span[0]:sum(span)].split(b"\0") if s]


def check_wdt(root, name):
    data = read(root, "World", "Maps", name, name + ".wdt")
    c = chunks(data, "WDT")
    for need, size in (("MVER", 4), ("MPHD", 32), ("MAIN", 64 * 64 * 8)):
        if c.get(need, (0, -1))[1] != size:
            err(f"WDT: {need} missing or not {size} bytes")
    if unpack("I", data, c["MVER"][0])[0] != 18:
        err("WDT: version is not 18")
    flags = unpack("I", data, c["MPHD"][0])[0]
    tiles = [(i % 64, i // 64) for i in range(4096)
             if unpack("I", data, c["MAIN"][0] + i * 8)[0] & 1]
    print(f"WDT: chunks {list(c)}, flags {flags:#x}, {len(tiles)} tile(s)")
    return flags, tiles


def check_wdl(root, name, tiles):
    """Returns the 17x17 corner heights of each tile, from the distant terrain."""
    d = read(root, "World", "Maps", name, name + ".wdl")
    c = chunks(d, "WDL")
    corners = {}
    for i in range(4096):
        at = unpack("I", d, c["MAOF"][0] + 4 * i)[0]
        if not at:
            continue
        if magic(d, at) != "MARE" or unpack("I", d, at + 4)[0] != 1090:
            err(f"WDL: offset {i} does not point at a height chunk")
            continue
        corners[i % 64, i // 64] = unpack("289h", d, at + 8)
    print(f"WDL: chunks {list(c)}, {len(corners)} tile(s)")
    if set(corners) != set(tiles):
        err("WDL: lists different tiles than the WDT")
    return corners


def check_dbc(root, name):
    path = os.path.join(root, "DBFilesClient", "Map.dbc")
    if not os.path.exists(path):
        print("Map.dbc: not in this folder, skipped")
        return
    d = read(path)
    rows, cols, size, strsize = unpack("4I", d, 4)
    start = 20 + rows * size
    if d[:4] != b"WDBC" or (cols, size) != (66, 264) or len(d) != start + strsize:
        return err("Map.dbc: header doesn't match the file")

    def text(at):
        return d[start + at:d.index(b"\0", start + at)].decode("utf8")

    maps = [unpack("66I", d, 20 + i * size) for i in range(rows)]
    if len({m[0] for m in maps}) != rows:
        err("Map.dbc: duplicate map ids")
    ours = [m for m in maps if text(m[1]) == name]
    if len(ours) != 1:
        return err(f"Map.dbc: {len(ours)} rows for {name}")
    m = ours[0]
    print(f"Map.dbc: {rows} rows, id {m[0]} = {text(m[1])!r} shown as {text(m[5])!r}, "
          f"type {m[2]}, loading screen {m[57]}")
    check_light(root, m[0])


def check_light(root, map_id):
    path = os.path.join(root, "DBFilesClient", "Light.dbc")
    if not os.path.exists(path):
        print("Light.dbc: not in this folder, skipped")
        return
    d = read(path)
    rows, cols, size, strsize = unpack("4I", d, 4)
    if d[:4] != b"WDBC" or (cols, size) != (15, 60) or len(d) != 20 + rows * size + strsize:
        return err("Light.dbc: header doesn't match the file")
    lights = [unpack("2I5f8I", d, 20 + i * size) for i in range(rows)]
    if len({r[0] for r in lights}) != rows:
        err("Light.dbc: duplicate light ids")
    wide = [r for r in lights if r[1] == map_id and r[2:5] == (0, 0, 0)]
    if len(wide) != 1:
        return err(f"Light.dbc: {len(wide)} map-wide lights for map {map_id}, expected 1")
    print(f"Light.dbc: {rows} rows, map-wide light {wide[0][0]} uses settings {wide[0][7:12]}")


def check_adt(root, name, tx, ty, big_alpha, corners):
    label = f"{name}_{tx}_{ty}.adt"
    d = read(root, "World", "Maps", name, label)
    c = chunks(d, label)
    mhdr = c["MHDR"][0]
    names = "MCIN MTEX MMDX MMID MWMO MWID MDDF MODF".split()
    ofs_water = unpack("I", d, mhdr + 0x28)[0]
    if bool(ofs_water) != ("MH2O" in c) or ofs_water and magic(d, mhdr + ofs_water) != "MH2O":
        err(f"{label}: MHDR offset for MH2O is wrong")
    for i, n in enumerate(names):
        at = mhdr + unpack("I", d, mhdr + 4 + 4 * i)[0]
        if magic(d, at) != n:
            err(f"{label}: MHDR offset for {n} points at {magic(d, at)!r}")
    textures, models = strings(d, c["MTEX"]), strings(d, c["MMDX"])
    files = strings(d, c["MWMO"])
    if any("/" in s for s in textures + models + files):
        err(f"{label}: forward slash in an asset path")

    doodads = [unpack("II3f3fHH", d, c["MDDF"][0] + i * 36)
               for i in range(c["MDDF"][1] // 36)]
    uids = [p[1] for p in doodads]
    if len(set(uids)) != len(uids):
        err(f"{label}: duplicate doodad unique ids")
    if any(p[0] >= c["MMID"][1] // 4 for p in doodads):
        err(f"{label}: doodad points past the model list")
    buildings = [unpack("II3f3f6f4H", d, c["MODF"][0] + i * 64)
                 for i in range(c["MODF"][1] // 64)]
    check_buildings(d, c, buildings, uids, label)

    grid = [[None] * 129 for _ in range(129)]
    holding, bad_lists = {}, 0
    gap, bad_offsets, bad_normals, listed, layers = 0.0, [], 0, {}, []
    grass, wrong_grass, clear_cells = 0, 0, 0
    for i in range(256):
        p = unpack("I", d, c["MCIN"][0] + 16 * i)[0]
        if magic(d, p) != "MCNK":
            err(f"{label}: MCIN entry {i} does not point at a chunk")
            continue
        b = p + 8
        _, ix, iy, n_layers, n_refs = unpack("5I", d, b)
        oh, on, ol, orf, oa, sa = unpack("6I", d, b + 0x14)
        for n, at in (("MCVT", oh), ("MCNR", on), ("MCLY", ol), ("MCRF", orf), ("MCAL", oa)):
            if magic(d, p + at) != n:
                bad_offsets.append((n, i))
        # The header must place the chunk where the file name says it is.
        north, west, base = unpack("3f", d, b + 0x68)
        want = ((32 - ty) * TILE - iy * CHUNK, (32 - tx) * TILE - ix * CHUNK)
        if max(abs(north - want[0]), abs(west - want[1])) > 0.1:
            err(f"{label}: chunk {ix},{iy} is at {north:.1f},{west:.1f}, not "
                f"{want[0]:.1f},{want[1]:.1f}")
        used, starts, effects = [], [], []
        for k in range(n_layers):
            tex, fl, ofs, effect = unpack("4I", d, p + ol + 8 + 16 * k)
            effects.append(effect)
            if tex >= len(textures):
                err(f"{label}: chunk {ix},{iy} uses texture {tex} of {len(textures)}")
            used.append(tex)
            starts.append(ofs)
            if k and not fl & 0x200:  # uncompressed alpha
                if ofs + (4096 if big_alpha else 2048) > sa - 8:
                    err(f"{label}: chunk {ix},{iy} layer {k} alpha runs out of data")
        if len(set(used)) != n_layers or len(set(starts[1:])) != len(starts[1:]):
            err(f"{label}: chunk {ix},{iy} repeats a texture or an alpha map")
        layers.append(n_layers)
        # Each of 8x8 cells grows the grass of the layer that shows most there.
        cells = unpack("8H", d, b + 0x40)
        cells = [cells[j // 8] >> 2 * (j % 8) & 3 for j in range(64)]
        if max(cells) >= n_layers:
            err(f"{label}: chunk {ix},{iy} takes grass from a layer it doesn't have")
        else:
            # A bit per cell, a byte per row, turns it off.
            off = unpack("8B", d, b + 0x50)
            grass += sum(effects[v] != 0xFFFFFFFF and not off[j // 8] >> j % 8 & 1
                         for j, v in enumerate(cells))
            if not big_alpha:
                maps = [d[p + oa + 8 + s:p + oa + 8 + s + 2048] for s in starts[1:]]
                for cell, layer in enumerate(cells):
                    shares = cell_shares(maps, cell)
                    others = [v for k, v in enumerate(shares) if k != layer]
                    # Blizzard's own files only agree where the lead is clear, a
                    # quarter of the cell.
                    if others and abs(shares[layer] - max(others)) > 16:
                        clear_cells += 1
                        wrong_grass += shares[layer] < max(others)
        for k in range(n_refs):
            ref = unpack("I", d, p + orf + 8 + 4 * k)[0]
            listed.setdefault(ref, []).append((ix, iy))
        n_buildings = unpack("I", d, b + 0x38)[0]
        # One list holds the models and then the buildings.
        bad_lists += unpack("I", d, p + orf + 4)[0] != 4 * (n_refs + n_buildings)
        for k in range(n_refs, n_refs + n_buildings):
            holding.setdefault(unpack("I", d, p + orf + 8 + 4 * k)[0], set()).add((ix, iy))
        hs = unpack("145f", d, p + oh + 8)
        # Compare stored normals (north, west, up) with the actual slope.
        for r in range(1, 8):
            for k in range(1, 8):
                j = r * 17 + k
                # At the rim of a gorge, the slope on either side is right, and
                # so is what lies between them.
                n = [v / 127 for v in unpack("3b", d, p + on + 8 + 3 * j)]
                sides = [[(hs[j + o] - hs[j]) / CELL, (hs[j] - hs[j - o]) / CELL] for o in (17, 1)]
                south, east = ([a, b, (a + b) / 2] for a, b in sides)
                if all((n[0] * ds + n[1] * de + n[2]) / math.sqrt(ds * ds + de * de + 1) < 0.8
                       for ds in south for de in east):
                    bad_normals += 1
        for r in range(9):
            for k in range(9):
                v, y, x = base + hs[r * 17 + k], iy * 8 + r, ix * 8 + k
                if grid[y][x] is not None:
                    gap = max(gap, abs(grid[y][x] - v))
                grid[y][x] = v
    if bad_offsets:
        err(f"{label}: {len(bad_offsets)} bad chunk offsets, first {bad_offsets[:3]}")
    if gap > 0.01:
        err(f"{label}: chunk edges differ by up to {gap:.3f} yd")
    if corners:
        drop = [grid[r * 8][k * 8] - corners[r * 17 + k] for r in range(17) for k in range(17)]
        if min(drop) < -0.01 or max(drop) > 1.01:
            err(f"{label}: distant terrain is off by {min(drop):.1f}..{max(drop):.1f} yd")
    if wrong_grass > 0.005 * clear_cells:
        err(f"{label}: {wrong_grass} of {clear_cells} cells grow the grass of a texture "
            f"that isn't the main one there")
    share = bad_normals / (256 * 49)
    if share > 0.02:
        err(f"{label}: {share:.1%} of normals disagree with the slope")

    offsets, missing = [], 0
    for i, p in enumerate(doodads):
        east, up, south = p[2] - tx * TILE, p[3], p[4] - ty * TILE
        if not (0 <= east < TILE and 0 <= south < TILE):
            continue  # belongs to a neighbour and only overlaps this tile
        if (int(east / CHUNK), int(south / CHUNK)) not in listed.get(i, []):
            missing += 1
        offsets.append(up - grid[round(south / CELL)][round(east / CELL)])
    if missing:
        err(f"{label}: {missing} doodad(s) not listed by the chunk they stand in")

    if bad_lists:
        err(f"{label}: {bad_lists} chunk(s) list more or fewer objects than their header says")
    check_building_lists(buildings, holding, tx, ty, label)

    print(f"{label}: {len(d)} bytes, chunks {list(c)}")
    print(f"  textures {len(textures)}, layers per chunk {min(layers)}-{max(layers)}, "
          f"seam gap {gap:.5f} yd, normals off {share:.2%}")
    print(f"  grass or footstep sound set on {grass / 256 / 64:.0%} of the ground")
    if offsets:
        print(f"  doodads {len(offsets)} on this tile, origin minus ground "
              f"{min(offsets):.1f}..{max(offsets):.1f} yd")
    if buildings:
        print(f"  buildings {len(buildings)}, of {len(files)} kind(s)")
    water = read_water(d, c, label)
    check_water(water, grid, label)
    flat = [v for row in grid for v in row]
    regions = walkable_regions(grid)
    print(f"  height {min(flat):.1f}..{max(flat):.1f} yd, walkable "
          f"{sum(r[0] for r in regions) / 128 ** 2:.1%}, {len(regions)} separate region(s)")
    for n, a, z in regions[:3]:
        print(f"    {n} cells, {a:.0f}-{z:.0f} yd from the north edge")
    # The library writes files in any order, so go by the list of names.
    names = unpack(f"{c['MWID'][1] // 4}I", d, c["MWID"][0])
    paths = [d[c["MWMO"][0] + names[p[0]]:].split(b"\0", 1)[0].decode().lower() for p in buildings
             if p[0] < len(names)]
    copies = [(path, p[15]) for path, p in zip(paths, buildings) if path.startswith(COPIES)]
    return grid, {p[1]: p[2:] for p in doodads}, {p[1]: p[2:] for p in buildings}, copies


def check_buildings(d, c, buildings, models, label):
    """`models` are the unique ids of the tile's models."""
    names = unpack(f"{c['MWID'][1] // 4}I", d, c["MWID"][0])
    first, size = c["MWMO"]
    if any(n >= size or n and d[first + n - 1] for n in names):
        err(f"{label}: a building's name starts in the wrong place")
    uids = [p[1] for p in buildings]
    if len(set(uids)) != len(uids) or set(uids) & set(models):
        err(f"{label}: two buildings, or a building and a model, share a unique id")
    for p in buildings:
        if p[0] >= len(names):
            err(f"{label}: building {p[1]} points past the list of files")
        if any(lo >= hi for lo, hi in zip(p[8:11], p[11:14])):
            err(f"{label}: building {p[1]} has a box without a size")
        if p[17]:
            err(f"{label}: building {p[1]} is scaled, which the client can't do")


# Copies of buildings that the generator writes, with furniture of the map in them.
COPIES = "world\\wmo\\mapgen\\"
# Yards that furniture may be outside the box around its building. Stock buildings
# have some 346 yards away.
FAR = 1000


def check_copies(root, placed):
    """`placed` are the paths of the copies on the map, each with its furniture sets."""
    for path, sets in sorted(placed.items()):
        folders = ["World", *path.split("\\")[1:]]
        try:
            d = read(root, *folders)
            count = unpack("I", d, 24)[0]
            stem = folders[-1][:-len(".wmo")]
            groups = [read(root, *folders[:-1], f"{stem}_{i:03}.wmo") for i in range(count)]
        except OSError as e:
            err(f"{path}: a file is missing: {e.filename}")
            continue
        check_copy(path, d, groups, sets)
    if placed:
        print(f"Copies of buildings: {len(placed)}")


def check_copy(path, d, groups, sets):
    """Whether a building's furniture is all there, and listed by its rooms."""
    c = chunks(d, path)
    head = c["MOHD"][0]
    (first, size), (names, names_size) = c["MODD"], c["MODN"]
    pieces, entries = size // 40, c["MODS"][1] // 32
    whole = unpack("6f", d, head + 36)
    # Some stock buildings count more pieces than they have.
    counted = unpack("II", d, head + 20)
    if counted[0] < pieces or counted[1] != entries:
        err(f"{path}: the header counts other furniture than there is")
    starts = {0} | {i + 1 for i in range(names_size) if d[names + i] == 0}
    if any(unpack("I", d, first + 40 * i)[0] & 0xFFFFFF not in starts for i in range(pieces)):
        err(f"{path}: a piece of furniture has a name that starts in the wrong place")
    rooms = set()
    for number, g in enumerate(groups):
        label = f"{path}, group {number}"
        body = chunks(g, label)["MOGP"]
        flags = unpack("I", g, body[0] + 8)[0]
        parts, at = {}, body[0] + 68
        while at < sum(body):
            size = unpack("I", g, at + 4)[0]
            parts[magic(g, at)] = at + 8, size
            at += 8 + size
        if at != sum(body) or sum(body) > len(g):
            err(f"{label}: its parts don't fill it")
            continue
        start, size = parts.get("MODR", (0, 0))
        listed = unpack(f"{size // 2}H", g, start)
        if bool(flags & 0x800) != bool(listed):
            err(f"{label}: its flags are wrong about furniture")
        if any(i >= pieces for i in listed):
            err(f"{label}: lists furniture that isn't there")
        rooms.update(listed)
    for number in sets:
        if number >= entries:
            err(f"{path}: is placed with a furniture set that isn't there")
            continue
        start, size = unpack("II", d, c["MODS"][0] + 32 * number + 20)
        if start + size > pieces:
            err(f"{path}: a furniture set runs past the end")
            continue
        for i in range(start, start + size):
            x = unpack("3f", d, first + 40 * i + 4)
            turn = unpack("4f", d, first + 40 * i + 16)
            if abs(math.hypot(*turn) - 1) > 0.01:
                err(f"{path}: piece {i} has a rotation that isn't one")
            if i not in rooms:
                err(f"{path}: piece {i} isn't listed by any room")
            if any(not whole[k] - FAR <= x[k] <= whole[k + 3] + FAR for k in range(3)):
                err(f"{path}: piece {i} is far outside the building")


def middle(building):
    """The middle of a building's box, east and south from the world's corner."""
    return (building[8] + building[11]) / 2, (building[10] + building[13]) / 2


def check_building_lists(buildings, holding, tx, ty, label):
    """Chunks must list the buildings in them, and none that are elsewhere.

    The box in the file is upright, but the one that counts is turned with the
    building. Both have the same middle, and the turned one lies in the other.
    """
    if any(i >= len(buildings) for i in holding):
        err(f"{label}: a chunk lists a building that isn't there")
    for i, p in enumerate(buildings):
        listed = holding.get(i, set())
        far = [(ix, iy) for ix, iy in listed
               if not (p[8] - 0.1 <= tx * TILE + (ix + 1) * CHUNK and tx * TILE + ix * CHUNK <= p[11] + 0.1
                       and p[10] - 0.1 <= ty * TILE + (iy + 1) * CHUNK
                       and ty * TILE + iy * CHUNK <= p[13] + 0.1)]
        if far:
            err(f"{label}: chunk {far[0]} lists building {p[1]}, which isn't near it")
        east, south = (v - t * TILE for v, t in zip(middle(p), (tx, ty)))
        if 0 <= east < TILE and 0 <= south < TILE:
            if (int(east / CHUNK), int(south / CHUNK)) not in listed:
                err(f"{label}: building {p[1]} isn't listed by the chunk its middle is in")


def read_water(d, c, label):
    """The water of a tile, by chunk [column, row]."""
    found = {}
    if "MH2O" not in c:
        return found
    start, size = c["MH2O"]

    def data(fmt, at):
        if at + struct.calcsize("<" + fmt) > size:
            raise IndexError("water data runs past its chunk")
        return unpack(fmt, d, start + at)

    for i in range(256):
        first, layers, attributes = data("3I", 12 * i)
        if not layers:
            continue
        kind, form, lo, hi, left, top, w, h, bitmap, vertices = data("HHffBBBBII", first)
        where = f"{label}: water in chunk {i % 16},{i // 16}"
        if FORMATS.get(kind) != form:
            err(f"{where} is of type {kind} with format {form}")
            continue
        if not (w and h and left + w <= 8 and top + h <= 8):
            err(f"{where} covers {w}x{h} squares from {left},{top}")
            continue
        bits = (1 << w * h) - 1
        if bitmap:
            bits = int.from_bytes(bytes(data(f"{(w * h + 7) // 8}B", bitmap)), "little")
        corners = [(top + r, left + k) for r in range(h + 1) for k in range(w + 1)]
        levels, depths = [hi] * len(corners), None
        if vertices and form != 2:
            levels = data(f"{len(corners)}f", vertices)
        if vertices and form != 1:
            depths = data(f"{len(corners)}B", vertices + (4 * len(corners) if form == 0 else 0))
        # Without attributes, all of it is deep sea.
        fish, deep = data("2Q", attributes) if attributes else (2 ** 64 - 1, 2 ** 64 - 1)
        found[i % 16, i // 16] = {
            "kind": kind, "range": (lo, hi), "fish": fish, "deep": deep,
            "wet": {(top + n // w, left + n % w) for n in range(w * h) if bits >> n & 1},
            "levels": dict(zip(corners, levels)),
            "depths": dict(zip(corners, depths)) if depths else {}}
    return found


def around(row, col):
    return [(row, col), (row, col + 1), (row + 1, col), (row + 1, col + 1)]


def check_water(water, grid, label):
    """Water must cover the ground below its surface and nothing else, join up
    from chunk to chunk, and store the right depths."""
    squares = dry = steps = shades = dark = fishing = 0
    kinds, joined = {}, {}
    for (ix, iy), w in water.items():
        kinds[w["kind"]] = kinds.get(w["kind"], 0) + len(w["wet"])
        lo, hi = w["range"]
        if w["kind"] == OCEAN and (lo, hi) != (0, 0):
            err(f"{label}: the ocean in chunk {ix},{iy} is at {lo:.1f}..{hi:.1f} yd, not 0")
        for r, k in w["wet"]:
            squares += 1
            ground = [grid[iy * 8 + a][ix * 8 + b] for a, b in around(r, k)]
            level = [w["levels"][p] for p in around(r, k)]
            if min(level) < lo - 0.5 or max(level) > hi + 0.5:
                steps += 1
            depth = [a - b for a, b in zip(level, ground)]
            # Half a yard, because the middle of the square can be lower.
            dry += max(depth) < -0.5
            for p, at, under in zip(around(r, k), level, depth):
                joined.setdefault((w["kind"], iy * 8 + p[0], ix * 8 + p[1]), set()).add(round(at, 1))
                if w["depths"]:
                    shades += 1
                    want = under * (1.722 if w["kind"] == OCEAN else 8.971)
                    dark += abs(w["depths"][p] - min(255, max(0, want))) > 5
            if w["kind"] == 5 and (min(depth) >= 1.1 or min(depth) < 0.9):
                fishing += (w["fish"] >> r * 8 + k & 1) != (min(depth) >= 1)
    breaks = sum(max(v) - min(v) > 0.2 for v in joined.values())
    for count, total, share, what in (
            (dry, squares, WATER_DRY, "squares lie on ground higher than their surface"),
            (steps, squares, 0.02, "squares are outside the height range of their chunk"),
            (dark, shades, WATER_DARK, "corners have the wrong depth"),
            (fishing, squares, 0.02, "squares are wrong about fishing"),
            (breaks, len(joined), 0.01, "corners have a gap in the surface")):
        if count > share * total:
            err(f"{label}: {count} of {total} water {what}")
    if squares:
        deep = sum(w["deep"] != 0 for w in water.values() if w["kind"] == OCEAN)
        print(f"  water in {len(water)} chunks, squares by type {kinds}, "
              f"{deep} chunk(s) of deep sea")
    return {"squares": squares, "dry": dry, "steps": steps, "shades": shades, "dark": dark,
            "fishing": fishing, "breaks": breaks, "joined": len(joined)}


def cell_shares(maps, cell):
    """How much of each layer shows in one of a chunk's 8x8 cells, in texels.

    `maps` are the 4-bit alpha maps of the layers above the base.
    """
    shares = [0.0] * (len(maps) + 1)
    if not maps:
        return [64.0]
    row, col = cell // 8 * 8, cell % 8 * 8
    for r in range(row, row + 8):
        for c in range(col, col + 8):
            left = 1.0
            for k in range(len(maps), 0, -1):
                cover = left * (maps[k - 1][(r * 64 + c) // 2] >> 4 * (c % 2) & 15) / 15
                shares[k] += cover
                left -= cover
            shares[0] += left
    return shares


def check_neighbours(tiles):
    """Tiles that touch must meet at the same height and agree on shared objects."""
    pairs = 0
    for (x, y), (grid, doodads, buildings, _) in tiles.items():
        for other, mine, theirs in (
                ((x + 1, y), [row[128] for row in grid], lambda g: [row[0] for row in g]),
                ((x, y + 1), grid[128], lambda g: g[0])):
            if other not in tiles:
                continue
            pairs += 1
            other_grid, other_doodads, other_buildings, _ = tiles[other]
            gap = max(abs(a - b) for a, b in zip(mine, theirs(other_grid)))
            if gap > 0.01:
                err(f"tiles {x},{y} and {other[0]},{other[1]} differ by {gap:.3f} yd at their edge")
            for uid in doodads.keys() & other_doodads.keys():
                if doodads[uid] != other_doodads[uid]:
                    err(f"doodad {uid} differs between tiles {x},{y} and {other[0]},{other[1]}")
            for uid in buildings.keys() & other_buildings.keys():
                if buildings[uid] != other_buildings[uid]:
                    err(f"building {uid} differs between tiles {x},{y} and {other[0]},{other[1]}")
        for uid, p in buildings.items():
            home = tuple(int(v / TILE) for v in middle((0, 0) + p))
            if home in tiles and uid not in tiles[home][2]:
                err(f"building {uid} on tile {x},{y} is missing from {home[0]},{home[1]}, "
                    f"where its middle is")
    if pairs:
        print(f"Neighbouring tiles: {pairs} pair(s) compared")


def walkable_regions(g):
    ok = [[math.hypot(g[y + 1][x] - g[y][x], g[y][x + 1] - g[y][x]) / CELL < WALKABLE
           for x in range(128)] for y in range(128)]
    regions = []
    for y0 in range(128):
        for x0 in range(128):
            if not ok[y0][x0]:
                continue
            ok[y0][x0] = False
            stack, rows = [(y0, x0)], []
            while stack:
                y, x = stack.pop()
                rows.append(y)
                for v, u in ((y + 1, x), (y - 1, x), (y, x + 1), (y, x - 1)):
                    if 0 <= v < 128 and 0 <= u < 128 and ok[v][u]:
                        ok[v][u] = False
                        stack.append((v, u))
            regions.append((len(rows), min(rows) * CELL, max(rows) * CELL))
    return sorted(regions, reverse=True)


def check_map(root, name):
    check_dbc(root, name)
    flags, tiles = check_wdt(root, name)
    corners = check_wdl(root, name, tiles)
    here = [t for t in tiles
            if os.path.exists(os.path.join(root, "World", "Maps", name, "%s_%d_%d.adt" % (name, *t)))]
    if len(here) != len(tiles):
        print(f"{len(tiles) - len(here)} listed tile(s) have no file in this folder")
    if not here:
        err("no tile listed in the WDT has a file here")
    jobs = [(root, name, tx, ty, flags & 4, corners.get((tx, ty))) for tx, ty in here]
    with Pool(min(8, len(jobs) or 1)) as pool:
        results = pool.map(check_tile, jobs, chunksize=1)
    for text, found, _ in results:
        print(text, end="")
        errors.extend(found)
    check_neighbours({t: r[2] for t, r in zip(here, results) if r[2]})
    copies = {}
    for _, _, tile in results:
        for path, number in tile[3] if tile else []:
            copies.setdefault(path, set()).add(number)
    check_copies(root, copies)


def check_tile(job):
    """Checks one tile in a process of its own. Returns what it printed, the
    errors, and what `check_neighbours` needs, or None if the file is damaged."""
    errors.clear()
    text, tile = io.StringIO(), None
    with contextlib.redirect_stdout(text):
        try:
            tile = check_adt(*job)
        except (struct.error, KeyError, IndexError) as e:
            damaged(e)
    return text.getvalue(), list(errors), tile


def damaged(e):
    err(f"a file is cut short or badly damaged: {type(e).__name__}: {e}")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    root, name = sys.argv[1:]
    try:
        check_map(root, name)
    except (struct.error, KeyError, IndexError) as e:
        damaged(e)
    for e in errors[:20]:
        print("ERROR", e)
    print("FAILED" if errors else "OK")
    sys.exit(bool(errors))


if __name__ == "__main__":
    main()
