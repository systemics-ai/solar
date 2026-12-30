#!/usr/bin/env python3
"""Deterministic headless macOS Finder .DS_Store writer & verifier (pure stdlib).

Writes a clean 10,244-byte single-leaf Bud1 .DS_Store with Carbon AliasRecord v2
so DMG Finder icon positions, window geometry, and Retina background TIFF render
identically whether packaged locally or in headless CI without Finder UI access.
"""
import argparse
import os
import plistlib
import struct
import sys

MAC_EPOCH_OFFSET = 2082844800


def _stat_mac_birthtime(st: os.stat_result) -> int:
    return (int(getattr(st, "st_birthtime", st.st_ctime)) + MAC_EPOCH_OFFSET) & 0xFFFFFFFF


def build_alias_v2(vol_name: str, mount_point: str, rel_posix: str) -> bytes:
    """Build a big-endian Carbon AliasRecord v2 pointing to a file on the DMG volume."""
    rel_clean = rel_posix.lstrip("/")
    full_path = os.path.join(mount_point, rel_clean)
    if not os.path.exists(full_path):
        raise FileNotFoundError(f"DMG background file not found on mount: {full_path}")
    parent_path = os.path.dirname(full_path)
    fname = os.path.basename(full_path)
    parent_name = os.path.basename(parent_path)

    st_vol = os.stat(mount_point)
    st_file = os.stat(full_path)
    st_parent = os.stat(parent_path)

    vol_enc = vol_name.encode("utf-8")[:27]
    vol_pstr = bytes([len(vol_enc)]) + vol_enc + b"\x00" * (27 - len(vol_enc))
    fn_enc = fname.encode("utf-8")[:63]
    fn_pstr = bytes([len(fn_enc)]) + fn_enc + b"\x00" * (63 - len(fn_enc))

    vol_mac_date = _stat_mac_birthtime(st_vol)
    file_mac_date = _stat_mac_birthtime(st_file)
    parent_cnid = st_parent.st_ino & 0xFFFFFFFF
    file_cnid = st_file.st_ino & 0xFFFFFFFF

    extras = bytearray()

    def add_tag(tag: int, payload: bytes) -> None:
        extras.extend(struct.pack(">hh", tag, len(payload)))
        extras.extend(payload)
        if len(payload) % 2 == 1:
            extras.append(0)

    add_tag(0, parent_name.encode("utf-8"))
    add_tag(1, struct.pack(">I", parent_cnid))
    add_tag(2, f"{vol_name}:{rel_clean.replace('/', ':')}".encode("utf-8"))
    add_tag(14, struct.pack(">H", len(fname)) + fname.encode("utf-16be"))
    add_tag(15, struct.pack(">H", len(vol_name)) + vol_name.encode("utf-16be"))
    add_tag(18, ("/" + rel_clean).encode("utf-8"))
    add_tag(19, f"/Volumes/{vol_name}".encode("utf-8"))
    extras.extend(struct.pack(">hh", -1, 0))

    total_size = 150 + len(extras)
    hdr = struct.pack(
        ">4sHhh28sI2shI64sII4s4shhIh10s",
        b"\x00\x00\x00\x00",
        total_size,
        2,              # version 2
        0,              # kind = file
        vol_pstr,
        vol_mac_date,
        b"H+",
        5,              # ejectable disk image
        parent_cnid,
        fn_pstr,
        file_cnid,
        file_mac_date,
        b"\x00\x00\x00\x00",
        b"\x00\x00\x00\x00",
        1,              # nlvlFrom
        2,              # nlvlTo
        0x00000D02,     # volAttributes
        0,              # volFSId
        b"\x00" * 10,   # reserved
    )
    assert len(hdr) == 150, f"Unexpected AliasRecord header size: {len(hdr)}"
    return hdr + bytes(extras)


def _encode_record(filename: str, code: bytes, dtype: bytes, value: object) -> bytes:
    if len(code) != 4 or len(dtype) != 4:
        raise ValueError(f"Record code/dtype must be 4 bytes: {code!r}/{dtype!r}")
    fn_u16 = filename.encode("utf-16be")
    out = bytearray(struct.pack(">I", len(filename)) + fn_u16 + code + dtype)
    if dtype == b"blob":
        assert isinstance(value, (bytes, bytearray))
        out.extend(struct.pack(">I", len(value)) + value)
    elif dtype == b"long":
        assert isinstance(value, int)
        out.extend(struct.pack(">I", value & 0xFFFFFFFF))
    elif dtype == b"type":
        assert isinstance(value, (bytes, bytearray)) and len(value) == 4
        out.extend(value)
    elif dtype == b"bool":
        out.append(1 if value else 0)
    elif dtype == b"ustr":
        assert isinstance(value, str)
        u16 = value.encode("utf-16be")
        out.extend(struct.pack(">I", len(value)) + u16)
    else:
        raise ValueError(f"Unsupported DS_Store dtype: {dtype!r}")
    return bytes(out)


def build_ds_store(records: list[tuple[str, bytes, bytes, object]]) -> bytes:
    """Pack records into a deterministic 10,244-byte single-leaf Bud1 .DS_Store."""
    sorted_records = sorted(
        records, key=lambda rec: (rec[0].lower().encode("utf-16be"), rec[1])
    )
    leaf = bytearray(struct.pack(">II", 0, len(sorted_records)))
    for filename, code, dtype, value in sorted_records:
        leaf.extend(_encode_record(filename, code, dtype, value))
    if len(leaf) > 0x1000:
        raise ValueError(f"Single-leaf DS_Store overflow: {len(leaf)} > 4096 bytes")
    leaf.extend(b"\x00" * (0x1000 - len(leaf)))

    buf = bytearray(0x2800)
    # Bud1 header at buf[0x00..0x20]
    buf[0x00:0x20] = struct.pack(
        ">4sIIIIIII", b"Bud1", 0x2000, 0x0800, 0x2000, 0x0000100C, 0, 0, 0
    )
    # Block 1 (0x45 -> offset 0x40, size 32): DSDB superblock
    buf[0x40:0x60] = struct.pack(">IIIII", 2, 0, len(sorted_records), 1, 0x1000) + b"\x00" * 12
    # Block 2 (0x100c -> offset 0x1000, size 4096): leaf node
    buf[0x1000:0x2000] = leaf

    # Block 0 (0x200b -> offset 0x2000, size 2048): allocator table + TOC + buddy freelists
    alloc = bytearray()
    alloc.extend(struct.pack(">II", 3, 0))
    addrs = [0x200B, 0x45, 0x100C] + [0] * 253
    alloc.extend(struct.pack(">256I", *addrs))
    alloc.extend(struct.pack(">IB4sI", 1, 4, b"DSDB", 1))

    freelists: dict[int, list[int]] = {
        5: [0x20, 0x60],
        7: [0x80],
        8: [0x100],
        9: [0x200],
        10: [0x400],
        11: [0x800, 0x2800],
        12: [0x3000],
        14: [0x4000],
    }
    for exp in range(15, 31):
        freelists[exp] = [1 << exp]
    for exp in range(32):
        entries = freelists.get(exp, [])
        alloc.extend(struct.pack(">I", len(entries)))
        if entries:
            alloc.extend(struct.pack(f">{len(entries)}I", *entries))

    if len(alloc) > 0x0800:
        raise ValueError(f"Allocator block overflow: {len(alloc)} > 2048 bytes")
    alloc.extend(b"\x00" * (0x0800 - len(alloc)))
    buf[0x2000:0x2800] = alloc

    return struct.pack(">I", 1) + bytes(buf)


def cmd_write(args: argparse.Namespace) -> None:
    alias_bytes = build_alias_v2(args.volname, args.mount, args.bg)
    bwsp_bytes = plistlib.dumps(
        {
            "ContainerShowSidebar": False,
            "PreviewPaneVisibility": False,
            "ShowPathbar": False,
            "ShowSidebar": False,
            "ShowStatusBar": False,
            "ShowTabView": False,
            "ShowToolbar": False,
            "WindowBounds": "{{260, 180}, {660, 448}}",
        },
        fmt=plistlib.FMT_BINARY,
    )
    icvp_bytes = plistlib.dumps(
        {
            "arrangeBy": "none",
            "backgroundColorBlue": 0.96,
            "backgroundColorGreen": 0.94,
            "backgroundColorRed": 0.94,
            "backgroundImageAlias": alias_bytes,
            "backgroundType": 2,
            "gridOffsetX": 0.0,
            "gridOffsetY": 0.0,
            "gridSpacing": 100.0,
            "iconSize": 104.0,
            "labelOnBottom": True,
            "showIconPreview": True,
            "showItemInfo": False,
            "textSize": 13.0,
            "viewOptionsVersion": 1,
        },
        fmt=plistlib.FMT_BINARY,
    )

    records: list[tuple[str, bytes, bytes, object]] = [
        (".", b"bwsp", b"blob", bwsp_bytes),
        (".", b"icvp", b"blob", icvp_bytes),
        (".", b"vSrn", b"long", 1),
        (".", b"vstl", b"type", b"icnv"),
        (".background", b"Iloc", b"blob", struct.pack(">IIII", 1000, 1000, 0xFFFFFFFF, 0)),
        (".fseventsd", b"Iloc", b"blob", struct.pack(">IIII", 1020, 1000, 0xFFFFFFFF, 0)),
        (".VolumeIcon.icns", b"Iloc", b"blob", struct.pack(">IIII", 1040, 1000, 0xFFFFFFFF, 0)),
        ("Applications", b"Iloc", b"blob", struct.pack(">IIII", 480, 205, 0xFFFFFFFF, 0)),
        ("Solar.app", b"Iloc", b"blob", struct.pack(">IIII", 180, 205, 0xFFFFFFFF, 0)),
    ]

    data = build_ds_store(records)
    out_path = os.path.join(args.mount, ".DS_Store")
    with open(out_path, "wb") as f:
        f.write(data)
    print(f"Wrote deterministic .DS_Store: {out_path} ({len(data)} bytes, {len(records)} records)", file=sys.stderr)


def cmd_verify(args: argparse.Namespace) -> None:
    with open(args.ds_store, "rb") as f:
        raw = f.read()
    if len(raw) < 36:
        raise ValueError(f".DS_Store too short: {len(raw)} bytes")
    prefix = struct.unpack(">I", raw[:4])[0]
    if prefix != 1:
        raise ValueError(f"Unexpected .DS_Store prefix: {prefix}")
    buf = raw[4:]
    magic, root_off, root_sz, root_off2 = struct.unpack(">4sIII", buf[:16])
    if magic != b"Bud1" or root_off != root_off2:
        raise ValueError(f"Invalid Bud1 header: magic={magic!r}, off={root_off:#x}, off2={root_off2:#x}")

    alloc = buf[root_off : root_off + root_sz]
    blk_count, _ = struct.unpack(">II", alloc[:8])
    addrs = struct.unpack(f">{blk_count}I", alloc[8 : 8 + 4 * blk_count])
    pos = 8 + 4 * ((blk_count + 255) & ~255)
    toc_count = struct.unpack(">I", alloc[pos : pos + 4])[0]
    pos += 4
    dsdb_blk = None
    for _ in range(toc_count):
        nlen = alloc[pos]
        name = alloc[pos + 1 : pos + 1 + nlen]
        blk = struct.unpack(">I", alloc[pos + 1 + nlen : pos + 5 + nlen])[0]
        pos += 5 + nlen
        if name == b"DSDB":
            dsdb_blk = blk
    if dsdb_blk is None:
        raise ValueError("Missing DSDB TOC entry")

    daddr = addrs[dsdb_blk]
    dsdb = buf[daddr & ~0x1F : (daddr & ~0x1F) + (1 << (daddr & 0x1F))]
    root_node_blk, height, nrec, nnodes, page_sz = struct.unpack(">IIIII", dsdb[:20])
    if height != 0 or nnodes != 1 or page_sz != 0x1000:
        raise ValueError(f"Unexpected DSDB geometry: height={height} nnodes={nnodes} page_sz={page_sz:#x}")

    naddr = addrs[root_node_blk]
    node = buf[naddr & ~0x1F : (naddr & ~0x1F) + (1 << (naddr & 0x1F))]
    mode, count = struct.unpack(">II", node[:8])
    if mode != 0 or count != nrec:
        raise ValueError(f"Leaf header mismatch: mode={mode} count={count} nrec={nrec}")

    parsed: dict[tuple[str, bytes], object] = {}
    prev_key = None
    p = 8
    for _ in range(count):
        nchars = struct.unpack(">I", node[p : p + 4])[0]
        p += 4
        fname = node[p : p + 2 * nchars].decode("utf-16be")
        p += 2 * nchars
        code, dtype = struct.unpack(">4s4s", node[p : p + 8])
        p += 8
        key = (fname.lower().encode("utf-16be"), code)
        if prev_key is not None and key <= prev_key:
            raise ValueError(f".DS_Store keys not strictly sorted: {prev_key!r} >= {key!r}")
        prev_key = key

        if dtype == b"blob":
            blen = struct.unpack(">I", node[p : p + 4])[0]
            val: object = node[p + 4 : p + 4 + blen]
            p += 4 + blen
        elif dtype == b"long":
            val = struct.unpack(">I", node[p : p + 4])[0]
            p += 4
        elif dtype == b"type":
            val = node[p : p + 4]
            p += 4
        elif dtype == b"bool":
            val = bool(node[p])
            p += 1
        elif dtype == b"ustr":
            ulen = struct.unpack(">I", node[p : p + 4])[0]
            val = node[p + 4 : p + 4 + 2 * ulen].decode("utf-16be")
            p += 4 + 2 * ulen
        else:
            raise ValueError(f"Unexpected dtype {dtype!r}")
        parsed[(fname, code)] = val

    if parsed.get((".", b"vstl")) != b"icnv":
        raise ValueError(f"Expected vstl=b'icnv', got {parsed.get(('.', b'vstl'))!r}")

    bwsp = plistlib.loads(parsed[(".", b"bwsp")])  # type: ignore[arg-type]
    if bwsp.get("ShowToolbar") is not False:
        raise ValueError(f"Expected ShowToolbar=False, got {bwsp.get('ShowToolbar')!r}")

    icvp = plistlib.loads(parsed[(".", b"icvp")])  # type: ignore[arg-type]
    if icvp.get("backgroundType") != 2 or icvp.get("iconSize") != 104.0:
        raise ValueError(f"Unexpected icvp settings: {icvp!r}")

    solar_iloc = struct.unpack(">II", parsed[("Solar.app", b"Iloc")][:8])  # type: ignore[index]
    apps_iloc = struct.unpack(">II", parsed[("Applications", b"Iloc")][:8])  # type: ignore[index]
    if solar_iloc != (180, 205):
        raise ValueError(f"Unexpected Solar.app Iloc: {solar_iloc}")
    if apps_iloc != (480, 205):
        raise ValueError(f"Unexpected Applications Iloc: {apps_iloc}")

    alias_bytes = icvp.get("backgroundImageAlias")
    if not isinstance(alias_bytes, (bytes, bytearray)) or len(alias_bytes) < 150:
        raise ValueError("Missing or truncated backgroundImageAlias in icvp")

    if args.print_alias_hex:
        print(alias_bytes.hex())
    else:
        print(
            f"Verified .DS_Store: {args.ds_store} ({len(raw)} bytes, {count} records, "
            f"Solar={solar_iloc}, Applications={apps_iloc}, alias={len(alias_bytes)}B)"
        )


def main() -> None:
    parser = argparse.ArgumentParser(description="Write/verify deterministic macOS DMG .DS_Store")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_write = sub.add_parser("write", help="Write .DS_Store onto a mounted HFS+ DMG volume")
    p_write.add_argument("--mount", required=True, help="Mount point path")
    p_write.add_argument("--volname", default="Solar", help="Volume name (default: Solar)")
    p_write.add_argument("--bg", default=".background/background.tiff", help="Relative background image path")
    p_write.set_defaults(func=cmd_write)

    p_verify = sub.add_parser("verify", help="Verify .DS_Store structure and Finder metadata")
    p_verify.add_argument("--ds-store", required=True, help="Path to .DS_Store file")
    p_verify.add_argument("--print-alias-hex", action="store_true", help="Print backgroundImageAlias hex on stdout")
    p_verify.set_defaults(func=cmd_verify)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
