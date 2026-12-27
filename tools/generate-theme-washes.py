"""Generate the static Slint backgrounds. Run with Pillow from any directory."""

from math import exp
from pathlib import Path

from PIL import Image, ImageDraw


WASHES = {
    "petal": ("FFBFD9", "D2BEFF", "BFF5EE", "FFE3B9"),
    "berry-mint": ("E5D3FB", "CEF8EB", "D9E4FA", "FFD8EC"),
    "peach-lemon": ("FFD9CB", "FFF0C4", "FBE0EF", "FFE3C8"),
    "mint-sky": ("CEF4E4", "D2ECFD", "D4F3F1", "DFDCF9"),
    "lilac-rose": ("DDD0FC", "FAD6EC", "DEDDFB", "EBD0F2"),
}

SIZE = 192
BASE = (255, 252, 255)
CORNERS = ((0, 0), (1, 0), (0, 1), (1, 1))


def render(colors):
    palette = [tuple(bytes.fromhex(value)) for value in colors]
    image = Image.new("RGB", (SIZE, SIZE))
    pixels = []
    for row in range(SIZE):
        y = row / (SIZE - 1)
        for col in range(SIZE):
            x = col / (SIZE - 1)
            weights = [
                exp(-4.2 * ((x - cx) ** 2 + (y - cy) ** 2))
                for cx, cy in CORNERS
            ]
            # Leave a light center so long text stays readable.
            center = 0.8 * exp(-8 * ((x - 0.5) ** 2 + (y - 0.5) ** 2))
            total = center + sum(weights)
            pixels.append(tuple(
                round((center * BASE[channel] + sum(
                    weight * color[channel] for weight, color in zip(weights, palette)
                )) / total)
                for channel in range(3)
            ))
    image.putdata(pixels)
    return image


if __name__ == "__main__":
    output = Path(__file__).resolve().parents[1] / "ui" / "washes"
    output.mkdir(exist_ok=True)
    for name, colors in WASHES.items():
        wash = render(colors)
        wash.save(output / f"{name}.png", optimize=True)
        # Slint software rendering clips child images to rectangular bounds.
        # Bake antialiased corners into the settings surface itself.
        panel = wash.resize((720, 520), Image.Resampling.BILINEAR)
        mask = Image.new("L", (2880, 2080))
        ImageDraw.Draw(mask).rounded_rectangle((0, 0, 2879, 2079), radius=64, fill=255)
        panel.putalpha(mask.resize(panel.size, Image.Resampling.BOX))
        panel.save(output / f"{name}-panel.png", optimize=True)
