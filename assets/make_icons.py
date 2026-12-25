"""Рисует логотип Axiom во всех размерах: axiom.ico (Windows) и PNG для Linux.

Только стандартная библиотека: фигуры заданы как SDF (signed distance field),
сглаживание — суперсэмплингом. Запуск: python assets/make_icons.py
"""

import math
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Плоский минимализм: тёмная плитка, белая «Λ», акцентная точка.
TILE = (0x0F, 0x0F, 0x13)
MARK = (0xF4, 0xF5, 0xFA)
DOT = (0x8B, 0x9C, 0xFF)

# Геометрия в долях стороны.
APEX, LEFT, RIGHT = (0.5, 0.285), (0.305, 0.715), (0.695, 0.715)
STROKE = 0.074
DOT_C, DOT_R = (0.5, 0.605), 0.047
CORNER = 0.226


def sd_round_rect(x, y, half, radius):
    qx, qy = abs(x - 0.5) - half + radius, abs(y - 0.5) - half + radius
    outside = math.hypot(max(qx, 0.0), max(qy, 0.0))
    return outside + min(max(qx, qy), 0.0) - radius


def sd_segment(x, y, a, b):
    px, py = x - a[0], y - a[1]
    bx, by = b[0] - a[0], b[1] - a[1]
    t = max(0.0, min(1.0, (px * bx + py * by) / (bx * bx + by * by)))
    return math.hypot(px - bx * t, py - by * t)


def color_at(x, y):
    if sd_round_rect(x, y, 0.5, CORNER) > 0:
        return None
    if math.hypot(x - DOT_C[0], y - DOT_C[1]) < DOT_R:
        return DOT
    if min(sd_segment(x, y, APEX, LEFT), sd_segment(x, y, APEX, RIGHT)) < STROKE / 2:
        return MARK
    return TILE


def render(size, ss=4, sample=color_at):
    rows = []
    for j in range(size):
        row = bytearray()
        for i in range(size):
            r = g = b = hits = 0
            for sj in range(ss):
                for si in range(ss):
                    c = sample((i + (si + 0.5) / ss) / size, (j + (sj + 0.5) / ss) / size)
                    if c:
                        r, g, b, hits = r + c[0], g + c[1], b + c[2], hits + 1
            if hits:
                row += bytes((round(r / hits), round(g / hits), round(b / hits), round(255 * hits / (ss * ss))))
            else:
                row += b"\0\0\0\0"
        rows.append(bytes(row))
    return rows


def png(size, rows):
    raw = b"".join(b"\0" + r for r in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, len(rows), 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def ico(images):
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, data in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    return head + entries + blobs


def window_icons():
    # Порядок совпадает с ui/settings.js и src/app/window_icon.rs.
    # Классика, Фарфор, Сияние, Закат, Полярная ночь.
    def blend(a, b, t):
        return tuple(round(i + (j - i) * t) for i, j in zip(a, b))

    def variant(k, x, y):
        layer = color_at(x, y)
        if k == 0 or layer is None:
            return layer
        if k == 1:
            return {TILE: (242, 245, 255), MARK: (23, 26, 48), DOT: (63, 98, 255)}[layer]
        if k == 2:
            if layer == TILE:
                return blend((43, 232, 241), (96, 42, 226), (y * 2 + x) / 3)
            return (255, 255, 255) if layer == MARK else (191, 255, 242)
        if k == 3:
            if math.hypot(x - 0.5, y - 0.5) > 0.5:
                return None
            if layer == TILE:
                return blend((255, 192, 65), (224, 36, 107), y)
            return (255, 252, 227) if layer == MARK else (76, 22, 75)
        if layer == TILE:
            return (6, 38, 45)
        return blend((69, 249, 175), (77, 201, 255), x) if layer == MARK else (255, 237, 114)

    images = [render(64, 4, lambda x, y: variant(k, x, y)) for k in range(5)]
    # Отдельные RGBA для tao и одна полоска для интерфейса. Декодер PNG не нужен.
    pixels = b"".join(row for rows in images for row in rows)
    (HERE / "window-icons.rgba.z").write_bytes(zlib.compress(pixels, 9))
    strip = [b"".join(row) for row in zip(*images)]
    (HERE.parent / "ui" / "window-icons.png").write_bytes(png(64 * len(images), strip))


def main():
    window_icons()
    cache = {}

    def get(size):
        if size not in cache:
            cache[size] = png(size, render(size, 6 if size <= 32 else 4 if size <= 256 else 2))
        return cache[size]

    (HERE / "axiom.ico").write_bytes(ico([(s, get(s)) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)]))
    linux = HERE / "linux"
    linux.mkdir(exist_ok=True)
    for size in (16, 24, 32, 48, 64, 128, 256, 512):
        (linux / f"axiom-{size}.png").write_bytes(get(size))
    (HERE / "logo-512.png").write_bytes(get(512))
    print("axiom.ico, logo-512.png и assets/linux/*.png готовы")


if __name__ == "__main__":
    main()
