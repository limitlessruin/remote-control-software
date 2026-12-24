from pathlib import Path
import math
from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"


def make_hero_banner(w: int = 1200, h: int = 560) -> Image.Image:
    """Generate a sleek cyber-studio desktop hero artwork matching modern remote-desktop aesthetics."""
    img = Image.new("RGBA", (w, h), (15, 23, 42, 255))
    px = img.load()

    # Rich atmospheric deep indigo -> teal-blue studio backdrop gradient
    for y in range(h):
        yn = y / (h - 1)
        for x in range(w):
            xn = x / (w - 1)
            r = int(18 + 38 * (1 - xn) * (1 - yn * 0.5) + 26 * yn)
            g = int(20 + 28 * xn + 18 * (1 - yn))
            b = int(46 + 68 * (0.6 * (1 - xn) + 0.4 * xn) + 25 * (1 - yn))
            px[x, y] = (min(r, 255), min(g, 255), min(b, 255), 255)

    # Ambient neon glow blobs (warm amber-magenta left, cool cyan right)
    glow = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    gdraw = ImageDraw.Draw(glow)
    gdraw.ellipse([int(w * 0.04), int(h * 0.08), int(w * 0.52), int(h * 0.85)], fill=(255, 115, 70, 95))
    gdraw.ellipse([int(w * 0.12), int(h * 0.20), int(w * 0.48), int(h * 0.80)], fill=(190, 60, 220, 80))
    gdraw.ellipse([int(w * 0.55), int(h * 0.02), int(w * 1.02), int(h * 0.82)], fill=(30, 210, 255, 110))
    gdraw.ellipse([int(w * 0.62), int(h * 0.30), int(w * 0.95), int(h * 0.92)], fill=(56, 130, 255, 95))
    glow = glow.filter(ImageFilter.GaussianBlur(radius=65))
    img = Image.alpha_composite(img, glow)

    # Subtle perspective desk grid & glowing horizon line
    layer = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    horizon_y = int(h * 0.72)
    draw.rectangle([0, horizon_y, w, h], fill=(12, 18, 34, 200))
    draw.line([(0, horizon_y), (w, horizon_y)], fill=(90, 210, 255, 130), width=2)

    cx = w // 2
    for i in range(-10, 11):
        x_top = cx + i * 75
        x_bot = cx + i * 190
        draw.line([(x_top, horizon_y), (x_bot, h)], fill=(80, 160, 255, 42), width=1)
    for k in range(1, 7):
        yy = horizon_y + int((h - horizon_y) * (k / 6.0) ** 1.45)
        draw.line([(0, yy), (w, yy)], fill=(80, 160, 255, 36), width=1)

    # Stylized triple-monitor gaming/creator workstation silhouette
    # Left monitor
    draw.rounded_rectangle([int(w * 0.15), int(h * 0.22), int(w * 0.36), int(h * 0.58)], radius=12, fill=(22, 24, 52, 220), outline=(255, 145, 95, 190), width=3)
    draw.rounded_rectangle([int(w * 0.17), int(h * 0.26), int(w * 0.34), int(h * 0.42)], radius=6, fill=(255, 130, 75, 120))
    draw.rounded_rectangle([int(w * 0.17), int(h * 0.45), int(w * 0.28), int(h * 0.54)], radius=6, fill=(220, 75, 200, 110))

    # Center ultrawide main monitor
    draw.rounded_rectangle([int(w * 0.38), int(h * 0.16), int(w * 0.68), int(h * 0.60)], radius=14, fill=(14, 24, 48, 235), outline=(110, 225, 255, 220), width=4)
    # Center screen wave / UI glass bars
    draw.rounded_rectangle([int(w * 0.405), int(h * 0.21), int(w * 0.655), int(h * 0.46)], radius=8, fill=(28, 86, 195, 130))
    draw.rounded_rectangle([int(w * 0.405), int(h * 0.49), int(w * 0.52), int(h * 0.56)], radius=6, fill=(56, 220, 255, 120))
    draw.rounded_rectangle([int(w * 0.535), int(h * 0.49), int(w * 0.655), int(h * 0.56)], radius=6, fill=(145, 95, 255, 120))
    # Stand
    draw.rectangle([int(w * 0.515), int(h * 0.60), int(w * 0.545), int(h * 0.72)], fill=(30, 42, 68, 235))
    draw.rounded_rectangle([int(w * 0.46), int(h * 0.705), int(w * 0.60), int(h * 0.73)], radius=6, fill=(70, 160, 245, 200))

    # Right vertical status monitor
    draw.rounded_rectangle([int(w * 0.70), int(h * 0.20), int(w * 0.85), int(h * 0.60)], radius=12, fill=(14, 30, 56, 225), outline=(65, 235, 220, 190), width=3)
    for idx in range(5):
        bar_y = int(h * (0.25 + idx * 0.065))
        bar_w = int(w * (0.07 + 0.05 * ((idx * 37) % 10) / 10.0))
        draw.rounded_rectangle([int(w * 0.72), bar_y, int(w * 0.72) + bar_w, bar_y + 18], radius=5, fill=(75, 235, 230, 145))

    # Subtle glowing keyboard bar on desk
    draw.rounded_rectangle([int(w * 0.42), int(h * 0.77), int(w * 0.63), int(h * 0.82)], radius=8, fill=(24, 36, 62, 230), outline=(95, 210, 255, 150), width=2)
    draw.rounded_rectangle([int(w * 0.66), int(h * 0.775), int(w * 0.70), int(h * 0.82)], radius=10, fill=(24, 36, 62, 230), outline=(140, 120, 255, 160), width=2)

    img = Image.alpha_composite(img, layer)

    # Soft vignette for crisp readability of white overlay elements
    vig = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    vdraw = ImageDraw.Draw(vig)
    vdraw.rectangle([0, int(h * 0.68), w, h], fill=(8, 12, 24, 85))
    vig = vig.filter(ImageFilter.GaussianBlur(radius=30))
    img = Image.alpha_composite(img, vig)

    return img.convert("RGB")


if __name__ == "__main__":
    ASSETS.mkdir(parents=True, exist_ok=True)
    banner = make_hero_banner()
    out = ASSETS / "hero_banner.jpg"
    banner.save(out, format="JPEG", quality=88, optimize=True)
    print(f"Saved {out} ({out.stat().st_size} bytes)")
