"""Port the X-Processor Pro function-button setting to another firmware.

    python3 scripts/locators/xpp_function_buttons.py BODY VERSION UPDATE.DAT \
        --reference REFERENCE_BODY REFERENCE_VERSION REFERENCE_UPDATE.DAT [--check]

A settings record's `function_buttons` names the main-profile byte that holds
the first function button's assignment, and the values it stores. The profile
defaults cannot place it (scripts/locators/xpp_settings.py): each body ships
other assignments. The code can:

- The stock settings getter answers a UI_SETP_ ID with a byte of a RAM copy
  that keeps the main profile's layout. The locator runs it
  (scripts/locators/xpp_arm.py) for UI_SETP_FUNC_SET, the first button, and for
  UI_SETP_LANGUAGE, whose offset both records already hold. The distance between
  the two bytes it reads is the distance between the two offsets. The
  reference's own record must agree.
- The assignments are numbered differently on each body, so a value is ported by
  its menu key: the reference's key for the value, in the value table of
  UI_SETP_FUNC_SET (scripts/locators/xpp_first_start.py describes these), names
  the target's value for the same key. The target's menu must offer that key.

The rest of the record is the target's checked-in record. Requires
fujimod-decompress (cargo build --release -p fujimod-firmware). With --check the
record is compared with the checked-in file instead of written. Run against
X-T20 2.11 as its own reference it reproduces the X-T20 2.11 record.
"""

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import Any, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import STACK, Cpu
from xpp_first_start import (
    child_rows,
    language_node,
    nodes,
    require,
    stored_values,
    value_tables,
)
from xpp_image import ROOT, Image
from xpp_settings import record_folder, verified

SETTING = "function_buttons"
BUTTON = "UI_SETP_FUNC_SET"
LANGUAGE = "UI_SETP_LANGUAGE"
# push {r3, r4, fp, lr}; add fp, sp, #12; sub ip, r0, #1
GETTER = struct.pack("<3I", 0xE92D4818, 0xE28DB00C, 0xE240C001)
# (movw r4, #last setting); cmp ip, r4; ldrls pc, [pc, ip, lsl #2]
GETTER_SWITCH = struct.pack("<2I", 0xE15C0004, 0x979FF10C)


class Reader(Cpu):
    """A core that notes which RAM bytes, unknown to the update, a run reads."""

    def __init__(self, image: Image) -> None:
        super().__init__(image, unmapped=0)
        self.reads: set[int] = set()

    def load(self, address: int, size: int) -> int:
        if address < STACK - 0x1000 and not self.image.mapped(address):
            self.reads.add(address)
        return super().load(address, size)


def getter(image: Image) -> int:
    """The routine that switches on a setting ID and answers its value."""
    found = [
        address
        for address in image.find_all(GETTER, 4)
        if image.read(address + len(GETTER) + 4, len(GETTER_SWITCH)) == GETTER_SWITCH
    ]
    require(len(found) == 1, f"{len(found)} settings getters")
    return found[0]


def value_address(image: Image, routine: int, setting: int) -> int:
    """The RAM byte that holds a setting's value."""
    reader = Reader(image)
    reader.call(routine, setting, 0)
    require(
        len(reader.reads) == 1,
        f"setting {setting:#x} is read from {len(reader.reads)} addresses",
    )
    return reader.reads.pop()


def button_offset(
    image: Image, record: dict[str, Any], settings: dict[str, int]
) -> int:
    """The first function button's offset in the main profile record."""
    language = record["settings"]["language"]
    require(language["store"] == "main", "the language is not in the main profile")
    routine = getter(image)
    return (
        cast(int, language["offset"])
        + value_address(image, routine, settings[BUTTON])
        - value_address(image, routine, settings[LANGUAGE])
    )


def button_values(image: Image, settings: dict[str, int]) -> list[int]:
    """The values the function-button menu stores, by menu key."""
    language = settings[LANGUAGE]
    count = len(child_rows(image, language_node(image, language)))
    return stored_values(image, value_tables(image, language, count), settings[BUTTON])


def offered_keys(image: Image, settings: dict[str, int]) -> set[int]:
    return {
        key
        for node in nodes(image, settings[BUTTON])
        for key, _ in child_rows(image, node)
    }


def port_value(value: int, source: list[int], target: list[int], keys: set[int]) -> int:
    """The target's value for the menu key that stores `value` in the source."""
    require(source.count(value) == 1, f"{source.count(value)} keys store {value}")
    key = source.index(value)
    require(key in keys, f"the target's menu does not offer key {key}")
    return target[key]


def setting_names(body: str, version: str) -> dict[str, int]:
    path = record_folder(body, version) / "ui-setting-names.generated.json"
    return cast(dict[str, int], json.loads(path.read_text())["ui_setting_names"])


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
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    reference_image = Image(Path(arguments.reference[2]))
    reference = verified(reference_image, *arguments.reference[:2])
    reference_names = setting_names(*arguments.reference[:2])
    source = reference["settings"][SETTING]
    offset = button_offset(reference_image, reference, reference_names)
    require(
        source["store"] == "main" and source["offset"] == offset,
        f"the reference names offset {source['offset']}, its code {offset}",
    )
    image = Image(arguments.update)
    record = verified(image, arguments.body, arguments.version)
    names = setting_names(arguments.body, arguments.version)
    source_values = button_values(reference_image, reference_names)
    values, keys = button_values(image, names), offered_keys(image, names)
    record["settings"][SETTING] = {
        "store": "main",
        "offset": button_offset(image, record, names),
        "values": {
            name: [port_value(value, source_values, values, keys)]
            for name, (value,) in source["values"].items()
        },
    }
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
