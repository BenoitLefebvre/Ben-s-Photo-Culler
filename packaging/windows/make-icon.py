#!/usr/bin/env python3
"""Makes crates/culler-app/assets/icon.ico from icon.svg, for the program on Windows.

Run it from the root of the repository when the icon has changed; the result is
kept in the repository, so that a build needs neither this nor rsvg-convert.
Small sizes are plain pictures with a mask, as every part of Windows reads them;
the largest is a PNG.
"""
import struct
import subprocess
import zlib

SMALL = "packaging/icon-small.svg"
LARGE = "icon.svg"
SIZES = [(16, SMALL), (20, SMALL), (24, SMALL), (32, LARGE), (40, LARGE), (48, LARGE), (64, LARGE), (256, LARGE)]


def png(source, size):
    made = subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), source],
        check=True, capture_output=True,
    )
    return made.stdout


def pixels(data):
    """The rows of an RGBA PNG with 8 bits, top first."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    at, packed, width, height = 8, b"", 0, 0
    while at < len(data):
        length, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + length]
        if kind == b"IHDR":
            width, height, depth, color = struct.unpack(">IIBB", body[:10])
            assert (depth, color) == (8, 6), "not RGBA with 8 bits"
        elif kind == b"IDAT":
            packed += body
        at += 12 + length
    raw = zlib.decompress(packed)
    stride = width * 4
    rows, before = [], bytes(stride)
    for y in range(height):
        start = y * (stride + 1)
        kind, line = raw[start], bytearray(raw[start + 1:start + 1 + stride])
        for x in range(stride):
            left = line[x - 4] if x >= 4 else 0
            up = before[x]
            corner = before[x - 4] if x >= 4 else 0
            if kind == 1:
                line[x] = (line[x] + left) & 255
            elif kind == 2:
                line[x] = (line[x] + up) & 255
            elif kind == 3:
                line[x] = (line[x] + (left + up) // 2) & 255
            elif kind == 4:
                guess = left + up - corner
                near = min((abs(guess - left), 0, left), (abs(guess - up), 1, up), (abs(guess - corner), 2, corner))
                line[x] = (line[x] + near[2]) & 255
        rows.append(bytes(line))
        before = line
    return width, height, rows


def plain(data):
    """As in a .bmp file without its first header: BGRA from the bottom up, then a mask."""
    width, height, rows = pixels(data)
    head = struct.pack("<IiiHHIIiiII", 40, width, height * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    colors = b""
    mask = b""
    line = (width + 31) // 32 * 4
    for row in reversed(rows):
        for x in range(width):
            r, g, b, a = row[x * 4:x * 4 + 4]
            colors += bytes([b, g, r, a])
        bits = bytearray(line)
        for x in range(width):
            if row[x * 4 + 3] == 0:
                bits[x // 8] |= 0x80 >> (x % 8)
        mask += bytes(bits)
    return head + colors + mask


def main():
    images = []
    for size, source in SIZES:
        data = png(source, size)
        images.append((size, data if size == 256 else plain(data)))
    out = struct.pack("<HHH", 0, 1, len(images))
    at = 6 + 16 * len(images)
    for size, data in images:
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), at)
        at += len(data)
    for _, data in images:
        out += data
    with open("crates/culler-app/assets/icon.ico", "wb") as file:
        file.write(out)
    print(len(out), "bytes")


main()
