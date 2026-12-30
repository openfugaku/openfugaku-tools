"""Write an X-Processor Pro application-startup record from an official update.

    python3 scripts/locators/xpp_application_startup.py BODY FIRMWARE UPDATE.DAT [--check]

The stage-2 loader of every X-Processor Pro update reads one section table
from NOR 0x120000 (it is also copied to RAM 0x950000): a header of 16 words
whose first word points at the 9-word section rows (RAM 0x950040) and whose
second points at the overlay table (RAM 0x9501c8). Each row is

    index, address, size, end, bss, nor_offset, nor_span, flags, compressed

numbered from 0, and the list ends with index 0xff. A compressed row's NOR bytes are a
method-4 stream; the others are stored as they are loaded. The overlay table
gives the base and size of the bank the kernel maps at run time; its bytes
are the row whose address is 0.

The kernel is row 0. Its inner header gives the kernel entry (PC), and the
entry word of row 5's inner header is the pointer stage 2 hands the kernel in
R0 (stage-2 code at 0x170..0x17c loads both and jumps). R1 is the loader
handoff block, which the start takes from the body's declared
`hardware.reset_inputs.loader_handoff`, as stage 2 is not run.

With --check the record is compared with the checked-in file instead of
written. Running it on X-T20 2.11 and X-T2 4.41 reproduces their checked-in
records byte for byte.
"""

import argparse
import hashlib
import json
import struct
import subprocess
import sys
from pathlib import Path
from typing import Any, cast

ROOT = Path(__file__).resolve().parents[2]
NOR_OFFSET = 0x25C
TABLE = 0x120000
TABLE_RAM = 0x950000
TABLE_PAGE = 0x400
ROW_WORDS = 9
END_ROW = 0xFF
KERNEL_ROW = 0
R0_ROW = 5
INNER_MARK = 0xAAAAFFFF
PSTATE_SVC_IRQ_FIQ_MASKED = 0xD3
SCHEMA = "https://fujimod.com/schemas/application-startup.generated.schema.json"


def words(data: bytes, offset: int, count: int) -> tuple[int, ...]:
    return cast(tuple[int, ...], struct.unpack_from(f"<{count}I", data, offset))


def inner_header(data: bytes) -> tuple[int, int, int]:
    """Base, initialized size and entry of a 32-bit inner header."""
    head = words(data, 0, 8)
    if head[0] != 0 or head[7] != INNER_MARK:
        raise SystemExit("image does not start with a 32-bit inner header")
    return head[1], head[2], head[3]


def decompress(tool: Path, stream: bytes) -> bytes:
    result = subprocess.run([tool], input=stream, capture_output=True, check=False)
    if result.returncode != 0:
        raise SystemExit(f"method-4 stream refused: {result.stderr.decode().strip()}")
    return result.stdout


def table_ram(nor: bytes, address: int) -> int:
    if not TABLE_RAM <= address < TABLE_RAM + TABLE_PAGE:
        raise SystemExit(f"table pointer {address:#x} is outside the table page")
    return TABLE + address - TABLE_RAM


def rows(nor: bytes) -> list[tuple[int, ...]]:
    found = []
    offset = table_ram(nor, words(nor, TABLE, 1)[0])
    while True:
        row = words(nor, offset, ROW_WORDS)
        if row[0] == END_ROW:
            return found
        if row[0] != len(found):
            raise SystemExit(f"section row {len(found)} is numbered {row[0]}")
        found.append(row[1:])
        offset += ROW_WORDS * 4


def overlay(nor: bytes) -> tuple[int, int]:
    pointer = words(nor, TABLE + 4, 1)[0]
    # The overlay table starts with a pointer to its 6-word entries, then the
    # base and size of the whole bank.
    header = table_ram(nor, pointer)
    return cast(tuple[int, int], words(nor, header + 4, 2))


def image(
    dat: bytes, nor_offset: int, address: int, data: bytes, encoding: str
) -> dict[str, object]:
    return {
        "address": address,
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
        "dat_offset": NOR_OFFSET + nor_offset,
        "encoding": encoding,
    }


def handoff_block(handoff: dict[str, Any]) -> bytes:
    """The declared handoff block: fill bytes with the named words over them."""
    block = bytearray([handoff["fill"]] * handoff["size"])
    for word in handoff["words"]:
        struct.pack_into("<I", block, word["offset"], word["value"])
    return bytes(block)


def startup(
    body: dict[str, Any], firmware: dict[str, Any], dat: bytes, tool: Path
) -> dict[str, object]:
    if hashlib.sha256(dat).hexdigest() != firmware["update"]["sha256"]:
        raise SystemExit("update does not match the firmware record")
    nor = bytes(byte ^ 0xFF for byte in dat[NOR_OFFSET:])
    table = rows(nor)
    images: list[dict[str, object]] = []
    decoded: dict[int, bytes] = {}

    def raw(row: tuple[int, ...]) -> None:
        address, size, nor_offset = row[0], row[1], row[4]
        images.append(
            image(dat, nor_offset, address, nor[nor_offset : nor_offset + size], "raw")
        )

    kernel = table[KERNEL_ROW]
    raw(kernel)
    for index, row in enumerate(table):
        if row[7] == 1:
            data = decompress(tool, nor[row[4] : row[4] + row[5]])
            base, _, _ = inner_header(data)
            if base != row[0]:
                raise SystemExit(
                    f"row {index} loads at {row[0]:#x}, its stream at {base:#x}"
                )
            decoded[index] = data
            images.append(image(dat, row[4], row[0], data, "method4"))
    images.append(image(dat, TABLE, TABLE_RAM, nor[TABLE : TABLE + TABLE_PAGE], "raw"))
    for row in table[KERNEL_ROW + 1 :]:
        if row[7] == 0 and row[0] != 0 and row[3] != 0:
            raw(row)
    for row in table[KERNEL_ROW + 1 :]:
        if row[7] == 0 and row[0] != 0 and row[3] == 0:
            raw(row)
    # The bank's row has no load address; a last row with no size (NOR 0x1110000
    # on these bodies) is not loaded.
    banks = [row for row in table if row[0] == 0 and row[1] != 0]
    if len(banks) != 1:
        raise SystemExit(f"{len(banks)} overlay rows; expected one")
    base, size = overlay(nor)
    images.append(
        image(dat, banks[0][4], base, nor[banks[0][4] : banks[0][4] + size], "raw")
    )

    _, _, entry = inner_header(nor[kernel[4] :])
    _, _, argument = inner_header(decoded[R0_ROW])
    handoff = body["hardware"]["reset_inputs"]["loader_handoff"]
    assets = sorted({
        buffer["asset"]
        for value in body["hardware"]["reset_inputs"].values()
        if isinstance(value, dict)
        for buffer in value.get("buffers", [])
        if "asset" in buffer
    })
    firmware_id = firmware["id"]
    return {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{firmware_id}-application-startup",
        "firmware_id": firmware_id,
        "firmware_sha256": firmware["update"]["sha256"],
        "kind": "xpp",
        "cores": 2,
        "registers": [
            ["Pc", entry],
            ["Pstate", PSTATE_SVC_IRQ_FIQ_MASKED],
            [{"Arm32": {"R": 0}}, argument],
            [{"Arm32": {"R": 1}}, handoff["address"]],
        ],
        "images": images,
        "loader_handoff": {
            "address": handoff["address"],
            "size": handoff["size"],
            "fill": handoff["fill"],
            "words": [
                {"offset": word["offset"], "value": word["value"]}
                for word in handoff["words"]
            ],
            "sha256": hashlib.sha256(handoff_block(handoff)).hexdigest(),
        },
        "flash": {
            "dat_offset": NOR_OFFSET,
            "size": len(nor),
            "sha256": hashlib.sha256(nor).hexdigest(),
        },
        "assets": assets,
    }


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument("--check", action="store_true")
    parser.add_argument(
        "--decompress",
        type=Path,
        default=ROOT / "target/release/fujimod-decompress",
        help="fujimod-decompress binary (cargo build --release -p fujimod-firmware)",
    )
    arguments = parser.parse_args()
    body = json.loads(
        (ROOT / "catalog/bodies" / arguments.body / "body.json").read_text()
    )
    folder = ROOT / "catalog/firmware" / arguments.body / arguments.version
    firmware = json.loads((folder / "firmware.json").read_text())
    record = startup(
        body, firmware, arguments.update.read_bytes(), arguments.decompress
    )
    text = json.dumps(record, indent=2) + "\n"
    target = folder / "application-startup.generated.json"
    if arguments.check:
        if target.read_text() != text:
            sys.exit(f"{target.relative_to(ROOT)} differs from a fresh generation")
        print(f"{target.relative_to(ROOT)} matches")
        return
    target.write_text(text)
    print(f"wrote {target.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
