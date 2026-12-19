"""アプリアイコンを生成する: python assets/make_icon.py  (要 Pillow)

図柄: ビューファインダーの枠の中に、首振り式カメラ (丸い頭部とレンズ、台座)。
32px 以下は細部がつぶれるため、枠と録画ランプを省いてカメラを大きくした簡略版を使う。

出力: icon.ico (exe 用・全サイズ) / icon.png (256px) / icon_window.png (タイトルバー用の簡略版)
"""
from pathlib import Path
from PIL import Image, ImageDraw

OUT = Path(__file__).parent
S = 1024  # 描画サイズ。縮小してアンチエイリアスをかける

NAVY, BLUE = (16, 42, 92), (30, 136, 229)
WHITE, SHADE = (255, 255, 255), (196, 212, 232)
DARK, LENS, GLINT = (18, 26, 44), (38, 198, 218), (225, 250, 255)
RED = (255, 72, 72)


def background():
    grad = Image.new("RGB", (1, S))
    for y in range(S):
        t = y / (S - 1)
        grad.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(BLUE, NAVY)))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle((24, 24, S - 24, S - 24), 210, fill=255)
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    img.paste(grad.resize((S, S)), (0, 0), mask)
    return img


def circle(d, x, y, r, fill):
    d.ellipse((x - r, y - r, x + r, y + r), fill=fill)


def lens(d, x, y, r):
    circle(d, x, y, r, DARK)
    circle(d, x, y, r * 0.66, LENS)
    circle(d, x, y, r * 0.34, DARK)
    circle(d, x - r * 0.32, y - r * 0.32, r * 0.17, GLINT)


def detailed():
    img = background()
    d = ImageDraw.Draw(img)
    # ビューファインダーの四隅
    a, b, n, w = 130, S - 130, 165, 44
    for x, sx in ((a, 1), (b, -1)):
        for y, sy in ((a, 1), (b, -1)):
            d.line((x, y, x + sx * n, y), fill=WHITE, width=w)
            d.line((x, y, x, y + sy * n), fill=WHITE, width=w)
            for px, py in ((x, y), (x + sx * n, y), (x, y + sy * n)):
                circle(d, px, py, w / 2, WHITE)
    # 台座と首
    d.rounded_rectangle((452, 640, 572, 770), 20, fill=SHADE)
    d.rounded_rectangle((332, 730, 692, 812), 41, fill=WHITE)
    # 頭部とレンズ
    circle(d, 512, 450, 240, WHITE)
    lens(d, 512, 450, 165)
    # 録画ランプ
    circle(d, 768, 256, 42, RED)
    return img


def simple():
    img = background()
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((432, 690, 592, 830), 20, fill=SHADE)
    d.rounded_rectangle((262, 780, 762, 890), 55, fill=WHITE)
    circle(d, 512, 430, 320, WHITE)
    lens(d, 512, 430, 225)
    return img


big, small = detailed(), simple()
sizes = [256, 128, 64, 48, 32, 24, 20, 16]
frames = [(small if s <= 32 else big).resize((s, s), Image.LANCZOS) for s in sizes]
frames[0].save(OUT / "icon.png")
small.resize((256, 256), Image.LANCZOS).save(OUT / "icon_window.png")
frames[0].save(OUT / "icon.ico", sizes=[(s, s) for s in sizes], append_images=frames[1:])
