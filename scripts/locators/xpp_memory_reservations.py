"""Write the memory-reservations record of one X-Processor Pro firmware.

    python3 scripts/locators/xpp_memory_reservations.py BODY VERSION UPDATE.DAT [--check | --compare]

A memory-reservations record names the DRAM ranges the stock firmware owns
while it runs, so mod memory can avoid them. Every X-Processor Pro update
(X-T2, X-T20, X-Pro2, X-H1) lays them out the same way, so each range is read
from what the update itself contains:

- `font_library`: the update's font table lists each `FONT_*.FDL` file with
  its name, load address and size. One font (the icon font) loads at the
  start of a section-table row; the reservation is that row's address and
  size, which hold the font rounded up to a word.
- `language_fonts`: every other font loads at one shared address, the
  language font bank. The update's NOR load tables list each bank load as
  `(NOR offset, 64 KiB blocks, address)`; the bank is the largest of the loads
  to that address.
- `configuration`: the firmware record's `cfgdata_location` is the word that
  points at the configuration mirror. On the X-Pro2 one routine stores a
  constant mirror address there, then reloads the pointer and clears the
  mirror (`ldr r0, [pointer]`, `mov r1, #0`, `mov r2, #SIZE`, call); later
  clears cover parts of it. The mirror sits above the last loaded image,
  outside every section's bss. X-T20 2.11 and X-T2 4.41 compute the mirror
  address instead, so there the range is a locator failure.
- `dram_size` is the body's declared `dram_bytes`, or null when undeclared.

`main_heap` and `graphics_heap` are recorded as locator failures: the
X-Processor Pro firmware has no range this script can identify with the heaps
those names denote on other processors. Its two variable-size ThreadX pools
(uiMPL001 and uiMPL002 on the X-Pro2) are static arrays inside section bss
that hold task mailboxes, not a general heap
(research/xpro2/mod-memory.md).

With --check the record is compared with the checked-in file instead of
written. With --compare the checked-in record is treated as another
generator's output: every range it locates and its `dram_size` must be
reproduced, and the ranges this script adds are printed. Run against
X-T20 2.11 and X-T2 4.41, whose records the maintainers' locator wrote, it
reproduces both.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
"""

import argparse
import json
import re
import struct
import sys
from pathlib import Path
from typing import TypedDict

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_image import ROOT, Image, firmware_id

SCHEMA = "https://fujimod.com/schemas/memory-reservations.generated.schema.json"
FONT_NAME = re.compile(rb"FONT_[0-9A-Z_]+\.FDL\0")
BLOCK = 0x10000
HEAP_FAILURES = (
    (
        "main_heap",
        "Not identified on the X-Processor Pro: its variable-size pools are "
        "static task-mailbox arrays inside section bss; the range stays unavailable",
    ),
    (
        "graphics_heap",
        "Not identified on the X-Processor Pro; the range stays unavailable",
    ),
)


class Reservation(TypedDict):
    name: str
    address: int
    size: int


class Failure(TypedDict):
    locator: str
    reason: str


class Ranges(TypedDict):
    """The part of a record another generator's record is compared on."""

    dram_size: int | None
    reservations: list[Reservation]


Record = TypedDict(
    "Record",
    {
        "$schema": str,
        "schema": int,
        "id": str,
        "firmware_id": str,
        "dram_size": int | None,
        "reservations": list[Reservation],
        "locator_failures": list[Failure],
    },
)


class Located(SystemExit):
    """A reservation the update does not lay out the expected way."""


def require(condition: bool, what: str) -> None:
    if not condition:
        raise Located(f"memory reservation not located: {what}")


def words(image: Image) -> list[tuple[int, tuple[int, ...]]]:
    """Every loaded unit as (base, its little-endian words)."""
    return [
        (base, struct.unpack_from(f"<{len(data) // 4}I", data))
        for base, data in image.units
    ]


def font_files(image: Image) -> list[tuple[str, int, int]]:
    """The update's font table: (name, load address, size) per `.FDL` file.

    An entry is six words: name pointer, name length, load address, size and
    two zero words. Every `FONT_*.FDL` string must be named by exactly one entry.
    """
    names: dict[int, str] = {}
    for base, data in image.units:
        for match in FONT_NAME.finditer(data):
            names[base + match.start()] = match.group()[:-1].decode()
    require(bool(names), "no FONT_*.FDL file names")
    files = []
    for pointer, name in sorted(names.items()):
        entries = [
            address
            for address in image.find_all(struct.pack("<2I", pointer, len(name)), 4)
            if image.read(address + 16, 8) == bytes(8)
        ]
        require(len(entries) == 1, f"one font table entry names {name}")
        load, size = struct.unpack("<2I", image.read(entries[0] + 8, 8))
        files.append((name, load, size))
    return files


def font_library(image: Image, files: list[tuple[str, int, int]]) -> tuple[int, int]:
    """The section row that holds the one font loaded at a row's start."""
    rows = {row[1]: row[2] for row in image.rows if row[1]}
    held = [(name, load, size) for name, load, size in files if load in rows]
    require(len(held) == 1, "one font loads at the start of a section row")
    name, load, size = held[0]
    row_size = rows[load]
    require(
        size <= row_size < size + 4,
        f"{name} ({size:#x} bytes) fills its section row ({row_size:#x} bytes)",
    )
    return load, row_size


def bank_loads(image: Image, address: int) -> list[tuple[int, int]]:
    """Every NOR load table row `(offset, blocks, address)` that fills `address`."""
    loads = []
    for _, table in words(image):
        for index in range(2, len(table)):
            offset, blocks = table[index - 2], table[index - 1]
            if (
                table[index] == address
                and offset
                and offset % BLOCK == 0
                and 0 < blocks < 0x100
            ):
                loads.append((offset, blocks))
    return loads


def language_fonts(
    image: Image, files: list[tuple[str, int, int]], library: tuple[int, int]
) -> tuple[int, int]:
    """The language font bank: the shared load address and its largest load."""
    banks = {load for _, load, _ in files if load != library[0]}
    require(len(banks) == 1, "every language font loads at one address")
    address = banks.pop()
    loads = bank_loads(image, address)
    require(bool(loads), f"NOR load table rows fill {address:#x}")
    size = max(blocks for _, blocks in loads) * BLOCK
    for name, load, length in files:
        if load == address:
            require(length <= size, f"{name} fits the {size:#x}-byte bank")
    require(
        address + size <= library[0] or library[0] + library[1] <= address,
        "the language font bank and the font library do not overlap",
    )
    return address, size


def immediate(word: int) -> int:
    """The value of an A32 data-processing instruction's rotated 8-bit immediate."""
    rotation = (word >> 8 & 0xF) * 2
    value = word & 0xFF
    return (value >> rotation | value << (32 - rotation)) & 0xFFFFFFFF


def halves(word: int) -> int:
    """The 16-bit immediate of a MOVW or MOVT."""
    return (word >> 4 & 0xF000) | (word & 0xFFF)


def movw(register: int, value: int) -> int:
    return 0xE3000000 | (value >> 12) << 16 | register << 12 | value & 0xFFF


def movt(register: int, value: int) -> int:
    return 0xE3400000 | (value >> 12) << 16 | register << 12 | value & 0xFFF


def r0_constant(first: int, second: int) -> int | None:
    """r0 after `mov r0, #imm` or `movw r0, #imm`, then `movt r0, #high`."""
    if second & 0xFFF0F000 != 0xE3400000:
        return None
    if first & 0xFFFFF000 == 0xE3A00000:
        low = immediate(first)
    elif first & 0xFFF0F000 == 0xE3000000:
        low = halves(first)
    else:
        return None
    if low > 0xFFFF:
        return None
    return halves(second) << 16 | low


CONFIGURATION_UNLOCATED = (
    "The configuration mirror pointer is not stored from a constant in this "
    "update; the range stays unavailable"
)
# The initializer clears the mirror within this many bytes of storing its address.
CLEAR_WINDOW = 0x100


def configuration(image: Image, pointer: int) -> tuple[int, int] | None:
    """The configuration mirror: the constant stored in the pointer and its clear.

    None when no routine stores a constant there (X-T20 2.11 and X-T2 4.41
    compute the mirror address instead).
    """
    load = (movw(3, pointer & 0xFFFF), movt(3, pointer >> 16))
    stores: list[tuple[int, int]] = []
    clears: list[tuple[int, int]] = []
    for base, code in words(image):
        for index in range(len(code) - 6):
            if code[index : index + 2] != load:
                continue
            at = base + 4 * index
            rest = code[index + 2 : index + 6]
            address = r0_constant(rest[0], rest[1])
            if address is not None and rest[2] == 0xE5830000:  # str r0, [r3]
                stores.append((at, address))
            if (
                rest[0] == 0xE5930000  # ldr r0, [r3]
                and rest[1] == 0xE3A01000  # mov r1, #0
                and rest[2] & 0xFFFFF000 == 0xE3A02000  # mov r2, #SIZE
                and rest[3] >> 24 == 0xEB  # bl
            ):
                clears.append((at, immediate(rest[2])))
    if not stores:
        return None
    require(len(stores) == 1, f"one routine stores the mirror address at {pointer:#x}")
    stored_at, address = stores[0]
    following = [
        size for at, size in clears if stored_at < at <= stored_at + CLEAR_WINDOW
    ]
    require(bool(following), "the initializer clears the mirror after storing it")
    size = following[0]
    require(
        all(other <= size for _, other in clears),
        "every other clear of the mirror stays within the initializer's",
    )
    # Each row is (index, address, size, end, bss, ...): its image and its bss.
    top = max(
        max(row[1] + row[2], row[3] + row[4] if row[3] else 0) for row in image.rows
    )
    if image.bank:
        top = max(top, image.bank[0] + image.bank[1])
    require(address >= top, f"the mirror {address:#x} lies above every loaded image")
    return address, size


def record(image: Image, body: str, version: str) -> Record:
    identity = firmware_id(body, version)
    folder = ROOT / "catalog/firmware" / body / version
    firmware = json.loads((folder / "firmware.json").read_text())
    if firmware["id"] != identity or firmware["update"]["sha256"] != image.sha256:
        raise SystemExit(f"update does not match the {identity} firmware record")
    location = firmware["generated_facts"]["cfgdata_location"]
    require(location["kind"] == "pointer", "the configuration is reached by a pointer")
    body_record = json.loads((ROOT / "catalog/bodies" / body / "body.json").read_text())

    files = font_files(image)
    library = font_library(image, files)
    reservations = [
        ("font_library", library),
        ("language_fonts", language_fonts(image, files, library)),
    ]
    failures = list(HEAP_FAILURES)
    mirror = configuration(image, location["address"])
    if mirror is None:
        failures.append(("configuration", CONFIGURATION_UNLOCATED))
    else:
        reservations.append(("configuration", mirror))
    return {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{identity}-memory-reservations",
        "firmware_id": identity,
        "dram_size": body_record.get("dram_bytes"),
        "reservations": [
            {"name": name, "address": address, "size": size}
            for name, (address, size) in reservations
        ],
        "locator_failures": [
            {"locator": locator, "reason": reason} for locator, reason in failures
        ],
    }


def compare(generated: Ranges, checked_in: Ranges) -> list[str]:
    """Differences that make `generated` fail to reproduce `checked_in`."""
    problems = []
    if generated["dram_size"] != checked_in["dram_size"]:
        problems.append(
            f"dram_size {generated['dram_size']} != {checked_in['dram_size']}"
        )
    ours = {entry["name"]: entry for entry in generated["reservations"]}
    for entry in checked_in["reservations"]:
        if ours.get(entry["name"]) != entry:
            problems.append(f"{entry['name']}: {ours.get(entry['name'])} != {entry}")
    return problems


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--compare", action="store_true")
    arguments = parser.parse_args()
    generated = record(Image(arguments.update), arguments.body, arguments.version)
    path = (
        ROOT
        / "catalog/firmware"
        / arguments.body
        / arguments.version
        / "memory-reservations.generated.json"
    )
    text = json.dumps(generated, indent=2) + "\n"
    shown = path.relative_to(ROOT)
    if arguments.compare:
        checked_in = json.loads(path.read_text())
        problems = compare(generated, checked_in)
        if problems:
            sys.exit(f"{shown} not reproduced:\n" + "\n".join(problems))
        located = {entry["name"] for entry in checked_in["reservations"]}
        for entry in generated["reservations"]:
            if entry["name"] not in located:
                print(f"adds {entry['name']} {entry['address']:#x}+{entry['size']:#x}")
        print(f"{shown}: every located range and dram_size reproduced")
        return
    if arguments.check:
        if not path.exists() or path.read_text() != text:
            sys.exit(f"{shown} differs from a fresh generation")
        print(f"{shown} matches")
        return
    path.write_text(text)
    print(f"wrote {shown}")


if __name__ == "__main__":
    main()
