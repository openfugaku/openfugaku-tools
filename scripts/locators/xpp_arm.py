"""A small A32 interpreter for running stock leaf routines in a locator.

Locators run a stock routine to read its answers, as the maintainer's
locators do, instead of copying addresses out of a disassembly. Only the
data-processing, load/store, branch and stack instructions such routines use
are decoded; anything else stops the run with its address, so a routine that
grows beyond them fails loudly rather than answering wrongly.
"""

import struct
from collections.abc import Callable

from xpp_image import Image

MASK = 0xFFFFFFFF
RETURN = 0xFFFFFFF0
STACK = 0x7FFF0000


class Unsupported(Exception):
    pass


def ror(value: int, amount: int) -> int:
    amount &= 31
    return ((value >> amount) | (value << (32 - amount))) & MASK


def imm12(word: int) -> int:
    return ror(word & 0xFF, 2 * ((word >> 8) & 0xF))


def movw_value(word: int) -> int:
    return ((word >> 4) & 0xF000) | (word & 0xFFF)


class Cpu:
    """One A32 core over an `Image`, with a private stack and scratch RAM.

    `calls`, when given, sees every BL before it is taken. Returning a value
    skips the callee and hands that value back in r0; returning None runs it.
    `unmapped`, when given, is the byte read from an address that neither the
    scratch RAM nor the image holds; otherwise such a read stops the run.
    """

    def __init__(
        self,
        image: Image,
        ram: dict[int, int] | None = None,
        calls: Callable[[Cpu, int], int | None] | None = None,
        unmapped: int | None = None,
    ) -> None:
        self.image = image
        self.ram: dict[int, int] = dict(ram or {})
        self.calls = calls
        self.unmapped = unmapped
        self.r = [0] * 16
        self.n = self.z = self.c = self.v = False

    def load(self, address: int, size: int) -> int:
        value = 0
        for offset in range(size):
            byte_address = address + offset
            if byte_address in self.ram:
                byte = self.ram[byte_address]
            elif self.unmapped is not None and not self.image.mapped(byte_address):
                byte = self.unmapped
            else:
                byte = self.image.read(byte_address, 1)[0]
            value |= byte << (8 * offset)
        return value

    def store(self, address: int, value: int, size: int) -> None:
        for offset in range(size):
            self.ram[address + offset] = (value >> (8 * offset)) & 0xFF

    def passed(self, cond: int) -> bool:
        n, z, c, v = self.n, self.z, self.c, self.v
        table = {
            0: z,
            1: not z,
            2: c,
            3: not c,
            4: n,
            5: not n,
            6: v,
            7: not v,
            8: c and not z,
            9: not c or z,
            10: n == v,
            11: n != v,
            12: not z and n == v,
            13: z or n != v,
            14: True,
        }
        if cond not in table:
            raise Unsupported(f"condition {cond}")
        return table[cond]

    def operand2(self, word: int, pc: int) -> int:
        if word & (1 << 25):
            return imm12(word)
        if word & 0x10:
            raise Unsupported("register-shifted register operand")
        value = self.reg(word & 0xF, pc)
        kind = (word >> 5) & 3
        amount = (word >> 7) & 31
        if kind == 0:
            return (value << amount) & MASK
        if kind == 1:
            return value >> (amount or 32) if amount else 0
        if kind == 2:
            shift = amount or 32
            return ((value | (-(value >> 31) << 32)) >> shift) & MASK
        return ror(value, amount) if amount else ((self.c << 31) | (value >> 1))

    def reg(self, index: int, pc: int) -> int:
        return (pc + 8) & MASK if index == 15 else self.r[index]

    def compare(self, a: int, b: int, subtract: bool = True) -> None:
        result = (a - b) if subtract else (a + b)
        masked = result & MASK
        self.n = bool(masked >> 31)
        self.z = masked == 0
        if subtract:
            self.c = a >= b
            self.v = bool(((a ^ b) & (a ^ masked)) >> 31)
        else:
            self.c = result > MASK
            self.v = bool((~(a ^ b) & (a ^ masked)) >> 31 & 1)

    def call(self, address: int, *arguments: int, limit: int = 200_000) -> int:
        self.r = [0] * 16
        for index, value in enumerate(arguments):
            self.r[index] = value & MASK
        self.r[13] = STACK
        self.r[14] = RETURN
        pc = address
        for _ in range(limit):
            if pc == RETURN:
                return self.r[0]
            pc = self.step(pc)
        raise Unsupported(f"routine at {address:#x} did not return")

    def step(self, pc: int) -> int:
        word = struct.unpack("<I", self.image.read(pc, 4))[0]
        cond = word >> 28
        if cond == 15:
            raise Unsupported(
                f"unconditional-space instruction {word:#010x} at {pc:#x}"
            )
        if not self.passed(cond):
            return pc + 4
        if word & 0x0FFFFFF0 == 0x012FFF10:  # bx
            return self.r[word & 0xF] & ~1
        if word & 0x0E000000 == 0x0A000000:  # b, bl
            offset = word & 0xFFFFFF
            if offset & 0x800000:
                offset -= 1 << 24
            target = (pc + 8 + 4 * offset) & MASK
            if word & 0x01000000:
                if self.calls is not None:
                    answer = self.calls(self, target)
                    if answer is not None:
                        self.r[0] = answer & MASK
                        return pc + 4
                self.r[14] = pc + 4
            return target
        if word & 0x0FF00000 == 0x03000000:  # movw
            self.r[(word >> 12) & 0xF] = movw_value(word)
            return pc + 4
        if word & 0x0FF00000 == 0x03400000:  # movt
            rd = (word >> 12) & 0xF
            self.r[rd] = (self.r[rd] & 0xFFFF) | (movw_value(word) << 16)
            return pc + 4
        if word & 0x0E000090 == 0x00000090 and (word >> 5) & 3:
            return self.halfword_transfer(word, pc)
        if word & 0x0C000000 == 0x00000000 and word & 0x0E000090 != 0x00000090:
            return self.data_processing(word, pc)
        if word & 0x0C000000 == 0x04000000:
            return self.single_transfer(word, pc)
        if word & 0x0E000000 == 0x08000000:
            return self.block_transfer(word, pc)
        raise Unsupported(f"instruction {word:#010x} at {pc:#x}")

    def data_processing(self, word: int, pc: int) -> int:
        opcode = (word >> 21) & 0xF
        setflags = bool(word & (1 << 20))
        rn = (word >> 16) & 0xF
        rd = (word >> 12) & 0xF
        b = self.operand2(word, pc)
        a = self.reg(rn, pc)
        if opcode == 0xA:  # cmp
            self.compare(a, b)
            return pc + 4
        if opcode == 0xB:  # cmn
            self.compare(a, b, subtract=False)
            return pc + 4
        if opcode in (0x8, 0x9):  # tst, teq
            result = (a & b) if opcode == 0x8 else (a ^ b)
            self.n, self.z = bool(result >> 31), result == 0
            return pc + 4
        results = {
            0x0: a & b,
            0x1: a ^ b,
            0x2: (a - b) & MASK,
            0x3: (b - a) & MASK,
            0x4: (a + b) & MASK,
            0xC: a | b,
            0xD: b,
            0xE: a & ~b & MASK,
            0xF: ~b & MASK,
        }
        if opcode not in results:
            raise Unsupported(f"data-processing opcode {opcode} at {pc:#x}")
        result = results[opcode]
        if setflags:
            if opcode == 0x2:
                self.compare(a, b)
            elif opcode == 0x4:
                self.compare(a, b, subtract=False)
            else:
                self.n, self.z = bool(result >> 31), result == 0
        if rd == 15:
            return result & ~1
        self.r[rd] = result
        return pc + 4

    def single_transfer(self, word: int, pc: int) -> int:
        load = bool(word & (1 << 20))
        byte = bool(word & (1 << 22))
        pre = bool(word & (1 << 24))
        up = bool(word & (1 << 23))
        writeback = bool(word & (1 << 21))
        rn = (word >> 16) & 0xF
        rd = (word >> 12) & 0xF
        if word & (1 << 25):
            if word & 0x10:
                raise Unsupported(f"register-shifted transfer at {pc:#x}")
            offset = self.operand2(word & ~(1 << 25), pc)
        else:
            offset = word & 0xFFF
        base = self.reg(rn, pc)
        moved = (base + offset if up else base - offset) & MASK
        address = moved if pre else base
        size = 1 if byte else 4
        value = 0
        if load:
            value = self.load(address, size)
        else:
            self.store(address, self.reg(rd, pc), size)
        if (writeback or not pre) and rn != 15:
            self.r[rn] = moved
        if load:
            if rd == 15:
                return value & ~1
            self.r[rd] = value
        return pc + 4

    def halfword_transfer(self, word: int, pc: int) -> int:
        """LDRH/STRH/LDRSB/LDRSH with an immediate or register offset."""
        load = bool(word & (1 << 20))
        kind = (word >> 5) & 3
        if not load and kind != 1:
            raise Unsupported(f"doubleword transfer {word:#010x} at {pc:#x}")
        pre = bool(word & (1 << 24))
        up = bool(word & (1 << 23))
        writeback = bool(word & (1 << 21))
        rn = (word >> 16) & 0xF
        rd = (word >> 12) & 0xF
        if word & (1 << 22):
            offset = ((word >> 4) & 0xF0) | (word & 0xF)
        else:
            offset = self.reg(word & 0xF, pc)
        base = self.reg(rn, pc)
        moved = (base + offset if up else base - offset) & MASK
        address = moved if pre else base
        size = 1 if kind == 2 else 2
        if not load:
            self.store(address, self.reg(rd, pc), size)
        if (writeback or not pre) and rn != 15:
            self.r[rn] = moved
        if load:
            value = self.load(address, size)
            if kind != 1 and value >> (8 * size - 1):
                value = (value - (1 << (8 * size))) & MASK
            self.r[rd] = value
        return pc + 4

    def block_transfer(self, word: int, pc: int) -> int:
        load = bool(word & (1 << 20))
        rn = (word >> 16) & 0xF
        registers = [index for index in range(16) if word & (1 << index)]
        up = bool(word & (1 << 23))
        pre = bool(word & (1 << 24))
        base = self.r[rn]
        count = len(registers)
        start = base if up else base - 4 * count
        if pre == up:
            start += 4
        result = pc + 4
        for slot, index in enumerate(registers):
            address = start + 4 * slot
            if load:
                value = self.load(address, 4)
                if index == 15:
                    result = value & ~1
                else:
                    self.r[index] = value
            else:
                self.store(address, self.reg(index, pc), 4)
        if word & (1 << 21):
            self.r[rn] = (base + 4 * count if up else base - 4 * count) & MASK
        return result


def function_start(image: Image, address: int, limit: int = 0x10000) -> int:
    """The first instruction after the `bx lr` or `pop {..., pc}` before `address`."""
    probe = address - 4
    while address - probe < limit:
        word = image.word(probe)
        if word == 0xE12FFF1E or (word & 0xFFFF8000) == 0xE8BD8000:
            return probe + 4
        probe -= 4
    raise SystemExit(
        f"no function boundary within {limit:#x} bytes before {address:#x}"
    )


def movw_movt_sites(
    image: Image, value: int, unit_base: int | None = None
) -> list[int]:
    """Addresses of a MOVW that, with a MOVT to the same register within five
    instructions, builds `value`."""
    sites = []
    for base, data in image.units:
        if unit_base is not None and base != unit_base:
            continue
        count = len(data) // 4
        words = struct.unpack_from(f"<{count}I", data)
        low, high = value & 0xFFFF, value >> 16
        for index in range(count):
            word = words[index]
            if word & 0x0FF00000 != 0x03000000 or movw_value(word) != low:
                continue
            rd = (word >> 12) & 0xF
            for follow in words[index + 1 : index + 6]:
                if (
                    follow & 0x0FF00000 == 0x03400000
                    and (follow >> 12) & 0xF == rd
                    and movw_value(follow) == high
                ):
                    sites.append(base + 4 * index)
                    break
    return sites
