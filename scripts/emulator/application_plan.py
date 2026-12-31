"""Build a loader-start application plan from an official update file.

Usage: python3 scripts/emulator/application_plan.py FIRMWARE_ID UPDATE OUTDIR

FIRMWARE_ID is the catalog identity (``gfx50r-311``, ``xt30ii-204``) of an
X-Processor 4 or X-Processor Pro firmware whose record declares a loader start.
The catalog gives the SHA-256 of its update and the cores of its processor. The
update gives the rest: where the flash contents start, and the RAM loader with
its entry. Writes:

- ``flash.bin``: the update after its header, XOR 0xff (the emulator reads flash
  past the end as erased);
- ``loader.bin``: the 256 KiB RAM loader at flash offset 0x20000, linked at
  address 0;
- ``stub.bin`` and ``plan.json``.

The loader itself decodes the application images into RAM, fills its
boot-information block and enters the kernel, so the plan declares neither an
image list nor a boot-information block.

The other cores must not start at the same instant as core 0, which first resets
what they report to it:

- GFX 50R 3.11: core 0 clears the loader's BSS (0xf1a0..0x1ba80), which holds the
  boot handoff that core 1 fills in, including the power-on cause at +0x140. If
  the cause is lost, the firmware powers itself off at its boot-reason check.
- X-T30 II 2.04: core 0 marks all four ready flags at 0xaeac as not ready. If
  another core has already reported ready, the loader waits for ever.

So the other cores first run a short delay loop (``stub.bin``) and then jump to
the loader entry. The delay length is an assumption, not measured.

Then: ``fujimod-emulator boot --camera '{"body": "xt30ii", "firmware": "2.04",
"firmware_files": {"update": "FWUP0029.DAT"}, "application_plan":
"OUTDIR/plan.json"}' --seconds 6 --output OUTDIR``.
"""

import hashlib
import json
import re
import struct
import sys
from pathlib import Path
from typing import Any

CATALOG = Path(__file__).resolve().parents[2] / "catalog"
PROCESSORS = ("xp4", "xpp")
INVERTED = bytes(range(0xFF, -1, -1))
# The first four flash words as the update stores them. X-Processor Pro and
# X-Processor 4 have the last two in opposite order.
FLASH_START = re.compile(rb"\x00{4}\xff{4}(?:\xaa{4}\x55{4}|\x55{4}\xaa{4})")
HEADER_LIMIT = 0x400
LOADER_FLASH_OFFSET = 0x20000
LOADER_BYTES = 256 * 1024
# The loader starts with eight ldr pc, [pc, #24]; the word after them is its entry.
LOADER_VECTORS = struct.pack("<I", 0xE59FF018) * 8
# The last 4 KiB of 512 MiB: no X-Processor 4 or X-Processor Pro body record
# declares less DRAM, and the images in every application startup record end below
# 0x4400000.
STUB_ADDRESS = 0x1FFFF000
STUB_DELAY = 2_000_000
SVC_MODE_IRQ_FIQ_MASKED = 0xD3


def catalog_start(firmware_id: str) -> tuple[str, str, int]:
    """The update's SHA-256, the processor and its core count."""
    for path in CATALOG.glob("firmware/*/*/firmware.json"):
        firmware = json.loads(path.read_bytes())
        if firmware["id"] == firmware_id:
            break
    else:
        raise SystemExit(f"the catalog has no firmware {firmware_id}")
    body = json.loads(
        (CATALOG / f"bodies/{firmware['body_id']}/body.json").read_bytes()
    )
    processor = str(body["soc_id"])
    if processor not in PROCESSORS or firmware.get("start") != {"kind": "loader"}:
        raise SystemExit(
            f"{firmware_id} has no loader start on an X-Processor 4 or X-Processor Pro"
        )
    soc = json.loads((CATALOG / f"soc/{processor}/soc.json").read_bytes())
    return str(firmware["update"]["sha256"]), processor, len(soc["processors"])


def flash_and_loader(update: bytes) -> tuple[bytes, bytes, int]:
    """The flash contents, the RAM loader in them and the loader's entry."""
    start = FLASH_START.search(update, 0, HEADER_LIMIT)
    if start is None:
        raise SystemExit("the update has no known flash start in its first 1 KiB")
    flash = update[start.start() :].translate(INVERTED)
    loader = flash[LOADER_FLASH_OFFSET : LOADER_FLASH_OFFSET + LOADER_BYTES]
    if len(loader) != LOADER_BYTES or not loader.startswith(LOADER_VECTORS):
        raise SystemExit(f"the update has no loader at flash {LOADER_FLASH_OFFSET:#x}")
    entry = int.from_bytes(loader[len(LOADER_VECTORS) :][:4], "little")
    return flash, loader, entry


def build(firmware_id: str, update: bytes, out: Path) -> None:
    sha256, processor, cores = catalog_start(firmware_id)
    if hashlib.sha256(update).hexdigest() != sha256:
        raise SystemExit(f"not the {firmware_id} update: its SHA-256 is not {sha256}")
    flash, loader, entry = flash_and_loader(update)
    # ldr r0, [pc, #8]; subs r0, r0, #1; bne -4; ldr pc, [pc]; .word delay; .word entry
    stub = struct.pack(
        "<6I", 0xE59F0008, 0xE2500001, 0x1AFFFFFD, 0xE59FF000, STUB_DELAY, entry
    )
    out.mkdir(parents=True, exist_ok=True)
    (out / "flash.bin").write_bytes(flash)
    images: list[dict[str, Any]] = []
    for address, file, data in (
        (0, "loader.bin", loader),
        (STUB_ADDRESS, "stub.bin", stub),
    ):
        (out / file).write_bytes(data)
        images.append({
            "address": address,
            "file": file,
            "sha256": hashlib.sha256(data).hexdigest(),
        })
    plan = {
        "configuration_id": firmware_id,
        "flash": "flash.bin",
        "images": images,
        "board": {
            "kind": processor,
            "registers": [
                [["Pc", pc], ["Pstate", SVC_MODE_IRQ_FIQ_MASKED]]
                for pc in (entry, *[STUB_ADDRESS] * (cores - 1))
            ],
        },
    }
    (out / "plan.json").write_text(json.dumps(plan, indent=1) + "\n")


def main(argv: list[str]) -> None:
    if len(argv) != 4:
        raise SystemExit(__doc__)
    _, firmware_id, update, out = argv
    try:
        build(firmware_id, Path(update).read_bytes(), Path(out))
    except OSError as error:
        raise SystemExit(f"{error.filename}: {error.strerror}") from None


if __name__ == "__main__":
    main(sys.argv)
