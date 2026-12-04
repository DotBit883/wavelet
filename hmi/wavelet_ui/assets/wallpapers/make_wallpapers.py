#!/usr/bin/env python3
"""Renders the home screen wallpapers (800x480) from the Figma "Home v4" design:
a flat base color with four large ellipses, each blurred. Slint can't blur at
runtime, so the result is baked into a PNG.

    python3 make_wallpapers.py        # needs Pillow

Figma's layer blur "radius" r is a Gaussian with sigma = r / 2.
"""
from PIL import Image, ImageDraw, ImageFilter

W, H = 800, 480
PAD = 400  # ellipses extend past the frame, so draw on a larger canvas
BLUR_SIGMA = 180 / 2

# (x, y, width, height) in frame coordinates; same in both variants.
ELLIPSES = [(-140, -160, 520, 420), (430, 230, 520, 400), (-120, 270, 500, 380), (420, -180, 520, 380)]

VARIANTS = {
    "home_light.png": ("#E8EBF7", [("#C3B1F5", .95), ("#FFC4CC", .95), ("#AEE0F4", .95), ("#D4DDFF", .90)]),
    "home_dark.png": ("#14122B", [("#5B2C91", .95), ("#A3243B", .90), ("#0F6A94", .80), ("#2B3A8F", .85)]),
}

def hex_rgb(value):
    return tuple(int(value[i:i + 2], 16) for i in (1, 3, 5))

for name, (base, colors) in VARIANTS.items():
    canvas = Image.new("RGBA", (W + 2 * PAD, H + 2 * PAD), hex_rgb(base) + (255,))
    for (x, y, w, h), (color, alpha) in zip(ELLIPSES, colors):
        layer = Image.new("RGBA", canvas.size, (0, 0, 0, 0))
        ImageDraw.Draw(layer).ellipse(
            (x + PAD, y + PAD, x + PAD + w, y + PAD + h),
            fill=hex_rgb(color) + (round(alpha * 255),),
        )
        # Blur premultiplied, or the transparent edges darken the result.
        layer = layer.convert("RGBa").filter(ImageFilter.GaussianBlur(BLUR_SIGMA)).convert("RGBA")
        canvas = Image.alpha_composite(canvas, layer)
    canvas.crop((PAD, PAD, PAD + W, PAD + H)).convert("RGB").save(name, optimize=True)
    print("wrote", name)
