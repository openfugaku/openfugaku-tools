"""Line icons: a grid of 24 x 24, one stroke width, round ends.

icons.py OUTPUT.h             the drawings as bytes and the firmware image numbers they replace
icons.py --preview PAGE.html  all drawings on one page
"""

import math
import pathlib
import sys

Command = tuple[float, ...]
Drawing = list[Command]
Point = tuple[float, float]

K = 0.5523
ST = 1.6  # stroke width in grid units (text.c draws with the same)


def line(*p: Point) -> Drawing:
    return [(2, *p[0]), *((4, *q) for q in p[1:])]


def closed(*p: Point) -> Drawing:
    return [*line(*p), (0,)]


def circle(x: float, y: float, r: float) -> Drawing:
    k = r * K
    return [
        (2, x + r, y),
        (12, x + r, y + k, x + k, y + r, x, y + r),
        (12, x - k, y + r, x - r, y + k, x - r, y),
        (12, x - r, y - k, x - k, y - r, x, y - r),
        (12, x + k, y - r, x + r, y - k, x + r, y),
        (0,),
    ]


def rounded(x: float, y: float, b: float, h: float, r: float) -> Drawing:
    k = r * (1 - K)
    X, Y = x + b, y + h
    return [
        (2, x + r, y),
        (4, X - r, y),
        (12, X - k, y, X, y + k, X, y + r),
        (4, X, Y - r),
        (12, X, Y - k, X - k, Y, X - r, Y),
        (4, x + r, Y),
        (12, x + k, Y, x, Y - k, x, Y - r),
        (4, x, y + r),
        (12, x, y + k, x + k, y, x + r, y),
        (0,),
    ]


def arc(
    x: float, y: float, r: float, a: float, b: float, start: bool = True
) -> Drawing:
    """An arc from a to b degrees (0 = right, clockwise)."""
    n = max(1, math.ceil(abs(b - a) / 90))
    w = math.radians((b - a) / n)
    t = 4 / 3 * math.tan(w / 4) * r
    o: Drawing = []
    p = math.radians(a)
    if start:
        o.append((2, x + r * math.cos(p), y + r * math.sin(p)))
    for _ in range(n):
        q = p + w
        o.append((
            12,
            x + r * math.cos(p) - t * math.sin(p),
            y + r * math.sin(p) + t * math.cos(p),
            x + r * math.cos(q) + t * math.sin(q),
            y + r * math.sin(q) - t * math.cos(q),
            x + r * math.cos(q),
            y + r * math.sin(q),
        ))
        p = q
    return o


def curve(x: float, y: float, *c: Command) -> Drawing:
    return [(2, x, y), *((12, *q) for q in c)]


def corners(m: float = 3, length: float = 4.5, r: float = 1.5) -> Drawing:
    """Four picture corners."""
    a, b = m, 24 - m
    o: Drawing = []
    for x, y, sx, sy in ((a, a, 1, 1), (b, a, -1, 1), (b, b, -1, -1), (a, b, 1, -1)):
        o += [
            (2, x, y + sy * length),
            (4, x, y + sy * r),
            (12, x, y + sy * r * (1 - K), x + sx * r * (1 - K), y, x + sx * r, y),
            (4, x + sx * length, y),
        ]
    return o


def dot(x: float, y: float) -> Drawing:
    """A very short line with round ends."""
    return [(2, x, y), (4, x + 0.01, y)]


# Letters for the icons: width and drawing, 7 units high
LETTERS: dict[str, tuple[float, Drawing]] = {
    "0": (
        4,
        curve(
            2,
            0,
            (3.3, 0, 4, 1.2, 4, 3.5),
            (4, 5.8, 3.3, 7, 2, 7),
            (0.7, 7, 0, 5.8, 0, 3.5),
            (0, 1.2, 0.7, 0, 2, 0),
        )
        + [(0,)],
    ),
    "1": (2, line((0.2, 1.4), (1.9, 0), (1.9, 7))),
    "2": (
        4,
        curve(
            0.1,
            1.8,
            (0.3, 0.7, 1, 0, 2.1, 0),
            (3.2, 0, 3.9, 0.7, 3.9, 1.8),
            (3.9, 3.2, 1.6, 4.6, 0, 7),
        )
        + [(4, 4, 7)],
    ),
    "3": (
        4,
        line((0.2, 0), (3.8, 0), (1.9, 2.7))
        + curve(
            1.9,
            2.7,
            (3.2, 2.7, 4, 3.6, 4, 4.8),
            (4, 6.1, 3.1, 7, 1.9, 7),
            (1, 7, 0.4, 6.6, 0, 6),
        ),
    ),
    "4": (4.2, line((3.1, 7), (3.1, 0), (0, 5), (4.2, 5))),
    "5": (
        4,
        line((3.7, 0), (0.6, 0), (0.3, 3.1))
        + curve(
            0.3,
            3.1,
            (0.8, 2.7, 1.3, 2.5, 2, 2.5),
            (3.2, 2.5, 4, 3.5, 4, 4.7),
            (4, 6.1, 3.1, 7, 1.9, 7),
            (1, 7, 0.4, 6.6, 0, 6.1),
        ),
    ),
    "8": (
        4,
        curve(
            2,
            3.2,
            (1, 3.2, 0.3, 2.5, 0.3, 1.6),
            (0.3, 0.7, 1, 0, 2, 0),
            (3, 0, 3.7, 0.7, 3.7, 1.6),
            (3.7, 2.5, 3, 3.2, 2, 3.2),
            (0.8, 3.2, 0, 4, 0, 5.1),
            (0, 6.2, 0.8, 7, 2, 7),
            (3.2, 7, 4, 6.2, 4, 5.1),
            (4, 4, 3.2, 3.2, 2, 3.2),
        ),
    ),
    "H": (
        4.2,
        line((0, 0), (0, 7)) + line((4.2, 0), (4.2, 7)) + line((0, 3.4), (4.2, 3.4)),
    ),
    "L": (3.4, line((0, 0), (0, 7), (3.4, 7))),
    "M": (5.2, line((0, 7), (0, 0), (2.6, 4.4), (5.2, 0), (5.2, 7))),
    "R": (
        4,
        line((0, 7), (0, 0), (2, 0))
        + curve(2, 0, (3.2, 0, 3.9, 0.8, 3.9, 1.9), (3.9, 3, 3.2, 3.8, 2, 3.8))
        + [(4, 0, 3.8)]
        + line((2.1, 3.8), (4, 7)),
    ),
    "I": (0.01, line((0, 0), (0, 7))),
    "S": (
        3.9,
        curve(
            3.7,
            1.4,
            (3.4, 0.5, 2.8, 0, 1.9, 0),
            (0.9, 0, 0.2, 0.7, 0.2, 1.7),
            (0.2, 4, 3.9, 2.9, 3.9, 5.2),
            (3.9, 6.3, 3.1, 7, 2, 7),
            (0.9, 7, 0.2, 6.4, 0, 5.5),
        ),
    ),
    "O": (
        4.6,
        curve(
            2.3,
            0,
            (3.8, 0, 4.6, 1.4, 4.6, 3.5),
            (4.6, 5.6, 3.8, 7, 2.3, 7),
            (0.8, 7, 0, 5.6, 0, 3.5),
            (0, 1.4, 0.8, 0, 2.3, 0),
        )
        + [(0,)],
    ),
    "W": (6.2, line((0, 0), (1.5, 7), (3.1, 1.6), (4.7, 7), (6.2, 0))),
    "B": (
        3.8,
        line((0, 3.3), (2, 3.3))
        + curve(2, 3.3, (3.1, 3.3, 3.8, 4, 3.8, 5.1), (3.8, 6.2, 3.1, 7, 2, 7))
        + [
            (4, 0, 7),
            (4, 0, 0),
            (4, 1.9, 0),
            (12, 2.9, 0, 3.5, 0.7, 3.5, 1.6),
            (12, 3.5, 2.6, 2.9, 3.3, 1.9, 3.3),
        ],
    ),
    "D": (
        4.2,
        curve(1.6, 0, (3.2, 0, 4.2, 1.3, 4.2, 3.5), (4.2, 5.7, 3.2, 7, 1.6, 7))
        + [(4, 0, 7), (4, 0, 0), (4, 1.6, 0)],
    ),
    "F": (3.4, line((3.4, 0), (0, 0), (0, 7)) + line((0, 3.4), (2.9, 3.4))),
    "A": (4.8, line((0, 7), (2.4, 0), (4.8, 7)) + line((0.8, 4.8), (4, 4.8))),
    "K": (4, line((0, 0), (0, 7)) + line((3.9, 0), (0, 4)) + line((1.4, 2.7), (4, 7))),
    "T": (4, line((0, 0), (4, 0)) + line((2, 0), (2, 7))),
    "P": (
        3.9,
        line((0, 7), (0, 0), (2, 0))
        + curve(2, 0, (3.2, 0, 3.9, 0.8, 3.9, 1.9), (3.9, 3, 3.2, 3.8, 2, 3.8))
        + [(4, 0, 3.8)],
    ),
    "U": (
        4.2,
        [
            (2, 0, 0),
            (4, 0, 4.6),
            (12, 0, 6.1, 0.8, 7, 2.1, 7),
            (12, 3.4, 7, 4.2, 6.1, 4.2, 4.6),
            (4, 4.2, 0),
        ],
    ),
    "d": (
        3.6,
        line((3.6, 0), (3.6, 7))
        + curve(
            3.6,
            4.8,
            (3.6, 3.4, 2.9, 2.5, 1.8, 2.5),
            (0.7, 2.5, 0, 3.4, 0, 4.8),
            (0, 6.1, 0.7, 7, 1.8, 7),
            (2.9, 7, 3.6, 6.1, 3.6, 4.8),
        ),
    ),
    "v": (3.6, line((0, 2.5), (1.8, 7), (3.6, 2.5))),
}
FINE = (99,)  # the rest of a drawing uses a thinner line


def parts(z: Drawing) -> list[tuple[float, Drawing]]:
    """The strokes of a drawing with their widths."""
    if FINE not in z:
        return [(ST, z)]
    i = z.index(FINE)
    return [(ST, z[:i]), (1.15, z[i + 1 :])]


def placed(z: Drawing, s: float, x: float, y: float) -> Drawing:
    return [
        (q[0], *(v * s + (y if i % 2 else x) for i, v in enumerate(q[1:]))) for q in z
    ]


def word(
    t: str, x: float, y: float, h: float, anchor: int = 1, gap: float = 1.9
) -> Drawing:
    """Letters of height h below y; anchor 0 left, 1 centre, 2 right."""
    s = h / 7
    b = sum(LETTERS[c][0] for c in t) * s + gap * s * (len(t) - 1)
    x -= b * anchor / 2
    o: Drawing = []
    for c in t:
        o += placed(LETTERS[c][1], s, x, y)
        x += (LETTERS[c][0] + gap) * s
    return o


def timer(t: str) -> Drawing:
    return (
        arc(10, 11.4, 7.2, (92 if len(t) > 1 else 70), 322)
        + line((10, 11.4), (7, 8.4))
        + line((10, 4.2), (10, 2))
        + line((8, 2), (12, 2))
        + word(t, 22.6, 13.6, 8.4, 2)
    )


def burst(t: str = "") -> Drawing:
    return (
        rounded(2.4, 8.4, 14, 12.8, 2.2)
        + [
            (2, 6.4, 5.2),
            (4, 17, 5.2),
            (12, 18.6, 5.2, 19.6, 6.2, 19.6, 7.8),
            (4, 19.6, 16.6),
        ]
        + [
            (2, 10.2, 2),
            (4, 19.4, 2),
            (12, 21.4, 2, 22.6, 3.2, 22.6, 5.2),
            (4, 22.6, 12.6),
        ]
        + ([FINE, *word(t, 9.4, 11.5, 6.6 if len(t) < 2 else 6)] if t else [])
    )


def bracket(t: str, h: float = 5.6) -> Drawing:
    return (
        rounded(1.6, 8, 17.4, 12.4, 2.2)
        + [
            (2, 6, 4.4),
            (4, 19, 4.4),
            (12, 21.2, 4.4, 22.4, 5.6, 22.4, 7.8),
            (4, 22.4, 16.6),
        ]
        + [FINE]
        + word(t, 10.3, 14.2 - h / 2, h)
    )


def rays(x: float, y: float, a: float, b: float, n: int = 8) -> Drawing:
    drawing: Drawing = []
    for i in range(n):
        c, d = math.cos(math.radians(360 / n * i)), math.sin(math.radians(360 / n * i))
        drawing += line((x + a * c, y + a * d), (x + b * c, y + b * d))
    return drawing


flash = closed((13, 3), (6, 13.5), (11, 13.5), (10, 21), (17.5, 10), (12.2, 10))
face = circle(12, 8, 4.1) + curve(
    4.6, 20.4, (5.4, 16.6, 8.2, 14.8, 12, 14.8), (15.8, 14.8, 18.6, 16.6, 19.4, 20.4)
)
eye = (
    curve(
        2.5,
        12,
        (5, 7.6, 8.3, 5.8, 12, 5.8),
        (15.7, 5.8, 19, 7.6, 21.5, 12),
        (19, 16.4, 15.7, 18.2, 12, 18.2),
        (8.3, 18.2, 5, 16.4, 2.5, 12),
    )
    + [(0,)]
    + circle(12, 12, 2.7)
)
cloud = curve(
    7,
    18.5,
    (4.6, 18.5, 3, 17, 3, 15),
    (3, 13, 4.6, 11.4, 6.7, 11.4),
    (7.3, 8.6, 9.4, 7, 12, 7),
    (15, 7, 17.2, 9, 17.5, 11.8),
    (19.6, 12, 21, 13.3, 21, 15.1),
    (21, 17, 19.5, 18.5, 17.4, 18.5),
) + [(4, 7, 18.5), (0,)]
camera = (
    rounded(2.8, 7, 18.4, 12.6, 2.4)
    + line((8, 7), (9.4, 4.4), (14.6, 4.4), (16, 7))
    + circle(12, 13.2, 3.5)
)
plane = curve(12, 2.8, (13, 2.8, 13.6, 4, 13.6, 5.4)) + [
    (4, 13.6, 9.2),
    (4, 21, 14),
    (4, 21, 16),
    (4, 13.6, 13.6),
    (4, 13.6, 18),
    (4, 16, 20),
    (4, 16, 21.4),
    (4, 12, 20.2),
    (4, 8, 21.4),
    (4, 8, 20),
    (4, 10.4, 18),
    (4, 10.4, 13.6),
    (4, 3, 16),
    (4, 3, 14),
    (4, 10.4, 9.2),
    (4, 10.4, 5.4),
    (12, 10.4, 4, 11, 2.8, 12, 2.8),
    (0,),
]


def wave(y: float) -> Drawing:
    return curve(
        2.8,
        y,
        (5.1, y - 2.6, 7.4, y - 2.6, 9.7, y),
        (12, y + 2.6, 14.3, y + 2.6, 16.6, y),
        (18, y - 1.6, 19.6, y - 1.9, 21.2, y - 1),
    )


# name: (drawing, image numbers of the firmware)
ICONS: dict[str, tuple[Drawing, list[int]]] = {
    "Self-timer 10 s": (timer("10"), [0xC2C, 0xAA2, 0x706, 0xB2F]),
    "Self-timer 5 s": (timer("5"), [0x707]),
    "Self-timer 3 s": (timer("3"), [0x708]),
    "Self-timer 2 s": (timer("2"), [0xAA3, 0xB2E]),
    "Burst": (burst(), [0x50B]),
    "Burst H": (burst("H"), [0x50C]),
    "Burst M": (burst("M"), [0x50E]),
    "Burst L": (burst("L"), [0x50F]),
    "Burst 14": (burst("14"), [0x511]),
    "Burst 11": (burst("11"), [0x512]),
    "Burst 8": (burst("8"), [0x513]),
    "Burst 5": (burst("5"), [0x514]),
    "Burst 4": (burst("4"), [0x515]),
    "Burst 3": (burst("3"), [0x516]),
    "ISO bracket": (bracket("ISO"), [0x520]),
    "WB bracket": (bracket("WB"), [0x522]),
    "DR bracket": (bracket("DR"), [0x523]),
    "Focus bracket": (bracket("AF"), [0x524]),
    "HDR": (bracket("HDR", 4.8), [0xB0E]),
    "BKT": (word("BKT", 12, 7.4, 9), [0xB0D]),
    "Adv": (word("Adv", 12, 7.4, 9), [0xB0F]),
    "Trash": (
        line((4, 6.4), (20, 6.4))
        + line((9, 6.4), (9, 3.4), (15, 3.4), (15, 6.4))
        + [
            (2, 5.8, 6.4),
            (4, 6.7, 19),
            (12, 6.8, 20.2, 7.6, 21, 8.8, 21),
            (4, 15.2, 21),
            (12, 16.4, 21, 17.2, 20.2, 17.3, 19),
            (4, 18.2, 6.4),
        ]
        + line((10, 10.4), (10.2, 17))
        + line((14, 10.4), (13.8, 17)),
        [0xF93, 0x17B],
    ),
    "Multiple exposure": (
        rounded(3, 3, 12.5, 12.5, 2) + rounded(8.5, 8.5, 12.5, 12.5, 2),
        [0x52C],
    ),
    "Flash": (flash, [0x581, 0xAF6]),
    "Flash off": (flash + line((4, 4), (20, 20)), [0x57F]),
    "Face": (face, [0x54B, 0x54C, 0xAE9]),
    "Eye": (eye, [0x548, 0xAE6]),
    "Right eye": (
        placed(eye, 0.7, -1.2, 3.4) + word("R", 22.4, 8.4, 7, 2),
        [0x549, 0xAE7],
    ),
    "Left eye": (
        placed(eye, 0.7, 8.4, 3.4) + word("L", 1.6, 8.4, 7, 0),
        [0x54A, 0xAE8],
    ),
    "Animal": (
        curve(
            5,
            4.2,
            (4.6, 8, 4.4, 10, 4.4, 12.6),
            (4.4, 17.2, 7.6, 20, 12, 20),
            (16.4, 20, 19.6, 17.2, 19.6, 12.6),
            (19.6, 10, 19.4, 8, 19, 4.2),
        )
        + [(4, 14.6, 7), (12, 12.9, 6.6, 11.1, 6.6, 9.4, 7), (4, 5, 4.2), (0,)]
        + dot(9.2, 12.6)
        + dot(14.8, 12.6)
        + line((11.2, 15.6), (12, 16.3), (12.8, 15.6)),
        [0x542, 0xAEB],
    ),
    "Bird": (
        curve(
            3,
            18.5,
            (7, 18.5, 8, 16, 8, 12),
            (8, 8, 10.4, 5.6, 13.6, 5.6),
            (16.2, 5.6, 17.8, 7, 18.2, 8.8),
        )
        + [
            (4, 21, 10),
            (4, 18.2, 11.2),
            (12, 18.2, 16, 14.6, 18.5, 10.6, 18.5),
            (4, 3, 18.5),
            (0,),
        ]
        + dot(14.6, 9)
        + line((11, 18.5), (11, 21))
        + line((14, 18), (14, 21)),
        [0x543, 0xAEC],
    ),
    "Car": (
        curve(4.6, 11.4, (5.6, 7.4, 6.2, 5.8, 8, 5.8))
        + [(4, 16, 5.8), (12, 17.8, 5.8, 18.4, 7.4, 19.4, 11.4)]
        + rounded(3, 11.4, 18, 6.4, 1.8)
        + line((5.6, 17.8), (5.6, 20))
        + line((18.4, 17.8), (18.4, 20))
        + dot(6.8, 14.6)
        + dot(17.2, 14.6),
        [0x544, 0xAED],
    ),
    "Bicycle": (
        circle(5.8, 15.8, 3.6)
        + circle(18.2, 15.8, 3.6)
        + line((5.8, 15.8), (9.4, 9.6), (15, 9.6), (18.2, 15.8))
        + line((9.4, 9.6), (12.2, 15.8), (15, 9.6))
        + line((14, 6.2), (16.8, 6.2)),
        [0x545, 0xAEE],
    ),
    "Airplane": (plane, [0x546, 0xAEF, 0x5C4, 0x1CA]),
    "Train": (
        rounded(5.4, 3, 13.2, 14.6, 3)
        + line((5.4, 11), (18.6, 11))
        + dot(9, 14.4)
        + dot(15, 14.4)
        + line((8, 17.6), (5.8, 21))
        + line((16, 17.6), (18.2, 21)),
        [0x547, 0xAF0],
    ),
    "Metering multi": (
        corners(3, 5)
        + circle(12, 12, 3.2)
        + line((12, 3.4), (12, 5.6))
        + line((12, 18.4), (12, 20.6))
        + line((3.4, 12), (5.6, 12))
        + line((18.4, 12), (20.6, 12)),
        [0x444, 0xA29, 0xC35],
    ),
    "Metering center-weighted": (
        corners(3, 5) + circle(12, 12, 4.6) + dot(12, 12),
        [0x447, 0xA2C, 0xC36],
    ),
    "Metering spot": (corners(3, 5) + dot(12, 12), [0x445, 0xA2A]),
    "Metering average": (corners(3, 5), [0x446, 0xA2B, 0xC38]),
    "Wi-Fi": (
        arc(12, 18.6, 13.4, -133, -47)
        + arc(12, 18.6, 8.8, -133, -47)
        + arc(12, 18.6, 4.2, -133, -47)
        + dot(12, 18.6),
        [0x8CB, 0x5C8],
    ),
    "Bluetooth": (
        line((6.6, 7.4), (17.2, 16.6), (12, 21), (12, 3), (17.2, 7.4), (6.6, 16.6)),
        [0x5C9, 0x193],
    ),
    "Card": (
        [
            (2, 6.8, 21),
            (4, 17.2, 21),
            (12, 18.3, 21, 19, 20.3, 19, 19.2),
            (4, 19, 4.8),
            (12, 19, 3.7, 18.3, 3, 17.2, 3),
            (4, 10, 3),
            (4, 5, 8),
            (4, 5, 19.2),
            (12, 5, 20.3, 5.7, 21, 6.8, 21),
            (0,),
        ]
        + line((10.4, 6.4), (10.4, 8.8))
        + line((13, 6.4), (13, 8.8))
        + line((15.6, 6.4), (15.6, 8.8)),
        [0x78F, 0xEA],
    ),
    "Warning": (
        [
            (2, 10.6, 4.2),
            (12, 11.3, 3.1, 12.7, 3.1, 13.4, 4.2),
            (4, 21, 17.6),
            (12, 21.7, 18.8, 20.9, 20.2, 19.6, 20.2),
            (4, 4.4, 20.2),
            (12, 3.1, 20.2, 2.3, 18.8, 3, 17.6),
            (4, 10.6, 4.2),
            (0,),
        ]
        + line((12, 9.4), (12, 13.8))
        + dot(12, 16.8),
        [0x18F],
    ),
    "Temperature": (
        [(2, 9.4, 14), (4, 9.4, 5.4)]
        + arc(12, 5.4, 2.6, 180, 360, False)
        + [(4, 14.6, 14)]
        + arc(12, 17, 4, -49.5, 229.5, False)
        + line((12, 9), (12, 17)),
        [0xE9],
    ),
    "Microphone": (
        rounded(9, 2.8, 6, 11, 3)
        + [(2, 5.4, 11)]
        + [(12, 5.4, 15, 8.2, 17.4, 12, 17.4), (12, 15.8, 17.4, 18.6, 15, 18.6, 11)]
        + line((12, 17.4), (12, 21)),
        [0x6D4, 0x2CD],
    ),
    "Lock": (
        rounded(5, 10.4, 14, 10.2, 2.2)
        + [(2, 8, 10.4), (4, 8, 7.2)]
        + arc(12, 7.2, 4, 180, 360, False)
        + [(4, 16, 10.4)],
        [],
    ),
    "Check": (line((4.6, 12.6), (9.8, 17.8), (19.6, 6.8)), [0x364, 0x9A0]),
    "Play": (closed((7.4, 4.4), (19.4, 12), (7.4, 19.6)), [0x1D4, 0x2D3]),
    "Sun": (circle(12, 12, 4) + rays(12, 12, 7.2, 9.4), [0xA06, 0x853, 0xBED, 0x88C]),
    "Shade": (cloud, [0xA07, 0x854, 0xBEE, 0x88D]),
    "Bulb": (
        arc(12, 9.6, 6, 120, 420)
        + line((9, 14.8), (9, 17.6), (15, 17.6), (15, 14.8))
        + line((10.2, 20.8), (13.8, 20.8)),
        [0xBF2, 0xA0B, 0x858, 0x891],
    ),
    "Fluorescent": (
        rounded(3, 9.4, 18, 5.2, 1.6)
        + line((7, 3.4), (8.2, 6))
        + line((12, 3), (12, 6))
        + line((17, 3.4), (15.8, 6))
        + line((7, 20.6), (8.2, 18))
        + line((12, 21), (12, 18))
        + line((17, 20.6), (15.8, 18)),
        [],
    ),
    "Underwater": (wave(7) + wave(12.4) + wave(17.8), [0xBF3, 0xA0C, 0x859, 0x892]),
    "Smartphone": (
        rounded(6.4, 2.8, 11.2, 18.4, 2.2) + line((10.8, 18), (13.2, 18)),
        [0x8C6],
    ),
    "Next": (
        line((9.6, 5.2), (16.4, 12), (9.6, 18.8)),
        [0x2D1],
    ),  # the row leads to another page; uses the image of the category MY, which is shown as text
    # Around the focus area, in the order of the firmware's triangles (focus_area.h)
    "Down": (line((5, 9), (12, 15.5), (19, 9)), []),
    "Left": (line((15, 5), (8.5, 12), (15, 19)), []),
    "Right": (line((9, 5), (15.5, 12), (9, 19)), []),
    "Up": (line((5, 15), (12, 8.5), (19, 15)), []),
    # The corners of its frame: upper left, upper right, lower left, lower right
    "Corner": (arc(7.2, 7.2, 6.4, 180, 270), []),
    "Corner upper right": (arc(16.8, 7.2, 6.4, 270, 360), []),
    "Corner lower left": (arc(7.2, 16.8, 6.4, 90, 180), []),
    "Corner lower right": (arc(16.8, 16.8, 6.4, 0, 90), []),
    "Camera": (camera, [0x19B]),
    "Movie": (
        rounded(2.6, 6.4, 12.6, 11.2, 2.2)
        + [(2, 15.2, 10.4), (4, 21.2, 7.2), (4, 21.2, 16.8), (4, 15.2, 13.6)],
        [0x1D3, 0x73A],
    ),
}


def svg(drawing: Drawing, size: int) -> str:
    names = {2: "M", 4: "L", 12: "C", 0: "Z"}
    paths = ""
    for width, part in parts(drawing):
        commands = "".join(
            names[int(q[0])] + " ".join(f"{v:.3g}" for v in q[1:]) for q in part
        )
        paths += f'<path stroke-width="{width:g}" d="{commands}"/>'
    return f'<svg viewBox="0 0 24 24" width="{size}" height="{size}">{paths}</svg>'


def preview() -> str:
    style = (
        "body{margin:0;padding:34px;background:#0b0a09;color:#8d8578;font:13px sans-serif;"
        "display:grid;grid-template-columns:repeat(7,1fr);gap:26px 12px}"
        "div{display:flex;flex-direction:column;align-items:center;gap:14px}"
        "svg{fill:none;stroke:#f3ead6;stroke-linecap:round;stroke-linejoin:round}"
    )
    cells = "".join(
        f"<div>{svg(drawing, 58)}{name}</div>" for name, (drawing, _) in ICONS.items()
    )
    return f"<meta charset=utf8><style>{style}</style>{cells}"


def encode(drawing: Drawing) -> list[int]:
    """The commands and points of a drawing, in tenths of the grid."""
    data: list[int] = []
    kind = 0.0
    for command, *points in drawing:
        if command == FINE[0]:
            data.append(254)
            kind = 0
            continue
        if command == 0:
            data.append(253)
            kind = 0
            continue
        if command == 2:
            data.append(250)
            kind = 4
        elif command != kind:
            data.append(251 if command == 4 else 252)
            kind = command
        data += [max(0, min(240, round(v * 10))) for v in points]
    return [*data, 255]


def header() -> str:
    data = [value for drawing, _ in ICONS.values() for value in encode(drawing)]
    numbers = [number for _, images in ICONS.values() for number in [*images, 0]]
    return f"""\
// generated by icons.py: 250 begin, 251 lines, 252 curves, 253 close, 254 finer from here, 255 end; points in tenths of
// a grid of 24 x 24
#define ICON_DOWN 0xee{list(ICONS).index("Down"):02x}
#define ICON_CORNER 0xee{list(ICONS).index("Corner"):02x}
#ifdef ICON_DATA
const unsigned char ICON_DATA[]={{{",".join(map(str, data))}}};
#else
// image numbers of each drawing, 0 = next drawing
static const unsigned short ICON_IMAGES[]={{{",".join(f"{v:#x}" for v in numbers)},0xffff}};
#define ICON_NEXT 0xee{list(ICONS).index("Next"):02x}
#endif
"""


def main() -> None:
    if sys.argv[1] == "--preview":
        pathlib.Path(sys.argv[2]).write_text(preview())
    else:
        pathlib.Path(sys.argv[1]).write_text(header())


if __name__ == "__main__":
    main()
