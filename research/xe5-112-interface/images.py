"""Our own vector images in the firmware's format (GVFF) as C arrays: a round dot, the battery and the categories.

  images.py OUTPUT.h

A vector image has a header of 0x38 bytes (paths, colours, gradients, box left/top/right/bottom, y upwards), 9 words per
colour (0x1b00 = solid), and per path a header, its commands (2 move, 4 line, 12 curve, 0 close) and coordinates.
"""

import pathlib
import struct
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import icons
import mark

Command = tuple[float, ...]
Path = list[Command]

EVEN_ODD = 0x1900
NON_ZERO = 0x1901
# Tintable images (format 1): the white ground becomes transparent, black takes the colour of the element, red that of
# its rim.
TINTABLE = 1
COLORS = [(1, 0, 0, 1), (0, 0, 0, 1), (1, 1, 1, 1)]
CURVE = 0.5523  # control points of a quarter circle
LINE = 1.5  # stroke width of the categories in units of their grid


def words(*values: int) -> bytes:
    return struct.pack(f"<{len(values)}I", *values)


def floats(*values: float) -> bytes:
    return struct.pack(f"<{len(values)}f", *values)


def gvff(
    width: int, height: int, paths: list[tuple[Path, int, int]], stroke: float = 0
) -> bytes:
    """`paths` holds the commands, the number of the colour and the fill rule.

    With `stroke` all paths but the ground are lines of that width with round ends.
    """
    counts = (len(paths), len(COLORS), 0, 0)
    data = b"GVFF" + words(0, 0x00010002, 0x001902CF, 0x38, *counts, 0xFFFFFFFE)
    data += floats(0, 0, width, -height)
    for color in COLORS:
        data += words(0, 0x1B00) + floats(*color) + words(0, 0xBAD00000, 0)
    for number, (path, color, rule) in enumerate(paths):
        commands = bytes([int(command[0]) for command in path])
        if not (stroke and number):  # a close at the end would join an open line
            commands += b"\0"
        points = b"".join(floats(*command[1:]) for command in path)
        length = len(commands)
        commands += bytes(4 - length % 4)  # always one to four padding bytes
        if stroke and number:
            data += words(1, 0, 1, color, 0, 0x29A, rule, 0x1801, 0x1701)
            data += floats(stroke, 10)
        else:
            data += words(2, 0, 1, 0, color, 0x29A, rule, 0x1800, 0x1700)
            data += floats(1, 10)
        data += words(length, len(points)) + commands + points
    return data


def rectangle(x: float, y: float, w: float, h: float) -> Path:
    return [(2, x, -y), (4, x + w, -y), (4, x + w, -y - h), (4, x, -y - h)]


def rounded(x: float, y: float, w: float, h: float, r: float) -> Path:
    k = r * CURVE
    right, bottom = x + w, y + h

    def curve(*p: float) -> Command:
        return (12, *(v if i % 2 == 0 else -v for i, v in enumerate(p)))

    return [
        (2, x + r, -y),
        (4, right - r, -y),
        curve(right - r + k, y, right, y + r - k, right, y + r),
        (4, right, -(bottom - r)),
        curve(right, bottom - r + k, right - r + k, bottom, right - r, bottom),
        (4, x + r, -bottom),
        curve(x + r - k, bottom, x, bottom - r + k, x, bottom - r),
        (4, x, -(y + r)),
        curve(x, y + r - k, x + r - k, y, x + r, y),
    ]


def tintable(
    width: int, height: int, *shapes: tuple[Path, int], stroke: float = 0
) -> bytes:
    ground = (rectangle(0, 0, width, height), 2, NON_ZERO)
    paths = [ground, *((path, 1, rule) for path, rule in shapes)]
    return gvff(width, height, paths, stroke)


def ellipse(x: float, y: float, a: float, b: float) -> Path:
    unit = icons.circle(0, 0, 1)
    return [
        (q[0], *(v * b + y if i % 2 else v * a + x for i, v in enumerate(q[1:])))
        for q in unit
    ]


def frame(margin: float, length: float, radius: float) -> Path:
    """The four corners of an AF frame."""
    small = icons.corners(margin / 2, length / 2, radius / 2)
    return icons.placed(small, 2, 0, 0)


# The categories of the menu for its start page: a grid of 48 x 48, one stroke width, as few lines as possible. The
# order is that of the firmware's own symbols, 0x2c9 to 0x2d3 (Movie takes the place of 0x2d2).
CATEGORIES: dict[str, Path] = {
    "Image": icons.circle(24, 17.5, 10.5)
    + icons.circle(17.2, 29.3, 10.5)
    + icons.circle(30.8, 29.3, 10.5),
    "Focus": frame(7, 9, 2.5) + icons.circle(24, 24, 4.5),
    "Photo": icons.rounded(5, 12, 38, 25, 4) + icons.circle(24, 24.5, 7.5),
    "Flash": icons.closed((27, 6), (12, 27), (23, 27), (21, 42), (36, 21), (25, 21)),
    "Audio": icons.line((8, 20), (8, 28))
    + icons.line((16, 13), (16, 35))
    + icons.line((24, 7), (24, 41))
    + icons.line((32, 13), (32, 35))
    + icons.line((40, 20), (40, 28)),
    "TC": icons.circle(24, 24, 18) + icons.line((24, 13), (24, 24), (31.5, 28.5)),
    "Setup": icons.line((6, 16), (26.5, 16))
    + icons.circle(31, 16, 4.5)
    + icons.line((35.5, 16), (42, 16))
    + icons.line((6, 32), (12.5, 32))
    + icons.circle(17, 32, 4.5)
    + icons.line((21.5, 32), (42, 32)),
    "Net": icons.circle(24, 24, 18)
    + ellipse(24, 24, 7.5, 18)
    + icons.line((6, 24), (42, 24)),
    "My": icons.closed((13, 7), (35, 7), (35, 41), (24, 32), (13, 41)),
    "Movie": icons.rounded(5, 13, 26, 22, 4)
    + icons.line((31, 21.5), (43, 15), (43, 33), (31, 26.5)),
    "Playback": icons.closed((13, 8), (40, 24), (13, 40)),
}
FIRST_CATEGORY = (
    0xA85  # a row of painted film canisters, which the interface never shows
)


def upwards(drawing: Path) -> Path:
    return [(q[0], *(-v if i % 2 else v for i, v in enumerate(q[1:]))) for q in drawing]


def category(drawing: Path) -> bytes:
    return tintable(48, 48, (upwards(drawing), NON_ZERO), stroke=LINE)


BATTERY = rounded(0, 0, 30, 15, 4) + rounded(2, 2, 26, 11, 2.2)


def point(radius: float) -> bytes:
    return tintable(24, 24, (upwards(icons.circle(12, 12, radius)), NON_ZERO))


def letter(width: int, outlines: list[Path]) -> tuple[int, int, bytes]:
    paths = ((upwards(outline), NON_ZERO) for outline in outlines)
    return width, mark.HEIGHT, tintable(width, mark.HEIGHT, *paths)


SMALL_MARK = letter(mark.SMALL_WIDTH, mark.SMALL)
IMAGES = [  # name, image number of the firmware that it takes over, width, height, data
    (
        "DOT",
        0x2CB,
        16,
        16,
        tintable(16, 16, (rounded(0.5, 0.5, 15, 15, 7.5), NON_ZERO)),
    ),
    (
        "BATTERY",
        0x2CC,
        34,
        15,
        tintable(34, 15, (BATTERY, EVEN_ODD), (rounded(31, 5, 2.5, 5, 1), NON_ZERO)),
    ),
    (
        "CHARGE",
        0x2CF,
        24,
        8,
        tintable(24, 8, (rounded(0, 0, 24, 8, 1), NON_ZERO)),
    ),
    # The points of the focus area: fine dots instead of the firmware's little boxes. Its large ones stay a little larger.
    ("FOCUS_POINT", 0x449, 24, 24, point(3)),
    ("LARGE_FOCUS_POINT", 0x448, 24, 24, point(4)),
    *(
        (f"CATEGORY_{name.upper()}", FIRST_CATEGORY + place, 48, 48, category(drawing))
        for place, (name, drawing) in enumerate(CATEGORIES.items())
    ),
    ("MARK", FIRST_CATEGORY + len(CATEGORIES), *letter(mark.LARGE_WIDTH, mark.LARGE)),
    ("SMALL_MARK", FIRST_CATEGORY + len(CATEGORIES) + 1, *SMALL_MARK),
]
# The page of the installing card (install/install.c) has only these: the small mark, a key as a full and as
# an empty shape, and the arrow for the joystick
KEY = rounded(0, 0, 156, 40, 9)
PAGE_IMAGES = [
    ("SMALL_MARK", FIRST_CATEGORY + 3, *SMALL_MARK),
    ("KEY", FIRST_CATEGORY, 156, 40, tintable(156, 40, (KEY, NON_ZERO))),
    (
        "KEY_LINE",
        FIRST_CATEGORY + 1,
        156,
        40,
        tintable(156, 40, (KEY + rounded(1.5, 1.5, 153, 37, 7.5), EVEN_ODD)),
    ),
    (
        "DOWN",
        FIRST_CATEGORY + 2,
        14,
        9,
        tintable(14, 9, (upwards([(2, 0, 0), (4, 14, 0), (4, 7, 9)]), NON_ZERO)),
    ),
]
REGISTER = """\
// Image table at 0x68d2c8, 16 bytes per image: width, height, format (1 tintable, 2 own colours), pointer. The firmware
// loads it again after the start, so the interface registers its images while drawing.
typedef struct { u16 b,h; u32 form; u64 p; } ImageEntry;
static const struct { u16 id,b,h,form; const u32* p; } OURS[]={OUR_IMAGES};
enum { IMAGES = sizeof(OURS) / sizeof(OURS[0]) };
static inline void register_image(u32 i) {
  ImageEntry* t = &((ImageEntry*)0x68d2c8)[OURS[i].id];
#ifndef INSTALL
  _Static_assert(IMAGES <= TAKEN_IMAGES, "core.h");
  if (t->p != (u64)OURS[i].p) taken_images[i] = (TakenImage){(volatile u64*)t, *(volatile u64*)t, t->p};
#endif
  t->b = OURS[i].b;
  t->h = OURS[i].h;
  t->form = OURS[i].form;
  t->p = (u64)OURS[i].p;
}
static void register_images(void) {
  if (((ImageEntry*)0x68d2c8)[OURS[0].id].p == (u64)OURS[0].p) return;
  for (u32 i = 0; i < IMAGES; i++) register_image(i);
}
"""


def header() -> str:
    return "\n".join([
        "// generated by images.py: our vector images and their entries in the image table of the firmware",
        "#ifdef INSTALL",
        *table(PAGE_IMAGES),
        "#else",
        *table(IMAGES),
        "#endif",
        REGISTER,
    ])


def table(images: list[tuple[str, int, int, int, bytes]]) -> list[str]:
    lines, entries = [], []
    for name, number, width, height, data in images:
        values = struct.unpack(f"<{len(data) // 4}I", data)
        content = ",".join(f"{value:#x}" for value in values)
        lines.append(f"#define IMAGE_{name} 0xff000{number:x}")
        lines.append(
            f"static const u32 image_{number:x}[{len(values)}] __attribute__((aligned(16)))={{{content}}};"
        )
        entries.append(f"{{{number:#x},{width},{height},{TINTABLE},image_{number:x}}}")
    return [*lines, f"#define OUR_IMAGES {','.join(entries)}"]


def main() -> None:
    pathlib.Path(sys.argv[1]).write_text(header())


if __name__ == "__main__":
    main()
