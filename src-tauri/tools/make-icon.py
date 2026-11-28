#!/usr/bin/env python3
"""Generate assets/mailmuse.ico without any third-party dependency.

The mark is a rounded square in the app's accent blue with a white envelope on
top; the flap is cut in the same blue so the shape still reads at 16 px. Every
size is drawn independently from a signed-distance field and supersampled, which
keeps the edges clean instead of downscaling one big bitmap into mush.
"""

import math
import os
import struct
import sys
import zlib

TOP = (0x42, 0x85, 0xF4)      # lighter blue, top-left of the gradient
BOTTOM = (0x0B, 0x57, 0xD0)   # --accent
PAPER = (0xFF, 0xFF, 0xFF)
FLAP = (0x0B, 0x57, 0xD0)

SS = 4  # supersampling factor per axis


def rr_sdf(px, py, cx, cy, hw, hh, r):
    """Signed distance to a rounded rectangle (negative inside)."""
    r = min(r, hw, hh)
    dx = abs(px - cx) - (hw - r)
    dy = abs(py - cy) - (hh - r)
    ax, ay = max(dx, 0.0), max(dy, 0.0)
    return math.hypot(ax, ay) + min(max(dx, dy), 0.0) - r


def seg_dist(px, py, ax, ay, bx, by):
    vx, vy = bx - ax, by - ay
    wx, wy = px - ax, py - ay
    denom = vx * vx + vy * vy
    t = 0.0 if denom == 0 else max(0.0, min(1.0, (wx * vx + wy * vy) / denom))
    return math.hypot(wx - t * vx, wy - t * vy)


def render(size):
    """Return RGBA bytes for one square icon of `size` pixels."""
    s = float(size)
    cx = cy = s / 2.0
    plate_hw = plate_hh = s * 0.5 - s * 0.02
    plate_r = s * 0.225

    env_hw, env_hh = s * 0.305, s * 0.215
    env_r = s * 0.035
    pad = s * 0.052
    flap_ax, flap_ay = cx - env_hw + pad, cy - env_hh + pad * 1.35
    flap_bx, flap_by = cx + env_hw - pad, cy - env_hh + pad * 1.35
    flap_tip_y = cy + s * 0.035
    flap_w = s * 0.055

    px = bytearray(size * size * 4)
    inv = 1.0 / (SS * SS)
    step = 1.0 / SS

    for y in range(size):
        for x in range(size):
            acc_a = 0.0
            acc_r = acc_g = acc_b = 0.0

            for sy in range(SS):
                for sx in range(SS):
                    fx = x + (sx + 0.5) * step
                    fy = y + (sy + 0.5) * step
                    if rr_sdf(fx, fy, cx, cy, plate_hw, plate_hh, plate_r) > 0:
                        continue

                    # Background gradient, diagonal so it reads on tiny sizes.
                    t = max(0.0, min(1.0, (fx + fy - s * 0.25) / (s * 1.1)))
                    r = TOP[0] + (BOTTOM[0] - TOP[0]) * t
                    g = TOP[1] + (BOTTOM[1] - TOP[1]) * t
                    b = TOP[2] + (BOTTOM[2] - TOP[2]) * t

                    # Paper first, then the flap drawn on top of it.
                    if rr_sdf(fx, fy, cx, cy, env_hw, env_hh, env_r) <= 0:
                        r, g, b = PAPER
                        d = min(
                            seg_dist(fx, fy, flap_ax, flap_ay, cx, flap_tip_y),
                            seg_dist(fx, fy, cx, flap_tip_y, flap_bx, flap_by),
                        )
                        if d <= flap_w * 0.5:
                            r, g, b = FLAP

                    # Soft light from the top keeps the plate from looking flat.
                    if fy < cy:
                        k = (1.0 - fy / cy) * 0.10
                        r, g, b = r + (255 - r) * k, g + (255 - g) * k, b + (255 - b) * k

                    acc_a += 1.0
                    acc_r += r
                    acc_g += g
                    acc_b += b

            i = (y * size + x) * 4
            if acc_a > 0:
                a = acc_a * inv
                px[i] = int(acc_r / acc_a + 0.5)
                px[i + 1] = int(acc_g / acc_a + 0.5)
                px[i + 2] = int(acc_b / acc_a + 0.5)
                px[i + 3] = int(a * 255 + 0.5)
    return bytes(px)


def png(rgba, size):
    """Minimal PNG writer: 8-bit RGBA, filter type 0 per scanline."""
    raw = bytearray()
    stride = size * 4
    for y in range(size):
        raw.append(0)
        raw += rgba[y * stride:(y + 1) * stride]

    def chunk(tag, data):
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    """ICONDIR + entries + payloads. PNG-in-ICO is fine on Vista and later."""
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = len(header) + 16 * len(images)
    entries, blobs = b"", b""
    for size, data in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        blobs += data
    return header + entries + blobs


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "assets/mailmuse.ico"
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    images = []
    for size in sizes:
        png_data = png(render(size), size)
        images.append((size, png_data))
        print(f"  {size:>3} px  {len(png_data):>6} B")
        if size == 256:
            # Keep a plain PNG around for docs / the installer preview.
            with open(os.path.splitext(out)[0] + "-256.png", "wb") as fh:
                fh.write(png_data)

    os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
    with open(out, "wb") as fh:
        fh.write(ico(images))
    print(f"wrote {out}  {os.path.getsize(out)} B")


if __name__ == "__main__":
    main()
