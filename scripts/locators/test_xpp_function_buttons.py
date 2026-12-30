"""The X-Processor Pro function-button locator on a synthetic settings getter.

The getter mirrors X-Pro2 5.11: a jump table on the setting ID, then a byte
load from the live settings at `structure * 0x1728`.
"""

import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import xpp_function_buttons as locator
from xpp_image import Image

CODE = 0xAAFC08
LIVE = 0x1019E64
LANGUAGE_OFFSET = 377
BUTTON_OFFSET = 347
SETTINGS = {locator.LANGUAGE: 1, locator.BUTTON: 2}
RECORD = {"settings": {"language": {"store": "main", "offset": LANGUAGE_OFFSET}}}


def words(*values: int) -> bytes:
    return struct.pack(f"<{len(values)}I", *values)


def movw(register: int, value: int) -> int:
    return 0xE3000000 | (value & 0xF000) << 4 | register << 12 | value & 0xFFF


def read_setting(offset: int) -> list[int]:
    return [
        movw(3, LIVE),
        movw(3, LIVE >> 16) | 0x00400000,
        movw(2, 0x1728),
        0xE0233192,  # mla r3, r2, r1, r3
        0xE5D30000 | offset,  # ldrb r0, [r3, #offset]
        0xE8BD8818,  # pop {r3, r4, fp, pc}
    ]


def getter(copies: int = 1) -> Image:
    first = CODE + 4 * 9
    code = [
        *struct.unpack("<3I", locator.GETTER),
        movw(4, 1),
        *struct.unpack("<2I", locator.GETTER_SWITCH),
        0xE8BD8818,
        first,
        first + 4 * 6,
        *read_setting(LANGUAGE_OFFSET),
        *read_setting(BUTTON_OFFSET),
    ]
    image = object.__new__(Image)
    image.sha256 = ""
    image.units = [(CODE + 0x1000 * index, words(*code)) for index in range(copies)]
    return image


class ButtonOffset(unittest.TestCase):
    def test_the_distance_from_the_language_places_the_button(self) -> None:
        self.assertEqual(
            locator.button_offset(getter(), RECORD, SETTINGS), BUTTON_OFFSET
        )

    def test_a_setting_the_getter_does_not_read_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "read from 0 addresses"):
            locator.value_address(getter(), CODE, 3)

    def test_two_getters_are_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "2 settings getters"):
            locator.getter(getter(copies=2))


class ButtonValue(unittest.TestCase):
    def test_a_value_moves_by_its_menu_key(self) -> None:
        self.assertEqual(locator.port_value(27, [0, 27, 4], [0, 26, 4], {1, 2}), 26)

    def test_a_key_the_target_does_not_offer_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "does not offer key 1"):
            locator.port_value(27, [0, 27, 4], [0, 26, 4], {0, 2})

    def test_a_value_two_keys_store_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "2 keys store 4"):
            locator.port_value(4, [4, 27, 4], [4, 26, 4], {0, 2})


if __name__ == "__main__":
    unittest.main()
