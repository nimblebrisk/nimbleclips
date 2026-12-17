"""Draws the NimbleClips icon: assets/icon.png (256 px) and assets/nimbleclips.ico."""
import math, sys
from PIL import Image, ImageDraw, ImageChops

S = 2048  # drawn large, then scaled down for smooth edges

def lerp(a, b, t): return tuple(round(x + (y - x) * t) for x, y in zip(a, b))

def make():
    top, bottom = (0x6f, 0x8f, 0xff), (0x7b, 0x4d, 0xf2)
    grad = Image.new("RGB", (S, S))
    px = grad.load()
    for y in range(S):
        for x in range(0, S):
            px[x, y] = lerp(top, bottom, min(1, (y * 0.8 + x * 0.35) / S))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, S - 1, S - 1), radius=int(S * 0.225), fill=255)
    tile = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    tile.paste(grad, (0, 0), mask)

    fg = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(fg)
    white = (255, 255, 255, 255)
    cx = cy = S / 2
    # A rewind ring, open at the top left and ending in an arrow head: the replay buffer.
    w = S * 0.075
    rc = S * 0.335 - w / 2  # radius of the line's centre
    start, end = 215, 215 + 300
    d.arc((cx - rc - w / 2, cy - rc - w / 2, cx + rc + w / 2, cy + rc + w / 2), start, end, fill=white, width=int(w))
    a = math.radians(end)
    ex, ey = cx + rc * math.cos(a), cy + rc * math.sin(a)
    d.ellipse((ex - w / 2, ey - w / 2, ex + w / 2, ey + w / 2), fill=white)
    a = math.radians(start)
    sx, sy = cx + rc * math.cos(a), cy + rc * math.sin(a)
    tx, ty = math.sin(a), -math.cos(a)          # direction of travel when going backwards
    nx, ny = math.cos(a), math.sin(a)           # outwards
    head, half = w * 2.3, w * 1.45
    d.polygon([(sx + tx * head, sy + ty * head), (sx + nx * half, sy + ny * half), (sx - nx * half, sy - ny * half)], fill=white)
    # Play triangle in the middle, with rounded corners.
    h, wid = S * 0.30, S * 0.26
    x0 = cx - wid * 0.36
    pts = [(x0, cy - h / 2), (x0, cy + h / 2), (x0 + wid, cy)]
    mx, my = sum(p[0] for p in pts) / 3, sum(p[1] for p in pts) / 3
    k = S * 0.022
    inner = []
    for px_, py_ in pts:
        dx, dy = mx - px_, my - py_
        n = math.hypot(dx, dy)
        inner.append((px_ + dx / n * k * 2.0, py_ + dy / n * k * 2.0))
    d.polygon(inner, fill=white)
    for i2 in range(3):
        p1, p2 = inner[i2], inner[(i2 + 1) % 3]
        d.line([p1, p2], fill=white, width=int(k * 2))
        d.ellipse((p1[0] - k, p1[1] - k, p1[0] + k, p1[1] + k), fill=white)
    out = Image.alpha_composite(tile, fg)
    return out

img = make()
sizes = [256, 128, 64, 48, 32, 24, 16]
imgs = {s: img.resize((s, s), Image.LANCZOS) for s in sizes}
imgs[256].save("assets/icon.png")
imgs[256].save("assets/nimbleclips.ico", sizes=[(s, s) for s in sizes], append_images=[imgs[s] for s in sizes[1:]])
# A preview on dark and light backgrounds, to judge it.
prev = Image.new("RGBA", (256 * 2 + 96 + 32 + 48 + 16 + 80, 300), (20, 22, 28, 255))
x = 20
for s in (256, 96, 48, 32, 16):
    im = img.resize((s, s), Image.LANCZOS); prev.paste(im, (x, 20), im); x += s + 20
light = Image.new("RGBA", (260, 300), (240, 240, 244, 255)); light.paste(imgs[128], (20, 20), imgs[128])
prev.paste(light, (prev.width - 260, 0))
prev.save(sys.argv[1] if len(sys.argv) > 1 else "/tmp/icon-preview.png")
