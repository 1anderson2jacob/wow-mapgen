#!/usr/bin/env python3
"""Checks that a patch archive holds exactly the loose files beside it.

usage: check_mpq.py <archive> <folder with the loose files>

Reads the MPQ format directly, sharing no code with the generator. Also prints
the header and file flags, for comparison with a stock archive. Only handles
stored and zlib data. Exits with 1 if anything is wrong.
"""
import os
import struct
import sys
import zlib

M32 = 0xFFFFFFFF
COMPRESSED, ENCRYPTED, SINGLE_UNIT, EXISTS = 0x200, 0x10000, 0x1000000, 0x80000000


def crypt_table():
    table, seed = [0] * 0x500, 0x100001
    for i in range(256):
        for j in range(5):
            seed = (seed * 125 + 3) % 0x2AAAAB
            high = (seed & 0xFFFF) << 16
            seed = (seed * 125 + 3) % 0x2AAAAB
            table[i + j * 256] = high | seed & 0xFFFF
    return table


TABLE = crypt_table()


def name_hash(name, kind):
    a, b = 0x7FED7FED, 0xEEEEEEEE
    for c in name.upper().encode():
        a = TABLE[(kind << 8) + c] ^ (a + b & M32)
        b = c + a + b + (b << 5) + 3 & M32
    return a


def decrypt(data, key):
    b, out = 0xEEEEEEEE, []
    for v in struct.unpack("<%dI" % (len(data) // 4), data):
        b = b + TABLE[0x400 + (key & 0xFF)] & M32
        v ^= key + b & M32
        key = (~key << 21 & M32) + 0x11111111 & M32 | key >> 11
        b = v + b + (b << 5) + 3 & M32
        out.append(v)
    return out


class Archive:
    def __init__(self, path):
        self.f = open(path, "rb")
        head = struct.unpack("<4sIIHH4I", self.f.read(32))
        assert head[0] == b"MPQ\x1a", "no MPQ header"
        _, header, self.size, version, shift, hpos, bpos, hashes, blocks = head
        self.sector = 512 << shift
        print(f"header {header} bytes, format {version}, sectors of {self.sector}, "
              f"{hashes} hash slots, {blocks} files")
        self.f.seek(hpos)
        h = decrypt(self.f.read(hashes * 16), name_hash("(hash table)", 3))
        self.hashes = [h[i:i + 4] for i in range(0, len(h), 4)]
        self.f.seek(bpos)
        b = decrypt(self.f.read(blocks * 16), name_hash("(block table)", 3))
        self.blocks = [b[i:i + 4] for i in range(0, len(b), 4)]

    def find(self, name):
        """Probes like the client does: from the hashed slot to the first empty one."""
        n = len(self.hashes)
        start, a, b = name_hash(name, 0) % n, name_hash(name, 1), name_hash(name, 2)
        for i in range(n):
            slot = self.hashes[(start + i) % n]
            if slot[3] == M32:
                return None
            if slot[:2] == [a, b] and slot[3] != M32 - 1:
                return self.blocks[slot[3]]
        return None

    def read(self, block):
        pos, packed, size, flags = block
        assert flags & EXISTS and not flags & ENCRYPTED, f"unsupported flags {flags:#x}"
        self.f.seek(pos)
        raw = self.f.read(packed)
        if not flags & COMPRESSED:
            return raw
        if flags & SINGLE_UNIT:
            return self.unpack(raw, size)
        count = (size + self.sector - 1) // self.sector
        at = struct.unpack_from("<%dI" % (count + 1), raw)
        return b"".join(
            self.unpack(raw[at[i]:at[i + 1]], min(self.sector, size - i * self.sector))
            for i in range(count))

    @staticmethod
    def unpack(data, size):
        if len(data) == size:
            return data
        assert data[0] == 2, f"compression {data[0]:#x} is not zlib"
        return zlib.decompress(data[1:])


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    path, root = sys.argv[1:]
    archive, errors, names = Archive(path), [], []
    for folder, _, files in os.walk(root):
        for f in files:
            full = os.path.join(folder, f)
            if not f.lower().endswith(".mpq"):
                names.append((os.path.relpath(full, root).replace("/", "\\"), full))
    for name, full in sorted(names):
        block = archive.find(name)
        if not block:
            errors.append(f"{name} is not in the archive")
            continue
        with open(full, "rb") as f:
            same = archive.read(block) == f.read()
        print(f"  {name}: {block[1]} of {block[2]} bytes, flags {block[3]:#x}, "
              f"{'same' if same else 'DIFFERENT'}")
        if not same:
            errors.append(f"{name} differs from the loose file")
    listfile = archive.find("(listfile)")
    if listfile:
        listed = archive.read(listfile).decode().split()
        for name, _ in names:
            if name not in listed:
                errors.append(f"{name} is not in the listfile")
    if archive.size != os.path.getsize(path):
        errors.append("the header's archive size is wrong")
    for e in errors:
        print("ERROR", e)
    print("FAILED" if errors else "OK")
    sys.exit(bool(errors))


if __name__ == "__main__":
    main()
