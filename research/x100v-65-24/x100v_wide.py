#!/usr/bin/env python3
"""Add a 65:24 image size to an X100V 3.01 SD startup.

Usage:
    python3 x100v_wide.py STOCK_DIRECTORY NEW_DIRECTORY

STOCK_DIRECTORY holds the `ffboot.bin` and `ffinit.bin` that this repository's
builder makes from Fujifilm's own update. Every changed word is checked against
the stock image first, and the finished image must have the tested hash. The
script writes two files to a new directory. It never touches a camera.
"""

import argparse
import hashlib
import struct
import sys
import zlib
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path

import x100v_arm as arm
import x100v_icons as icons
from x100v_arm import ALWAYS, EQ, LR, NE, PC, RETURN, Item

STOCK_SHA256 = "d7762321b06e1f1af00c990edbdfbc541941a509ba5c36a5390a1fb66d0aeba7"
WIDE_SHA256 = "273e6e463097c81809e31073e7b0f08c248d981e57202efbcf500a9ab9f55cda"
LOADER_CRC = 18312  # offset in ffinit.bin of ffboot.bin's CRC32

# State. FLAG is an unused byte near the active settings; 1 selects 65:24.
FLAG = 0x1885A21
MODE = 0x1885A38  # shooting mode, first byte of the active settings
MOVIE = 0x2D

# Size codes are 7 * size + shape, with L, M, S = 0, 1, 2 and 16:9 = 2.
# Shape 4 is unused by the stock menus and stands for 65:24.
WIDE_CODES = (4, 11, 18)
MENU_ROWS = (21, 22, 23, 1, 2, 3, 4, 8, 9, 10, 11, 15, 16, 17, 18)
STOCK_ROWS = (21, 22, 23, 1, 2, 3, 8, 9, 10, 15, 16, 17)
# Width, 16:9 height, 65:24 height, rows skipped at the top.
CROPS = (
    (6240, 3512, 2304, 604),
    (4416, 2488, 1632, 428),
    (3120, 1760, 1152, 304),
)

# Space. Each area is zero in the stock image and survives start-up, which
# reloads the icon and text areas from internal flash.
CODE, CODE_END = 0x128FB20, 0x1290000
MENU_CODE = 0x3ADB700  # the menu code cannot reach CODE with one branch
LISTS, LISTS_END = 0x14C1680, 0x14C2000
ICONS, ICONS_END = 0x1E0000, 0x791064
ICON_PIECE = 0x80000  # bytes summed at start-up between two pauses

# Text. Entries "LENS 1" to "LENS 3" are never shown on a fixed-lens camera.
TEXT = 0x7A0000
SPARE_TEXTS = (0x10C8, 0x10C9, 0x10CA)
STOCK_16_9_TEXTS = (0x6C5, 0x6C8, 0x6CB)
SIZE_GLYPHS = (0xF056, 0xF057, 0xF058)  # L, M, S

# Stock routines.
PAUSE = 0x113CD20  # let other tasks run for r0 milliseconds
COPY = 0x11AA3D8
LOAD_ICONS = 0x11295C4
FINISH_TEXT = 0x1128118

LAYOUTS = 0x14B83B8
LAYOUT_SIZE = 56
WIDE_LAYOUTS = ((0, 0), (0, 1), (0, 2), (0, 3), (1, 4), (1, 5))
FINDER_HEIGHT = 0x1E9E660


@dataclass(frozen=True)
class Badge:
    """Where one style of size badge lives and how its digits are placed."""

    sources: tuple[int, int, int]  # stock 16:9 icons for L, M, S
    targets: tuple[int, int, int]  # icon numbers the 65:24 badges take
    size_right: float
    left: float
    right: float
    top: float
    bottom: float
    gap: float
    colon: float
    two: tuple[int, float, float] | None  # icon and span of a stock "2"
    six: tuple[float, float]  # span of the stock "6"


@dataclass(frozen=True)
class Menu:
    """One list of the IMAGE SIZE setting."""

    descriptor: int
    descriptors: int
    icon_words: tuple[int, ...]
    badge: Badge


MENUS = (
    Menu(
        0x1385554,
        1,
        (2, 4),
        Badge(
            (0x777, 0x774, 0x77A),
            (0x654, 0x653, 0x655),
            34.1,
            36.2,
            70.4,
            -29,
            -7,
            0.9,
            2.3,
            (0x773, 56.5, 72),
            (43.8, 53),
        ),
    ),
    Menu(
        0x139881C,
        1,
        (4,),
        Badge(
            (0x81A, 0x817, 0x81D),
            (0xBDA, 0xBDB, 0xBDD),
            36.1,
            37.2,
            78.6,
            -40,
            -8,
            1.0,
            2.6,
            None,
            (45.9, 58.1),
        ),
    ),
    Menu(
        0x13BBD14,
        2,
        (1,),
        Badge(
            (0x94C, 0x949, 0x94F),
            (0x15F, 0x61B, 0x61C),
            47.9,
            52,
            118,
            -36.9,
            -5,
            2.2,
            4.6,
            (0x948, 81, 100),
            (62, 75.6),
        ),
    ),
)
LABELLED_MENU = 0x13BBD14  # the full menu's list also has a text per row
RETIRED_ICONS = (0x59B, 0x599, 0x59A)  # adjacent drawings nothing refers to
RETIRED_SIZE = 6156


@dataclass(frozen=True)
class Change:
    address: int
    old: bytes
    new: bytes


def narrowed(layout: Sequence[int]) -> tuple[int, ...]:
    """Mask a 16:9 layout to 65:24 without moving or scaling the picture."""
    pw, ph, ow, oh, ox, oy, top, bottom, left, right, w, h, x, y = layout
    if (w, h, x, y) != (ow - left - right, oh - top - bottom, ox + left, oy + top):
        raise ValueError("layout margins do not add up")
    if abs(w * 9 - h * 16) >= 48:
        raise ValueError("layout is not 16:9")
    height = w * 24 // 65
    top += (h - height) // 2
    bottom = oh - top - height
    return pw, ph, ow, oh, ox, oy, top, bottom, left, right, w, height, x, oy + top


def layout_address(view: int, variant: int) -> int:
    return LAYOUTS + view * 0xC40 + variant * 0x188 + 2 * LAYOUT_SIZE


def icon_sum(image: bytes | bytearray) -> int:
    """Rotate-and-add checksum of the icon area, as the start-up check computes."""
    total = 0
    for (value,) in struct.iter_unpack("<I", image[ICONS:ICONS_END]):
        total = int(value) + (total << 1 & 0xFFFFFFFF | total >> 31) & 0xFFFFFFFF
    return total


# The routines. Comments give the registers each hook site hands over.


def selected(register: int) -> list[Item]:
    return [*arm.address(register, FLAG), arm.load_byte(register, register)]


def selected_for_stills(register: int, scratch: int) -> list[Item]:
    """Load 1 when 65:24 is selected and the camera is not in movie mode."""
    return [
        *arm.address(register, FLAG),
        arm.load_byte(scratch, register, MODE - FLAG),
        arm.load_byte(register, register),
        arm.compare_value(scratch, MOVIE),
        arm.mov_value(register, 0, EQ),
    ]


def crop_routine() -> list[Item]:
    """r3: encoder settings, r1: first byte of the picture, [r6 + 12]: row size."""
    items: list[Item] = [
        arm.push(0, 2, 4, LR),
        *selected(4),
        arm.compare_value(4, 1),
        (NE, "done"),
        arm.load(0, 3, 8),
        arm.load(2, 3, 0x10),
    ]
    for width, height, narrow, skipped in CROPS:
        items += [
            arm.movw(4, width),
            arm.compare(0, 4),
            (NE, f"not {width}"),
            arm.movw(4, height),
            arm.compare(2, 4),
            (NE, "done"),
            arm.movw(4, narrow),
            arm.movw(2, skipped),
            (ALWAYS, "apply"),
            f"not {width}",
        ]
    return [
        *items,
        (ALWAYS, "done"),
        "apply",
        arm.store(4, 3, 0x10),
        arm.load(0, 6, 12),
        arm.multiply_add(1, 2, 0, 1),
        "done",
        arm.store(1, 3, 0x14),
        arm.pop(0, 2, 4, PC),
    ]


def photo_details_routine() -> list[Item]:
    """r3: height about to be recorded in EXIF, [r6 + 0x2a0]: width."""
    items: list[Item] = [
        arm.push(0, 1, 2, LR),
        arm.load(0, 6, 0x2A0),
        *selected(1),
        arm.compare_value(1, 1),
        (NE, "done"),
    ]
    for width, height, narrow, _ in CROPS:
        items += [
            arm.movw(1, width),
            arm.compare(0, 1),
            (NE, f"not {width}"),
            arm.movw(1, height),
            arm.compare(3, 1),
            (NE, "done"),
            arm.movw(3, narrow),
            (ALWAYS, "done"),
            f"not {width}",
        ]
    return [*items, "done", arm.store(3, 6, 0x2A4), arm.pop(0, 1, 2, PC)]


def layout_routine(table: int) -> list[Item]:
    """r1: stock layout about to be copied. Continues into the stock copy."""
    return [
        arm.push(2, 3),
        *selected_for_stills(2, 3),
        arm.compare_value(2, 1),
        (NE, "stock"),
        *arm.address(2, table),
        arm.mov_value(3, len(WIDE_LAYOUTS)),
        "next",
        0xE492C000 | 4 + LAYOUT_SIZE,  # ldr ip, [r2], #60
        arm.compare(12, 1),
        arm.subtract(1, 2, LAYOUT_SIZE, EQ),
        (EQ, "stock"),
        0xE2533001,  # subs r3, r3, #1
        (NE, "next"),
        "stock",
        arm.pop(2, 3),
    ]


def focus_grid_routine() -> list[Item]:
    """r0, r1: grid size, r4: shape. Five rows of points fit 65:24, not seven."""
    return [
        *selected_for_stills(2, 3),
        arm.load_half(3, 4),
        arm.compare_value(2, 1),
        arm.compare_value(3, 9, EQ),
        arm.load_half(3, 4, 2),
        arm.compare_value(3, 16, EQ),
        arm.mov_value(0, 5, EQ),
        0xE8850003,  # stm r5, {r0, r1}
        RETURN,
    ]


def apply_routine() -> list[Item]:
    """[r5 + 5]: chosen shape. Set FLAG and hand 16:9 to the stock code."""
    return [
        arm.load_byte(0, 5, 5),
        *arm.address(1, FLAG),
        arm.compare_value(0, 4),
        arm.mov_value(2, 1, EQ),
        arm.mov_value(2, 0, NE),
        arm.store_byte(2, 1),
        arm.mov_value(0, 2, EQ),
        RETURN,
    ]


def current_routine() -> list[Item]:
    """[fp - 42]: active shape. Report 65:24 so the menu highlights its row."""
    return [
        arm.load_byte(12, 11, -42),
        *selected(1),
        arm.compare_value(1, 1),
        arm.compare_value(12, 2, EQ),
        arm.mov_value(12, 4, EQ),
        RETURN,
    ]


def available_routine() -> list[Item]:
    """r0: setting, r1: value. 65:24 is allowed whenever 16:9 is."""
    return [
        arm.movw(3, 0x3BF),
        arm.compare(0, 3),
        (NE, "other"),
        arm.compare_value(1, 4),
        arm.compare_value(1, 11, NE),
        arm.compare_value(1, 18, NE),
        arm.subtract(1, 1, 2, EQ),
        "other",
        arm.mov(4, 1),
        RETURN,
    ]


def frames_left_routine() -> list[Item]:
    """r3: shape for the frames-left estimate, which treats 65:24 as 16:9."""
    return [
        arm.compare_value(3, 4),
        arm.mov_value(3, 2, EQ),
        arm.store_byte(3, 2),
        RETURN,
    ]


def finder_routine(factors: int) -> list[Item]:
    """Point r1 at the optical finder's frame height; keep the condition flags."""
    return [
        *arm.address(0, FLAG),
        arm.load_byte(0, 0),
        *arm.address(1, factors),
        0xE0811100,  # add r1, r1, r0, lsl #2
        RETURN,
    ]


def finder_entry(at: int, register: int, routine: int) -> bytes:
    """Load the frame height into one float register, changing nothing else."""
    load = 0xED910A00 | (register & 1) << 22 | register >> 1 << 12
    return struct.pack(
        "<4I",
        arm.push(0, 1, LR),
        arm.branch(at + 4, routine, link=True),
        load,
        arm.pop(0, 1, PC),
    )


def pixel_line_routine() -> list[Item]:
    """r6: height for the full menu's "6240x3512(22M)" line."""
    items: list[Item] = [arm.mov(5, 1), *selected(1), arm.compare_value(1, 1)]
    items.append(arm.RETURN_IF_DIFFERENT)
    for _, height, narrow, _ in CROPS:
        items += [arm.movw(2, height), arm.compare(6, 2), arm.movw(6, narrow, EQ)]
    return [*items, RETURN]


def text_routine(at: int, labels: int) -> bytes:
    """After a language loads, point three spare entries at our own labels."""
    return arm.assemble(
        at,
        [
            0xE92D50F0,  # push {r4-r7, ip, lr}
            arm.branch(at + 4, FINISH_TEXT, link=True),
            *arm.address(1, labels),
            *arm.address(2, TEXT + 8 * SPARE_TEXTS[0]),
            0xE89110F8,  # ldm r1, {r3-r7, ip}
            0xE88210F8,  # stm r2, {r3-r7, ip}
            0xE8BD90F0,  # pop {r4-r7, ip, pc}
        ],
    )


def keep_icons_routine(at: int, total: int) -> bytes:
    """Skip the flash reload only when the card's icon area is intact.

    The stock reload waits for the flash and lets other tasks run. This sum
    must pause too: holding the processor here for its whole length can keep
    the settings from being set up before the display code needs them.
    """
    head: list[Item] = [
        arm.push(4, 5, 6, 7, 8, LR),
        *arm.address(4, ICONS),
        *arm.address(5, ICONS_END),
        arm.mov_value(6, 0),
    ]
    piece = at + 4 * len(head)
    items: list[Item] = [
        *head,
        "piece",
        arm.mov_value(0, 1),
        arm.branch(piece + 4, PAUSE, link=True),  # 1 ms
        0xE2847702,  # add r7, r4, #ICON_PIECE
        arm.compare(7, 5),
        0x81A07005,  # movhi r7, r5
        "next",
        0xE4943004,  # ldr r3, [r4], #4
        0xE0836FE6,  # add r6, r3, r6, ror #31
        arm.compare(4, 7),
        (NE, "next"),
        arm.compare(4, 5),
        (NE, "piece"),
        *arm.address(3, total),
        arm.compare(6, 3),
        arm.mov_value(0, 0, EQ),
        0x08BD81F0,  # popeq {r4-r8, pc}
        arm.pop(4, 5, 6, 7, 8, LR),
    ]
    code = arm.assemble(at, items)
    return code + struct.pack("<I", arm.branch(at + len(code), LOAD_ICONS))


def label_table(at: int) -> bytes:
    """Three text entries, their string records and "<size>  65:24" in UTF-16."""
    strings = at + 24 + 36
    table = b"".join(
        struct.pack("<2I", 0x10154, at + 24 + 12 * index) for index in range(3)
    )
    table += b"".join(
        struct.pack("<3I", strings + 18 * index, 0x640064, 0) for index in range(3)
    )
    for glyph in SIZE_GLYPHS:
        table += struct.pack("<9H", glyph, *map(ord, "  65:24"), 0)
    return table + bytes(-len(table) % 4)


def badge_icon(image: bytes, badge: Badge, size: int) -> bytes:
    """Draw one badge from the user's own icons plus the missing digits."""

    def drawing(icon: int, left: float, right: float) -> list[icons.Path]:
        found = icons.blocks(image, icons.icon_address(image, icon))[1:]
        paths = [
            path
            for _, commands, values in found
            for path in icons.split(commands, values)
        ]
        inside = [
            path
            for path in paths
            if icons.bounds(path)[0] >= left - 0.2
            and icons.bounds(path)[1] <= right + 0.2
        ]
        return sorted(inside, key=lambda path: icons.bounds(path)[0])

    frame, letter = drawing(badge.sources[size], 0, badge.size_right)
    six = drawing(badge.sources[0], *badge.six)
    two = drawing(*badge.two) if badge.two else [icons.SQUARE_TWO]
    if len(six) != 2 or len(two) != 1:
        raise ValueError("stock badge has an unexpected drawing")
    paths = [icons.oriented(frame, solid=True), icons.oriented(letter, solid=False)]
    width = (badge.right - badge.left - badge.colon - 4 * badge.gap) / 4
    height = badge.bottom - badge.top
    x = badge.left
    for digit in (six, [icons.FIVE], None, two, icons.FOUR):
        if digit is None:
            half = height * 0.155 / 2
            for part in (0.30, 0.68):
                y = badge.top + height * part
                dot = icons.polygon(
                    (x, y - half),
                    (x + badge.colon, y - half),
                    (x + badge.colon, y + half),
                    (x, y + half),
                )
                paths.append(icons.oriented(dot, solid=True))
            x += badge.colon + badge.gap
            continue
        placed = icons.fit(digit, x, x + width, badge.top, badge.bottom)
        paths += [
            icons.oriented(path, solid=index == 0) for index, path in enumerate(placed)
        ]
        x += width + badge.gap
    address = icons.icon_address(image, badge.sources[0])
    return icons.pack(image, address, paths)


@dataclass
class Builder:
    """Collect checked changes to one stock image."""

    stock: bytes
    changes: list[Change] = field(default_factory=list)
    routines: dict[str, int] = field(default_factory=dict)
    position: int = CODE

    def word(self, address: int) -> int:
        return int(struct.unpack_from("<I", self.stock, address)[0])

    def put(self, address: int, new: bytes) -> None:
        end = address + len(new)
        if any(
            address < change.address + len(change.new) and change.address < end
            for change in self.changes
        ):
            raise ValueError(f"changes overlap at {address:#x}")
        self.changes.append(Change(address, self.stock[address:end], new))

    def fill(self, address: int, new: bytes, limit: int) -> None:
        """Use padding, which must be zero and inside its area."""
        if address + len(new) > limit or any(self.stock[address : address + len(new)]):
            raise ValueError(f"no free space at {address:#x}")
        self.put(address, new)

    def add(self, name: str, new: bytes) -> int:
        address = self.position
        self.fill(address, new, CODE_END)
        self.routines[name] = address
        self.position = address + len(new) + 3 & ~3
        return address

    def routine(self, name: str, items: Sequence[Item]) -> int:
        return self.add(name, arm.assemble(self.position, items))

    def replace(self, address: int, old: int, new: int) -> None:
        if self.word(address) != old:
            raise ValueError(f"unexpected instruction at {address:#x}")
        self.put(address, struct.pack("<I", new))

    def hook(self, address: int, old: int, name: str) -> None:
        target = self.routines[name]
        self.replace(address, old, arm.branch(address, target, link=True))

    def image(self) -> bytes:
        result = bytearray(self.stock)
        for change in self.changes:
            result[change.address : change.address + len(change.new)] = change.new
        return bytes(result)


def add_photo(build: Builder) -> None:
    """Crop the JPEG and record its real height."""
    build.routine("crop", crop_routine())
    build.routine("photo details", photo_details_routine())
    build.hook(0x1EDC4F0, 0xE5831014, "crop")
    build.hook(0x1F581C8, 0xE58632A4, "photo details")


def add_views(build: Builder) -> None:
    """Narrow the screen, electronic and optical viewfinder frames."""
    records = b""
    for view, variant in WIDE_LAYOUTS:
        address = layout_address(view, variant)
        stock = struct.unpack_from("<14i", build.stock, address)
        records += struct.pack("<I14i", address, *narrowed(stock))
    table = build.add("layouts", records)
    height = float(struct.unpack_from("<f", build.stock, FINDER_HEIGHT)[0])
    factors = build.add(
        "finder heights", struct.pack("<2f", height, height * 128 / 195)
    )

    items = layout_routine(table)
    tail = build.position + 4 * sum(not isinstance(item, str) for item in items)
    build.routine("layout", [*items, arm.branch(tail, COPY)])
    build.routine("focus grid", focus_grid_routine())
    build.hook(0x11AB7F8, arm.branch(0x11AB7F8, COPY, link=True), "layout")
    build.hook(0x11E6354, 0xE8850003, "focus grid")
    build.routines["finder factors"] = factors


def add_setting(build: Builder) -> None:
    """Teach the IMAGE SIZE setting its three new values."""
    build.routine("apply", apply_routine())
    build.routine("current", current_routine())
    build.routine("available", available_routine())
    build.routine("frames left", frames_left_routine())
    build.hook(0x1DB7DCC, 0xE5D50005, "apply")
    build.hook(0x1DC11DC, 0xE55BC02A, "current")
    build.hook(0x1DC6E40, 0xE1A04001, "available")
    build.hook(0x1013CE4, 0xE5C23000, "frames left")
    # The framing guides choose a routine by size code; use 16:9's.
    table, wide, other = 0x3767CBC, 0x3767D18, 0x3767D20
    if build.word(table) != wide:
        raise ValueError("unexpected framing guide table")
    for code in WIDE_CODES:
        build.replace(table + 4 * (code - 2), other, wide)


def add_finder(build: Builder) -> None:
    routine = build.routine("finder", finder_routine(build.routines["finder factors"]))
    for register in (13, 14, 19):
        build.add(
            f"finder s{register}", finder_entry(build.position, register, routine)
        )
    build.hook(0x1E9E2EC, 0xED9F7ADB, "finder s14")
    build.hook(0x1E9E39C, 0xED9F7AAF, "finder s14")
    build.hook(0x1E9E40C, 0xEDDF6A93, "finder s13")
    build.hook(0x1E9E584, 0xEDDF9A35, "finder s19")


def add_labels(build: Builder) -> None:
    """Name the new rows and correct the full menu's pixel-size line."""
    labels = build.add("labels", label_table(build.position))
    build.add("load text", text_routine(build.position, labels))
    build.hook(0x1129690, arm.branch(0x1129690, FINISH_TEXT, link=True), "load text")
    build.fill(MENU_CODE, arm.assemble(MENU_CODE, pixel_line_routine()), 0x3ADC000)
    build.routines["pixel line"] = MENU_CODE
    build.hook(0x3774224, 0xE1A05001, "pixel line")


def menu_rows(build: Builder, menu: Menu, icon_table: int) -> bytes:
    """Copy the stock rows and add three, each based on its 16:9 row."""
    rows = b""
    for code in MENU_ROWS:
        source = code - 2 if code in WIDE_CODES else code
        start = icon_table + 48 * STOCK_ROWS.index(source)
        row = bytearray(build.stock[start : start + 48])
        if code in WIDE_CODES:
            size = WIDE_CODES.index(code)
            for index in menu.icon_words:
                struct.pack_into(
                    "<I", row, 4 * index, 0xFF000000 | menu.badge.targets[size]
                )
            if menu.descriptor == LABELLED_MENU:
                if struct.unpack_from("<I", row, 8)[0] != STOCK_16_9_TEXTS[size]:
                    raise ValueError("unexpected row label")
                struct.pack_into("<I", row, 8, SPARE_TEXTS[size])
        rows += row
    return rows + b"\xff" * 48


def add_menus(build: Builder) -> None:
    """Give the three IMAGE SIZE lists 15 rows instead of 12."""
    values = b"".join(struct.pack("<2I", code, 0) for code in MENU_ROWS)
    position = LISTS + len(values) + 8
    for index, menu in enumerate(MENUS):
        value_table, icon_table = struct.unpack_from(
            "<2I", build.stock, menu.descriptor + 0x14
        )
        stock = tuple(build.word(value_table + 8 * row) for row in range(12))
        if stock != STOCK_ROWS or build.word(value_table + 96) != 0x7FFFFFFE:
            raise ValueError("unexpected IMAGE SIZE list")
        if index == 0:
            ending = build.stock[value_table + 96 : value_table + 104]
            build.fill(LISTS, values + ending, LISTS_END)
        rows = menu_rows(build, menu, icon_table)
        build.fill(position, rows, LISTS_END)
        for descriptor in range(menu.descriptors):
            address = menu.descriptor + 0x20 * descriptor + 0x14
            build.put(address, struct.pack("<2I", LISTS, position))
        position += len(rows)


def add_badges(build: Builder) -> None:
    """Draw nine badges over three adjacent icons that nothing uses."""
    addresses = [icons.icon_address(build.stock, icon) for icon in RETIRED_ICONS]
    position = addresses[0]
    end = position + len(RETIRED_ICONS) * RETIRED_SIZE
    if addresses != list(range(position, end, RETIRED_SIZE)):
        raise ValueError("retired icons are not adjacent")
    pointers = {icon: position for icon in RETIRED_ICONS[1:]}
    for menu in MENUS:
        for size, icon in enumerate(menu.badge.targets):
            drawing = badge_icon(build.stock, menu.badge, size)
            if position + len(drawing) > end:
                raise ValueError("badges do not fit")
            build.put(position, drawing)
            pointers[icon] = position
            position += len(drawing)
    for icon, address in pointers.items():
        build.put(icons.TABLE + 12 * icon + 8, struct.pack("<I", address))


def add_start_up(build: Builder) -> None:
    """Keep the card's icons at start-up; must follow every icon change."""
    total = icon_sum(build.image())
    build.add("keep icons", keep_icons_routine(build.position, total))
    stock = arm.branch(0x114F8E4, LOAD_ICONS, link=True)
    build.hook(0x114F8E4, stock, "keep icons")


def add_marker(build: Builder) -> None:
    """Record "Ver3.99" in photos so they show which firmware took them."""
    build.replace(0x1127FF8, 0xE3A03001, 0xE3A03099)


def prepare(stock: bytes) -> Builder:
    build = Builder(stock)
    add_photo(build)
    add_views(build)
    add_setting(build)
    add_finder(build)
    add_labels(build)
    add_menus(build)
    add_badges(build)
    add_marker(build)
    add_start_up(build)
    return build


def main() -> None:
    parser = argparse.ArgumentParser(description="Add 65:24 to an X100V 3.01 startup")
    parser.add_argument("stock", type=Path, help="stock startup file directory")
    parser.add_argument("output", type=Path, help="new directory for the two files")
    options = parser.parse_args()
    stock = (options.stock / "ffboot.bin").read_bytes()
    loader = bytearray((options.stock / "ffinit.bin").read_bytes())
    if hashlib.sha256(stock).hexdigest() != STOCK_SHA256:
        sys.exit("ffboot.bin is not the X100V 3.01 startup image")
    if loader[LOADER_CRC : LOADER_CRC + 4] != struct.pack("<I", zlib.crc32(stock)):
        sys.exit("ffinit.bin does not belong to this ffboot.bin")
    build = prepare(stock)
    wide = build.image()
    if hashlib.sha256(wide).hexdigest() != WIDE_SHA256:
        sys.exit("the result differs from the image tested on a camera")
    struct.pack_into("<I", loader, LOADER_CRC, zlib.crc32(wide))
    options.output.mkdir(parents=True)
    (options.output / "ffboot.bin").write_bytes(wide)
    (options.output / "ffinit.bin").write_bytes(loader)
    changed = sum(old != new for old, new in zip(stock, wide, strict=True))
    print(f"{len(build.changes)} changes, {changed:,} bytes differ")
    for name, address in build.routines.items():
        print(f"  {address:#x}  {name}")


if __name__ == "__main__":
    main()
