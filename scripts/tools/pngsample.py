#!/usr/bin/env python3
"""Minimal stdlib PNG reader used to verify rendered UI screenshots without an imaging lib."""
import zlib, struct, sys


def read_png(path):
    d = open(path, 'rb').read()
    pos, idat = 8, b''
    while pos < len(d):
        ln = struct.unpack('>I', d[pos:pos + 4])[0]
        typ = d[pos + 4:pos + 8]
        data = d[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if typ == b'IHDR':
            w, h, bd, ct = struct.unpack('>IIBB', data[:10])
        elif typ == b'IDAT':
            idat += data
        elif typ == b'IEND':
            break
    raw = zlib.decompress(idat)
    ch = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ct]
    bpp = ch * bd // 8
    stride = w * bpp
    out = bytearray()
    prev = bytearray(stride)
    p = 0
    for _ in range(h):
        f = raw[p]; p += 1
        line = bytearray(raw[p:p + stride]); p += stride
        if f == 1:
            for i in range(bpp, stride): line[i] = (line[i] + line[i - bpp]) & 255
        elif f == 2:
            for i in range(stride): line[i] = (line[i] + prev[i]) & 255
        elif f == 3:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((a + prev[i]) >> 1)) & 255
        elif f == 4:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                b = prev[i]; c = prev[i - bpp] if i >= bpp else 0
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 255
        out += line
        prev = line
    return w, h, ch, bytes(out)


def px(w, ch, data, x, y):
    o = (y * w + x) * ch
    return tuple(data[o:o + ch])


def hexs(t):
    return '#%02X%02X%02X' % t[:3]


if __name__ == '__main__':
    w, h, ch, data = read_png(sys.argv[1])
    print(f'{sys.argv[1]} {w}x{h} ch={ch}')
    for frac in [float(a) for a in sys.argv[2:]]:
        y = int(h * frac)
        prev, row = None, []
        for i in range(0, w, 16):
            c = hexs(px(w, ch, data, i, y))
            if c != prev:
                row.append(f'{i / w:.2f}:{c}')
                prev = c
        print(f'y={frac:.3f}', ' '.join(row[:10]))
