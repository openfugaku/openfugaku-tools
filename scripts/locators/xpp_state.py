"""Write the state-dump regions of an X-Processor Pro firmware from camera reads.

    python3 scripts/locators/xpp_state.py BODY VERSION UPDATE.DAT [--check]

A state record lists the CPU-visible regions a state dump reads, in order;
only established readable extents belong in it (crates/catalog/README.md). A
state dump reads every region outside the bulk window with memory reads,
the same reads the service capture makes. On a physical X-Pro2 5.11 such a
read at 0xfe6000, inside bss-5, never completed and left the camera
unresponsive until its battery was removed, so a region covering all of
DRAM is not readable on that body.

The regions are the memory the update itself lays out, as
scripts/locators/xpp_service_capture.py locates it from the update and the
anchors in crates/workflows/facts/<firmware>/service-capture.inputs.json (the
configuration mirror and the zero-filled data of every loaded image), kept
only where a camera read them: service-capture-reads.json beside those inputs
is the hand-authored record of which extents a camera read completely and
where a partial read stopped. Every region is runtime RAM, so none is
constant. Loaded images and the overlay bank hold what the update holds and
were not read on a camera; they are left out.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware).
With --check the record is compared with the checked-in file instead of
written. A firmware without camera reads (X-T20 2.11 and the other X-Processor
Pro records keep the single DRAM region the maintainers' pipeline publishes)
has nothing to generate.
"""

import argparse
import json
import sys
from pathlib import Path
from typing import TypedDict, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_image import ROOT, firmware_id
from xpp_service_capture import build

SCHEMA = "https://fujimod.com/schemas/state.generated.schema.json"


class Extent(TypedDict):
    name: str
    address: int
    size: int
    static_bytes: int
    group: str


class Partial(TypedDict):
    name: str
    end: int


class Reads(TypedDict):
    firmware_id: str
    complete: list[str]
    partial: list[Partial]
    basis: str


class Region(TypedDict):
    name: str
    address: int
    size: int
    constant: bool


def regions(ranges: list[Extent], reads: Reads) -> list[Region]:
    """The laid-out extents a camera read, in layout order, cut where a read stopped."""
    complete = set(reads["complete"])
    partial = {item["name"]: item["end"] for item in reads["partial"]}
    unknown = sorted((complete | set(partial)) - {item["name"] for item in ranges})
    if unknown:
        raise SystemExit(f"camera reads name no laid-out range: {unknown}")
    result: list[Region] = []
    for item in ranges:
        name, address, size = item["name"], item["address"], item["size"]
        if name in partial:
            end = partial[name]
            if not address < end <= address + size:
                raise SystemExit(f"{name}: partial read end {end:#x} is outside it")
            size = end - address
        elif name not in complete:
            continue
        result.append(Region(name=name, address=address, size=size, constant=False))
    return result


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    firmware = firmware_id(arguments.body, arguments.version)
    facts = ROOT / "crates/workflows/facts" / firmware
    reads_path = facts / "service-capture-reads.json"
    if not reads_path.exists():
        raise SystemExit(
            f"{firmware}: no camera reads at {reads_path.relative_to(ROOT)}"
        )
    reads = cast(Reads, json.loads(reads_path.read_text()))
    if reads["firmware_id"] != firmware:
        raise SystemExit(f"{reads_path.relative_to(ROOT)} is not {firmware}'s")
    folder = ROOT / "catalog/firmware" / arguments.body / arguments.version
    record = json.loads((folder / "firmware.json").read_text())
    inputs = json.loads((facts / "service-capture.inputs.json").read_text())
    documents = build(inputs, arguments.update)
    layout = documents["service-capture-ranges.generated.json"]
    if (
        record["id"] != firmware
        or record["update"]["sha256"] != layout["firmware_sha256"]
    ):
        raise SystemExit(f"update does not match the {firmware} firmware record")
    ranges = cast(list[Extent], layout["ranges"])
    state = {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{firmware}-state",
        "firmware_id": firmware,
        "regions": regions(ranges, reads),
    }
    text = json.dumps(state, indent=2) + "\n"
    path = folder / "state.generated.json"
    if arguments.check:
        if path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
