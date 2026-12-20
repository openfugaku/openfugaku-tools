"""Build a cross-firmware corpus index from catalog-verified update files.

Usage:
    uv run --with capstone --locked python scripts/corpus/build_family_index.py \
        [--library DIR] [--rename FROM=TO] [--update FIRMWARE=PATH] \
        [--out PATH] FIRMWARE_ID...

Each FIRMWARE_ID names a recipe in catalog/recovery/recipes.generated.json.
Updates resolve first from --update FIRMWARE=PATH overrides, then from the
library (a `fujimod-emulator firmware fetch` directory holding
firmware/<model>/<version>/firmware.json source records); FUJIMOD_FIRMWARE_LIBRARY
or `firmware` names the default library. Every file is checked against the
recipe's SHA-256 before a byte is decoded.

Sections decode per the recipe regions. A32 function boundaries come from a
word sweep: BL/BLX targets inside the image plus `STMDB sp!, {…lr}` prologue
sites; only sections whose BL targets stay at least half in-image are indexed
as code (data sections float near two percent). With capstone available, each
function range trims at its trailing literal pool (the first word that does
not decode as ARM): the corpus's routine readers decode whole ranges and an
enclosed pool would fail them. Prints per-section sweep
stats and the built index stats, and saves the store for
`fujimod.corpus.Index.open`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
from pathlib import Path

from fujimod import corpus, firmware

REPO = Path(__file__).resolve().parents[2]
RECIPES = REPO / "catalog/recovery/recipes.generated.json"
MINIMUM_FUNCTION_BYTES = 16
MINIMUM_BRANCHES = 16
MINIMUM_IN_IMAGE_RATIO = 0.5


class Arguments(argparse.Namespace):
    library: Path
    update: list[str]
    out: Path
    firmwares: list[str]


def object_map(value: object) -> dict[str, object]:
    assert isinstance(value, dict), value
    return value


def load_recipe(firmware: str) -> dict[str, object]:
    document = json.loads(RECIPES.read_text())
    entries = (
        object_map(document).get("recipes", document)
        if isinstance(document, dict)
        else document
    )
    assert isinstance(entries, list)
    for entry in entries:
        if object_map(entry).get("firmware_id") == firmware:
            return object_map(entry)
    raise SystemExit(f"no recovery recipe for {firmware}")


def field_int(record: dict[str, object], key: str) -> int:
    value = record[key]
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    raise SystemExit(f"{key} is not an integer: {value!r}")


def field_str(record: dict[str, object], key: str) -> str:
    value = record[key]
    if isinstance(value, str):
        return value
    raise SystemExit(f"{key} is not a string: {value!r}")


def recipe_regions(recipe: dict[str, object]) -> list[tuple[str, int, int, int, bool]]:
    plan = object_map(recipe["plan"])
    regions: list[tuple[str, int, int, int, bool]] = []
    for region in plan["regions"]:
        assert isinstance(region, dict)
        entry: dict[str, object] = region
        source = object_map(entry["source"])
        regions.append((
            field_str(entry, "name"),
            field_int(source, "dat_offset"),
            field_int(source, "decoded_size"),
            field_int(entry, "address"),
            source["compression"] == "method4",
        ))
    return regions


def resolve_update(firmware: str, library: Path, overrides: dict[str, Path]) -> Path:
    """Resolve the update file: an explicit override, else the library record."""
    if firmware in overrides:
        return overrides[firmware]
    for record in sorted(library.glob("firmware/*/*/firmware.json")):
        document = object_map(json.loads(record.read_text()))
        if document.get("id") == firmware:
            source = object_map(document["source"])
            return library / field_str(source, "path")
    raise SystemExit(
        f"{firmware}: no --update override and no library record under {library}"
    )


def sweep_functions(
    base: int, data: bytes, md=None
) -> tuple[list[dict[str, object]], int, int, float]:
    """A32 function starts: in-image BL/BLX targets plus push{…lr} prologues.

    With a capstone decoder, each range is trimmed at the first word that does
    not decode as ARM: the corpus's routine readers decode whole ranges and
    trailing literal pools would make them fail. The pool stays between the
    trimmed range end and the next function start, unindexed as code.
    """
    words = struct.unpack(f"<{len(data) // 4}I", data[: (len(data) // 4) * 4])
    end = base + len(words) * 4
    starts = {base}
    branches = in_image = 0
    for index, word in enumerate(words):
        address = base + 4 * index
        condition = word >> 28
        opcode = (word >> 24) & 0xF
        target: int | None = None
        if condition == 0xF and opcode in (0xA, 0xB):  # BLX immediate
            immediate = word & 0xFFFFFF
            if immediate & 0x800000:
                immediate -= 1 << 24
            target = (address + (immediate << 2) + 8) & ~1
        elif condition != 0xF and opcode == 0xB:  # BL immediate
            immediate = word & 0xFFFFFF
            if immediate & 0x800000:
                immediate -= 1 << 24
            target = address + (immediate << 2) + 8
        if target is not None:
            branches += 1
            if base <= target < end:
                in_image += 1
                starts.add(target)
        # STMDB sp!, {…, lr}
        if (word >> 20) & 0xFF == 0x92 and (word >> 16) & 0xF == 0xD and word & 0x4000:
            starts.add(address)
    ratio = in_image / branches if branches else 0.0
    ordered = sorted(start for start in starts if base <= start < end)
    functions: list[dict[str, object]] = []
    for start, following in zip(ordered, [*ordered[1:], end], strict=False):
        if following - start < MINIMUM_FUNCTION_BYTES:
            continue
        end_of_code = following
        if md is not None:
            body = data[start - base : following - base]
            decoded = sum(1 for _ in md.disasm(body, start)) * 4
            if decoded < len(body):
                end_of_code = start + decoded  # trim the trailing literal pool
        if end_of_code - start >= MINIMUM_FUNCTION_BYTES:
            functions.append({"address": start, "ranges": [[start, end_of_code]]})
    return functions, branches, in_image, ratio


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--library",
        type=Path,
        default=Path(os.environ.get("FUJIMOD_FIRMWARE_LIBRARY", "firmware")),
        help="firmware fetch directory holding source records (default: FUJIMOD_FIRMWARE_LIBRARY or firmware/)",
    )
    parser.add_argument(
        "--rename",
        action="append",
        default=[],
        metavar="FROM=TO",
        help="rename a recipe region before it names a unit (repeatable)",
    )
    parser.add_argument(
        "--update",
        action="append",
        default=[],
        metavar="FIRMWARE=PATH",
        help="update file for FIRMWARE outside the library (repeatable)",
    )
    parser.add_argument(
        "--out", type=Path, help="store path for fujimod.corpus.Index.open"
    )
    parser.add_argument("firmwares", nargs="+", metavar="FIRMWARE_ID")
    args = parser.parse_args(namespace=Arguments())
    overrides: dict[str, Path] = {}
    for override in args.update:
        name, _, path = override.partition("=")
        overrides[name] = Path(path)
    index = corpus.Index()
    for firmware_id in args.firmwares:
        recipe = load_recipe(firmware_id)
        path = resolve_update(firmware_id, args.library, overrides)
        blob = path.read_bytes()
        digest = hashlib.sha256(blob).hexdigest()
        if digest != str(recipe["source_sha256"]):
            raise SystemExit(f"{firmware_id}: {path} is not the catalogued update")
        print(f"{firmware_id}: update verified {digest[:16]}…")
        renames = dict(
            entry.split("=", 1) for entry in args.rename
        )
        md = None
        try:
            from capstone import Cs, CS_ARCH_ARM, CS_MODE_ARM

            md = Cs(CS_ARCH_ARM, CS_MODE_ARM)
        except ImportError:  # run with: uv run --with capstone
            pass
        selections = [
            (renames.get(name, name), dat_offset, decoded_size, address, True, method4)
            for name, dat_offset, decoded_size, address, method4 in recipe_regions(
                recipe
            )
        ]
        for unit in firmware.decode(blob, selections).units:
            functions, branches, in_image, ratio = sweep_functions(
                unit.base, unit.bytes, md
            )
            executable = (
                branches >= MINIMUM_BRANCHES and ratio >= MINIMUM_IN_IMAGE_RATIO
            )
            if not executable:
                functions = []
            index.add_unit(
                {
                    "firmware": firmware_id,
                    "unit": unit.name,
                    "architecture": "arm32",
                    "address_ranges": [[unit.base, unit.base + len(unit.bytes)]],
                    "functions": functions,
                },
                [(unit.base, unit.bytes)],
            )
            print(
                f"  {unit.name}: base {unit.base:#x} size {len(unit.bytes):#x} "
                f"bl {branches} in {in_image} ({ratio:.2f}) functions {len(functions)}"
                + ("" if executable else " [data]")
            )
    index.build()
    print("index:", index.stats())
    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        index.save(args.out)
        print(f"saved {args.out}", file=sys.stderr)


if __name__ == "__main__":
    main()
