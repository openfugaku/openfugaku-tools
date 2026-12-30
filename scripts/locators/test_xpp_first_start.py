"""The X-Processor Pro first-start locator on a synthetic update.

The layout mirrors X-Pro2 5.11: a START MENU language list without a parent, a
SETUP entry for the same setting with one, a calendar whose fields repeat its
menu index, and a value table that code reaches through an array indexed by
setting ID.
"""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import xpp_first_start as locator
from xpp_image import Image
from xpp_rec_readiness import Code

CODE = 0xA70000
DATA = 0xD10000
LANGUAGE = 0x46
DATETIME = 0x4A
START, SETUP, CALENDAR, FIELDS = 0x000, 0x040, 0x080, 0x0C0
ROWS, FIELD_ROWS, VALUES, TABLES, NAMES = 0x200, 0x240, 0x300, 0x400, 0x800
FOLDER = DATA + 0x1F0
EDITOR = 0x10AC368
VALUE_BY_KEY = (0, 1, 3, 2)
LANGUAGE_NAMES = (
    "BKUP_LANGUAGE_JAPANESE",
    "BKUP_LANGUAGE_ENGLISH",
    "BKUP_LANGUAGE_GERMAN",
    "BKUP_LANGUAGE_FRENCH",
)
KEYS = (1, 2, 3, 0)


def words(*values: int) -> bytes:
    return struct.pack(f"<{len(values)}I", *values)


def movw(register: int, value: int) -> int:
    return 0xE3000000 | (value & 0xF000) << 4 | register << 12 | value & 0xFFF


def movt(register: int, value: int) -> int:
    return movw(register, value >> 16) | 0x00400000


def node(setting: int, menu: int, kind: int, parent: int, children: int) -> bytes:
    rows = DATA + ROWS
    return words(setting << 16 | 0x400 | menu, kind, 0, parent, children, rows, 0)


def code(reads_tables: bool = True) -> bytes:
    """The stock name routine, then the code that indexes the value tables."""
    names, addresses = DATA + NAMES, []
    for name in LANGUAGE_NAMES:
        addresses.append(names)
        names += len(name) + 1
    routine = [0xE12FFF1E]
    for value, address in enumerate(addresses):
        # cmp r0, #value; movw/movt r3; moveq r0, r3; bxeq lr
        routine += [0xE3500000 | value, movw(3, address), movt(3, address)]
        routine += [0x01A00003, 0x012FFF1E]
    routine += [0xE3A00000, 0xE12FFF1E]
    if reads_tables:
        routine += [movw(3, DATA + TABLES), movt(3, DATA + TABLES), 0xE12FFF1E]
    return words(*routine)


def update(
    start_parent: int = 0,
    field_menu: int = 0x57,
    values: tuple[int, ...] = VALUE_BY_KEY,
    reads_tables: bool = True,
) -> Image:
    data = bytearray(0x1000)

    def place(offset: int, content: bytes) -> None:
        data[offset : offset + len(content)] = content

    rows, field_rows = DATA + ROWS, DATA + FIELD_ROWS
    calendar = DATA + CALENDAR
    place(START, node(LANGUAGE, 0x24, 7, start_parent, rows))
    place(SETUP, node(LANGUAGE, 0x58, 8, FOLDER, rows))
    place(CALENDAR, node(DATETIME, 0x57, 6, FOLDER, field_rows))
    for index in range(2):
        field = FIELDS + 0x20 * index
        place(field, node(DATETIME + 1 + index, field_menu, 5, calendar, rows))
        place(FIELD_ROWS + 8 * index, words(index, DATA + field))
    place(FIELD_ROWS + 16, words(locator.END_KEY, 0))
    place(ROWS, b"".join(words(key, 0) for key in (*KEYS, locator.END_KEY)))
    table = b"".join(words(value, *(locator.END_KEY,) * 3) for value in values)
    place(VALUES, table + locator.VALUE_END)
    place(TABLES + 4 * LANGUAGE, words(DATA + VALUES))
    place(NAMES, b"".join(name.encode() + b"\0" for name in LANGUAGE_NAMES))
    image = object.__new__(Image)
    image.sha256 = ""
    image.units = [(CODE, code(reads_tables)), (DATA, bytes(data))]
    return image


class LanguageMenu(unittest.TestCase):
    def test_the_list_without_a_parent_is_the_start_menu(self) -> None:
        image = update()
        self.assertEqual(
            {found.address for found in locator.nodes(image, LANGUAGE)},
            {DATA + START, DATA + SETUP},
        )
        found = locator.language_node(image, LANGUAGE)
        self.assertEqual((found.address, found.menu), (DATA + START, 0x24))

    def test_no_list_without_a_parent_is_refused(self) -> None:
        with self.assertRaises(SystemExit):
            locator.language_node(update(start_parent=FOLDER), LANGUAGE)

    def test_languages_keep_row_order_and_take_values_by_key(self) -> None:
        image = update()
        found = locator.languages(
            image, LANGUAGE, locator.language_node(image, LANGUAGE)
        )
        self.assertEqual(
            [tuple(language) for language in found],
            [
                (1, 1, "BKUP_LANGUAGE_ENGLISH"),
                (2, 3, "BKUP_LANGUAGE_FRENCH"),
                (3, 2, "BKUP_LANGUAGE_GERMAN"),
                (0, 0, "BKUP_LANGUAGE_JAPANESE"),
            ],
        )

    def test_a_value_table_that_repeats_a_value_is_refused(self) -> None:
        with self.assertRaises(SystemExit):
            locator.value_tables(update(values=(0, 1, 3, 3)), LANGUAGE, 4)

    def test_a_value_table_no_code_reaches_is_refused(self) -> None:
        with self.assertRaises(SystemExit):
            locator.value_tables(update(reads_tables=False), LANGUAGE, 4)


class Calendar(unittest.TestCase):
    def test_the_fields_repeat_the_menu_index(self) -> None:
        self.assertEqual(locator.date_kind(update(), DATETIME), 0x57)

    def test_fields_of_another_menu_are_refused(self) -> None:
        with self.assertRaises(SystemExit):
            locator.date_kind(update(field_menu=0x56), DATETIME)


def editor(address: int, offsets: tuple[int, ...]) -> Image:
    """Twelve distinct instructions, then byte loads from the calendar."""
    lead = [0xE3A04000 | value for value in range(16)]  # mov r4, #value
    loads = [0xE5D32000 | offset for offset in offsets]  # ldrb r2, [r3, #offset]
    image = object.__new__(Image)
    image.sha256 = ""
    image.units = [
        (CODE, words(*lead, movw(3, address), movt(3, address), *loads, 0xE12FFF1E))
    ]
    return image


class CalendarEditor(unittest.TestCase):
    reference = Code(editor(EDITOR, (0, 2, 3)))

    def test_the_editor_moves_with_the_code_that_reads_it(self) -> None:
        moved = 0x11D2EC8
        self.assertEqual(
            locator.port_editor(self.reference, Code(editor(moved, (0, 2, 3))), EDITOR),
            moved,
        )

    def test_a_target_that_reads_fewer_calendar_bytes_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "calendar bytes"):
            locator.port_editor(self.reference, Code(editor(0x11D2EC8, (0, 2))), EDITOR)


if __name__ == "__main__":
    unittest.main()
