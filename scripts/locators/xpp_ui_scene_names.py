"""Write an X-Processor Pro ui-scene-names record from an official update.

    python3 scripts/locators/xpp_ui_scene_names.py BODY FIRMWARE UPDATE.DAT [--check]

The stock firmware names its UI scenes with one leaf routine: given a scene
ID in r0 it compares the ID with every known scene (`cmp r0, #id` or
`movw rN, #id; cmp r0, rN`) and returns the address of the scene's
`UILIB_SUB_SCR_...` (or `UILIB_SUB_REC_...`) string, built with MOVW/MOVT,
or 0 for an unknown ID. The locator finds the routine from the code that
builds the address of the `UILIB_SUB_SCR_MAX` string, collects every ID the
routine compares, and runs the routine (scripts/locators/xpp_arm.py) for
each of them and for 0. Every non-zero answer is a name.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
With --check the record is compared with the checked-in file instead of
written. It reproduces the checked-in records of X-T20 2.11, X-T2 4.41,
GFX 50R 3.11 and GFX 50S 4.52 byte for byte. X-Pro2 5.11 has no
UILIB_SUB_SCR_ strings at all, so it has no such routine and no record.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import Cpu, function_start, movw_movt_sites
from xpp_image import ROOT, Image, firmware_id

SCHEMA = "https://fujimod.com/schemas/ui-scene-names.generated.schema.json"
ANCHOR = "UILIB_SUB_SCR_MAX"
RETURN = 0xE12FFF1E


def routine(image: Image) -> int:
    anchors = image.strings(ANCHOR)
    if len(anchors) != 1:
        raise SystemExit(
            f"{len(anchors)} {ANCHOR} strings; the firmware has no single scene-name routine"
        )
    starts = {
        function_start(image, site) for site in movw_movt_sites(image, anchors[0])
    }
    if len(starts) != 1:
        raise SystemExit(f"{len(starts)} routines build {ANCHOR}; expected one")
    return starts.pop()


def compared_ids(image: Image, start: int) -> set[int]:
    """Every scene ID the routine compares r0 with, up to its return."""
    ids: set[int] = set()
    loaded: dict[int, int] = {}
    address = start
    while True:
        word = image.word(address)
        if word == RETURN:
            return ids
        if word & 0x0FF00000 == 0x03000000:  # movw rd, #imm16
            loaded[(word >> 12) & 0xF] = ((word >> 4) & 0xF000) | (word & 0xFFF)
        elif word & 0x0FFF0000 == 0x03500000:  # cmp r0, #imm
            rotate = 2 * ((word >> 8) & 0xF)
            value = word & 0xFF
            ids.add(((value >> rotate) | (value << (32 - rotate))) & 0xFFFFFFFF)
        elif word & 0x0FFFFFF0 == 0x01500000 and (word & 0xF) in loaded:  # cmp r0, rm
            ids.add(loaded[word & 0xF])
        address += 4


def names(image: Image) -> dict[str, int]:
    start = routine(image)
    cpu = Cpu(image)
    found: dict[str, int] = {}
    for scene in sorted(compared_ids(image, start) | {0}):
        pointer = cpu.call(start, scene)
        if pointer == 0:
            continue
        name = image.cstring(pointer)
        if name is None:
            raise SystemExit(f"scene {scene} names no string ({pointer:#x})")
        if name in found:
            raise SystemExit(f"{name} is returned for scenes {found[name]} and {scene}")
        found[name] = scene
    return dict(sorted(found.items()))


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    image = Image(arguments.update)
    identity = firmware_id(arguments.body, arguments.version)
    folder = ROOT / "catalog/firmware" / arguments.body / arguments.version
    record_path = folder / "firmware.json"
    if record_path.exists():
        firmware = json.loads(record_path.read_text())
        if firmware["id"] != identity or firmware["update"]["sha256"] != image.sha256:
            raise SystemExit("update does not match the firmware record")
    record = {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{identity}-ui-scene-names",
        "firmware_id": identity,
        "firmware_sha256": image.sha256,
        "ui_scene_names": names(image),
    }
    text = json.dumps(record, indent=2) + "\n"
    target = folder / "ui-scene-names.generated.json"
    if arguments.check:
        if target.read_text() != text:
            sys.exit(f"{target.relative_to(ROOT)} differs from a fresh generation")
        print(f"{target.relative_to(ROOT)} matches")
        return
    target.write_text(text)
    print(f"wrote {target.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
