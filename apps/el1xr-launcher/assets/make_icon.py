"""Draws assets/el1xr.ico (our own art): a sunset over a horizon on a night-purple tile."""
from pathlib import Path

from PIL import Image, ImageDraw

S = 1024


def draw() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((40, 40, S - 40, S - 40), radius=210, fill=(31, 23, 52, 255))
    sun = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ds = ImageDraw.Draw(sun)
    cx, cy, r = S // 2, 600, 300
    ds.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(255, 138, 76, 255))
    # Bands cut through the lower half of the sun, thicker toward the horizon.
    y, gap = 520, 18
    while y < cy:
        ds.rectangle((0, y, S, y + gap), fill=(0, 0, 0, 0))
        y += gap + 64 - (y - 520) // 4
        gap += 8
    ds.rectangle((0, cy, S, S), fill=(0, 0, 0, 0))
    img.alpha_composite(sun)
    d.rounded_rectangle((200, cy + 40, S - 200, cy + 64), radius=12, fill=(243, 240, 248, 255))
    return img


if __name__ == "__main__":
    out = Path(__file__).with_name("el1xr.ico")
    draw().save(out, sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    draw().resize((256, 256), Image.LANCZOS).save(Path(__file__).with_name("el1xr-256.png"))
