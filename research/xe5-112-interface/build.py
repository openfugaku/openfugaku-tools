"""Builds the interface into a RAM patch for the X-E5 1.12 SD start.

  build.py NEW_DIRECTORY [--small-card] [--clang CLANG] [--lld LD.LLD] [--log]

Writes interface.json, interface.bin and piece.bin, the input of `fujimod-sd-card sd-boot-v1-startup --ram-patches`, or
with --small-card FUJIMOD.BIN and PIECE.BIN. install/cards.py puts these two on a card, with a starter that knows the
second piece. It reads no firmware: every word it replaces is listed here with its stock value, and the card builder or
the start on the camera checks each one.

The interface consists of two pieces. The core lies in the free area and is complete: the entries, core.c, unpack.c and
the changing data. The drawing code, type, icons and texts are packed; the core unpacks them.
"""

import argparse
import hashlib
import json
import lzma
import os
import pathlib
import shutil
import struct
import subprocess
import sys
import zlib
from typing import NamedTuple

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import menu  # noqa: E402

# The free area: zero in the RAM image and not touched by the running firmware.
FREE_AREA = 0xF2D000
FREE_AREA_END = 0xF40F00
CORE_SIZE = (
    0x6400  # what the core may use of it; other cameras have less room than the X-E5
)
KEY_LOG = 0xF40E80  # the last 0x80 bytes hold the key log of a --log build
# The firmware loads the font of its menu to 0x1061000, in whole blocks of 128 KB: two for the Latin languages, one for
# Thai, three for Arabic, seven each for Japanese, Korean and simplified Chinese, eleven for traditional Chinese. Those
# eleven reach up to its first program part at 0x11C1000, but the font itself ends at 0x119855F: ten blocks hold all of it.
# With this word changed, the last 128 KB before the program are free in every language.
FONT_BLOCKS = {"address": 0x1C96BD0, "old": 11, "new": 10}
# The core unpacks the drawing code, type and icons to these 128 KB, and the words behind itself (interface.ld).
UNPACKED, UNPACKED_SIZE = 0x11A1000, 0x20000
WORK_SIZE = 0x2200  # the room of unpack.c at the end of the free area
# The second piece lies at SLOT: a mark, its size, its sum, a zero, then the packed data. The last 16 bytes of the core
# repeat the first 16 of the piece that belongs to it, so the start and core.c notice one that is missing, damaged or from
# another version. It is read before the font is loaded; only the font for traditional Chinese covers it later.
SLOT, SLOT_SIZE = 0x1141000, 0x20000
PIECE_MARK = 0x325A5546
# In the camera's flash (install/cards.py): HOOK, the instruction of Fujifilm's setup that becomes a branch to STUB;
# BLOCK, our start, which the stub calls; STORE, the interface in the blank last 128 KB of that partition. Behind the
# program there: NAME_MARK, the sum of the program again, and a name.
HOOK, STUB, BLOCK, STORE = 0x2C364, 0x2C4C0, 0x2D000, 0x60000
BLOCK_MARK, STORE_MARK = 0x415A5546, 0x315A5546
NAME_MARK, NAME_SIZE = 0x454D414E, 20
# An interface that waits in RAM for its way into the flash: zero in the RAM image and untouched while the camera runs, in
# every language but traditional Chinese.
COPY0, COPY_SIZE = 0x1180000, 0x20000
MARKER = b"ERUF"

# Where each hook continues in the firmware, after the instruction it replaced.
CONTINUE = {
    "draw_continue": 0x6094414,
    "param_continue": 0x64F8E90,
    "text_continue": 0x64F31E4,
    "measure_continue": 0x64F9220,
    "render_continue": 0x64F9300,
    "focus_frame_continue": 0x64F4E00,
    "present_continue": 0x64F206C,
    "key_firmware": 0x15FCF20,
    "motion_firmware": 0x6091D34,
    "step_firmware": 0x64F04EC,
    "finish_firmware": 0x64F21B8,
    "scene_firmware": 0x609EFBC,
    "wheel_firmware": 0x609A234,
    "outline_firmware": 0x159DEA8,
    "entry_firmware": 0x303D07C,
    "page_firmware": 0x11F53C4,
    "category_firmware": 0x11F5448,
    "category_of_firmware": 0x11F50F8,
    "place_of_firmware": 0x11F4F64,
    "origin_firmware": 0x11F3D20,
    "search_firmware": 0x13F2ABC,
    "list_firmware": 0x610D108,
    "write_register": 0x9ED80,
    "overlay_firmware": 0x15FB82C,
    "grid_continue": 0x64F3584,
    "settings_in_firmware": 0x13F1CB8,
    "settings_out_firmware": 0x13F1AB8,
    "phone_reads_continue": 0x2FD0F24,
    "phone_writes_continue": 0x2FD0E38,
}
# First instructions replaced by a branch: address, stock word, our symbol.
ENTRIES = [
    (0x6094410, 0xD10583FF, "_start"),
    (0x64F8E8C, 0xA9BD7BFD, "hook_param"),
    (0x64F31E0, 0xA9BF7BFD, "hook_text"),
    (0x64F921C, 0xA9BD7BFD, "hook_measure"),
    (0x64F92FC, 0xD101C3FF, "hook_render"),
    (0x64F4DFC, 0xA9B97BFD, "hook_focus_frame"),
    (0x64F2068, 0xA9BC7BFD, "hook_present"),
    (0x64F3580, 0xA9A27BFD, "hook_grid"),
    (0x2FD0F20, 0xA9BE7BFD, "hook_phone_reads"),
    (0x2FD0E34, 0xA9BF7BFD, "hook_phone_writes"),
]
# Calls redirected to us: address of the bl, its stock target, our symbol.
CALLS = [
    (0x30F91DC, 0x15FCF20, "hook_key"),
    (0x60C2D00, 0x6091D34, "hook_motion"),
    (0x64F21DC, 0x64F04EC, "hook_step"),
    (0x609196C, 0x64F21B8, "hook_finish"),
    (0x60A0138, 0x609EFBC, "hook_scene"),
    (0x609E2A0, 0x609A234, "hook_wheel"),
    (0x609F964, 0x609A234, "hook_wheel"),
    (0x2DD4E5C, 0x303D07C, "hook_entry"),
    (0x305BC14, 0x11F53C4, "hook_end_page"),
    (0x305BA14, 0x11F5448, "hook_end_category"),
    (0x11F52E8, 0x11F4F64, "hook_place"),
    (0x11F52F4, 0x11F50F8, "hook_category"),
    (0x11F5680, 0x11F3D20, "hook_origin"),
    (0x11F5700, 0x11F4F64, "hook_place"),
    (0x2DC5888, 0x13F2ABC, "hook_search"),
    (0x2DC5A80, 0x13F2ABC, "hook_search"),
    (0x2DC5E14, 0x13F2ABC, "hook_search"),
    (0x610D870, 0x610D108, "hook_list_to_keep"),
    (0x610DE5C, 0x610D108, "hook_list_kept"),
    (0x610DF68, 0x610D108, "hook_list_kept"),
    (0x11F570C, 0x11F50F8, "hook_category"),
    (0x1553D58, 0x9ED80, "hook_planes"),
    (0x159F4E8, 0x159DEA8, "hook_outline"),
    (0x11F3C38, 0x13F1CB8, "hook_settings_in"),
    (0x11F3BE8, 0x13F1AB8, "hook_settings_out"),
    (0x13F27B4, 0x13F1AB8, "hook_settings_out"),
]
# Pointers in the firmware's tables redirected to ours: address, stock value, our symbol, offset.
POINTERS = [
    (0x19DFC38, 0x19DF828, "root_items", 0),  # the categories of the menu
    *((address, old, "menu_pages", offset) for address, old, offset in menu.pointers()),
]
# Comparisons with another number: address, stock word (cmp with a constant), our constant.
LIMITS = [
    # A piece of a settings file that comes over Bluetooth may name 240 bytes and not only 120: the buffer behind this
    # check has always had room for them. The firmware has the same check twice;
    # this one is behind the request 1, which the apps send. The one at 0x32913AC is behind the request 2.
    (0x3290790, 0x7101E03F, 240),
]
# Colours of the menu palette as 0xRRGGBB: number, stock colours in the normal, the second and the dimmed palette, our
# colour. The dimmed palette gets 70 % of it; the fourth palette (night red) stays stock.
PALETTES = (0x6543C10, 0x6543D78, 0x6543EE0)
COLORS = [
    (28, 0xDCDCDC, 0xDCDCDC, 0x9A9A9A, 0xD9D5CC),
    (29, 0xB4B4B4, 0xB4B4B4, 0x7E7E7E, 0xC9A86A),
    (30, 0xB4B4B4, 0xA0A0A0, 0x707070, 0x8F897F),
    (31, 0xDCDCDC, 0x8C8C8C, 0x626262, 0x7D776D),
    (32, 0x646464, 0x646464, 0x464646, 0x55514A),
    (33, 0xDCDCDC, 0x5A5A5A, 0x3F3F3F, 0x55514A),
    (34, 0x505050, 0x505050, 0x383838, 0x3A3733),
    (35, 0x3C3C3C, 0x3C3C3C, 0x2A2A2A, 0x3A3733),
    (36, 0x373737, 0x373737, 0x272727, 0x2A2724),
    (37, 0x191919, 0x191919, 0x121212, 0x0A0A0A),
    (40, 0x000000, 0x282828, 0x181818, 0x1E1C1A),
    (47, 0xB91000, 0xB91000, 0x820B00, 0xC9A86A),
    (48, 0x641E78, 0x641E78, 0x461554, 0xC9A86A),
    (72, 0x005ADC, 0x005ADC, 0x003F9A, 0xC9A86A),
]
# The small card (SD boot v2). Its starter changes words of the first program part only, once that is loaded; the
# firmware loads the other two parts later, and the interface changes their words itself (entry.S).
FIRMWARE_ID = b"xe5-112"
# The end of the resident region in the catalog; the starter keeps its word list there.
RESIDENT_END = 0xF41000
PROGRAM = range(0x11C1000, 0x1E1E000)
MODULE = range(0x2D80000, 0x437A000)
OVERLAY = range(0x6091000, 0x69F0000)
LOADED = [
    # address, stock word, our symbol, whether it is a call
    (0x15B6A74, 0xD65F03C0, "hook_module", False),
    (0x15FA9E4, 0x94000392, "hook_overlay", True),
]
LZMA_FILTER = {
    "id": lzma.FILTER_LZMA1,
    "preset": 9 | lzma.PRESET_EXTREME,
    "lc": 0,
    "lp": 2,
    "pb": 2,
    "mf": lzma.MF_BT2,
    "depth": 2000,
}


class Program(NamedTuple):
    """What to build: the main source with its flags, and the hooks and colours that go with it."""

    source: pathlib.Path
    flags: tuple[str, ...]
    entries: list[tuple[int, int, str]]
    calls: list[tuple[int, int, str]]
    pointers: list[tuple[int, int, str, int]]
    colors: list[tuple[int, int, int, int, int]]
    inline: bool = False  # in one piece: the core holds the packed data itself
    limits: tuple[tuple[int, int, int], ...] = ()


INTERFACE = Program(
    HERE / "menu.c", (), ENTRIES, CALLS, POINTERS, COLORS, limits=tuple(LIMITS)
)


class Linked(NamedTuple):
    code: bytearray
    constants: list[bytearray]  # what is unpacked: at UNPACKED and behind the core
    symbols: dict[str, int]
    end: int  # of the free area in use


def branch(address: int, target: int, *, link: bool = False) -> int:
    return (0x94000000 if link else 0x14000000) | (
        ((target - address) >> 2) & 0x3FFFFFF
    )


def receiver_flags() -> list[str]:
    """What receive.c knows about the flash."""
    places = {
        "HOOK": HOOK,
        "NEW_WORD": branch(HOOK, STUB),
        "BLOCK": BLOCK,
        "BLOCK_MARK": BLOCK_MARK,
        "STORE": STORE,
        "STORE_MARK": STORE_MARK,
        "NAME_MARK": NAME_MARK,
        "NAME_SIZE": NAME_SIZE,
        "PIECE_MARK": PIECE_MARK,
        "COPY0": COPY0,
        "COPY_SIZE": COPY_SIZE,
    }
    return [f"-D{name}={value:#x}" for name, value in places.items()]


def palette_words(colors: list[tuple[int, int, int, int, int]]) -> list[dict[str, int]]:
    def word(rgb: bytes) -> int:
        # red first, then green, blue and 100 % opacity
        return int.from_bytes(rgb + b"\x64", "little")

    words = []
    for number, *stock, color in colors:
        ours = color.to_bytes(3, "big")
        dimmed = bytes(round(c * 0.7) for c in ours)
        for base, old, new in zip(PALETTES, stock, (ours, ours, dimmed), strict=True):
            words.append({
                "address": base + 4 * number,
                "old": word(old.to_bytes(3, "big")),
                "new": word(new),
            })
    return words


def read_elf(path: pathlib.Path) -> Linked:
    """The loaded sections and the symbols."""
    elf = path.read_bytes()
    (table,) = struct.unpack_from("<Q", elf, 40)
    (count,) = struct.unpack_from("<H", elf, 60)
    sections = [
        struct.unpack_from("<IIQQQQIIQQ", elf, table + 64 * i) for i in range(count)
    ]
    code = None
    constants: dict[int, bytearray] = {}
    symbols: dict[str, int] = {}
    end = 0
    for _, kind, flags, address, offset, size, link, *_ in sections:
        if kind == 1 and flags & 2 and size:
            content = bytearray(elf[offset : offset + size])
            if address != FREE_AREA:
                constants[address] = content
                continue
            code, end = content, address + size
        if kind == 2:
            names = sections[link][4]
            for entry in range(offset, offset + size, 24):
                name, _, _, _, value, _ = struct.unpack_from("<IBBHQQ", elf, entry)
                stop = elf.index(b"\0", names + name)
                symbols[elf[names + name : stop].decode()] = value
    places = [symbols[s] for s in ("data_start", "more_start") if s in symbols]
    if code is None or sorted(constants) != sorted(places):
        raise SystemExit("not the sections of interface.ld")
    return Linked(code, [constants[place] for place in places], symbols, end)


def late(words: list[dict[str, int]], part: range) -> bytes:
    """The words of one program part as entry.S reads them: address, stock word, new word."""
    return b"".join(
        struct.pack("<3I", word["address"], word["old"], word["new"])
        for word in sorted(words, key=lambda word: word["address"])
        if word["address"] in part
    )


def small_card(code: bytes | bytearray, words: list[dict[str, int]]) -> bytes:
    """FUJIMOD.BIN: a header, the code for the resident region and the words the starter checks and changes."""
    table = late(words, PROGRAM)
    size = 0x48 + len(code) + len(table)
    if FREE_AREA + len(code) > (RESIDENT_END - len(table) - 16) & ~15:
        raise SystemExit("no room for the word list behind the interface")
    header = struct.pack("<4I", size, len(code), len(table) // 12, 0)
    body = header + struct.pack("<Q32s", FREE_AREA, FIRMWARE_ID) + code + table
    start = b"FMSDB2\0\0" + struct.pack("<I", 1)
    # The checksum covers the file with its own field as zero.
    return start + struct.pack("<I", zlib.crc32(start + bytes(4) + body)) + body


def absolute(data: bytes) -> bytes:
    """Every `bl` and `adrp` with its target instead of the distance: the same target looks the same and packs better."""
    words = []
    for i, word in enumerate(struct.unpack(f"<{len(data) // 4}I", data)):
        if word >> 26 == 0x25:
            word = 0x94000000 | (word + i) & 0x3FFFFFF
        elif word & 0x9F000000 == 0x90000000:
            page = (word >> 3 & 0x1FFFFC | word >> 29 & 3) + (i >> 10)
            word = word & 0x9F00001F | (page & 3) << 29 | (page & 0x1FFFFC) << 3
        words.append(word)
    return struct.pack(f"<{len(words)}I", *words)


def pack(constants: list[bytearray]) -> tuple[bytes, bytes]:
    """The constants as they lie in memory (with a marker at the end of each part) and as one raw LZMA stream."""
    if any(len(part) % 256 or any(part[-4:]) for part in constants):
        raise SystemExit(
            "the constants need 256-byte alignment and four free bytes at their end"
        )
    marked = b"".join(bytes(part[:-4]) + MARKER for part in constants)
    data = absolute(marked)
    streams = [  # short matches pack this data better, how short is a matter of luck
        lzma.compress(
            data, format=lzma.FORMAT_RAW, filters=[LZMA_FILTER | {"nice_len": length}]
        )
        for length in range(16, 72, 4)
    ]
    return marked, min(streams, key=len)


def rotating_sum(content: bytes) -> int:
    """The sum that core.c and the start on the camera form (install/stub.S, start.S, piece.S)."""
    total = 0
    for at in range(0, len(content), 4):
        word = int.from_bytes(content[at : at + 4], "little")
        total = (word + (total >> 1 | (total & 1) << 31)) & 0xFFFFFFFF
    return total


def second_piece(stream: bytes) -> bytes:
    """The packed data behind their head."""
    data = stream + bytes(-len(stream) % 4)
    if 16 + len(data) > SLOT_SIZE:
        raise SystemExit("the packed data are too long for their place")
    return struct.pack("<4I", PIECE_MARK, len(data), rotating_sum(data), 0) + data


def find_clang() -> str:
    """The first clang on PATH with the AArch64 target, or "". Emscripten's has only WebAssembly and the host's own."""
    for directory in os.get_exec_path():
        clang = shutil.which("clang", path=directory)
        if clang is None:
            continue
        targets = subprocess.run(
            [clang, "-print-targets"], capture_output=True, text=True, check=False
        )
        if any(line.split()[:1] == ["aarch64"] for line in targets.stdout.splitlines()):
            return clang
    return ""


class Compiler:
    def __init__(
        self, clang: str, lld: str, directory: pathlib.Path, *, log: bool
    ) -> None:
        self.lld, self.directory, self.log = lld, directory, log
        self.command = [
            clang,
            "-target",
            "aarch64-none-elf",
            "-ffreestanding",
            "-fno-builtin",
            "-mgeneral-regs-only",
        ]
        self.command += [
            "-mstrict-align",
            "-fno-stack-protector",
            "-fomit-frame-pointer",
            "-ffunction-sections",
        ]
        self.command += [
            "-fdata-sections",
            "-fno-asynchronous-unwind-tables",
            "-Wall",
            "-march=armv8-a+nolse",
        ]
        self.command += [f"-I{directory}", f"-I{HERE}"] + (
            ["-DLOG_KEYS=1"] if log else []
        )

    def compile(self, source: pathlib.Path, *flags: str) -> pathlib.Path:
        output = self.directory / f"{source.stem}.o"
        subprocess.run([*self.command, *flags, "-c", source, "-o", output], check=True)
        return output

    def link(self, objects: list[pathlib.Path], *, inline: bool) -> Linked:
        output = self.directory / "interface.elf"
        top = KEY_LOG if self.log else FREE_AREA_END
        work = (top & -256) - WORK_SIZE
        # In one piece, the packed data need the room behind the core, and there are no words
        more = work - 256 if inline else FREE_AREA + CORE_SIZE
        symbols = {
            "FREE_AREA": FREE_AREA,
            "MORE": more,
            "WORK": work,
            "UNPACKED": UNPACKED,
            "UNPACKED_END": UNPACKED + UNPACKED_SIZE,
            "SLOT": SLOT,
            **CONTINUE,
        }
        command = [
            self.lld,
            "-nostdlib",
            "-static",
            "--gc-sections",
            "--icf=all",
        ]
        command += [f"--defsym={name}={value:#x}" for name, value in symbols.items()]
        command += [
            "-z",
            "max-page-size=4096",
            "-z",
            "norelro",
            "--build-id=none",
            "-T",
            str(HERE / "interface.ld"),
        ]
        subprocess.run([*command, *objects, "-o", output], check=True)
        return read_elf(output)


def build(
    directory: pathlib.Path,
    clang: str = "clang",
    lld: str = "ld.lld",
    *,
    log: bool = False,
    small: bool = False,
    program: Program = INTERFACE,
) -> dict[str, int]:
    directory = directory.resolve()
    work = directory / "work"
    work.mkdir(parents=True)
    for generator in ("icons", "images", "menu", "names"):
        command = [
            sys.executable,
            "-I",
            HERE / f"{generator}.py",
            work / f"{generator}.generated.h",
        ]
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    compiler = Compiler(clang, lld, work, log=log)
    core = [*program.flags]
    if small:
        later = [address for address, *_ in program.entries]
        later += [address for address, *_ in program.calls]
        later += [address for address, *_ in program.pointers]
        later += [address for address, *_ in program.limits]
        later += [word["address"] for word in palette_words(program.colors)]
        core += [
            "-DSMALL_CARD=1",
            f"-DMODULE_WORDS={sum(address in MODULE for address in later)}",
            f"-DOVERLAY_WORDS={sum(address in OVERLAY for address in later)}",
        ]
    entry = ["-DTEXT_RENDER=text_render"]
    objects = [
        compiler.compile(program.source, "-Oz", *program.flags),
        compiler.compile(HERE / "text.c", "-Os"),
        compiler.compile(HERE / "unpack.c", "-Oz"),
    ]
    if program is INTERFACE:
        objects.append(compiler.compile(HERE / "receive.c", "-Oz", *receiver_flags()))
    packed = work / "packed.lzma"
    if program.inline:
        packed.write_bytes(b"x")
        core += ["-DINLINE=1", f'-DPACKED="{packed}"']

    def link() -> Linked:
        ours = [
            compiler.compile(HERE / "entry.S", *entry, *core),
            compiler.compile(HERE / "core.c", "-Oz", *core),
        ]
        return compiler.link(ours + objects, inline=program.inline)

    linked = link()
    unpacked, stream = pack(linked.constants)
    piece = b"" if program.inline else second_piece(stream)
    if program.inline:  # once more, now with the packed data
        packed.write_bytes(stream)
        linked = link()
        if pack(linked.constants) != (unpacked, stream):
            raise SystemExit("the constants changed between the two links")
    code, _, symbols, end = linked
    if piece:
        at = symbols["piece"] - FREE_AREA
        if at + 16 != len(code) or len(code) % 256:
            raise SystemExit(
                "the head of the second piece is not at the end of the core"
            )
        code[at:] = piece[:16]
    code += bytes(-len(code) % 256)
    total = sum(struct.unpack(f"<{len(unpacked) // 4}I", unpacked)) & 0xFFFFFFFF
    struct.pack_into("<I", code, symbols["data_sum"] - FREE_AREA, total)

    words = [FONT_BLOCKS, *palette_words(program.colors)]
    words += [
        {"address": a, "old": old, "new": branch(a, symbols[name])}
        for a, old, name in program.entries
    ]
    words += [
        {
            "address": a,
            "old": branch(a, stock, link=True),
            "new": branch(a, symbols[name], link=True),
        }
        for a, stock, name in program.calls
    ]
    words += [
        {"address": a, "old": old, "new": symbols[name] + offset}
        for a, old, name, offset in program.pointers
    ]
    words += [
        {"address": a, "old": old, "new": old & ~(0xFFF << 10) | limit << 10}
        for a, old, limit in program.limits
    ]
    if small:
        for symbol, part in (("module_words", MODULE), ("overlay_words", OVERLAY)):
            table = late(words, part)
            at = symbols[symbol] - FREE_AREA
            if any(code[at : at + len(table)]):
                raise SystemExit(f"{symbol} is not empty")
            code[at : at + len(table)] = table
        if any(
            all(word["address"] not in part for part in (PROGRAM, MODULE, OVERLAY))
            for word in words
        ):
            raise SystemExit("a word lies outside the three program parts")
        words += [
            {"address": a, "old": old, "new": branch(a, symbols[name], link=call)}
            for a, old, name, call in LOADED
        ]
        (directory / "FUJIMOD.BIN").write_bytes(small_card(code, words))
        if piece:
            (directory / "PIECE.BIN").write_bytes(piece)
        return summary(code, unpacked, stream, end, words)
    payloads = []
    for address, name, content in (
        (FREE_AREA, "interface.bin", bytes(code)),
        (SLOT, "piece.bin", piece),
    ):
        if not content:
            continue
        (directory / name).write_bytes(content)
        payloads.append({
            "address": address,
            "file": name,
            "sha256": hashlib.sha256(content).hexdigest(),
            "replaces": hashlib.sha256(bytes(len(content))).hexdigest(),
        })
    (directory / "interface.json").write_text(
        json.dumps({"words": words, "payloads": payloads}, indent=1) + "\n"
    )
    return summary(code, unpacked, stream, end, words)


def summary(
    code: bytearray,
    unpacked: bytes,
    stream: bytes,
    end: int,
    words: list[dict[str, int]],
) -> dict[str, int]:
    return {
        "code": len(code),
        "constants": len(unpacked),
        "packed": len(stream),
        "end": end,
        "words": len(words),
    }


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "directory", type=pathlib.Path, help="new directory for the results"
    )
    parser.add_argument(
        "--clang",
        help="clang with the AArch64 target (default: the first one on PATH)",
    )
    parser.add_argument("--lld", default="ld.lld")
    parser.add_argument(
        "--log",
        action="store_true",
        help="keep a log of keys and pages in RAM (for the emulator)",
    )
    parser.add_argument(
        "--small-card",
        action="store_true",
        help="write FUJIMOD.BIN for a start of the firmware installed in the camera",
    )
    options = parser.parse_args()
    clang = options.clang or find_clang()
    if not clang:
        parser.error("no clang on PATH has the AArch64 target; name one with --clang")
    result = build(
        options.directory,
        clang,
        options.lld,
        log=options.log,
        small=options.small_card,
    )
    print(
        f"{result['words']} words, {result['code']} bytes at {FREE_AREA:#x} (in use up to {result['end']:#x}), "
        f"{result['constants']} bytes of constants packed into {result['packed']}"
    )


if __name__ == "__main__":
    main()
