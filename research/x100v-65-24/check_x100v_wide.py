#!/usr/bin/env python3
"""Run the camera's own code on a 65:24 startup image and compare with stock.

Usage:
    uv run --with unicorn check_x100v_wide.py STOCK STARTUP WIDE [--omissions]

STOCK is the directory given to x100v_wide.py and WIDE the one it wrote.
STARTUP is an `sd-boot-v1-startup` directory; its `ffdata.bin` supplies the
language texts. All three derive from Fujifilm's update; no camera data is
used. `--omissions` also removes each change in turn and requires a failure.
"""

import argparse
import multiprocessing
import random
import struct
import sys
from collections import Counter
from collections.abc import Callable, Iterable, Sequence
from itertools import pairwise
from pathlib import Path

import x100v_arm as arm
import x100v_icons as icons
import x100v_wide as wide
from unicorn import (
    UC_ARCH_ARM,
    UC_HOOK_CODE,
    UC_HOOK_MEM_READ,
    UC_HOOK_MEM_WRITE,
    UC_MODE_ARM,
    Uc,
    UcError,
)
from unicorn.arm_const import (
    UC_ARM_REG_C1_C0_2,
    UC_ARM_REG_CPSR,
    UC_ARM_REG_FPEXC,
    UC_ARM_REG_LR,
    UC_ARM_REG_PC,
    UC_ARM_REG_R0,
    UC_ARM_REG_R1,
    UC_ARM_REG_R2,
    UC_ARM_REG_R3,
    UC_ARM_REG_R4,
    UC_ARM_REG_R5,
    UC_ARM_REG_R6,
    UC_ARM_REG_R7,
    UC_ARM_REG_R8,
    UC_ARM_REG_R9,
    UC_ARM_REG_R10,
    UC_ARM_REG_R11,
    UC_ARM_REG_R12,
    UC_ARM_REG_S13,
    UC_ARM_REG_S14,
    UC_ARM_REG_S19,
    UC_ARM_REG_SP,
)

R = (
    UC_ARM_REG_R0,
    UC_ARM_REG_R1,
    UC_ARM_REG_R2,
    UC_ARM_REG_R3,
    UC_ARM_REG_R4,
    UC_ARM_REG_R5,
    UC_ARM_REG_R6,
    UC_ARM_REG_R7,
    UC_ARM_REG_R8,
    UC_ARM_REG_R9,
    UC_ARM_REG_R10,
    UC_ARM_REG_R11,
    UC_ARM_REG_R12,
)
SAVED = R[4:12]

WORK, STACK, STOP = 0x7000000, 0x8000000, 0x9000000
ACTIVE = wide.MODE  # active settings
SIZE, SHAPE = ACTIVE + 0x6B, ACTIVE + 0x70
STORED = 0x185E3A4  # saved size and shape
IMAGE_SIZE = 0x3BF
SHAPE_16_9 = 2
STILL_MODES = (0, 1, 2, 3, 4, 0x12, 0x18, 0x1D, 0x1F, 0x24)
ICON_FLASH, TEXT_FLASH = 0x1820000, 0x1E00000
# Display, view and variant of the two-panel layouts, which stay 16:9.
TWO_PANEL = frozenset(
    (display, view, variant)
    for display in (0, 1, 2)
    for view in (1, 2)
    for variant in (3, 4)
    if (display, view) != (0, 1)
)
RIGHT_TO_LEFT = (22, 23, 30)  # languages whose stock rows are mirrored

# Results, by check name.
Report = Callable[[str, bool, object], None]


class Results:
    def __init__(self) -> None:
        self.passed: Counter[str] = Counter()
        self.failed: Counter[str] = Counter()
        self.example: dict[str, str] = {}

    def __call__(self, name: str, passed: bool, detail: object = "") -> None:
        if passed:
            self.passed[name] += 1
        else:
            self.failed[name] += 1
            self.example.setdefault(name, ascii(detail)[:200])


class Camera:
    """One image in memory, with routines called like ordinary functions."""

    def __init__(self, image: bytes) -> None:
        self.image = image
        self.cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        self.cpu.mem_map(0, 0x5000000)
        self.cpu.mem_write(0, image)
        self.cpu.mem_map(WORK, 0x1100000)
        self.cpu.mem_map(STOP, 0x1000)
        self.cpu.reg_write(UC_ARM_REG_C1_C0_2, 0xF00000)
        self.cpu.reg_write(UC_ARM_REG_FPEXC, 0x40000000)
        self.writes: list[tuple[int, int, int]] = []

        def written(
            _cpu: Uc, _type: int, address: int, size: int, value: int, _data: None
        ) -> None:
            if address < WORK:
                self.writes.append((address, size, value & (1 << 8 * size) - 1))

        self.cpu.hook_add(UC_HOOK_MEM_WRITE, written)

    def replace(self, address: int, action: Callable[[], int]) -> int:
        """Run `action` instead of the routine at `address`."""

        def called(cpu: Uc, _address: int, _size: int, _data: None) -> None:
            cpu.reg_write(R[0], action() & 0xFFFFFFFF)
            cpu.reg_write(UC_ARM_REG_PC, cpu.reg_read(UC_ARM_REG_LR))

        return self.cpu.hook_add(UC_HOOK_CODE, called, None, address, address)

    def arguments(self) -> tuple[int, int, int]:
        r0, r1, r2 = (self.cpu.reg_read(register) for register in R[:3])
        return r0, r1, r2

    def call(
        self,
        entry: int,
        *arguments: int,
        stack: Sequence[int] = (),
        stop: int = STOP,
        registers: dict[int, int] | None = None,
        count: int = 400000,
    ) -> int | None:
        """Return r0, or None unless the routine reaches `stop`."""
        self.writes.clear()
        for register, value in zip(R, arguments, strict=False):
            self.cpu.reg_write(register, value & 0xFFFFFFFF)
        for register, value in (registers or {}).items():
            self.cpu.reg_write(register, value)
        self.cpu.mem_write(STACK, struct.pack(f"<{len(stack)}I", *stack))
        self.cpu.reg_write(UC_ARM_REG_SP, STACK)
        self.cpu.reg_write(UC_ARM_REG_LR, STOP)
        try:
            self.cpu.emu_start(entry, stop, count=count)
        except UcError:
            return None
        if self.cpu.reg_read(UC_ARM_REG_PC) != stop:
            return None
        return self.cpu.reg_read(R[0])

    def read(self, address: int, size: int) -> bytes:
        return bytes(self.cpu.mem_read(address, size))

    def word(self, address: int) -> int:
        value: int = struct.unpack("<I", self.read(address, 4))[0]
        return value

    def byte(self, address: int) -> int:
        return self.read(address, 1)[0]

    def write(self, address: int, data: bytes) -> None:
        self.cpu.mem_write(address, data)

    def set_byte(self, address: int, value: int) -> None:
        self.write(address, bytes([value]))

    def undo(self) -> None:
        for address, size, _ in self.writes:
            self.write(address, self.image[address : address + size])

    def text(self, address: int) -> str:
        """Read the UTF-16 string of one text record."""
        position = self.word(self.word(address + 4))
        result = ""
        while character := struct.unpack("<H", self.read(position, 2))[0]:
            result += chr(character)
            position += 2
        return result


def pair(stock: bytes, image: bytes) -> tuple[Camera, Camera]:
    return Camera(stock), Camera(image)


def without_marker(image: bytes, stock: bytes) -> bytes:
    """Undo the photo version text, which is meant to differ from stock."""
    return image[:0x1127FF8] + stock[0x1127FF8:0x1127FFC] + image[0x1127FFC:]


# Start-up


def check_start(stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    """Intact icons are kept; any damage makes the camera reload its own."""
    pauses: list[int] = []

    def start(source: bytes) -> tuple[int, bool, bytes]:
        pauses.clear()
        camera = Camera(source)
        camera.write(0x15190FC, b"\x01")
        loads: list[int] = []

        def read_flash() -> int:
            request = camera.arguments()[0]
            target, origin, size = struct.unpack("<3I", camera.read(request, 12))
            offset = (origin & 0x0FFFFFFF) - ICON_FLASH + wide.ICONS
            camera.write(target, stock[offset : offset + size])
            loads.append(target)
            return 0

        camera.replace(0x1093344, read_flash)
        camera.replace(0x113FCB8, lambda: 0)

        def pause() -> int:
            pauses.append(camera.cpu.reg_read(UC_ARM_REG_R4))
            return 0

        camera.replace(wide.PAUSE, pause)
        registers = {register: 0x5550 + register for register in SAVED}
        result = camera.call(
            0x114F8E4, stop=0x114F8E8, registers=registers, count=20000000
        )
        kept = all(camera.cpu.reg_read(r) == value for r, value in registers.items())
        kept &= camera.cpu.reg_read(UC_ARM_REG_SP) == STACK
        area = camera.read(wide.ICONS, wide.TEXT - wide.ICONS)
        return len(loads), result == 0 and kept, area

    loads, passed, area = start(image)
    intact = area == image[wide.ICONS : wide.TEXT]
    report("start-up keeps icons", passed and intact and loads == 0, loads)
    held = [end - begin for begin, end in pairwise([*pauses, wide.ICONS_END])]
    paused = pauses[:1] == [wide.ICONS] and max(held) <= wide.ICON_PIECE
    report("start-up lets other tasks run", paused, held)
    for address in (wide.ICONS, 0x2966CC, 0x500000, wide.ICONS_END - 1):
        damaged = bytearray(image)
        damaged[address] ^= 1
        loads, passed, area = start(bytes(damaged))
        intact = area == stock[wide.ICONS : wide.TEXT]
        report("start-up reloads damage", passed and intact and loads > 0, loads)


# The IMAGE SIZE setting


def stub_settings(camera: Camera) -> None:
    results = {
        0xFB1BB0: 1,
        0xFB1A70: 1,
        0x104BD6C: 0,
        0x105329C: 0,
        0x1039F54: 0,
    }
    for address, result in results.items():
        camera.replace(address, lambda result=result: result)


def check_rows(stock: bytes, image: bytes, report: Report) -> None:
    for menu in wide.MENUS:
        lists: list[dict[int, bytes]] = []
        for source, count in ((stock, 12), (image, 15)):
            camera = Camera(source)
            rows = camera.call(0x1BB4510, 0x44, menu.descriptor, 0)
            report("row count", rows == count, (hex(menu.descriptor), rows))
            values, table = (
                camera.word(menu.descriptor + 0x14),
                camera.word(menu.descriptor + 0x18),
            )
            lists.append({
                camera.word(values + 8 * row): camera.read(table + 48 * row, 48)
                for row in range(count)
            })
            ended = camera.word(values + 8 * count) == 0x7FFFFFFE
            ended &= camera.read(table + 48 * count, 48) == b"\xff" * 48
            report("list ends", ended, hex(menu.descriptor))
        before, after = lists
        same = all(after.get(value) == row for value, row in before.items())
        report("stock rows unchanged", same, hex(menu.descriptor))
        added = sorted(set(after) - set(before)) == list(wide.WIDE_CODES)
        report("new rows", added, hex(menu.descriptor))


def check_menu(stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    """Choosing 65:24 does what choosing 16:9 does, plus our one flag."""
    check_rows(stock, image, report)
    before, after = pair(stock, image)
    stub_settings(before)
    stub_settings(after)

    def pick(camera: Camera, code: int) -> list[tuple[int, int, int]] | None:
        registers = {R[5]: code, R[11]: STACK + 0x200}
        done = camera.call(0x1DB3684, 0, stop=0x1DB375C, registers=registers)
        return None if done is None else list(camera.writes)

    codes = (1, 2, 3, 8, 9, 10, 15, 16, 17, *wide.WIDE_CODES)
    for first in codes:
        for second in codes:
            for code in (first, second):
                chosen = code in wide.WIDE_CODES
                plain = code - 2 if chosen else code
                expected, actual = pick(before, plain), pick(after, code)
                report("choice completes", None not in (expected, actual), code)
                ours = [write for write in actual or [] if write[0] != wide.FLAG]
                report("same writes as stock", ours == expected, code)
                report("flag", after.byte(wide.FLAG) == chosen, code)
                active = (after.byte(SIZE), after.byte(SHAPE)) == divmod(plain, 7)
                report("capture settings", active, code)
                saved = after.byte(STORED + 1) == plain % 7
                report("never saved as 65:24", saved, code)
                for mode in (1, 2, 3, 4, 0x1D):
                    after.set_byte(ACTIVE, mode)
                    shown = after.call(0x1DBE050, IMAGE_SIZE)
                    report("highlighted row", shown == code, (code, shown))
                after.set_byte(ACTIVE, 0)

    output = WORK + 0x9000
    for code in range(1, 24):
        plain = code - 2 if code in wide.WIDE_CODES else code
        for camera, value in ((before, plain), (after, code)):
            camera.call(0x1013C78, value, output, output + 1)
        same = before.read(output, 2) == after.read(output, 2)
        report("frames left", same, code)
        for guide in (0x3767BE4, 0x3767C88, 0x3767D2C, 0x3767DD0, 0x3767E14, 0x3767EA8):
            chosen_guides: list[int | None] = []
            for camera, value in ((before, plain), (after, code)):
                hook = camera.replace(0x37546C4, lambda value=value: value)
                chosen_guides.append(camera.call(guide))
                camera.cpu.hook_del(hook)
            report("framing guide", chosen_guides[0] == chosen_guides[1], code)


def check_available(stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    """In random camera states, 65:24 gets the answer that 16:9 gets."""
    before, after = pair(stock, image)
    stub_settings(before)
    stub_settings(after)
    source = random.Random(5)
    for _ in range(400):
        state = bytearray(0x700)
        for _ in range(source.randrange(60)):
            value = source.choice([1, 1, 1, 2, 3, 4, 5, 7, 0x1D, 0x2D])
            state[source.randrange(len(state))] = value
        state[0] = source.choice([*range(1, 12), *STILL_MODES, wide.MOVIE])
        state[0x6B], state[0x70] = source.randrange(4), source.randrange(1, 4)
        flag = source.randrange(2)
        for code in (
            *source.sample(wide.STOCK_ROWS, 3),
            source.choice(wide.WIDE_CODES),
        ):
            answers: list[int | None] = []
            plain = code - 2 if code in wide.WIDE_CODES else code
            for camera, value, wanted in ((before, plain, 0), (after, code, flag)):
                camera.write(ACTIVE, bytes(state))
                camera.set_byte(wide.FLAG, wanted)
                answers.append(camera.call(0x1DC6E30, IMAGE_SIZE, value))
                camera.undo()
                camera.write(ACTIVE, bytes(len(state)))
                camera.set_byte(wide.FLAG, 0)
            if answers != [None, None]:
                report("available", answers[0] == answers[1], (code, answers))


# Framing


def wide_layout(layout: Sequence[int]) -> tuple[int, ...]:
    """The expected layout, computed separately from the patch."""
    result = list(layout)
    height = layout[10] * 24 // 65
    result[6] = layout[6] + (layout[11] - height) // 2
    result[7] = layout[3] - result[6] - height
    result[11], result[13] = height, layout[5] + result[6]
    return tuple(result)


def check_views(stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    """Only a 16:9 still view narrows, and only while 65:24 is selected."""
    shapes = ((2, 3), (9, 16), (1, 1), (9, 17), (3, 4), (24, 65), (5, 7), (4, 5))
    shape_at, output = WORK + 0x8000, WORK + 0x9000
    cases = [("16:9", 0, (1,)), ("movie", 1, (wide.MOVIE,))]
    cases.append(("after movie", 1, (wide.MOVIE, 1)))
    cases += [(f"still mode {mode:#x}", 1, (mode,)) for mode in STILL_MODES]
    for name, flag, modes in cases:
        narrow = flag == 1 and modes[-1] != wide.MOVIE
        before, after = pair(stock, image)
        after.set_byte(wide.FLAG, flag)
        for camera in (before, after):
            for mode in modes:
                camera.call(0x1018850, mode)  # the camera's own mode setter
            report("mode set", camera.byte(wide.MODE) == modes[-1], name)
        for shape in shapes:
            for camera in (before, after):
                camera.write(shape_at, struct.pack("<2H", *shape))
            for display in (0, 1, 2):
                for view in range(6):
                    for variant in range(6):
                        for size in (0, 1, 2):
                            found: list[tuple[int, ...]] = []
                            for camera in (before, after):
                                done = camera.call(
                                    0x11AB780,
                                    display,
                                    view,
                                    variant,
                                    shape_at,
                                    stack=(size, output),
                                )
                                report("layout completes", done == output, name)
                                found.append(
                                    struct.unpack("<14i", camera.read(output, 56))
                                )
                            expected, actual = found
                            case = (display, view, variant)
                            framed = shape == (9, 16) and size != 2
                            if narrow and framed and case not in TWO_PANEL:
                                expected = wide_layout(expected)
                            report(f"layout, {name}", expected == actual, shape)
            grids: list[bytes] = []
            for camera in (before, after):
                camera.write(output, bytes(16))
                camera.call(0x11E62DC, shape_at, output)
                grids.append(camera.read(output, 8))
            if narrow and shape == (9, 16):
                grids[0] = struct.pack("<2I", 5, 13)
            report(f"focus grid, {name}", grids[0] == grids[1], shape)
        if name != "movie":  # movies cannot use the optical finder
            check_finder(before, after, narrow, report)


def check_finder(before: Camera, after: Camera, narrow: bool, report: Report) -> None:
    """The four loads change one float register and nothing else."""
    sites = (
        (0x1E9E2EC, UC_ARM_REG_S14),
        (0x1E9E39C, UC_ARM_REG_S14),
        (0x1E9E40C, UC_ARM_REG_S13),
        (0x1E9E584, UC_ARM_REG_S19),
    )
    for address, target in sites:
        for flags in (0, 0x40000000, 0x90000000, 0xF0000000):
            states: list[tuple[int, ...]] = []
            heights: list[float] = []
            for camera in (before, after):
                cpu = camera.cpu
                for index, register in enumerate(R):
                    cpu.reg_write(register, 0x1000 + index)
                cpu.reg_write(UC_ARM_REG_SP, STACK)
                cpu.reg_write(UC_ARM_REG_CPSR, 0x13 | flags)
                cpu.emu_start(address, address + 4, count=60)
                kept = (*R, UC_ARM_REG_SP, UC_ARM_REG_CPSR, UC_ARM_REG_PC)
                states.append(tuple(cpu.reg_read(register) for register in kept))
                raw = struct.pack("<I", cpu.reg_read(target))
                heights.append(struct.unpack("<f", raw)[0])
            expected = heights[0] * 128 / 195 if narrow else heights[0]
            passed = states[0] == states[1] and abs(heights[1] - expected) < 1e-6
            report("optical finder", passed, (hex(address), heights))


# Photos

CONTEXT, REQUEST, SOURCE = WORK, WORK + 0x10000, WORK + 0x20000
THUMBNAILS, RESULT, JOB = WORK + 0x30000, WORK + 0x40000, WORK + 0x50000
ENCODER = 0x253CF64
PIXELS = 0x10000000


class Encoder:
    """The JPEG set-up routine, with the hardware calls recorded."""

    def __init__(self, image: bytes, flag: int) -> None:
        self.camera = Camera(image)
        self.camera.set_byte(wide.FLAG, flag)
        self.jobs: list[tuple[int, ...]] = []
        for address in (
            0x1EDA0B8,
            0x114EF10,
            0x3DB038C,
            0x113CD10,
            0x3DAE004,
            0x113D0D0,
        ):
            self.camera.replace(address, lambda: 0)
        self.camera.cpu.hook_add(UC_HOOK_CODE, self.started, None, 0x3DAF04C, 0x3DAF04C)

    def started(self, cpu: Uc, _address: int, _size: int, _data: None) -> None:
        stack = self.camera.read(cpu.reg_read(UC_ARM_REG_SP), 52)
        registers = (cpu.reg_read(register) for register in R[:4])
        self.jobs.append((*registers, *struct.unpack("<13I", stack)))

    def encode(
        self, width: int, height: int, row: int, kind: int, part: int, quality: int
    ) -> tuple[bool, list[tuple[int, ...]], tuple[int, ...], bytes]:
        camera = self.camera
        self.jobs.clear()
        for area in (CONTEXT, REQUEST, SOURCE, THUMBNAILS, RESULT, JOB):
            camera.write(area, bytes(0x1000))
        camera.write(REQUEST, struct.pack("<2B2xI", kind, part, JOB))
        source = struct.pack("<6I", 0, PIXELS, 0, row, width * 2, height)
        camera.write(SOURCE, source)
        camera.write(THUMBNAILS, struct.pack("<3I", 0, 0x111000, 0x222000))
        camera.set_byte(CONTEXT + 0x5B0, 1)
        camera.set_byte(CONTEXT + 0x5C5, quality)
        camera.set_byte(CONTEXT + 0x5C8, quality)
        registers = {register: 0xABC00 + register for register in SAVED}
        done = camera.call(
            0x1EDC308,
            CONTEXT,
            REQUEST,
            SOURCE,
            THUMBNAILS,
            stack=(0, RESULT, RESULT + 0x100),
            registers=registers,
            count=200000,
        )
        kept = all(camera.cpu.reg_read(r) == value for r, value in registers.items())
        kept &= camera.cpu.reg_read(UC_ARM_REG_SP) == STACK
        block = struct.unpack("<12I", camera.read(ENCODER, 48))
        job = camera.read(JOB, 0x400)
        camera.undo()
        return done is not None and kept, list(self.jobs), block, job


def exif_size(image: bytes, flag: int, width: int, height: int) -> tuple[int, int]:
    """Run the instructions that copy the photo's size into its details."""
    camera = Camera(image)
    camera.set_byte(wide.FLAG, flag)
    camera.write(WORK + 0x30F8, struct.pack("<2I", height, width))
    camera.call(
        0x1F581A4,
        stop=0x1F581CC,
        registers={UC_ARM_REG_R4: WORK, UC_ARM_REG_R6: WORK + 0x10000},
    )
    x, y = struct.unpack("<2I", camera.read(WORK + 0x10000 + 0x2A0, 8))
    return x, y


def check_photo(stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    """Exactly the three 16:9 JPEG sizes are cropped, inside the picture."""
    sizes = (
        (6240, 4160),
        (6240, 3512),
        (4160, 4160),
        (4416, 2944),
        (4416, 2488),
        (2944, 2944),
        (3120, 2080),
        (3120, 1760),
        (2080, 2080),
        (640, 480),
        (160, 120),
    )
    crops = {(w, h): (narrow, skip) for w, h, narrow, skip in wide.CROPS}
    reference = Encoder(stock, 0)
    for flag in (0, 1):
        encoder = Encoder(image, flag)
        name = "65:24 photo" if flag else "other photo"
        for width, height in sizes:
            crop = crops.get((width, height)) if flag else None
            for kind in (0, 1, 2):
                for part in (0, 1, 2, 4):
                    for padding in (0, 128):
                        row = width * 2 + padding
                        case = (width, height, row, kind, part, 3)
                        done, jobs, block, job = reference.encode(*case)
                        if not done:
                            # Stock waits for hardware here; so must we.
                            report(name, not encoder.encode(*case)[0], case)
                            continue
                        if crop and kind == 0:
                            narrow, skip = crop
                            first = PIXELS + skip * row
                            jobs = [
                                tuple(
                                    narrow
                                    if index == 6 and value == height
                                    else first
                                    if index >= 4 and value == PIXELS
                                    else value
                                    for index, value in enumerate(entry)
                                )
                                for entry in jobs
                            ]
                            block = (*block[:4], narrow, first, *block[6:])
                            changed = bytearray(job)
                            for offset in (0xF0, 0x244):
                                struct.pack_into("<I", changed, offset, narrow)
                            for offset in (0xF8, 0x24C):
                                struct.pack_into("<I", changed, offset, first)
                            job = bytes(changed)
                            report("crop inside", skip + narrow <= height, case)
                        expected = (True, jobs, block, job)
                        report(name, encoder.encode(*case) == expected, case)
            recorded = exif_size(image, flag, width, height)
            wanted = (width, crop[0]) if crop else (width, height)
            report("recorded size", recorded == wanted, recorded)


# Text and icons


def check_text(stock: bytes, texts: bytes, image: bytes, report: Report) -> None:
    """In all 35 languages, three spare texts become the new labels."""
    before, after = pair(stock, image)
    for camera in (before, after):
        camera.write(0x15190FC, b"\x01")
        camera.write(0x3DA97E0, struct.pack("<I", wide.TEXT))

        def read_flash(camera: Camera = camera) -> int:
            origin, target, size = camera.arguments()
            offset = origin - TEXT_FLASH
            camera.write(target, texts[offset : offset + size])
            return 0

        camera.replace(0x11280D4, read_flash)
    first = 8 * wide.SPARE_TEXTS[0]
    area = 0x1A0000
    for language in range(35):
        for camera in (before, after):
            registers = {register: 0x7770 + register for register in SAVED}
            done = camera.call(0x112961C, language, registers=registers)
            kept = all(
                camera.cpu.reg_read(r) == value for r, value in registers.items()
            )
            kept &= camera.cpu.reg_read(UC_ARM_REG_SP) == STACK
            report("text loads", done == 0 and kept, language)
        old, new = before.read(wide.TEXT, area), after.read(wide.TEXT, area)
        same = old[:first] == new[:first] and old[first + 24 :] == new[first + 24 :]
        report("other texts unchanged", same, language)
        for index, text in enumerate(wide.SPARE_TEXTS):
            label = after.text(wide.TEXT + 8 * text)
            glyph = chr(wide.SIZE_GLYPHS[index])
            stock_text = wide.TEXT + 8 * wide.STOCK_16_9_TEXTS[index]
            stock_label = before.text(stock_text)
            passed = label[0] == glyph and label.endswith("65:24")
            if language not in RIGHT_TO_LEFT:
                passed &= label[:-5] == stock_label[:-1]
            report("label", passed, (language, label, stock_label))

    def pixel_line(camera: Camera, size: int, shape: int, flag: int) -> str:
        output = WORK + 0x5000
        camera.set_byte(SIZE, size)
        camera.set_byte(SHAPE, shape)
        camera.set_byte(wide.FLAG, flag)
        camera.write(0x185A570, struct.pack("<I", ACTIVE))
        camera.write(output, bytes(128))
        camera.call(0x37741A8, 2, output)
        return camera.read(output, 64).split(b"\0")[0].decode("ascii")

    for size in range(4):
        for shape in range(1, 4):
            stock_line = pixel_line(before, size, shape, 0)
            plain = pixel_line(after, size, shape, 0)
            report("pixel line", "x" in plain and plain == stock_line, plain)
            line = pixel_line(after, size, shape, 1)
            if shape == SHAPE_16_9 and size < 3:
                width, _, narrow, _ = wide.CROPS[size]
                report("pixel line, 65:24", f"{width}x{narrow}" in line, line)
            else:
                report("pixel line, 65:24", line == stock_line, line)


def read_icon(image: bytes, icon: int) -> str:
    """Give one icon to the camera's reader; return what went wrong, if anything."""
    camera = Camera(image)
    start = icons.icon_address(image, icon)
    end = image.index(b"GVFF", start + 4)
    target, source, table = WORK, WORK + 0x10000, WORK + 0x20000
    methods, heap = WORK + 0x40000, WORK + 0x100000
    camera.write(table, struct.pack("<42I", *range(methods, methods + 42 * 16, 16)))
    camera.write(target + 0xC0, struct.pack("<I", table))
    camera.write(source + 8, struct.pack("<I", start))
    camera.write(source + 0x14, struct.pack("<24f", *[1.0] * 24))
    used = [heap]
    drawn: list[tuple[int, int]] = []
    outside: list[int] = []

    def allocate() -> int:
        address = used[-1]
        used.append(address + camera.arguments()[0] + 15 & ~15)
        return address

    def draw(cpu: Uc, address: int, _size: int, _data: None) -> None:
        commands, values = cpu.reg_read(R[2]), cpu.reg_read(R[3])
        if address == 0x11EE06C and start <= commands < end and start <= values < end:
            drawn.append((commands, values))
        cpu.reg_write(R[0], 0 if address == 0x11ECA68 else 7)
        cpu.reg_write(UC_ARM_REG_PC, cpu.reg_read(UC_ARM_REG_LR))

    def answer(cpu: Uc, _address: int, _size: int, _data: None) -> None:
        cpu.reg_write(R[0], 1)
        cpu.reg_write(UC_ARM_REG_PC, cpu.reg_read(UC_ARM_REG_LR))

    def read(
        _cpu: Uc, _type: int, address: int, _size: int, _value: int, _data: None
    ) -> None:
        if not start <= address < end:
            outside.append(address)

    camera.replace(0x1112660, allocate)
    for address in (0x110EE74, 0x128C5EC):
        camera.replace(address, lambda: 1)
    camera.cpu.hook_add(UC_HOOK_CODE, answer, None, methods, methods + 0x400)
    camera.cpu.hook_add(UC_HOOK_CODE, draw, None, 0x11ECA00, 0x11F1000)
    camera.cpu.hook_add(UC_HOOK_MEM_READ, read, None, 0x1EC000, 0x790000)
    if camera.call(0x1110DC8, target, source, count=3000000) is None:
        return "the reader does not finish"
    expected = [
        (block + 32, block + 32 + (len(commands) + 4 & ~3))
        for block, commands, _ in icons.blocks(image, start)
    ]
    if drawn != expected:
        return "shapes differ from the icon"
    return "reads past the icon" if outside else ""


def check_icons(_stock: bytes, _texts: bytes, image: bytes, report: Report) -> None:
    for menu in wide.MENUS:
        for icon in (*menu.badge.sources, *menu.badge.targets):
            problem = read_icon(image, icon)
            report("icon", not problem, (hex(icon), problem))


Check = Callable[[bytes, bytes, bytes, Report], None]
CHECKS: dict[str, Check] = {
    "start": check_start,
    "menu": check_menu,
    "available": check_available,
    "views": check_views,
    "photo": check_photo,
    "text": check_text,
    "icons": check_icons,
}
# Which check must notice when one hook goes back to stock.
OMISSIONS = {
    0x1EDC4F0: "photo",
    0x1F581C8: "photo",
    0x11AB7F8: "views",
    0x11E6354: "views",
    0x1E9E2EC: "views",
    0x1E9E39C: "views",
    0x1E9E40C: "views",
    0x1E9E584: "views",
    0x1DB7DCC: "menu",
    0x1DC11DC: "menu",
    0x1013CE4: "menu",
    0x3767CC4: "menu",
    0x3767CE0: "menu",
    0x3767CFC: "menu",
    0x1DC6E40: "available",
    0x1129690: "text",
    0x3774224: "text",
    0x114F8E4: "start",
}
MOVIE_TESTS = ("layout", "focus grid")


def run(task: tuple[str, bytes, bytes, bytes]) -> Results:
    check, stock, texts, image = task
    results = Results()
    CHECKS[check](stock, texts, image, results)
    return results


def omissions(stock: bytes, image: bytes) -> Iterable[tuple[str, str, bytes]]:
    """Yield a name, the check that must fail and the weakened image."""
    for address, check in OMISSIONS.items():
        end = address + 4
        weakened = image[:address] + stock[address:end] + image[end:]
        if weakened == image:
            raise ValueError(f"nothing was changed at {address:#x}")
        yield f"{address:#x}", check, weakened
    routines = wide.prepare(stock).routines
    movie = struct.pack("<I", arm.compare_value(3, wide.MOVIE))
    never = struct.pack("<I", arm.compare_value(3, 0xFF))
    for name in MOVIE_TESTS:
        at = image.index(movie, routines[name], routines[name] + 48)
        yield f"movie test in {name}", "views", image[:at] + never + image[at + 4 :]


def main() -> None:
    parser = argparse.ArgumentParser(description="Check a 65:24 startup image")
    parser.add_argument("stock", type=Path, help="stock startup file directory")
    parser.add_argument("startup", type=Path, help="directory with ffdata.bin")
    parser.add_argument("wide", type=Path, help="directory from x100v_wide.py")
    parser.add_argument("--omissions", action="store_true")
    options = parser.parse_args()
    stock = (options.stock / "ffboot.bin").read_bytes()
    texts = (options.startup / "ffdata.bin").read_bytes()
    image = without_marker((options.wide / "ffboot.bin").read_bytes(), stock)
    failures = 0
    with multiprocessing.Pool(min(8, multiprocessing.cpu_count())) as pool:
        tasks = [(check, stock, texts, image) for check in CHECKS]
        for check, results in zip(CHECKS, pool.imap(run, tasks), strict=True):
            failed = sum(results.failed.values())
            failures += failed
            total = sum(results.passed.values()) + failed
            print(f"{check}: {total:,} checks, {failed} failures")
            for name, count in results.failed.items():
                print(f"  {name}: {count}, first {results.example[name]}")
        if options.omissions:
            cases = list(omissions(stock, image))
            tasks = [(check, stock, texts, case) for _, check, case in cases]
            for (name, _, _), results in zip(cases, pool.imap(run, tasks), strict=True):
                noticed = sum(results.failed.values()) > 0
                failures += not noticed
                print(f"without {name}: {'noticed' if noticed else 'MISSED'}")
    sys.exit(failures > 0)


if __name__ == "__main__":
    main()
