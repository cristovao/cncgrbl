#!/usr/bin/env python3
"""Gera um PNG simples (fundo escuro, marca laranja) para o AppImage."""

import struct
import sys
import zlib


def chunk(tag: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(tag + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)


def color(x: int, y: int, size: int) -> bytes:
    cx = cy = (size - 1) / 2
    dx = x - cx
    dy = y - cy
    radius = size * 0.28
    if dx * dx + dy * dy <= radius * radius:
        return bytes((217, 119, 6))
    return bytes((30, 30, 30))


def main() -> None:
    size = 256
    out = sys.argv[1]
    rows = bytearray()
    for y in range(size):
        rows.append(0)
        for x in range(size):
            rows += color(x, y, size)
    ihdr = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", ihdr)
    png += chunk(b"IDAT", zlib.compress(bytes(rows), 9))
    png += chunk(b"IEND", b"")
    with open(out, "wb") as fh:
        fh.write(png)


if __name__ == "__main__":
    main()
