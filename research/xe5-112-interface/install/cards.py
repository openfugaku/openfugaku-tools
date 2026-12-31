"""Builds the two cards that need no computer program and no update file: one to try the interface, one to install it.

  cards.py STARTER NEW_DIRECTORY [--clang CLANG] [--lld LD.LLD]

STARTER is the marble_init.bin that `fujimod-sd-card sd-boot-v2 xe5-112` writes. The result:

  try/      marble_init.bin, FUJIMOD.BIN, FUREZ.BIN  runs the interface from the card, writes nothing
  install/  marble_init.bin, FUJIMOD.BIN, FUREZ.BIN  a page that puts the interface into the camera's flash

FUREZ.BIN holds both pieces of the interface; the starter takes the second one from it. It is the same file on both cards.

Nothing in them comes from Fujifilm's firmware: the starter reads the installed firmware from the camera's flash. This
script reads no firmware either. It computes the checksum of the changed setup from the one that the starter knows.
"""

import argparse
import pathlib
import re
import struct
import subprocess
import sys
import zlib
from typing import NamedTuple

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import build as interface  # noqa: E402

SRAM = 0xFF800000  # the setup runs here; the flash holds it from 0x800 on
SETUP_AT, SETUP_SIZE = 0x800, 0x2C000
LOADER_AT = (
    0x31000  # the starter's own code in marble_init.bin, behind the room for the setup
)
LOADER = SRAM + LOADER_AT
LOADER_CODE = 0x56B8  # its code and constants; only variables follow
LOADER_ROOM = 0x7800  # from here on its stack
CONSTANTS = 0x54E0
STARTER_ROOM = 0x38800  # of marble_init.bin; the camera's boot program keeps its own data behind it
HEAD_SUM, STOCK_SUM = (
    0xBCCA846C,
    0x7ED026BA,
)  # CRC-32 of the first 0x800 bytes and of the setup as Fujifilm ships them
DELAY = 0xFF80135C  # the setup's delay in microseconds

# In the flash: the isb before the setup's jump into the firmware becomes a branch to the stub by clearing bits.
HOOK, OLD_WORD = interface.HOOK, 0xD5033FDF
STUB, TAIL, BLOCK, BLOCK_END = interface.STUB, 0x2C400, interface.BLOCK, 0x3FF00
STORE = interface.STORE
NEW_WORD = interface.branch(HOOK, STUB)
BLOCK_MARK, STORE_MARK = interface.BLOCK_MARK, interface.STORE_MARK
# Behind the program in FUREZ.BIN: a mark, the program's sum again, and the name that the page shows, up to 20
# characters. Last comes the second piece of the interface (../build.py), if the program has one. All three parts can be
# missing for a program of your own; the start in the flash looks for the second piece only if the program asks for it.
NAME_MARK, NAME_SIZE = interface.NAME_MARK, interface.NAME_SIZE

# Where the starter leaves FUREZ.BIN for the page: zero in the RAM image and untouched until the page looks.
COPY0, COPY1, COPY_SIZE = interface.COPY0, 0x6FB0000, interface.COPY_SIZE
# Words of the starter that become branches to starter.S: offset, its word, our symbol
CHANGES = [
    (0x474, 0xF9408261, "installed_setup"),
    (0x6D0, 0xF940CA61, "second_file"),
]


PIECE = {
    "SLOT": interface.SLOT,
    "SLOT_SIZE": interface.SLOT_SIZE,
    "PIECE_MARK": interface.PIECE_MARK,
    "NAME_MARK": NAME_MARK,
    "STORE_MARK": STORE_MARK,
}
rotating_sum = interface.rotating_sum


def sram(at: int) -> int:
    return SRAM + at - SETUP_AT


class Assembler(NamedTuple):
    clang: str
    lld: str
    directory: pathlib.Path

    def __call__(
        self, name: str, address: int, **constants: int
    ) -> tuple[bytes, dict[str, int]]:
        """The code of a source linked to its address, and its symbols."""
        base = self.directory / name
        command = [self.clang, "-target", "aarch64-none-elf", "-c", HERE / f"{name}.S"]
        command += [f"-D{key}={value:#x}" for key, value in constants.items()]
        subprocess.run([*command, "-o", f"{base}.o"], check=True)
        command = [self.lld, "-nostdlib", f"-Ttext={address:#x}", "--entry=0"]
        command += [f"--defsym=LOADER={LOADER:#x}", f"--defsym=DELAY={DELAY:#x}"]
        subprocess.run([*command, f"{base}.o", "-o", f"{base}.elf"], check=True)
        elf = pathlib.Path(f"{base}.elf").read_bytes()
        (table,) = struct.unpack_from("<Q", elf, 40)
        (count,) = struct.unpack_from("<H", elf, 60)
        code = b""
        found: dict[str, int] = {}
        sections = [
            struct.unpack_from("<IIQQQQIIQQ", elf, table + 64 * i) for i in range(count)
        ]
        for _, kind, flags, start, offset, size, link, *_ in sections:
            if kind == 1 and flags & 4:
                if code or start != address:
                    raise SystemExit(f"{name}.S is not one piece at {address:#x}")
                code = elf[offset : offset + size]
            if kind == 2:
                names = sections[link][4]
                for entry in range(offset, offset + size, 24):
                    label, _, _, _, value, _ = struct.unpack_from("<IBBHQQ", elf, entry)
                    stop = elf.index(b"\0", names + label)
                    found[elf[names + label : stop].decode()] = value
        return code, found


def flash_parts(starter: bytes, assemble: Assembler) -> tuple[bytes, bytes]:
    """The block at 0x2d000, the starter's checking part with start.S behind it, and the stub at 0x2c4c0."""
    loader = starter[LOADER_AT : LOADER_AT + LOADER_CODE]
    start, _ = assemble("start", LOADER + len(loader), **PIECE)
    body = loader + start
    body += bytes(-len(body) % 4)
    if len(body) > LOADER_ROOM:
        raise SystemExit("no room for start.S behind the starter")
    head = struct.pack("<4I", BLOCK_MARK, len(body), rotating_sum(body), len(loader))
    stub, _ = assemble("stub", sram(STUB), BLOCK_MARK=BLOCK_MARK)
    if STUB + len(stub) > TAIL + 0x400 or BLOCK + 16 + len(body) > BLOCK_END:
        raise SystemExit("the parts for the flash are too long")
    return head + body, stub


def installed_sum(stub: bytes) -> int:
    """CRC-32 of the setup with stub and hook. The sum is linear, so only the changed bits are needed."""
    change = bytearray(SETUP_SIZE)
    struct.pack_into("<I", change, HOOK - SETUP_AT, OLD_WORD ^ NEW_WORD)
    at = STUB - SETUP_AT
    change[at : at + len(stub)] = bytes(byte ^ 0xFF for byte in stub)
    return STOCK_SUM ^ zlib.crc32(change) ^ zlib.crc32(bytes(SETUP_SIZE))


def change_starter(starter: bytes, assemble: Assembler) -> bytes:
    changed = bytearray(starter + bytes(-len(starter) % 16))
    at = len(changed) - LOADER_AT
    code, symbols = assemble(
        "starter",
        LOADER + at,
        HOOK=sram(HOOK),
        OLD_WORD=OLD_WORD,
        TAIL=sram(TAIL),
        COPY0=COPY0,
        COPY1=COPY1,
        COPY_SIZE=COPY_SIZE,
        **PIECE,
    )
    for offset, old, name in CHANGES:
        (word,) = struct.unpack_from("<I", changed, LOADER_AT + offset)
        if word != old:
            raise SystemExit(f"the starter has {word:#x} at {offset:#x}, not {old:#x}")
        new = interface.branch(LOADER + offset, symbols[name])
        struct.pack_into("<I", changed, LOADER_AT + offset, new)
    if len(changed) + len(code) > STARTER_ROOM:
        raise SystemExit("no room for starter.S behind the starter")
    return bytes(changed) + code


def check_starter(starter: bytes) -> None:
    head, setup = (
        struct.unpack_from("<Q", starter, LOADER_AT + CONSTANTS + at)[0]
        for at in (0xE0, 0x100)
    )
    if (head, setup) != (HEAD_SUM, STOCK_SUM):
        raise SystemExit(
            "this is not the X-E5 1.12 starter with the loader that cards.py knows"
        )


def number(version: str) -> int:
    """A version as one word, one byte for each number: 1.1.6 is 0x10106."""
    parts = version.split(".")
    if len(parts) != 3 or not all(part.isdecimal() for part in parts):
        raise ValueError(f"{version} is not a version like 1.0.0")
    major, minor, patch = map(int, parts)
    if max(major, minor, patch) > 255:
        raise ValueError(f"no number in {version} can be above 255")
    return major << 16 | minor << 8 | patch


def version() -> int:
    """The version in brand.h."""
    source = (HERE.parent / "brand.h").read_text()
    found = re.search(r'define INTERFACE_VERSION "([\d.]+)"', source)
    if not found:
        raise SystemExit("brand.h does not say the version")
    return number(found[1])


def wanted_piece(program: bytes) -> bytes:
    """The head of the second piece that a program asks for: the last 16 bytes of its code, or nothing."""
    if len(program) < 0x58:
        return b""
    (size,) = struct.unpack_from("<I", program, 0x14)
    head = program[0x38 + size : 0x48 + size]
    mark = head[:4] == struct.pack("<I", interface.PIECE_MARK)
    return head if size >= 16 and len(head) == 16 and mark else b""


def store(program: bytes, name: str, version: int, piece: bytes = b"") -> bytes:
    """FUREZ.BIN: a program as it lies in the flash, behind a mark, its size, its sum and its version. Its name and its
    second piece follow."""
    program += bytes(-len(program) % 4)
    total = rotating_sum(program)
    behind = b""
    if name:
        shown = name.strip() == name and name.isprintable()
        if not shown or len(name) > NAME_SIZE or max(name) > "\xff":
            raise SystemExit(f"a name has up to {NAME_SIZE} Latin letters")
        behind = struct.pack("<2I20s", NAME_MARK, total, name.encode("latin-1"))
    head = struct.pack("<4I", STORE_MARK, len(program), total, version)
    if piece[:16] != wanted_piece(program):
        raise SystemExit("this is not the second piece of this program")
    stored = head + program + behind + piece
    if not program.startswith(b"FMSDB2") or len(stored) > COPY_SIZE:
        raise SystemExit("this is not a program for the start, or it does not fit")
    return stored


def page(parts: pathlib.Path, total: int) -> interface.Program:
    defines = {
        "HEAD_SUM": HEAD_SUM,
        "STOCK_SUM": STOCK_SUM,
        "INSTALLED_SUM": total,
        "OLD_WORD": OLD_WORD,
        "NEW_WORD": NEW_WORD,
        "COPY0": COPY0,
        "COPY1": COPY1,
        "COPY_SIZE": COPY_SIZE,
        "HOOK": HOOK,
        "STUB": STUB,
        "TAIL": TAIL,
        "BLOCK": BLOCK,
        "STORE": STORE,
        "VERSION": version(),
        "NAME_MARK": NAME_MARK,
        "NAME_SIZE": NAME_SIZE,
        "PIECE_MARK": interface.PIECE_MARK,
    }
    flags = [
        "-DINSTALL=1",
        "-Wno-unused-function",
        *(f"-D{key}={value:#x}" for key, value in defines.items()),
    ]
    # Of the interface's hooks only those that draw, measure and set text, the focus frame, the keys and the live picture
    needed = {
        "_start",
        "hook_param",
        "hook_text",
        "hook_measure",
        "hook_render",
        "hook_focus_frame",
        "hook_key",
        "hook_planes",
    }
    return interface.Program(
        HERE / "install.c",
        (*flags, f'-DPARTS="{parts}"'),
        [entry for entry in interface.ENTRIES if entry[2] in needed],
        [call for call in interface.CALLS if call[2] in needed],
        [],
        [],
        inline=True,
    )


def build(
    starter: bytes, directory: pathlib.Path, clang: str = "clang", lld: str = "ld.lld"
) -> None:
    check_starter(starter)
    directory = directory.resolve()
    parts = directory / "parts"
    parts.mkdir(parents=True)
    assemble = Assembler(clang, lld, parts)
    block, stub = flash_parts(starter, assemble)
    (parts / "block.bin").write_bytes(block)
    (parts / "stub.bin").write_bytes(stub)
    program = page(parts, installed_sum(stub))
    interface.build(directory / "interface", clang, lld, small=True)
    interface.build(directory / "page", clang, lld, small=True, program=program)
    changed = change_starter(starter, assemble)
    ours = (directory / "interface/FUJIMOD.BIN").read_bytes()
    piece = (directory / "interface/PIECE.BIN").read_bytes()
    stored = store(ours, "FUREZ", version(), piece)
    cards = {
        "try": {"FUJIMOD.BIN": ours, "FUREZ.BIN": stored},
        "install": {
            "FUJIMOD.BIN": (directory / "page/FUJIMOD.BIN").read_bytes(),
            "FUREZ.BIN": stored,
        },
    }
    for card, files in cards.items():
        (directory / card).mkdir()
        for name, content in {"marble_init.bin": changed, **files}.items():
            (directory / card / name).write_bytes(content)


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("starter", type=pathlib.Path)
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--clang", default="")
    parser.add_argument("--lld", default="ld.lld")
    options = parser.parse_args()
    clang = options.clang or interface.find_clang()
    if not clang:
        parser.error("no clang on PATH has the AArch64 target; name one with --clang")
    build(options.starter.read_bytes(), options.directory, clang, options.lld)
    for path in sorted(options.directory.glob("[it]*/*.BIN")) + sorted(
        options.directory.glob("[it]*/marble_init.bin")
    ):
        print(path.relative_to(options.directory), path.stat().st_size)


if __name__ == "__main__":
    main()
