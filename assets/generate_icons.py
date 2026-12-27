from pathlib import Path
import json
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS_DIR = ROOT / "assets"
XCASSETS_DIR = ROOT / "apple" / "Resources" / "Assets.xcassets"
APPICON_DIR = XCASSETS_DIR / "AppIcon.appiconset"


# 与 ui/src/styles.css 的配色保持一致
BLUE_TOP = (62, 92, 255)
BLUE_BOTTOM = (28, 46, 200)
INK = (18, 26, 58, 255)
LIGHT = (169, 188, 255, 255)
MID = (112, 138, 255, 255)
BOLT = (255, 210, 31, 255)

# 16~32px 下细节会糊成一团，用只剩一个窗口的简化版
SIMPLE_MAX_PX = 32


def background(s: int) -> Image.Image:
    column = Image.new("RGB", (1, s))
    for y in range(s):
        t = y / (s - 1)
        column.putpixel(
            (0, y),
            tuple(round(a + (b - a) * t) for a, b in zip(BLUE_TOP, BLUE_BOTTOM)),
        )
    return column.resize((s, s)).convert("RGBA")


def draw_window(layer, box, radius, bar, body, bar_color, gap) -> None:
    """画一个带标题栏的窗口；gap 会在四周镂空一圈，露出底色，把前后窗口分开。"""
    x0, y0, x1, y1 = box
    d = ImageDraw.Draw(layer)
    if gap:
        d.rounded_rectangle(
            [x0 - gap, y0 - gap, x1 + gap, y1 + gap], radius + gap, fill=(0, 0, 0, 0)
        )
    d.rounded_rectangle(box, radius, fill=bar_color)
    d.rounded_rectangle([x0, y0 + bar, x1, y1], radius, fill=body)
    d.rectangle([x0, y0 + bar, x1, y0 + bar + radius], fill=body)


def render_art(s: int, simple: bool) -> Image.Image:
    """画布内容：层叠窗口 + 闪电，透明底。"""
    u = lambda v: round(v * s)
    layer = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    if simple:
        draw_window(
            layer, [u(0.13), u(0.2), u(0.87), u(0.8)], u(0.1), u(0.13), INK, LIGHT, 0
        )
        cx, cy, h = 0.5, 0.53, 0.8
    else:
        draw_window(
            layer, [u(0.33), u(0.2), u(0.87), u(0.62)], u(0.065), u(0.095), MID, LIGHT, 0
        )
        draw_window(
            layer,
            [u(0.13), u(0.33), u(0.71), u(0.79)],
            u(0.065),
            u(0.095),
            INK,
            LIGHT,
            u(0.026),
        )
        cx, cy, h = 0.47, 0.565, 0.6
    layer = layer.rotate(9, Image.Resampling.BICUBIC)

    # 闪电：单位坐标以中心为原点，高度为 1
    bolt = [(0.13, -0.5), (-0.33, 0.08), (-0.04, 0.08), (-0.13, 0.5), (0.33, -0.1), (0.04, -0.1)]
    points = [(u(cx + x * h), u(cy + y * h)) for x, y in bolt]
    d = ImageDraw.Draw(layer)
    r = u(0.014)
    d.polygon(points, fill=BOLT)
    # 圆头描边把尖角磨圆
    d.line(points + points[:2], fill=BOLT, width=r * 2, joint="curve")
    for x, y in points:
        d.ellipse([x - r, y - r, x + r, y + r], fill=BOLT)
    return layer


def render_icon(px: int, margin: float = 0.0, rounded: bool = True) -> Image.Image:
    """margin 为四周留白占比；rounded=False 输出铺满的不透明方图（iOS 由系统裁圆角）。"""
    s = max(px * 4, 1024)
    pad = round(s * margin)
    tile = s - pad * 2
    img = background(tile)
    img.alpha_composite(render_art(tile, simple=px <= SIMPLE_MAX_PX))
    if not rounded:
        return img.convert("RGB").resize((px, px), Image.Resampling.LANCZOS)

    mask = Image.new("L", (tile, tile), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [0, 0, tile - 1, tile - 1], radius=round(tile * 0.225), fill=255
    )
    canvas = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    canvas.paste(img, (pad, pad), mask)
    return canvas.resize((px, px), Image.Resampling.LANCZOS)


# macOS 图标网格：1024 画布里主体占 824
MAC_MARGIN = 100 / 1024


def main() -> None:
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    APPICON_DIR.mkdir(parents=True, exist_ok=True)

    render_icon(1024).save(ASSETS_DIR / "icon_1024.png")
    render_icon(64).save(ASSETS_DIR / "icon_64.png")
    render_icon(64).save(ROOT / "ui" / "src" / "assets" / "icon_64.png")

    # Multi-resolution Windows ICO
    ico = [render_icon(px) for px in (256, 128, 64, 48, 32, 24, 16)]
    ico[0].save(
        ASSETS_DIR / "icon.ico",
        format="ICO",
        sizes=[i.size for i in ico],
        append_images=ico[1:],
    )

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
        render_icon(px, margin=MAC_MARGIN).save(APPICON_DIR / fname)
        images_entries.append(
            {
                "filename": fname,
                "idiom": "mac",
                "scale": scale,
                "size": size_str,
            }
        )

    ios_fname = "icon_ios_1024.png"
    render_icon(1024, rounded=False).save(APPICON_DIR / ios_fname)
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
