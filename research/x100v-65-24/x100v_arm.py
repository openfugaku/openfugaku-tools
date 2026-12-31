"""The few A32 instruction encodings the 65:24 routines need."""

import struct
from collections.abc import Sequence

EQ, NE, ALWAYS = 0, 1, 14
LR, PC = 14, 15
RETURN = 0xE12FFF1E  # bx lr
RETURN_IF_DIFFERENT = 0x112FFF1E

# An instruction word, a label, or a branch to a label under a condition.
Item = int | str | tuple[int, str]


def movw(rd: int, value: int, condition: int = ALWAYS) -> int:
    return (
        condition << 28 | 0x03000000 | (value & 0xF000) << 4 | rd << 12 | value & 0xFFF
    )


def movt(rd: int, value: int) -> int:
    return 0xE3400000 | (value >> 12) << 16 | rd << 12 | value & 0xFFF


def address(rd: int, value: int) -> list[Item]:
    return [movw(rd, value & 0xFFFF), movt(rd, value >> 16)]


def mov(rd: int, rm: int) -> int:
    return 0xE1A00000 | rd << 12 | rm


def mov_value(rd: int, value: int, condition: int = ALWAYS) -> int:
    return condition << 28 | 0x03A00000 | rd << 12 | value


def subtract(rd: int, rn: int, value: int, condition: int = ALWAYS) -> int:
    return condition << 28 | 0x02400000 | rn << 16 | rd << 12 | value


def compare(rn: int, rm: int) -> int:
    return 0xE1500000 | rn << 16 | rm


def compare_value(rn: int, value: int, condition: int = ALWAYS) -> int:
    return condition << 28 | 0x03500000 | rn << 16 | value


def multiply_add(rd: int, rm: int, rs: int, rn: int) -> int:
    return 0xE0200090 | rd << 16 | rn << 12 | rs << 8 | rm


def load(rt: int, rn: int, offset: int) -> int:
    return 0xE5900000 | rn << 16 | rt << 12 | offset


def store(rt: int, rn: int, offset: int) -> int:
    return 0xE5800000 | rn << 16 | rt << 12 | offset


def load_byte(rt: int, rn: int, offset: int = 0) -> int:
    if offset < 0:
        return 0xE5500000 | rn << 16 | rt << 12 | -offset
    return 0xE5D00000 | rn << 16 | rt << 12 | offset


def store_byte(rt: int, rn: int, offset: int = 0) -> int:
    return 0xE5C00000 | rn << 16 | rt << 12 | offset


def load_half(rt: int, rn: int, offset: int = 0) -> int:
    return 0xE1D000B0 | rn << 16 | rt << 12 | (offset & 0xF0) << 4 | offset & 15


def push(*registers: int) -> int:
    return 0xE92D0000 | sum(1 << register for register in registers)


def pop(*registers: int) -> int:
    return 0xE8BD0000 | sum(1 << register for register in registers)


def branch(
    source: int, target: int, *, link: bool = False, condition: int = ALWAYS
) -> int:
    distance = target - source - 8
    if distance % 4 or not -(1 << 25) <= distance < 1 << 25:
        raise ValueError(f"branch out of reach: {source:#x} to {target:#x}")
    operation = 0x0B000000 if link else 0x0A000000
    return condition << 28 | operation | distance >> 2 & 0xFFFFFF


def assemble(base: int, items: Sequence[Item]) -> bytes:
    labels: dict[str, int] = {}
    position = base
    for item in items:
        if isinstance(item, str):
            labels[item] = position
        else:
            position += 4
    words: list[int] = []
    for item in items:
        if isinstance(item, tuple):
            condition, label = item
            here = base + 4 * len(words)
            words.append(branch(here, labels[label], condition=condition))
        elif isinstance(item, int):
            words.append(item)
    return struct.pack(f"<{len(words)}I", *words)
