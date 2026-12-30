"""The X-Processor Pro memory-reservations locator on a synthetic update.

The layout mirrors X-Pro2 5.11: the icon font fills section row 0x6f0000, the
language fonts share the bank at 0x790000 loaded by NOR rows of 64 KiB blocks,
and one routine stores the configuration mirror's address and clears it.
"""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import xpp_memory_reservations as locator
from xpp_image import Image

POINTER = 0xEA7EB8
CODE = 0xB94E00
DATA = 0xE03000
STRINGS = 0x2207000
TABLE = 0x2210000
MEMSET = 0xBA41F0


def words(*values: int) -> bytes:
    return struct.pack(f"<{len(values)}I", *values)


def bl(at: int, target: int) -> int:
    return 0xEB000000 | ((target - (at + 8)) >> 2) & 0xFFFFFF


def initializer(stores: bool = True) -> bytes:
    """Store the mirror address, then clear the whole mirror and a part of it."""
    load = (locator.movw(3, POINTER & 0xFFFF), locator.movt(3, POINTER >> 16))
    store = (0xE3A00902, 0xE3400266, 0xE5830000) if stores else (0xE5930000,) * 3
    code = [*load, *store, 0xE1A00000]
    for size_word in (0xE3A02842, 0xE3A02A42):  # mov r2, #0x420000 / #0x42000
        at = CODE + 4 * (len(code) + 5)
        code += [*load, 0xE5930000, 0xE3A01000, size_word, bl(at, MEMSET)]
    return words(*code)


def fonts(language_sizes: dict[str, int]) -> tuple[bytes, bytes]:
    """Font names and the font table: the icon font, then the language fonts."""
    files = {"FONT_ICON.FDL": (0x6F0000, 0x9032E)}
    files |= {name: (0x790000, size) for name, size in language_sizes.items()}
    names, table = b"", b""
    for name, (load, size) in files.items():
        table += words(STRINGS + len(names), len(name), load, size, 0, 0)
        names += name.encode() + b"\0"
    return names, table


def update(language_sizes: dict[str, int] | None = None, stores: bool = True) -> Image:
    names, table = fonts(
        language_sizes or {"FONT_LATIN.FDL": 0x30806, "FONT_BIG5.FDL": 0x13755F}
    )
    loads = words(
        0x2530000, 4, 0x790000, 0x2130000, 0x16, 0x790000, 0x1F10000, 4, 0x630000
    )
    image = object.__new__(Image)
    image.sha256 = ""
    image.units = [
        (CODE, initializer(stores)),
        (DATA, loads),
        (STRINGS, names),
        (TABLE, table),
        (0x6F0000, bytes(0x90330)),
    ]
    image.rows = [
        (2, 0x6F0000, 0x90330, 0, 0, 0x1630000, 0xA0000, 0, 0),
        (5, 0xA51000, 0x3E3000, 0xE34000, 0x42F000, 0x230000, 0x1E0000, 0x20, 1),
    ]
    image.bank = (0x1FB8000, 0x6A7000)
    return image


class FontReservations(unittest.TestCase):
    def test_icon_font_row_and_language_bank(self) -> None:
        image = update()
        files = locator.font_files(image)
        self.assertEqual(
            [name for name, _, _ in files],
            ["FONT_ICON.FDL", "FONT_LATIN.FDL", "FONT_BIG5.FDL"],
        )
        library = locator.font_library(image, files)
        self.assertEqual(library, (0x6F0000, 0x90330))
        # The largest load to the bank (0x16 blocks) sizes it, not the first.
        self.assertEqual(
            locator.language_fonts(image, files, library), (0x790000, 0x160000)
        )

    def test_a_font_larger_than_every_bank_load_is_refused(self) -> None:
        image = update({"FONT_BIG5.FDL": 0x170000})
        files = locator.font_files(image)
        with self.assertRaises(locator.Located):
            locator.language_fonts(image, files, locator.font_library(image, files))


class ConfigurationMirror(unittest.TestCase):
    def test_stored_constant_and_the_clear_that_follows(self) -> None:
        self.assertEqual(
            locator.configuration(update(), POINTER), (0x2668000, 0x420000)
        )

    def test_a_computed_mirror_address_is_not_located(self) -> None:
        self.assertIsNone(locator.configuration(update(stores=False), POINTER))

    def test_constants_in_r0(self) -> None:
        self.assertEqual(locator.r0_constant(0xE3A00902, 0xE3400266), 0x2668000)
        self.assertEqual(
            locator.r0_constant(locator.movw(0, 0x7EB8), 0xE34000EA), 0xEA7EB8
        )
        self.assertIsNone(locator.r0_constant(0xE3A00902, 0xE5830000))


class Comparison(unittest.TestCase):
    reference: locator.Ranges = {
        "dram_size": 1 << 30,
        "reservations": [{"name": "font_library", "address": 1, "size": 2}],
    }

    def test_added_ranges_still_reproduce(self) -> None:
        generated: locator.Ranges = {
            "dram_size": 1 << 30,
            "reservations": [
                {"name": "font_library", "address": 1, "size": 2},
                {"name": "configuration", "address": 3, "size": 4},
            ],
        }
        self.assertEqual(locator.compare(generated, self.reference), [])

    def test_a_changed_range_or_dram_size_fails(self) -> None:
        generated: locator.Ranges = {
            "dram_size": None,
            "reservations": [{"name": "font_library", "address": 1, "size": 3}],
        }
        self.assertEqual(len(locator.compare(generated, self.reference)), 2)


if __name__ == "__main__":
    unittest.main()
