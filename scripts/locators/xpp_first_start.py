"""Write an X-Processor Pro first-start record from an official update.

    python3 scripts/locators/xpp_first_start.py BODY VERSION UPDATE.DAT \
        --reference REFERENCE_BODY REFERENCE_VERSION REFERENCE_UPDATE.DAT [--check]

A first-start record describes the START MENU a new camera shows: its language
rows, and what an observer reads to follow the language list and the calendar
editor. The menus are descriptors in the update:

    setting << 16 | flags | menu, type, _, parent, children, rows, _

`setting` is a UI_SETP_ ID, which the firmware's checked-in ui-setting-names
record names, and the low byte is the menu's index. `children` points at
(key, child descriptor) rows that end at key 0x7ffffffe.

- `menu_node` is the UI_SETP_LANGUAGE descriptor without a parent. The other
  UI_SETP_LANGUAGE descriptor is the SETUP folder's entry and has one.
- A language's `key` is its row's key. Its `value` comes from the table that
  turns menu keys into stored values: 16-byte rows indexed by key, value first,
  ending at a row of 0xffff words. The code indexes an array of such tables by
  setting ID, so the table is the one that array names for UI_SETP_LANGUAGE.
- A language's `name` is what the stock routine that names BKUP_LANGUAGE_
  values answers for the value (scripts/locators/xpp_arm.py runs it).
- `date_kind` is the menu index of the UI_SETP_DATETIME descriptor. Its field
  descriptors (date format, year, month, day, hour, minute) carry it too.
- `cursor` and `date_editor` are RAM words, which nothing in the update names.
  They are ported from the reference firmware's record by the code that uses
  them, as scripts/locators/xpp_rec_readiness.py ports its state words. The
  target must also access the same calendar bytes as the reference does.

Requires fujimod-decompress (cargo build --release -p fujimod-firmware). With
--check the record is compared with the checked-in file instead of written.
Ported from X-T20 2.11 it reproduces the X-T20 2.11 record itself byte for
byte.
"""

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parent))

from xpp_arm import Cpu, function_start, movw_movt_sites
from xpp_image import ROOT, Image
from xpp_rec_readiness import Code, accesses, port_word, verified

SCHEMA = "https://fujimod.com/schemas/first-start.generated.schema.json"
FILE = "first-start.generated.json"
NAME_ANCHOR = "BKUP_LANGUAGE_ENGLISH"
CHILDREN_OFFSET = 16
ROW_BYTES = 8
END_KEY = 0x7FFFFFFE
MAX_ROWS = 256
VALUE_ROW_BYTES = 16
VALUE_END = struct.pack("<4I", *(0xFFFF,) * 4)
EDITOR_BYTES = 8


class Node(NamedTuple):
    """One menu descriptor."""

    address: int
    menu: int
    parent: int
    children: int


class Language(NamedTuple):
    key: int
    value: int
    name: str


def require(condition: bool, what: str) -> None:
    if not condition:
        raise SystemExit(f"first-start fact not located: {what}")


def nodes(image: Image, setting: int) -> list[Node]:
    """Every menu descriptor of one setting."""
    found = []
    for base, data in image.units:
        index = data.find(struct.pack("<H", setting))
        while index >= 0:
            start = index - 2
            if start >= 0 and start % 4 == 0 and start + 28 <= len(data):
                head, kind, _, parent, children, rows, _ = struct.unpack_from(
                    "<7I", data, start
                )
                if (
                    0 < kind < 64
                    and (parent == 0 or image.mapped(parent))
                    and all(
                        table % 4 == 0 and image.mapped(table)
                        for table in (children, rows)
                    )
                ):
                    found.append(Node(base + start, head & 0xFF, parent, children))
            index = data.find(struct.pack("<H", setting), index + 1)
    return found


def child_rows(image: Image, node: Node) -> list[tuple[int, int]]:
    """The (key, child descriptor) rows of a menu, or none if they never end."""
    rows = []
    for index in range(MAX_ROWS):
        try:
            key, child = struct.unpack(
                "<2I", image.read(node.children + ROW_BYTES * index, ROW_BYTES)
            )
        except KeyError:
            return []
        if key == END_KEY:
            return rows
        rows.append((key, child))
    return []


def language_node(image: Image, setting: int) -> Node:
    """The START MENU's language list: the descriptor no other menu holds."""
    roots = [
        node
        for node in nodes(image, setting)
        if node.parent == 0 and child_rows(image, node)
    ]
    require(len(roots) == 1, f"{len(roots)} language menus have no parent")
    return roots[0]


def date_kind(image: Image, setting: int) -> int:
    """The calendar's menu index, which each of its field descriptors repeats."""

    def is_field(calendar: Node, child: int) -> bool:
        return (
            image.mapped(child)
            and image.word(child) & 0xFF == calendar.menu
            and image.word(child + 12) == calendar.address
        )

    kinds = [
        node.menu
        for node in nodes(image, setting)
        if (rows := child_rows(image, node))
        and all(is_field(node, child) for _, child in rows)
    ]
    require(len(kinds) == 1, f"{len(kinds)} calendar menus own their fields")
    return kinds[0]


def value_tables(image: Image, setting: int, count: int) -> int:
    """The array of value tables, indexed by setting ID, that code reads.

    `setting` is one whose table stores `count` different values, 0 to count - 1.
    """
    size = VALUE_ROW_BYTES * count
    arrays: list[int] = []
    for end in image.find_all(VALUE_END, 4):
        try:
            rows = image.read(end - size, size)
        except KeyError:
            continue
        values = [row[0] for row in struct.iter_unpack("<4I", rows)]
        if sorted(values) != list(range(count)):
            continue
        arrays += [
            entry - 4 * setting
            for entry in image.find_all(struct.pack("<I", end - size), 4)
            if movw_movt_sites(image, entry - 4 * setting)
        ]
    require(len(arrays) == 1, f"{len(arrays)} tables of {count} language values")
    return arrays[0]


def stored_values(image: Image, arrays: int, setting: int) -> list[int]:
    """The values a setting stores, by menu key."""
    table = image.word(arrays + 4 * setting)
    values: list[int] = []
    while len(values) < MAX_ROWS:
        row = image.read(table + VALUE_ROW_BYTES * len(values), VALUE_ROW_BYTES)
        if row == VALUE_END:
            return values
        values.append(struct.unpack_from("<I", row)[0])
    raise SystemExit(f"the value table at {table:#x} does not end")


def name_routine(image: Image) -> int:
    anchors = image.strings(NAME_ANCHOR)
    require(len(anchors) == 1, f"{len(anchors)} {NAME_ANCHOR} strings")
    starts = {
        function_start(image, site) for site in movw_movt_sites(image, anchors[0])
    }
    require(len(starts) == 1, f"{len(starts)} routines build {NAME_ANCHOR}")
    return starts.pop()


def languages(image: Image, setting: int, node: Node) -> list[Language]:
    keys = [key for key, _ in child_rows(image, node)]
    require(
        sorted(keys) == list(range(len(keys))), "language keys do not index a table"
    )
    arrays = value_tables(image, setting, len(keys))
    values = stored_values(image, arrays, setting)
    routine = name_routine(image)
    cpu = Cpu(image)
    found = []
    for key in keys:
        name = image.cstring(cpu.call(routine, values[key]))
        if name is None or not name.startswith("BKUP_LANGUAGE_"):
            raise SystemExit(f"language value {values[key]} names {name}")
        found.append(Language(key, values[key], name))
    return found


def editor_bytes(image: Image, editor: int) -> set[int]:
    """Which calendar bytes the code accesses, by offset."""
    return {
        address - editor
        for base, data in image.units
        for _, address in accesses(image, base, data)
        if editor <= address < editor + EDITOR_BYTES
    }


def port_editor(reference: Code, target: Code, source: int) -> int:
    editor = port_word(reference, target, {"address": source, "bytes": EDITOR_BYTES})
    expected = editor_bytes(reference.image, source)
    actual = editor_bytes(target.image, editor)
    require(
        actual == expected,
        f"calendar bytes {sorted(actual)} accessed at {editor:#x}, "
        f"the reference accesses {sorted(expected)}",
    )
    return editor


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
    _, reference_folder = verified(reference_image, *arguments.reference[:2])
    source = json.loads((reference_folder / FILE).read_text())
    image = Image(arguments.update)
    identity, folder = verified(image, arguments.body, arguments.version)
    settings = json.loads((folder / "ui-setting-names.generated.json").read_text())[
        "ui_setting_names"
    ]
    language = settings["UI_SETP_LANGUAGE"]
    node = language_node(image, language)
    reference, target = Code(reference_image), Code(image)
    cursor = {"address": source["cursor"], "bytes": 4}
    record = {
        "$schema": SCHEMA,
        "schema": 1,
        "id": f"{identity}-first-start",
        "firmware_id": identity,
        "menu_node": node.address,
        "cursor": port_word(reference, target, cursor),
        "children_offset": CHILDREN_OFFSET,
        "row_bytes": ROW_BYTES,
        "date_kind": date_kind(image, settings["UI_SETP_DATETIME"]),
        "date_editor": port_editor(reference, target, source["date_editor"]),
        "languages": [row._asdict() for row in languages(image, language, node)],
    }
    text = json.dumps(record, indent=2) + "\n"
    path = folder / FILE
    if arguments.check:
        if not path.exists() or path.read_text() != text:
            sys.exit(f"{path.relative_to(ROOT)} differs from a fresh generation")
        print(f"{path.relative_to(ROOT)} matches")
        return
    path.write_text(text)
    print(f"wrote {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
