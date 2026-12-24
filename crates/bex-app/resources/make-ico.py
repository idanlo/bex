#!/usr/bin/env python3
"""Makes bex.ico from assets/icon.svg. Run it on a Mac after changing the drawing, and commit the result.

    python3 crates/bex-app/resources/make-ico.py

The drawing is one rounded square with one letter. This reads the numbers from the SVG and draws each size by
itself, from the vector outline and 16 times too large, so the 16 px icon in the title bar is not a blurred
256 px one. macOS's own SVG converter ignores the letter's weight and position. Needs Pillow.
"""
import re
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[3]
SVG = (ROOT / "assets" / "icon.svg").read_text()
ICO = Path(__file__).with_name("bex.ico")
# What Windows asks for: 16 to 48 at 100% to 300% scale, and 256 for large views.
SIZES = [16, 20, 24, 28, 32, 40, 48, 64, 96, 256]
OVERSAMPLE = 16


def number(pattern: str) -> float:
    return float(re.search(pattern, SVG)[1])


BOX = number(r'viewBox="0 0 (\d+)')
RADIUS = number(r'rx="(\d+)"')
FONT_SIZE = number(r'font-size="(\d+)"')
WEIGHT = number(r'font-weight="(\d+)"')
FILL = re.search(r'<rect[^>]*fill="(#\w+)"', SVG)[1]
INK = re.search(r'<text[^>]*fill="(#\w+)"', SVG)[1]
LETTER = re.search(r">(\w)</text>", SVG)[1]


def render(size: int) -> Image.Image:
    large = size * OVERSAMPLE
    scale = large / BOX
    image = Image.new("RGBA", (large, large), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    draw.rounded_rectangle((0, 0, large - 1, large - 1), RADIUS * scale, fill=FILL)
    # Small sizes get a larger letter: at 16 px the drawing's own proportions leave 6 px for it.
    boost = 1.25 if size <= 24 else 1.1 if size <= 48 else 1.0
    # `system-ui` on a Mac.
    font = ImageFont.truetype("/System/Library/Fonts/SFNS.ttf", FONT_SIZE * scale * boost)
    axes = font.get_variation_axes()
    font.set_variation_by_axes(
        [WEIGHT if axis["name"] == b"Weight" else axis["default"] for axis in axes]
    )
    left, top, right, bottom = draw.textbbox((0, 0), LETTER, font=font)
    # Centred on whole pixels of the final size, so the stem's left edge stays sharp.
    x = round((large - (right - left)) / 2 / OVERSAMPLE) * OVERSAMPLE - left
    y = round((large - (bottom - top)) / 2 / OVERSAMPLE) * OVERSAMPLE - top
    draw.text((x, y), LETTER, font=font, fill=INK)
    return image.resize((size, size), Image.Resampling.BOX)


images = [render(size) for size in SIZES]
images[-1].save(ICO, format="ICO", sizes=[(s, s) for s in SIZES], append_images=images[:-1])
print(ICO, ICO.stat().st_size, "bytes")
