"""Builds the interface into a RAM patch for the X-E5 1.12 SD start.

  build.py NEW_DIRECTORY [--small-card] [--clang CLANG] [--lld LD.LLD] [--log]

Writes interface.json and interface.bin, the input of `fujimod-sd-card sd-boot-v1-startup --ram-patches`, or with
--small-card FUJIMOD.BIN, which goes on the card beside the `marble_init.bin` of `fujimod-sd-card sd-boot-v2`. It reads
no firmware: every word it replaces is listed here with its stock value, and the card builder or the start on the camera
checks each one.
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
KEY_LOG = 0xF40E80  # the last 0x80 bytes hold the key log of a --log build
# The drawing code, type, icons and texts go here at the first drawing (unpack.c, interface.ld).
UNPACKED = 0x8C5000
MARKER = b"ERUF"

# Where each hook continues in the firmware, after the instruction it replaced.
CONTINUE = {
    "draw_continue": 0x6094414,
    "param_continue": 0x64F8E90,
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
    "write_register": 0x9ED80,
    "overlay_firmware": 0x15FB82C,
}
# First instructions replaced by a branch: address, stock word, our symbol.
ENTRIES = [
    (0x6094410, 0xD10583FF, "_start"),
    (0x64F8E8C, 0xA9BD7BFD, "hook_param"),
    (0x64F921C, 0xA9BD7BFD, "hook_measure"),
    (0x64F92FC, 0xD101C3FF, "hook_render"),
    (0x64F4DFC, 0xA9B97BFD, "hook_focus_frame"),
    (0x64F2068, 0xA9BC7BFD, "hook_present"),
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
    (0x11F570C, 0x11F50F8, "hook_category"),
    (0x1553D58, 0x9ED80, "hook_planes"),
    (0x159F4E8, 0x159DEA8, "hook_outline"),
]
# Pointers in the firmware's tables redirected to ours: address, stock value, our symbol, offset.
POINTERS = [
    (0x19DFC38, 0x19DF828, "root_items", 0),  # the categories of the menu
    *((address, old, "menu_pages", offset) for address, old, offset in menu.pointers()),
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


INTERFACE = Program(HERE / "menu.c", (), ENTRIES, CALLS, POINTERS, COLORS)


class Linked(NamedTuple):
    code: bytearray
    constants: bytearray
    symbols: dict[str, int]
    end: int  # of the free area in use


def branch(address: int, target: int, *, link: bool = False) -> int:
    return (0x94000000 if link else 0x14000000) | (
        ((target - address) >> 2) & 0x3FFFFFF
    )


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
    """The two loaded sections and the symbols."""
    elf = path.read_bytes()
    (table,) = struct.unpack_from("<Q", elf, 40)
    (count,) = struct.unpack_from("<H", elf, 60)
    sections = [
        struct.unpack_from("<IIQQQQIIQQ", elf, table + 64 * i) for i in range(count)
    ]
    code = constants = None
    symbols: dict[str, int] = {}
    end = 0
    for _, kind, flags, address, offset, size, link, *_ in sections:
        if kind == 1 and flags & 2 and size:
            content = bytearray(elf[offset : offset + size])
            if address == UNPACKED:
                constants = content
                continue
            if address != FREE_AREA or code is not None:
                raise SystemExit(f"unexpected section at {address:#x}")
            code = content
        if flags & 2 and address >= FREE_AREA:
            end = max(end, address + size)
        if kind == 2:
            names = sections[link][4]
            for entry in range(offset, offset + size, 24):
                name, _, _, _, value, _ = struct.unpack_from("<IBBHQQ", elf, entry)
                stop = elf.index(b"\0", names + name)
                symbols[elf[names + name : stop].decode()] = value
    if code is None or constants is None:
        raise SystemExit("the code or the constants are missing")
    return Linked(code, constants, symbols, end)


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


def pack(constants: bytes | bytearray) -> tuple[bytes, bytes]:
    """The constants as they lie in memory (with the marker at their end) and as a raw LZMA stream."""
    if len(constants) % 256 or any(constants[-4:]):
        raise SystemExit(
            "the constants need 256-byte alignment and four free bytes at their end"
        )
    marked = bytes(constants[:-4]) + MARKER
    data = absolute(marked)
    streams = [  # short matches pack this data better, how short is a matter of luck
        lzma.compress(
            data, format=lzma.FORMAT_RAW, filters=[LZMA_FILTER | {"nice_len": length}]
        )
        for length in range(16, 72, 4)
    ]
    return marked, min(streams, key=len)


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

    def link(self, objects: list[pathlib.Path], stream: bytes) -> Linked:
        packed = self.directory / "packed.S"
        (self.directory / "packed.lzma").write_bytes(stream)
        packed.write_text(
            '.section .packed,"a"\n.global data_packed\n'
            f'data_packed: .incbin "{self.directory / "packed.lzma"}"\n'
        )
        output = self.directory / "interface.elf"
        limit = KEY_LOG if self.log else FREE_AREA_END
        symbols = {"LIMIT": limit, **CONTINUE}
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
        subprocess.run(
            [*command, *objects, self.compile(packed), "-o", output], check=True
        )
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
    entry = ["-DTEXT_RENDER=text_render", *program.flags]
    if small:
        later = [address for address, *_ in program.entries]
        later += [address for address, *_ in program.calls]
        later += [address for address, *_ in program.pointers]
        later += [word["address"] for word in palette_words(program.colors)]
        entry += [
            "-DSMALL_CARD=1",
            f"-DMODULE_WORDS={sum(address in MODULE for address in later)}",
            f"-DOVERLAY_WORDS={sum(address in OVERLAY for address in later)}",
        ]
    objects = [
        compiler.compile(HERE / "entry.S", *entry),
        compiler.compile(program.source, "-Oz", *program.flags),
        compiler.compile(HERE / "text.c", "-Os"),
        compiler.compile(HERE / "unpack.c", "-Oz"),
    ]
    # Two passes: link once to get the constants, pack them, then link with the packed stream.
    unpacked, stream = pack(compiler.link(objects, b"x").constants)
    code, constants, symbols, end = compiler.link(objects, stream)
    if pack(constants) != (unpacked, stream):
        raise SystemExit("the constants changed between the two links")
    code += bytes(-len(code) % 256)
    at = symbols["data_packed"] - FREE_AREA
    if code[at : at + len(stream)] != stream:
        raise SystemExit("the packed stream is not where the linker says")
    total = sum(struct.unpack(f"<{len(unpacked) // 4}I", unpacked)) & 0xFFFFFFFF
    struct.pack_into("<I", code, symbols["data_sum"] - FREE_AREA, total)

    words = palette_words(program.colors)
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
        return summary(code, unpacked, stream, end, words)
    (directory / "interface.bin").write_bytes(code)
    payload = {
        "address": FREE_AREA,
        "file": "interface.bin",
        "sha256": hashlib.sha256(code).hexdigest(),
        "replaces": hashlib.sha256(bytes(len(code))).hexdigest(),
    }
    (directory / "interface.json").write_text(
        json.dumps({"words": words, "payloads": [payload]}, indent=1) + "\n"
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
