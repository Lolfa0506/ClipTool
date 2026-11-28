"""Render the app icon (assets/icon.png + assets/icon.ico). Run once after changing the design."""
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
S = 1024  # supersampled canvas


def render() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    # Rounded square with a vertical red gradient.
    grad = Image.new("RGBA", (S, S))
    top, bottom = (255, 86, 99), (178, 20, 42)
    for y in range(S):
        t = y / (S - 1)
        grad.paste(tuple(int(a + (b - a) * t) for a, b in zip(top, bottom)) + (255,), (0, y, S, y + 1))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle((40, 40, S - 40, S - 40), radius=220, fill=255)
    img.paste(grad, (0, 0), mask)

    d = ImageDraw.Draw(img)
    # Viewfinder corners (capture motif).
    w, inset, arm = 64, 250, 150
    for cx, cy, sx, sy in ((inset, inset, 1, 1), (S - inset, inset, -1, 1),
                           (inset, S - inset, 1, -1), (S - inset, S - inset, -1, -1)):
        d.rounded_rectangle(sorted_box(cx, cy, cx + sx * arm, cy + sy * w), radius=w // 2, fill="white")
        d.rounded_rectangle(sorted_box(cx, cy, cx + sx * w, cy + sy * arm), radius=w // 2, fill="white")
    # Record dot.
    r = 125
    d.ellipse((S / 2 - r, S / 2 - r, S / 2 + r, S / 2 + r), fill="white")
    return img


def sorted_box(x0, y0, x1, y1):
    return (min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1))


def main() -> None:
    out = ROOT / "assets"
    out.mkdir(exist_ok=True)
    big = render()
    big.resize((256, 256), Image.LANCZOS).save(out / "icon.png")
    big.resize((256, 256), Image.LANCZOS).save(
        out / "icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    print("written", out)


if __name__ == "__main__":
    main()
