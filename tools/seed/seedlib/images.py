"""Procedural pictures. Every raster image carries large text naming itself."""
import io
import math

import numpy as np
from PIL import Image, ImageDraw, ImageFont

from .common import PALETTE, SANS_BOLD, rng


def font(px):
    return ImageFont.truetype(SANS_BOLD, max(6, int(px)))


def label(img, text, sub=None, fill="white", stroke="black"):
    """Draws `text` centred, as wide as fits, with an optional second line."""
    draw = ImageDraw.Draw(img)
    w, h = img.size
    size = h * 0.22
    longest = max([text] + ([sub] if sub else []), key=lambda s: draw.textlength(s, font(100)))
    size = min(size, 100 * w * 0.86 / draw.textlength(longest, font(100)))
    edge = max(1, int(size / 14))
    lines = [text] + ([sub] if sub else [])
    top = h / 2 - size * 1.2 * len(lines) / 2
    for i, line in enumerate(lines):
        draw.text((w / 2, top + size * 1.2 * (i + 0.5)), line, font=font(size), fill=fill,
                  anchor="mm", stroke_width=edge, stroke_fill=stroke)
    return img


SKIES = [((24, 52, 110), (244, 162, 97)), ((90, 160, 220), (225, 240, 250)),
         ((40, 20, 70), (230, 90, 110)), ((120, 180, 200), (250, 240, 210)),
         ((15, 25, 50), (90, 130, 170)), ((70, 130, 180), (255, 214, 165))]


def landscape(w, h, *key):
    """A sky gradient, a sun and layered ridges with light noise, so JPEG sizes are realistic."""
    r = rng("landscape", *key)
    scale = max(1, math.ceil(max(w, h) / 2048))  # big pictures are drawn small and enlarged
    sw, sh = max(1, w // scale), max(1, h // scale)
    top, bottom = (np.array(c, dtype=np.float32) for c in r.choice(SKIES))
    t = np.linspace(0, 1, sh, dtype=np.float32)[:, None, None]
    px = np.broadcast_to(top * (1 - t) + bottom * t, (sh, sw, 3)).copy()
    yy, xx = np.mgrid[0:sh, 0:sw].astype(np.float32)
    cx, cy = r.uniform(0.15, 0.85) * sw, r.uniform(0.12, 0.4) * sh
    glow = np.exp(-((xx - cx) ** 2 + (yy - cy) ** 2) / (2 * (0.09 * max(sw, sh)) ** 2))[..., None]
    px += (np.array([255, 236, 190], np.float32) - px) * np.clip(glow * 1.3, 0, 1)
    ground = np.array([r.randint(20, 70), r.randint(60, 110), r.randint(50, 90)], np.float32)
    x = np.arange(sw, dtype=np.float32) / sw
    for layer in range(4):
        base = 0.45 + layer * 0.14
        ridge = np.full(sw, base, np.float32)
        for octave in range(1, 7):
            ridge += (0.09 / octave) * np.sin(x * octave * r.uniform(3, 9) + r.uniform(0, 6.3))
        mask = yy > (ridge * sh)[None, :]
        px[mask] = ground * (1.25 - layer * 0.28) + bottom * (0.32 - layer * 0.08)
    noise = np.random.default_rng(r.getrandbits(32)).normal(0, 5, (sh, sw, 1)).astype(np.float32)
    img = Image.fromarray(np.clip(px + noise, 0, 255).astype(np.uint8), "RGB")
    return img if (sw, sh) == (w, h) else img.resize((w, h), Image.Resampling.BICUBIC)


def photo(w, h, name, *key):
    return label(landscape(w, h, name, *key), name, f"{w}x{h}")


def screenshot(w, h, title, rows=None):
    """A flat, UI-like picture: title bar, sidebar and numbered rows (sharp text for zoom tests)."""
    r = rng("shot", title)
    img = Image.new("RGB", (w, h), "#F3F3F3")
    d = ImageDraw.Draw(img)
    accent = r.choice(PALETTE)
    d.rectangle((0, 0, w, 48), fill=accent)
    d.text((16, 24), f"{title}  {w}x{h}", font=font(22), fill="white", anchor="lm")
    d.rectangle((0, 48, w // 5, h), fill="#E6E9EF")
    row_h = 40
    for i, y in enumerate(range(64, h - row_h, row_h)):
        if rows and i >= rows:
            break
        d.rounded_rectangle((w // 5 + 16, y, w - 16, y + row_h - 8), 6,
                            fill="white" if i % 2 else "#FAFAFA", outline="#DDDDDD")
        d.text((w // 5 + 30, y + 16), f"Row {i + 1}", font=font(16), fill="#222222", anchor="lm")
        d.rectangle((w // 2, y + 12, w // 2 + r.randint(20, w // 3), y + 20), fill=accent)
    return img


def encoded(img, fmt, **options):
    out = io.BytesIO()
    img.save(out, fmt, **options)
    return out.getvalue()


def exif(when=None, orientation=None, camera="Aster A7"):
    """EXIF block; `when` is 'YYYY-MM-DDTHH:MM:SS'."""
    tags = Image.Exif()
    tags[0x010F] = "Aster"
    tags[0x0110] = camera
    if orientation:
        tags[0x0112] = orientation
    if when:
        stamp = when.replace("-", ":").replace("T", " ")
        tags[0x0132] = stamp
        tags.get_ifd(0x8769)[0x9003] = stamp
    return tags
