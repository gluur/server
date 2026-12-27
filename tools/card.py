#!/usr/bin/env python3
"""A card with two systems in a file, and what the boot loader does with it, for tools/test-systems.sh.

This is written from the description of the mark only, and shares nothing with the server. So a mistake in one of them shows.
"""
import struct
import sys
import uuid
import zlib

SECTOR = 512
MARKS = (0x18000, 0x18400)
SECTORS = 1 << 21
PARTS = {
    1: (0x800, 0x10000), 2: (0x18800, 0x80000), 5: (0x99000, 0x8000), 6: (0xA1000, 0x8000),
    7: (0xA9000, 0x80000), 8: (0x12A000, 0x20000), 9: (0x14A800, 0x8000),
}
KERNEL = {"a": 5, "b": 6}
SYSTEM = {"a": 2, "b": 7}


def table(f, parts):
    entries = bytearray(128 * 128)
    linux = uuid.UUID("0FC63DAF-8483-4772-8E79-3D69D8477DE4").bytes_le
    for n, (start, size) in parts.items():
        own = uuid.UUID(int=n).bytes_le
        entries[(n - 1) * 128:n * 128] = linux + own + struct.pack("<QQQ", start, start + size - 1, 0) + bytes(72)

    def head(here, other, at):
        h = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, here, other, 34, SECTORS - 34,
                        uuid.UUID(int=99).bytes_le, at, 128, 128, zlib.crc32(entries))
        return h[:16] + struct.pack("<I", zlib.crc32(h)) + h[20:]

    last = SECTORS - 1
    f.seek(0)
    f.write(bytes(446) + struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, last) + bytes(48) + b"\x55\xaa")
    for here, other, at in ((1, last, 2), (last, 1, last - 32)):
        f.seek(here * SECTOR)
        f.write(head(here, other, at))
        f.seek(at * SECTOR)
        f.write(entries)


def read_mark(f, sector):
    f.seek(sector * SECTOR)
    data = f.read(SECTOR)
    if struct.unpack("<I", data[:4])[0] != zlib.crc32(data[4:]):
        return None
    v = dict(x.split("=", 1) for x in data[4:].decode().split("\0") if x)
    n = int(v["gluur_n"], 16)
    if v["gluur_mark"] != "1" or n < 1 or v["gluur_keep"] not in ("a", "b"):
        return None
    return n, v["gluur_keep"], v.get("gluur_once") == "yes"


def write_mark(f, sector, n, keep, once):
    text = f"gluur_mark=1\0gluur_n={n:#x}\0gluur_keep={keep}\0gluur_once={'yes' if once else 'no'}\0".encode()
    data = text.ljust(SECTOR - 4, b"\0")
    f.seek(sector * SECTOR)
    f.write(struct.pack("<I", zlib.crc32(data)) + data)


def counts(f):
    both = [read_mark(f, s) for s in MARKS]
    if not any(both):
        return None, None
    place = 1 if (both[1] or (0,))[0] > (both[0] or (0,))[0] else 0
    return place, both[place]


def loads(f, slot):
    f.seek(PARTS[KERNEL[slot]][0] * SECTOR)
    return any(f.read(64))


def start(f):
    place, mark = counts(f)
    n, keep, once = mark or (0, "a", False)
    other = "b" if keep == "a" else "a"
    if once:
        write_mark(f, MARKS[1 - place], n + 1, keep, False)
        if loads(f, other):
            return other, "trial"
    if loads(f, keep):
        return keep, "kept"
    return other, "other"


what, card, *rest = sys.argv[1:]
with open(card, "w+b" if what == "make" else "r+b") as f:
    if what == "make":
        f.truncate(SECTORS * SECTOR)
        table(f, PARTS)
        write_mark(f, MARKS[0], 1, "a", False)
    elif what == "start":
        print("gluur.system=%s gluur.start=%s" % start(f))
    elif what == "mark":
        n, keep, once = counts(f)[1]
        print(f"{n} {keep}{' once' if once else ''}")
    elif what == "put":
        number, file = rest
        f.seek(PARTS[int(number)][0] * SECTOR)
        f.write(open(file, "rb").read())
    elif what == "get":
        number, size, file = rest
        f.seek(PARTS[int(number)][0] * SECTOR)
        open(file, "wb").write(f.read(int(size)))
    elif what == "older-layout":
        table(f, {**PARTS, 6: (0xA1000, 0x4000)})
    else:
        sys.exit("see the script")
