"""Write the X-Processor Pro service-capture facts of one firmware.

    python3 scripts/locators/xpp_service_capture.py INPUTS.json UPDATE.DAT OUTPUT_DIRECTORY [--check]

`INPUTS.json` is the hand-authored record (crates/workflows/facts/<body>-<version>/
service-capture.inputs.json): the device identity and service entry the camera
reports, the one configuration byte that opens memory reads, and the anchors whose
instructions this script verifies in the update before it hashes them.

It writes two whole generated files:

- service-capture.generated.json, a `fujimod_workflows::service_capture::Facts`
  document (slow reader; the only camera write is the RAM-only read gate), and
- service-capture-ranges.generated.json, the memory extents the update itself lays
  out, for `service_capture_run`: where the loaded images, their zero-filled data
  (bss) and the configuration mirror sit. Every extent is memory the firmware owns
  at boot, so a read never leaves mapped RAM. The `static_bytes` of an extent are
  the bytes the update loads there, which a live read can be compared with.

The anchors are located by their instructions, not trusted: the configuration
reader loads the mirror pointer from the anchor word and the CMD dispatcher
refuses while configuration byte 0xF7 is zero and dispatches through the two slots.
With --check the output is compared with the checked-in files.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
"""

import argparse
import hashlib
import json
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from xpp_image import Image


def immediate(word: int) -> int:
    """The value of an A32 data-processing instruction's rotated 8-bit immediate."""
    rotation = (word >> 8 & 0xF) * 2
    value = word & 0xFF
    return (
        (value >> rotation | value << (32 - rotation)) & 0xFFFFFFFF
        if rotation
        else value
    )


def halves(word: int) -> int:
    """The 16-bit immediate of a MOVW or MOVT."""
    return (word >> 4 & 0xF000) | (word & 0xFFF)


def movw(register: int, value: int) -> int:
    return 0xE3000000 | (value >> 12) << 16 | register << 12 | value & 0xFFF


def movt(register: int, value: int) -> int:
    return 0xE3400000 | (value >> 12) << 16 | register << 12 | value & 0xFFF


def bl(at: int, target: int) -> int:
    return 0xEB000000 | ((target - (at + 8)) >> 2) & 0xFFFFFF


def require(condition: bool, what: str) -> None:
    if not condition:
        raise SystemExit(f"anchor not located by its instructions: {what}")


def verify_anchors(image: Image, anchors: dict[str, Any]) -> None:
    reader = anchors["configuration_reader"]["address"]
    getbyte = reader + 0x84
    pointer = anchors["configuration_pointer_word"]
    word = image.word
    require(
        word(getbyte + 8) == movw(3, pointer & 0xFFFF)
        and word(getbyte + 12) == movt(3, pointer >> 16)
        and word(getbyte + 16) == 0xE5934000
        and word(getbyte + 20) == bl(getbyte + 20, reader)
        and word(getbyte + 24) == 0xE7D40000,
        "the configuration reader loads the mirror pointer from the anchor word",
    )
    dispatcher = anchors["cmd_dispatcher"]["address"]
    require(
        word(dispatcher + 0x38) == 0xE3A000F7
        and word(dispatcher + 0x3C) == bl(dispatcher + 0x3C, getbyte)
        and word(dispatcher + 0x40) == 0xE3500000
        and word(dispatcher + 0x44) == 0x03A00004,
        "the CMD dispatcher refuses while configuration byte 0xF7 is zero",
    )
    for offset, slot in (
        (0xC4, anchors["cmd_slot"]),
        (0xEC, anchors["cmd_sibling_slot"]),
    ):
        require(
            word(dispatcher + offset) == movw(3, slot & 0xFFFF)
            and word(dispatcher + offset + 4) == movt(3, slot >> 16),
            f"the CMD dispatcher loads its call target from {slot:#x}",
        )
    marker = anchors["flash_driver_marker"]
    require(image.mapped(marker) is False, "the flash driver marker is runtime state")


def mirror_extent(image: Image, anchors: dict[str, Any]) -> tuple[int, int]:
    """The configuration mirror's address and size, from the routine that allocates it.

    The routine stores the mirror's address in the pointer word, then clears the whole
    mirror: `ldr r0,[pointer]`, `mov r1,#0`, `mov r2,#SIZE`, call.
    The `mov r1,#0xd0000` earlier in the routine is an argument to another call, not the size.
    """
    start = anchors["configuration_mirror_initializer"]
    pointer = anchors["configuration_pointer_word"]
    word = image.word
    require(
        word(start + 0x0C) == movw(3, pointer & 0xFFFF)
        and word(start + 0x10) == movt(3, pointer >> 16)
        and word(start + 0x18) >> 16 == 0xE340
        and word(start + 0x1C) == 0xE5830000
        and word(start + 0x14) & 0xFFFFF000 == 0xE3A00000,
        f"the routine that stores the configuration mirror at {pointer:#x}",
    )
    low = immediate(word(start + 0x14))
    address = halves(word(start + 0x18)) << 16 | low
    clear = start + 0x80  # reload the pointer, then clear the mirror
    require(
        word(clear) == movw(3, pointer & 0xFFFF)
        and word(clear + 4) == movt(3, pointer >> 16)
        and word(clear + 8) == 0xE5930000  # ldr r0, [r3]
        and word(clear + 12) == 0xE3A01000  # mov r1, #0
        and word(clear + 16) & 0xFFFFF000 == 0xE3A02000,  # mov r2, #SIZE
        "the call that clears the configuration mirror",
    )
    return address, immediate(word(clear + 16))


def extents(image: Image) -> list[dict[str, object]]:
    """Loaded images, bss and the mirror, as named memory extents."""
    result: list[dict[str, object]] = []
    for index, address, size, end, bss, _, _, _, _ in image.rows:
        if address == 0:
            continue  # the overlay bank's source row, laid out below
        loaded = len(dict(image.units)[address])
        result.append({
            "name": f"image-{index}",
            "address": address,
            "size": size,
            "static_bytes": loaded,
            "group": "image",
        })
        if bss:
            result.append({
                "name": f"bss-{index}",
                "address": end,
                "size": bss,
                "static_bytes": 0,
                "group": "runtime",
            })
    if image.bank:
        base, size = image.bank
        result.append({
            "name": "overlay-bank",
            "address": base,
            "size": size,
            "static_bytes": size,
            "group": "image",
        })
    return result


def build(inputs: dict[str, Any], update: Path) -> dict[str, dict[str, object]]:
    image = Image(update)
    anchors = inputs["anchors"]
    verify_anchors(image, anchors)
    checks = [
        {
            "region": {
                "address": anchors[name]["address"],
                "size": anchors[name]["size"],
            },
            # The facts schema carries a digest as its 32 bytes.
            "sha256": list(
                hashlib.sha256(
                    image.read(anchors[name]["address"], anchors[name]["size"])
                ).digest()
            ),
        }
        for name in ("configuration_reader", "cmd_dispatcher")
    ]
    mirror, mirror_bytes = mirror_extent(image, anchors)
    ranges = extents(image)
    ranges.insert(
        0,
        {
            "name": "configuration-mirror",
            "address": mirror,
            "size": mirror_bytes,
            "static_bytes": 0,
            "group": "runtime",
        },
    )
    facts = {
        "format_version": 1,
        "firmware_id": inputs["firmware_id"],
        "firmware_sha256": image.sha256,
        "normal_usb": None,
        "service_usb": inputs["service_usb"],
        "product": inputs["product"],
        "internal_version": inputs["internal_version"],
        "entry": inputs["entry"],
        "read_gate": inputs["read_gate"],
        "slow_read_bytes": inputs["slow_read_bytes"],
        "read_mode": "slow",
        "ram": {"address": mirror, "size": mirror_bytes},
        "bulk": None,
        "code_checks": checks,
    }
    return {
        "service-capture.generated.json": facts,
        "service-capture-ranges.generated.json": {
            "firmware_id": inputs["firmware_id"],
            "firmware_sha256": image.sha256,
            "ranges": ranges,
        },
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("inputs", type=Path)
    parser.add_argument("update", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    documents = build(json.loads(args.inputs.read_text()), args.update)
    failed = False
    for name, document in documents.items():
        text = json.dumps(document, indent=2) + "\n"
        path = args.output / name
        if args.check:
            if not path.exists() or path.read_text() != text:
                print(f"{path} differs from a fresh generation", file=sys.stderr)
                failed = True
        else:
            path.write_text(text)
            print(f"wrote {path}")
    if failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
