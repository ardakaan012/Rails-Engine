"""Make Rail's built-in UI font: a signed distance field (SDF) atlas.

    python3 tools/make_ui_font.py /path/to/Inter-Regular.otf crates/rail-ui/assets/ui_font.rsdf

Each glyph is drawn 4x larger, its distance to the outline is measured, and
the result is stored at EM px per em with SPREAD px of distance either side.
The engine draws it at any size with smooth edges. Format (little endian):

    "RSDF" u32 version=1
    f32 em, spread, ascent, descent, line_height
    u32 atlas_w, atlas_h, glyph_count
    glyph_count x (u32 codepoint, f32 advance, f32 left, f32 top,
                   u16 ax, ay, aw, ah)     # left/top: bitmap corner from
                                           # the pen, y up from the baseline
    atlas_w * atlas_h bytes (128 = on the outline, more = inside)

Needs Pillow, numpy and scipy.
"""
import struct
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFont
from scipy.ndimage import distance_transform_edt

EM = 32
SPREAD = 4
UP = 4
CHARS = [chr(c) for c in range(32, 127)] + list("çÇğĞıİöÖşŞüÜəƏâÂîÎûÛéÉèàáíóúñÑäÄßëïœ€£¥©®°±×÷•…–—‘’“”«»¿¡")


def main(src, out):
    font = ImageFont.truetype(src, EM * UP)
    ascent, descent = font.getmetrics()
    pad = SPREAD * UP
    glyphs = []
    for ch in CHARS:
        adv = font.getlength(ch) / UP
        box = font.getbbox(ch, anchor="ls")  # left, top, right, bottom from the pen on the baseline
        if ch == " " or box[2] <= box[0] or box[3] <= box[1]:
            glyphs.append((ch, adv, 0.0, 0.0, None))
            continue
        w = box[2] - box[0] + 2 * pad
        h = box[3] - box[1] + 2 * pad
        # Round the high-res box to whole low-res pixels.
        w += (-w) % UP
        h += (-h) % UP
        img = Image.new("L", (w, h), 0)
        ImageDraw.Draw(img).text((pad - box[0], pad - box[1]), ch, font=font, fill=255, anchor="ls")
        m = np.asarray(img) > 127
        inside = distance_transform_edt(m)
        outside = distance_transform_edt(~m)
        d = (inside - outside) / UP  # low-res px, + inside
        d = d.reshape(h // UP, UP, w // UP, UP).mean(axis=(1, 3))
        v = np.clip(128 + d / SPREAD * 127, 0, 255).astype(np.uint8)
        left = (box[0] - pad) / UP
        top = -(box[1] - pad) / UP  # y up
        glyphs.append((ch, adv, left, top, v))
    # Shelf packing.
    aw = 512
    x = y = row = 0
    placed = []
    for ch, adv, left, top, v in glyphs:
        if v is None:
            placed.append((ch, adv, left, top, 0, 0, 0, 0))
            continue
        gh, gw = v.shape
        if x + gw > aw:
            x, y, row = 0, y + row + 1, 0
        placed.append((ch, adv, left, top, x, y, gw, gh))
        x += gw + 1
        row = max(row, gh)
    ah = y + row + 1
    atlas = np.zeros((ah, aw), np.uint8)
    for (ch, adv, left, top, v), (_, _, _, _, gx, gy, gw, gh) in zip(glyphs, placed):
        if v is not None:
            atlas[gy:gy + gh, gx:gx + gw] = v
    data = bytearray(b"RSDF") + struct.pack("<I5f3I", 1, EM, SPREAD, ascent / UP, descent / UP, (ascent + descent) / UP, aw, ah, len(placed))
    for ch, adv, left, top, gx, gy, gw, gh in placed:
        data += struct.pack("<I3f4H", ord(ch), adv, left, top, gx, gy, gw, gh)
    data += atlas.tobytes()
    open(out, "wb").write(data)
    print(f"{len(placed)} glyphs, atlas {aw}x{ah}, {len(data)} bytes")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
