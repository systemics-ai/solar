#!/usr/bin/env python3
"""Render Solar's app icon: a minimalist macOS squircle orange tile with a subtle gradient.

Pure stdlib: SDF raster with 3x3 supersampling, no imaging dependency.
"""
import zlib, struct, math, os, sys

SS = 3  # supersample factor


def clamp01(x):
    return 0.0 if x < 0 else (1.0 if x > 1 else x)


def lerp(a, b, t):
    return a + (b - a) * t


def mix(c1, c2, t):
    return tuple(lerp(c1[i], c2[i], t) for i in range(3))


def sd_rounded_rect(x, y, hw, hh, r):
    qx, qy = abs(x) - (hw - r), abs(y) - (hh - r)
    ax, ay = max(qx, 0.0), max(qy, 0.0)
    return math.hypot(ax, ay) + min(max(qx, qy), 0.0) - r


def to_byte(v):
    """Palette constants are authored in sRGB, so no gamma re-encode happens here."""
    return int(round(clamp01(v) * 255))


def render(size):
    px = bytearray(size * size * 4)
    # macOS tile: ~22.4% corner radius on a canvas inset by ~9.15% per side.
    inset = size * 0.0915
    hw = hh = size / 2 - inset
    r = hw * 0.4545
    # Subtle Solar orange vertical-diagonal gradient (#FFA23A -> #E56A10)
    top_orange = (1.000, 0.635, 0.227)
    bot_orange = (0.898, 0.416, 0.063)
    rim_width = max(1.0, size * 0.008)
    step = 1.0 / SS
    for py in range(size):
        for pxi in range(size):
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(SS):
                for sx in range(SS):
                    x = (pxi + (sx + 0.5) / SS) - size / 2
                    y = (py + (sy + 0.5) / SS) - size / 2
                    d = sd_rounded_rect(x, y, hw, hh, r)
                    a = clamp01(0.5 - d / step)
                    if a <= 0:
                        continue
                    # Smooth vertical bias with a gentle diagonal warmth
                    ty = clamp01((y + hh) / (2.0 * hh))
                    tx = clamp01((x + hw) / (2.0 * hw))
                    t = clamp01(ty * 0.82 + tx * 0.18)
                    cr, cg, cb = mix(top_orange, bot_orange, t)

                    # Soft top-center ambient sheen
                    dx_g = x / (hw * 1.15)
                    dy_g = (y + hh * 0.55) / (hh * 1.1)
                    sheen = math.exp(-(dx_g * dx_g + dy_g * dy_g) * 1.6) * 0.14
                    cr, cg, cb = mix((cr, cg, cb), (1.0, 0.85, 0.55), sheen)

                    # Delicate top specular glass bevel along the upper edge
                    if -rim_width * 2.2 < d < 0.0:
                        edge = clamp01(1.0 + d / (rim_width * 1.6))
                        top_bias = clamp01(1.0 - ty * 2.4)
                        cr, cg, cb = mix((cr, cg, cb), (1.0, 0.94, 0.82), edge * top_bias * 0.24)

                    acc[0] += cr * a
                    acc[1] += cg * a
                    acc[2] += cb * a
                    acc[3] += a
            o = (py * size + pxi) * 4
            cover = acc[3] / float(SS * SS)
            if cover > 0:
                px[o] = to_byte(acc[0] / acc[3])
                px[o + 1] = to_byte(acc[1] / acc[3])
                px[o + 2] = to_byte(acc[2] / acc[3])
            px[o + 3] = int(round(clamp01(cover) * 255))
    return px


def write_png(path, size, data):
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        raw += data[y * size * 4:(y + 1) * size * 4]

    def chunk(typ, payload):
        return struct.pack('>I', len(payload)) + typ + payload + struct.pack(
            '>I', zlib.crc32(typ + payload) & 0xffffffff
        )

    png = b'\x89PNG\r\n\x1a\n'
    png += chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0))
    png += chunk(b'IDAT', zlib.compress(bytes(raw), 9))
    png += chunk(b'IEND', b'')
    open(path, 'wb').write(png)


def main(outdir):
    os.makedirs(outdir, exist_ok=True)
    specs = {
        'icon_16x16.png': 16, 'icon_16x16@2x.png': 32,
        'icon_32x32.png': 32, 'icon_32x32@2x.png': 64,
        'icon_128x128.png': 128, 'icon_128x128@2x.png': 256,
        'icon_256x256.png': 256, 'icon_256x256@2x.png': 512,
        'icon_512x512.png': 512, 'icon_512x512@2x.png': 1024,
    }
    cache = {}
    for name, size in sorted(specs.items()):
        if size not in cache:
            cache[size] = render(size)
            print(f'rendered {size}px')
        write_png(os.path.join(outdir, name), size, cache[size])
    print('wrote', len(specs), 'files to', outdir)


if __name__ == '__main__':
    main(sys.argv[1] if len(sys.argv) > 1 else 'Solar.iconset')
