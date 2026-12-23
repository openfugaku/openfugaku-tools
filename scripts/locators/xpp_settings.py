"""Port X-Processor Pro user-profile settings to another firmware by profile defaults.

    python3 scripts/locators/xpp_settings.py BODY VERSION UPDATE.DAT \
        --reference REFERENCE_BODY REFERENCE_VERSION REFERENCE_UPDATE.DAT \
        --setting NAME [--setting NAME ...] [--check]

A settings record names settings by their byte offset in a user-profile store
and the bytes each value writes there. X-Pro2 5.11 is built from the same
source as X-T20 2.11, but its main profile record holds other fields, so the
same setting sits at another offset. Each firmware's record names the stock
default image of its main record (`profile.records.main.defaults`, copied to
record offset `defaults_offset`). The locator reads both default images from
the updates, checks their SHA-256 against the records, and aligns them byte by
byte (difflib, no junk heuristic). A reference setting in the main store moves
to the target offset its bytes align to when they lie inside one aligned run
of at least MIN_RUN equal bytes; otherwise the locator stops and names the
setting. Header settings keep their offset when both records name the same
header bytes (same SHA-256). The values are the reference's: the ported code
stores the same enumerations, which an emulator run of the target confirms.

The rest of the record is the target's checked-in record; the locator replaces
only the named settings. Requires fujimod-decompress (cargo build --release -p
fujimod-firmware). With --check the record is compared with the checked-in file
instead of written.
"""

import argparse
import difflib
import hashlib
import json
import sys
from pathlib import Path
from typing import Any, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_image import ROOT, Image, firmware_id

MIN_RUN = 16


def record_folder(body: str, version: str) -> Path:
    return ROOT / "catalog/firmware" / body / version


def defaults(image: Image, record: dict[str, Any]) -> tuple[bytes, int]:
    main = record["profile"]["records"]["main"]
    source = main["defaults"]
    data = image.read(source["address"], source["size"])
    if hashlib.sha256(data).hexdigest() != source["sha256"]:
        sys.exit(
            f"{record['firmware_id']}: main profile defaults at "
            f"{source['address']:#x} differ from the record"
        )
    return data, cast(int, main["defaults_offset"])


def verified(image: Image, body: str, version: str) -> dict[str, Any]:
    folder = record_folder(body, version)
    firmware = json.loads((folder / "firmware.json").read_text())
    identity = firmware_id(body, version)
    if firmware["id"] != identity or firmware["update"]["sha256"] != image.sha256:
        sys.exit(f"update does not match the {identity} firmware record")
    return json.loads((folder / "settings.generated.json").read_text())


class Alignment:
    def __init__(self, reference: tuple[bytes, int], target: tuple[bytes, int]) -> None:
        (a, self.reference_offset), (b, self.target_offset) = reference, target
        matcher = difflib.SequenceMatcher(None, a, b, autojunk=False)
        self.blocks = matcher.get_matching_blocks()


def port(
    name: str,
    setting: dict[str, Any],
    reference: dict[str, Any],
    target: dict[str, Any],
    runs: Alignment,
) -> dict[str, Any]:
    width = {len(value) for value in setting["values"].values()}
    if len(width) != 1:
        sys.exit(f"{name}: values of different widths")
    (width,) = width
    if setting["store"] == "header":
        if (
            reference["profile"]["header"]["sha256"]
            != target["profile"]["header"]["sha256"]
        ):
            sys.exit(f"{name}: the profile headers differ")
        return dict(setting)
    if setting["store"] != "main":
        sys.exit(f"{name}: store {setting['store']} is not ported")
    start = setting["offset"] - runs.reference_offset
    for run in runs.blocks:
        if run.size >= MIN_RUN and run.a <= start and start + width <= run.a + run.size:
            moved = dict(setting)
            moved["offset"] = run.b + start - run.a + runs.target_offset
            return moved
    sys.exit(f"{name}: offset {setting['offset']} lies outside an aligned run")


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("body")
    parser.add_argument("version")
    parser.add_argument("update", type=Path)
    parser.add_argument(
        "--reference", nargs=3, required=True, metavar=("BODY", "VERSION", "UPDATE")
    )
    parser.add_argument("--setting", action="append", required=True)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    reference_image = Image(Path(arguments.reference[2]))
    reference = verified(reference_image, *arguments.reference[:2])
    image = Image(arguments.update)
    target = verified(image, arguments.body, arguments.version)
    runs = Alignment(defaults(reference_image, reference), defaults(image, target))
    record = json.loads(json.dumps(target))
    for name in arguments.setting:
        if name not in reference["settings"]:
            sys.exit(f"{name}: the reference record has no such setting")
        moved = port(name, reference["settings"][name], reference, target, runs)
        current = target["settings"].get(name)
        if current is not None and current["offset"] != moved["offset"]:
            sys.exit(
                f"{name}: the target names offset {current['offset']}, "
                f"the alignment {moved['offset']}"
            )
        record["settings"][name] = moved
        print(f"{name}: {reference['settings'][name]['offset']} -> {moved['offset']}")
    text = json.dumps(record, indent=2) + "\n"
    path = record_folder(arguments.body, arguments.version) / "settings.generated.json"
    if arguments.check:
        if path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
