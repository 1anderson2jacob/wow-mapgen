#!/usr/bin/env python3
"""Plants faults in a built map and makes sure that check.py finds each one.

usage: test_check.py <build folder of MapgenTest>

Works on copies in a temporary folder. Exits with 1 if a fault is missed.
"""
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

CHECK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check.py")
NAME = "MapgenTest"
FOLDER = f"World/Maps/{NAME}/{NAME}"
ADT, WDT, WDL = FOLDER + "_31_33.adt", FOLDER + ".wdt", FOLDER + ".wdl"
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


FAULTS = [
    (ADT, [height_seam, normals_byte_order, objects_not_listed, bad_offset, missing_texture,
           forward_slash, chunk_position, grass_of_wrong_layer, grass_of_missing_layer, cut_short]),
    (WDT, [tile_swapped, big_alpha]),
    (WDL, [distant_height, distant_tile_swapped]),
    (DBC, [duplicate_map_id]),
]


def try_fault(source, file, fault):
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
        r = subprocess.run([sys.executable, CHECK, work, NAME], capture_output=True, text=True)
    found = [line for line in r.stdout.splitlines() if line.startswith("ERROR")]
    # Crashing is not the same as finding something.
    return r.returncode == 1 and bool(found), (found or [r.stderr[-200:]])[0]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    source = sys.argv[1]
    if try_fault(source, ADT, None)[0]:
        sys.exit("the map has errors before any fault is planted")
    jobs = [(source, file, fault) for file, faults in FAULTS for fault in faults]
    with ThreadPoolExecutor(6) as pool:
        results = list(pool.map(lambda job: try_fault(*job), jobs))
    for (_, _, fault), (caught, message) in zip(jobs, results):
        print("caught" if caught else "MISSED", fault.__name__, "|", message[:110])
    sys.exit(not all(caught for caught, _ in results))


if __name__ == "__main__":
    main()
