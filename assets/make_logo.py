"""assets/perch.svg를 터미널 하프블록 픽셀로 옮겨 src/ui/logo_data.rs를 만든다.

perch.svg는 가로 7, 세로 8 단위의 격자로 그린 픽셀 아트다(원점 x=26, y=40).
LARGE는 격자 한 칸을 하프블록 픽셀 하나로 옮기고, SMALL은 아래 SMALL_ART로 직접 찍는다.
격자보다 작은 눈·부리·입은 칸에 맞춰 직접 찍는다.

사용: python3 assets/make_logo.py [미리보기.png]
"""

import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SVG = ROOT / "assets/perch.svg"
OUT = ROOT / "src/ui/logo_data.rs"
X0, Y0, UX, UY = 26, 40, 7, 8
COLS, ROWS = 30, 22
NS = "{http://www.w3.org/2000/svg}"


def cell_of(x, y):
    return int((x - X0) // UX), int((y - Y0) // UY)


def points(d):
    numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", d)]
    return list(zip(numbers[::2], numbers[1::2]))


def large():
    grid = [[None] * COLS for _ in range(ROWS)]

    def put(col, row, color):
        if 0 <= col < COLS and 0 <= row < ROWS:
            grid[row][col] = color

    def walk(element, fill):
        fill = element.get("fill", fill)
        tag = element.tag.removeprefix(NS)
        if tag == "rect":
            x, y = float(element.get("x")), float(element.get("y"))
            w, h = float(element.get("width")), float(element.get("height"))
            for row in range(ROWS):
                for col in range(COLS):
                    cx, cy = X0 + col * UX, Y0 + row * UY
                    covered = max(0, min(x + w, cx + UX) - max(x, cx)) * max(
                        0, min(y + h, cy + UY) - max(y, cy)
                    )
                    if covered * 2 >= UX * UY:
                        put(col, row, fill)
        elif tag == "circle":
            # 눈: 중심이 든 칸
            put(*cell_of(float(element.get("cx")), float(element.get("cy"))), fill)
        elif tag == "path" and element.get("fill") != "none":
            # 부리: 무게중심이 든 칸
            corners = points(element.get("d"))
            x = sum(p[0] for p in corners) / len(corners)
            y = sum(p[1] for p in corners) / len(corners)
            put(*cell_of(x, y), fill)
        elif tag == "path":
            # 입: 꺾은선을 따라 지나는 칸
            stroke = element.get("stroke")
            corners = points(element.get("d"))
            for (ax, ay), (bx, by) in zip(corners, corners[1:]):
                steps = 64
                for step in range(steps + 1):
                    t = step / steps
                    put(*cell_of(ax + (bx - ax) * t, ay + (by - ay) * t), stroke)
        for child in element:
            walk(child, fill)

    walk(ET.parse(SVG).getroot(), None)
    add_wordmark(grid, WORDMARK_COLOR)
    return [[int(c[1:], 16) if c else None for c in row] for row in grid]


# 횃대 기둥 오른쪽, 가로대 아래에 매다는 "perch" 글자(가로 3칸 글꼴, 한 칸 띄움).
WORDMARK = [
    "................x..",
    "xxx.xxx.x.x..xx.x..",
    "x.x.x.x.xx..x...xxx",
    "x.x.xxx.x...x...x.x",
    "xxx.x...x...x...x.x",
    "x...xxx.x....xx.x.x",
    "x..................",
]
WORDMARK_AT = (11, 14)  # (칸, 줄)
WORDMARK_COLOR = "#D79921"  # 부리 색


def add_wordmark(grid, color):
    left, top = WORDMARK_AT
    for row, line in enumerate(WORDMARK):
        for col, mark in enumerate(line):
            if mark == "x":
                grid[top + row][left + col] = color


# SMALL은 줄이면 1칸 윤곽선이 부서져 같은 그림을 작게 직접 찍는다.
# o 왼쪽 새, b 오른쪽 새, y 부리, g 횃대, . 빈칸. 눈은 몸에 뚫린 빈칸이다.
SMALL_ART = """
..ooo....bbb...
.o.o.o..b.b.b..
.ooyoo..bbybb..
.ooooo..bbbbbb.
..ooo....bbbb..
..o.o....b.b...
gggggggggggggg.
...gg..........
...gg..........
...gg..........
...gg..........
...gg..........
"""


def small():
    colors = {".": None, "o": 0xD65D0E, "b": 0x458588, "y": 0xD79921, "g": 0x928374}
    return [[colors[ch] for ch in line] for line in SMALL_ART.strip().splitlines()]


def table(name, pixels):
    lines = ["#[rustfmt::skip]", f"pub(super) const {name}: &[&[Option<u32>]] = &["]
    for row in pixels:
        cells = ", ".join(f"Some(0x{c:06x})" if c is not None else "None" for c in row)
        lines.append(f"    &[{cells}],")
    lines.append("];")
    return "\n".join(lines)


def preview(path, tables):
    from PIL import Image, ImageDraw

    scale = 12
    width = sum(len(t[0]) for t in tables) * scale + scale * 4
    height = max(len(t) for t in tables) * scale
    image = Image.new("RGB", (width, height), (40, 40, 40))
    draw = ImageDraw.Draw(image)
    left = 0
    for pixels in tables:
        for y, row in enumerate(pixels):
            for x, color in enumerate(row):
                if color is not None:
                    box = [left + x * scale, y * scale, left + (x + 1) * scale - 1, (y + 1) * scale - 1]
                    draw.rectangle(box, fill=f"#{color:06x}")
        left += len(pixels[0]) * scale + scale * 4
    image.save(path)


def main():
    big = large()
    tiny = small()
    OUT.write_text(
        "// 생성 파일 — assets/make_logo.py로 다시 만든다\n\n"
        + table("LARGE", big)
        + "\n\n"
        + table("SMALL", tiny)
        + "\n",
        encoding="utf-8",
    )
    if len(sys.argv) > 1:
        preview(sys.argv[1], [big, tiny])


if __name__ == "__main__":
    main()
