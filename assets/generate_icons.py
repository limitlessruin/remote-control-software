from pathlib import Path
import json
import math
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS_DIR = ROOT / "assets"
XCASSETS_DIR = ROOT / "apple" / "Resources" / "Assets.xcassets"
APPICON_DIR = XCASSETS_DIR / "AppIcon.appiconset"


def lerp(a: float, b: float, t: float) -> int:
    return int(round(a + (b - a) * t))


def render_master_icon(size: int = 1024) -> Image.Image:
    # Render at 2x for crisp anti-aliasing
    s = size * 2
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    # Build diagonal gradient background (electric blue -> deep indigo)
    grad = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    gpx = grad.load()
    c1 = (30, 152, 255)   # top-left cyan-blue
    c2 = (37, 99, 235)    # mid vivid blue
    c3 = (67, 46, 206)    # bottom-right indigo
    for y in range(s):
        yn = y / (s - 1)
        for x in range(s):
            t = 0.55 * (x / (s - 1)) + 0.45 * yn
            if t < 0.5:
                k = t * 2.0
                r = lerp(c1[0], c2[0], k)
                g = lerp(c1[1], c2[1], k)
                b = lerp(c1[2], c2[2], k)
            else:
                k = (t - 0.5) * 2.0
                r = lerp(c2[0], c3[0], k)
                g = lerp(c2[1], c3[1], k)
                b = lerp(c2[2], c3[2], k)
            gpx[x, y] = (r, g, b, 255)

    # Rounded square mask (macOS / Windows modern icon ratio)
    pad = int(s * 0.04)
    radius = int(s * 0.225)
    mask = Image.new("L", (s, s), 0)
    mdraw = ImageDraw.Draw(mask)
    mdraw.rounded_rectangle([pad, pad, s - pad, s - pad], radius=radius, fill=255)
    img.paste(grad, (0, 0), mask)

    overlay = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    odraw = ImageDraw.Draw(overlay)

    # Subtle top sheen highlight
    odraw.ellipse(
        [-int(s * 0.1), -int(s * 0.35), int(s * 1.1), int(s * 0.48)],
        fill=(255, 255, 255, 28),
    )
    # Subtle inner border ring
    odraw.rounded_rectangle(
        [pad + 6, pad + 6, s - pad - 6, s - pad - 6],
        radius=radius - 4,
        outline=(255, 255, 255, 55),
        width=int(s * 0.008),
    )
    img = Image.alpha_composite(img, Image.composite(overlay, Image.new("RGBA", (s, s)), mask))

    draw = ImageDraw.Draw(img)

    # Minimalist white monitor frame
    mon_l = int(s * 0.19)
    mon_r = int(s * 0.81)
    mon_t = int(s * 0.23)
    mon_b = int(s * 0.67)
    stroke = int(s * 0.052)
    mon_radius = int(s * 0.075)

    # Soft deep-navy screen interior (properly alpha-composited)
    screen_layer = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    sdraw = ImageDraw.Draw(screen_layer)
    sdraw.rounded_rectangle(
        [mon_l, mon_t, mon_r, mon_b],
        radius=mon_radius,
        fill=(14, 28, 68, 175),
        outline=(255, 255, 255, 252),
        width=stroke,
    )
    img = Image.alpha_composite(img, screen_layer)
    draw = ImageDraw.Draw(img)

    # Monitor stand neck & clean base bar
    cx = s // 2
    neck_w = int(s * 0.056)
    neck_t = mon_b - int(stroke * 0.2)
    neck_b = int(s * 0.765)
    draw.rectangle(
        [cx - neck_w // 2, neck_t, cx + neck_w // 2, neck_b],
        fill=(255, 255, 255, 245),
    )
    base_half = int(s * 0.145)
    base_h = int(s * 0.048)
    base_y = int(s * 0.75)
    draw.rounded_rectangle(
        [cx - base_half, base_y, cx + base_half, base_y + base_h],
        radius=base_h // 2,
        fill=(255, 255, 255, 248),
    )

    # Crisp cyan-white low-latency lightning bolt inside the monitor
    bolt = [
        (s * 0.535, s * 0.305),
        (s * 0.415, s * 0.470),
        (s * 0.495, s * 0.470),
        (s * 0.465, s * 0.595),
        (s * 0.585, s * 0.430),
        (s * 0.505, s * 0.430),
    ]
    draw.polygon(bolt, fill=(115, 245, 255, 255))

    return img.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    APPICON_DIR.mkdir(parents=True, exist_ok=True)

    master = render_master_icon(1024)
    master.save(ASSETS_DIR / "icon_1024.png")
    master.resize((64, 64), Image.Resampling.LANCZOS).save(ASSETS_DIR / "icon_64.png")

    # Multi-resolution Windows ICO
    ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(ASSETS_DIR / "icon.ico", format="ICO", sizes=ico_sizes)

    # Apple Asset Catalog (macOS + iOS/iPadOS)
    (XCASSETS_DIR / "Contents.json").write_text(
        json.dumps({"info": {"author": "xcode", "version": 1}}, indent=2) + "\n",
        encoding="utf-8",
    )

    mac_specs = [
        ("16x16", "1x", 16),
        ("16x16", "2x", 32),
        ("32x32", "1x", 32),
        ("32x32", "2x", 64),
        ("128x128", "1x", 128),
        ("128x128", "2x", 256),
        ("256x256", "1x", 256),
        ("256x256", "2x", 512),
        ("512x512", "1x", 512),
        ("512x512", "2x", 1024),
    ]

    images_entries = []
    for size_str, scale, px in mac_specs:
        fname = f"icon_mac_{px}_{scale}.png"
        master.resize((px, px), Image.Resampling.LANCZOS).save(APPICON_DIR / fname)
        images_entries.append(
            {
                "filename": fname,
                "idiom": "mac",
                "scale": scale,
                "size": size_str,
            }
        )

    ios_fname = "icon_ios_1024.png"
    master.save(APPICON_DIR / ios_fname)
    images_entries.append(
        {
            "filename": ios_fname,
            "idiom": "universal",
            "platform": "ios",
            "size": "1024x1024",
        }
    )

    (APPICON_DIR / "Contents.json").write_text(
        json.dumps(
            {"images": images_entries, "info": {"author": "xcode", "version": 1}},
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print("Generated icons successfully.")


if __name__ == "__main__":
    main()
