#!/usr/bin/env python3
"""Plants faults in a built map and makes sure that check.py finds each one.

usage: test_check.py <build folder>

The map needs a tile 31,33, such as MapgenTest and the one test_server.py keeps.
Water faults are only planted if that tile has both a river or lake and a sea,
and building faults if it has a building that reaches into another tile.
Works on copies in a temporary folder. Exits with 1 if a fault is missed.
"""
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import check

CHECK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check.py")
ADT, WDT, WDL = "_31_33.adt", ".wdt", ".wdl"
DBC = "DBFilesClient/Map.dbc"
# Offsets into a chunk's header.
LAYERS, REFS, OFS_HEIGHTS, OFS_NORMALS, OFS_LAYERS, GRASS, POSITION = (
    0x0C, 0x10, 0x14, 0x18, 0x1C, 0x40, 0x68)


def get(d, at, fmt="I"):
    return struct.unpack_from("<" + fmt, d, at)[0]


def put(d, at, value, fmt="I"):
    struct.pack_into("<" + fmt, d, at, value)


def header(d, i):
    """Where the header of an ADT's chunk `i` starts."""
    return get(d, d.index(b"NICM") + 8 + 16 * i) + 8


def part(d, i, offset):
    """Where the data of one of a chunk's parts starts."""
    return header(d, i) + get(d, header(d, i) + offset)


def swap(d, a, b, size):
    d[a:a + size], d[b:b + size] = d[b:b + size], d[a:a + size]


def height_seam(d):
    at = part(d, 100, OFS_HEIGHTS)
    put(d, at, get(d, at, "f") + 5, "f")


def normals_byte_order(d):
    for i in range(256):
        at = part(d, i, OFS_NORMALS)
        for k in range(at, at + 3 * 145, 3):
            swap(d, k + 1, k + 2, 1)


def objects_not_listed(d):
    for i in range(256):
        put(d, header(d, i) + REFS, 0)


def bad_offset(d):
    put(d, header(d, 5) + OFS_NORMALS, 0)


def missing_texture(d):
    put(d, part(d, 9, OFS_LAYERS), 7)


def forward_slash(d):
    d[d.index(b"tileset\\") + 7] = ord("/")


def chunk_position(d):
    swap(d, header(d, 3) + POSITION, header(d, 3) + POSITION + 4, 4)


def grass_of_wrong_layer(d):
    for i in range(256):
        if get(d, header(d, i) + LAYERS) == 2:
            for at in range(header(d, i) + GRASS, header(d, i) + GRASS + 16):
                d[at] ^= 0x55


def grass_of_missing_layer(d):
    d[header(d, 20) + GRASS] = 0xFF


def cut_short(d):
    del d[-100:]


def tile_swapped(d):
    first = 12 + 40 + 8
    swap(d, first + 8 * (33 * 64 + 31), first + 8 * (31 * 64 + 33), 8)


def big_alpha(d):
    d[20] = 4


def distant_height(d):
    at = d.index(b"ERAM") + 8 + 2 * 40
    put(d, at, get(d, at, "h") + 9, "h")


def distant_tile_swapped(d):
    first = d.index(b"FOAM") + 8
    swap(d, first + 4 * (33 * 64 + 31), first + 4 * (31 * 64 + 33), 4)


def duplicate_map_id(d):
    put(d, 20 + 135 * 264, 0)


def waters(d, kind):
    """Where each chunk's water of one type is described, and where all offsets
    start."""
    start = d.index(b"O2HM") + 8
    chunks = [start + get(d, start + 12 * i) for i in range(256) if get(d, start + 12 * i + 4)]
    return [at for at in chunks if get(d, at, "H") == kind], start


def water_corners(d):
    """Where the heights of each river or lake start, and how many there are."""
    found, start = waters(d, 5)
    return [(start + get(d, at + 20), (d[at + 14] + 1) * (d[at + 15] + 1)) for at in found]


def water_format(d):
    put(d, waters(d, 5)[0][0] + 2, 2, "H")


def water_past_chunk(d):
    d[waters(d, 5)[0][0] + 12] = 8


def water_on_dry_land(d):
    found, start = waters(d, 5)
    for at in found:
        for field in (4, 8):
            put(d, at + field, get(d, at + field, "f") - 9, "f")
    for at, count in water_corners(d):
        for k in range(at, at + 4 * count, 4):
            put(d, k, get(d, k, "f") - 9, "f")


def water_gap(d):
    """Lifts every other chunk's water by a yard."""
    for at in waters(d, 5)[0][::2]:
        for field in (4, 8):
            put(d, at + field, get(d, at + field, "f") + 1, "f")
    for at, count in water_corners(d)[::2]:
        for k in range(at, at + 4 * count, 4):
            put(d, k, get(d, k, "f") + 1, "f")


def water_depth(d):
    for at, count in water_corners(d):
        for k in range(at + 4 * count, at + 5 * count):
            d[k] ^= 0xFF


def ocean_not_at_zero(d):
    for field in (4, 8):
        put(d, waters(d, 2)[0][0] + field, 3, "f")


def fishing_on_land(d):
    start = d.index(b"O2HM") + 8
    for i in range(256):
        if get(d, start + 12 * i + 4):
            put(d, start + get(d, start + 12 * i + 8), 2 ** 64 - 1, "Q")


def water_not_found(d):
    put(d, d.index(b"RDHM") + 8 + 0x28, 0)


def buildings(d):
    """Where each building of the tile is described."""
    first = d.index(b"FDOM")
    return range(first + 8, first + 8 + get(d, first + 4), 64)


def building_lists(d):
    """Where each chunk's count of buildings and list of them are, for the
    chunks that have any."""
    found = []
    for i in range(256):
        head = header(d, i)
        if get(d, head + 0x38):
            found.append((head + 0x38, part(d, i, 0x20) + 4 * get(d, head + REFS)))
    return found


def buildings_not_listed(d):
    """Keeps the size of the lists right, so only the buildings are missing."""
    for count, _ in building_lists(d):
        head = count - 0x38
        size = head - 8 + get(d, head + 0x20) + 4
        put(d, size, get(d, size) - 4 * get(d, count))
        put(d, count, 0)


def building_count(d):
    put(d, building_lists(d)[0][0], 0)


def building_not_there(d):
    put(d, building_lists(d)[0][1], 999)


def building_elsewhere(d):
    """Moves a box, but not what lists it."""
    for at in list(buildings(d))[:1]:
        for field in (32, 44):
            put(d, at + field, get(d, at + field, "f") + 200, "f")


def building_scaled(d):
    put(d, buildings(d)[0] + 62, 1024, "H")


def building_box(d):
    swap(d, buildings(d)[0] + 32, buildings(d)[0] + 44, 12)


def building_file(d):
    put(d, buildings(d)[0], 99)


def building_name(d):
    put(d, d.index(b"DIWM") + 8, 3)


def building_id(d):
    """Gives a building the id of a model."""
    put(d, buildings(d)[0] + 4, get(d, d.index(b"FDDM") + 8 + 4))


def building_differs(d):
    """Turns the ones that reach into another tile, on this one alone."""
    for at in buildings(d):
        put(d, at + 24, get(d, at + 24, "f") + 10, "f")


BUILDING_FAULTS = [buildings_not_listed, building_count, building_not_there, building_elsewhere,
                   building_scaled, building_box, building_file, building_name, building_id,
                   building_differs]
WATER_FAULTS = [water_format, water_past_chunk, water_on_dry_land, water_gap, water_depth,
                ocean_not_at_zero, fishing_on_land, water_not_found]


def group(d, name):
    """Where one part of a building's group starts."""
    return d.index(name[::-1]) + 8


def piece_not_listed(d):
    at = group(d, b"MODR")
    put(d, at + get(d, at - 4) - 2, 0, "H")


def piece_not_there(d):
    put(d, group(d, b"MODR"), 9999, "H")


def group_flags(d):
    d[group(d, b"MOGP") + 9] ^= 8


def group_cut_short(d):
    del d[-100:]


def furniture_count(d):
    put(d, group(d, b"MOHD") + 20, 1)


def furniture_name(d):
    put(d, group(d, b"MODD") + 40, 1)


def furniture_far_away(d):
    at = group(d, b"MODD")
    put(d, at + get(d, at - 4) - 40 + 4, 5000, "f")


def furniture_turn(d):
    at = group(d, b"MODD")
    put(d, at + get(d, at - 4) - 40 + 16, 5, "f")


def furniture_set(d):
    at = group(d, b"MODS")
    put(d, at + get(d, at - 4) - 32 + 24, 9999)


ROOT_FAULTS = [furniture_count, furniture_name, furniture_far_away, furniture_turn, furniture_set]
GROUP_FAULTS = [piece_not_listed, piece_not_there, group_flags, group_cut_short]
FAULTS = [
    (ADT, [height_seam, normals_byte_order, objects_not_listed, bad_offset, missing_texture,
           forward_slash, chunk_position, grass_of_wrong_layer, grass_of_missing_layer, cut_short]),
    (WDT, [tile_swapped, big_alpha]),
    (WDL, [distant_height, distant_tile_swapped]),
    (DBC, [duplicate_map_id]),
]


def try_fault(source, name, file, fault):
    if not file.startswith(("DB", "World/")):
        file = f"World/Maps/{name}/{name}{file}"
    with tempfile.TemporaryDirectory() as folder:
        work = os.path.join(folder, "map")
        shutil.copytree(source, work)
        path = os.path.join(work, file)
        if fault:
            with open(path, "rb") as f:
                data = bytearray(f.read())
            fault(data)
            with open(path, "wb") as f:
                f.write(data)
        r = subprocess.run([sys.executable, CHECK, work, name], capture_output=True, text=True)
    found = [line for line in r.stdout.splitlines() if line.startswith("ERROR")]
    # Crashing is not the same as finding something.
    return r.returncode == 1 and bool(found), (found or [r.stderr[-200:]])[0]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    source = sys.argv[1]
    name = os.listdir(os.path.join(source, "World", "Maps"))[0]
    if try_fault(source, name, ADT, None)[0]:
        sys.exit("the map has errors before any fault is planted")
    d = check.read(source, "World", "Maps", name, name + ADT)
    kinds = {w["kind"] for w in check.read_water(d, check.chunks(d, ADT), ADT).values()}
    faults = FAULTS + [(ADT, WATER_FAULTS)] * ({2, 5} <= kinds)
    if len(faults) == len(FAULTS):
        print("no river or lake and sea on this tile, so no water faults are planted")
    boxes = [struct.unpack_from("<6f", d, at + 32) for at in buildings(d)]
    if any(int(b[k] / check.TILE) != int(b[k + 3] / check.TILE) for b in boxes for k in (0, 2)):
        faults.append((ADT, BUILDING_FAULTS))
    else:
        print("no building reaches into the next tile, so no building faults are planted")
    folder = os.path.join(source, "World", "wmo", "mapgen")
    copies = sorted(f for f in os.listdir(folder)) if os.path.isdir(folder) else []
    # The group with the new pieces is the only one that a copy changes, so the
    # last piece is in the one that lists the most.
    if copies:
        root = next(f for f in copies if f[-8] != "_")
        lists = {}
        for f in copies:
            if f.startswith(root[:-4] + "_"):
                with open(os.path.join(folder, f), "rb") as file:
                    g = file.read()
                if b"RDOM" in g:
                    at = group(g, b"MODR")
                    lists[f] = max(struct.unpack_from(f"<{get(g, at - 4) // 2}H", g, at))
        faults.append(("World/wmo/mapgen/" + root, ROOT_FAULTS))
        faults.append(("World/wmo/mapgen/" + max(lists, key=lists.get), GROUP_FAULTS))
    else:
        print("no copy of a building, so no furniture faults are planted")
    jobs = [(source, name, file, fault) for file, some in faults for fault in some]
    with ThreadPoolExecutor(6) as pool:
        results = list(pool.map(lambda job: try_fault(*job), jobs))
    for (*_, fault), (caught, message) in zip(jobs, results):
        print("caught" if caught else "MISSED", fault.__name__, "|", message[:110])
    sys.exit(not all(caught for caught, _ in results))


if __name__ == "__main__":
    main()
