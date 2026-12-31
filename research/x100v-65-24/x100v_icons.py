"""Read and write the camera's vector icons, and draw the 65:24 badges.

An icon is a `GVFF` header followed by drawing blocks. A block carries one
command byte per path step, one to four padding bytes, then the coordinates as
floats. The padding is never zero bytes long: a command count that is already a
multiple of four is followed by four padding bytes.
"""

import struct
from collections.abc import Sequence

TABLE = 0x1EB720  # 12-byte entries: width, height, flags, address
BLOCK = b"\x9a\x02\0\0"
MOVE, LINE, CURVE = 2, 4, 12
FLOATS = {0: 0, MOVE: 2, LINE: 2, CURVE: 6}

Step = tuple[int, tuple[float, ...]]
Path = list[Step]
Point = tuple[float, float]


def icon_address(image: bytes | bytearray, icon: int) -> int:
    return int(struct.unpack_from("<I", image, TABLE + 12 * icon + 8)[0])


def blocks(
    image: bytes | bytearray, address: int
) -> list[tuple[int, bytes, tuple[float, ...]]]:
    """Return each block's address, commands and coordinates."""
    end = image.find(b"GVFF", address + 4)
    found: list[tuple[int, bytes, tuple[float, ...]]] = []
    position = address + 0x20
    while (position := image.find(BLOCK, position, end)) >= 0:
        count, size = struct.unpack_from("<2I", image, position + 24)
        start = position + 32 + (count + 4 & ~3)
        commands = bytes(image[position + 32 : position + 32 + count])
        values = struct.unpack_from(f"<{size // 4}f", image, start)
        found.append((position, commands, values))
        position = start + size
    return found


def split(commands: bytes, values: Sequence[float]) -> list[Path]:
    paths: list[Path] = []
    used = 0
    for command in commands:
        if command == MOVE:
            paths.append([])
        count = FLOATS[command]
        paths[-1].append((command, tuple(values[used : used + count])))
        used += count
    return [path for path in paths if path]


def bounds(path: Path) -> tuple[float, float, float, float]:
    """Return left, right, top and bottom, rounded to a tenth."""
    x = [value for _, values in path for value in values[::2]]
    y = [value for _, values in path for value in values[1::2]]
    return round(min(x), 1), round(max(x), 1), round(min(y), 1), round(max(y), 1)


def pack(image: bytes | bytearray, address: int, paths: Sequence[Path]) -> bytes:
    """Keep the icon's header and background; replace its last block's paths."""
    position = blocks(image, address)[-1][0]
    commands = bytes(command for path in paths for command, _ in path)
    values = [value for path in paths for _, step in path for value in step]
    header = bytearray(image[address : position + 32])
    struct.pack_into(
        "<2I", header, position - address + 24, len(commands), 4 * len(values)
    )
    padding = bytes(4 - len(commands) % 4)
    return bytes(header) + commands + padding + struct.pack(f"<{len(values)}f", *values)


def polygon(*points: Point) -> Path:
    path: Path = [(MOVE, points[0])]
    path += [(LINE, point) for point in (*points[1:], points[0])]
    return path


def oriented(path: Path, *, solid: bool) -> Path:
    """Reverse the path if needed, so solid shapes and holes keep their sense."""
    ends: list[Point] = [(step[-2], step[-1]) for _, step in path if step]
    following = [*ends[1:], ends[0]]
    area = sum(
        x0 * y1 - x1 * y0 for (x0, y0), (x1, y1) in zip(ends, following, strict=True)
    )
    if (area > 0) == solid:
        return path
    result: Path = [(MOVE, ends[-1])]
    for index in range(len(path) - 1, 0, -1):
        command, step = path[index]
        end = path[index - 1][1][-2:]
        if command == LINE:
            result.append((command, end))
        else:
            result.append((command, step[2:4] + step[0:2] + end))
    return result


def fit(
    paths: Sequence[Path], left: float, right: float, top: float, bottom: float
) -> list[Path]:
    boxes = [bounds(path) for path in paths]
    x0, x1 = min(box[0] for box in boxes), max(box[1] for box in boxes)
    y0, y1 = min(box[2] for box in boxes), max(box[3] for box in boxes)
    sx, sy = (right - left) / (x1 - x0), (bottom - top) / (y1 - y0)
    dx, dy = left - x0 * sx, top - y0 * sy
    return [
        [
            (
                command,
                tuple(
                    value * sy + dy if index % 2 else value * sx + dx
                    for index, value in enumerate(step)
                ),
            )
            for command, step in path
        ]
        for path in paths
    ]


# Digits the stock badges do not contain, drawn in a unit square.
FIVE: Path = [
    (MOVE, (0.92, 1)),
    (LINE, (0.12, 1)),
    (LINE, (0.05, 0.44)),
    (LINE, (0.33, 0.44)),
    (CURVE, (0.36, 0.50, 0.42, 0.53, 0.50, 0.53)),
    (CURVE, (0.62, 0.53, 0.68, 0.46, 0.68, 0.35)),
    (CURVE, (0.68, 0.20, 0.62, 0.12, 0.49, 0.12)),
    (CURVE, (0.38, 0.12, 0.33, 0.18, 0.32, 0.28)),
    (LINE, (0, 0.28)),
    (CURVE, (0.01, 0.10, 0.17, 0, 0.49, 0)),
    (CURVE, (0.83, 0, 1, 0.13, 1, 0.35)),
    (CURVE, (1, 0.54, 0.87, 0.655, 0.63, 0.655)),
    (CURVE, (0.53, 0.655, 0.44, 0.64, 0.37, 0.60)),
    (LINE, (0.40, 0.87)),
    (LINE, (0.92, 0.87)),
    (LINE, (0.92, 1)),
]
FOUR: list[Path] = [
    polygon(
        (0.46, 1),
        (0.82, 1),
        (0.82, 0.36),
        (1, 0.36),
        (1, 0.23),
        (0.82, 0.23),
        (0.82, 0),
        (0.52, 0),
        (0.52, 0.23),
        (0, 0.23),
        (0, 0.36),
    ),
    polygon((0.52, 0.36), (0.52, 0.78), (0.26, 0.36)),
]
SQUARE_TWO: Path = polygon(
    (0, 1),
    (0.78, 1),
    (1, 0.90),
    (1, 0.58),
    (0.36, 0.20),
    (0.36, 0.13),
    (1, 0.13),
    (1, 0),
    (0, 0),
    (0, 0.28),
    (0.66, 0.64),
    (0.66, 0.87),
    (0.34, 0.87),
    (0.34, 0.70),
    (0, 0.70),
)
