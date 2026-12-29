#!/usr/bin/env python3
"""Generate Solar's multi-resolution Windows .ico icon using stdlib PNG encoding."""
import os
import struct
import sys
import zlib

# Reuse Solar's SDF icon renderer from make_app_icon.py
SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)

from make_app_icon import render  # noqa: E402


def encode_png(size: int, rgba: bytearray) -> bytes:
    raw = bytearray()
    stride = size * 4
    for y in range(size):
        raw.append(0)
        raw += rgba[y * stride : (y + 1) * stride]

    def chunk(typ: bytes, payload: bytes) -> bytes:
        return (
            struct.pack(">I", len(payload))
            + typ
            + payload
            + struct.pack(">I", zlib.crc32(typ + payload) & 0xFFFFFFFF)
        )

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")
    return png


def write_ico(out_path: str, sizes: list[int]) -> None:
    images: list[tuple[int, bytes]] = []
    for sz in sizes:
        rgba = render(sz)
        png = encode_png(sz, rgba)
        images.append((sz, png))
        print(f"rendered {sz}x{sz} ({len(png)} bytes PNG)")

    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = bytearray()
    payload = bytearray()

    for sz, png in images:
        dim = 0 if sz >= 256 else sz
        entries += struct.pack(
            "<BBBBHHII",
            dim,       # width (0 means 256)
            dim,       # height (0 means 256)
            0,         # color count
            0,         # reserved
            1,         # color planes
            32,        # bits per pixel
            len(png),  # bytes in resource
            offset,    # offset to PNG data
        )
        payload += png
        offset += len(png)

    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "wb") as f:
        f.write(header)
        f.write(entries)
        f.write(payload)
    print(f"wrote {out_path} ({offset} bytes, {len(images)} frames)")


def main() -> None:
    default_out = os.path.join(
        os.path.dirname(SCRIPT_DIR),
        "crates",
        "solar-app",
        "Resources",
        "AppIcon.ico",
    )
    out_path = sys.argv[1] if len(sys.argv) > 1 else default_out
    write_ico(out_path, [16, 24, 32, 48, 64, 128, 256])


if __name__ == "__main__":
    main()
