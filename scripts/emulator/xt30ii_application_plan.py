"""Build a loader-start application plan for the X-T30 II 2.04 emulator run.

Usage: python3 scripts/emulator/xt30ii_application_plan.py FWUP0029.DAT OUTDIR

Writes, from the official update file:

- ``flash.bin``: the update bytes from offset 628, XOR 0xff;
- ``loader.bin``: the 256 KiB RAM loader at flash offset 0x20000, linked at
  address 0 with its entry at 0x100;
- ``stub.bin`` and ``plan.json``.

The loader itself decodes the application images into RAM, fills its
boot-information block and enters the kernel, so the plan declares neither an
image list nor a boot-information block.

Cores 1 to 3 must not start at the same instant as core 0. Core 0 marks all four
ready flags at 0xaeac as not ready when it starts. If another core has already
reported ready, its report is lost and the loader waits for ever. So cores 1 to 3
first run a short delay loop at 0x20000000 (``stub.bin``) and then jump to the
loader entry. The delay length is an assumption, not measured.

Then: ``fujimod-emulator boot --camera '{"body": "xt30ii", "firmware": "2.04",
"firmware_files": {"update": "FWUP0029.DAT"}, "application_plan":
"OUTDIR/plan.json"}' --seconds 6 --output OUTDIR``.
"""

import hashlib
import json
import struct
import sys
from pathlib import Path

UPDATE_SHA256 = "723220a2c3781fa10585b1ed173a4df89aefe6208880f96fca97527bf398862c"
FLASH_OFFSET = 628
LOADER_FLASH_OFFSET = 0x20000
LOADER_BYTES = 256 * 1024
LOADER_ENTRY = 0x100
STUB_ADDRESS = 0x20000000
STUB_DELAY = 20_000
CORES = 4
SVC_MODE_IRQ_FIQ_MASKED = 0xD3

# ldr r0, [pc, #8]; subs r0, r0, #1; bne -4; ldr pc, [pc]; .word delay; .word entry
STUB_WORDS = (0xE59F0008, 0xE2500001, 0x1AFFFFFD, 0xE59FF000, STUB_DELAY, LOADER_ENTRY)


def build(update: bytes, out: Path) -> None:
    if hashlib.sha256(update).hexdigest() != UPDATE_SHA256:
        raise SystemExit("not the X-T30 II 2.04 FWUP0029.DAT")
    flash = bytes(byte ^ 0xFF for byte in update[FLASH_OFFSET:])
    loader = flash[LOADER_FLASH_OFFSET : LOADER_FLASH_OFFSET + LOADER_BYTES]
    stub = struct.pack("<6I", *STUB_WORDS)
    out.mkdir(parents=True, exist_ok=True)
    (out / "flash.bin").write_bytes(flash)
    (out / "loader.bin").write_bytes(loader)
    (out / "stub.bin").write_bytes(stub)
    first = [["Pc", LOADER_ENTRY], ["Pstate", SVC_MODE_IRQ_FIQ_MASKED]]
    delayed = [["Pc", STUB_ADDRESS], ["Pstate", SVC_MODE_IRQ_FIQ_MASKED]]
    plan = {
        "configuration_id": "xt30ii-204",
        "flash": "flash.bin",
        "images": [
            {
                "address": 0,
                "file": "loader.bin",
                "sha256": hashlib.sha256(loader).hexdigest(),
            },
            {
                "address": STUB_ADDRESS,
                "file": "stub.bin",
                "sha256": hashlib.sha256(stub).hexdigest(),
            },
        ],
        "board": {
            "kind": "xp4",
            "registers": [first, *[delayed] * (CORES - 1)],
            "labels": [],
        },
    }
    (out / "plan.json").write_text(json.dumps(plan, indent=1) + "\n")


def main(argv: list[str]) -> None:
    if len(argv) != 3:
        raise SystemExit(__doc__)
    build(Path(argv[1]).read_bytes(), Path(argv[2]))


if __name__ == "__main__":
    main(sys.argv)
